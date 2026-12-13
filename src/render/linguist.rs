//! Language detection by GitHub Linguist itself (SPEC §8.6.2, §12.4).
//!
//! Linguist is a Ruby library, so repo-viewer runs `ruby` (from `PATH`, with the
//! `github-linguist` gem installed) on the helper script `linguist.rb`:
//!
//! - once per process, to read Linguist's language table ([`table`]);
//! - per repository, as long-running helpers that answer requests over pipes
//!   ([`Linguist`]): one for the language breakdown and one for single files, so
//!   a slow breakdown does not hold up file pages.
//!
//! When Ruby or Linguist is missing, or Linguist cannot open the repository
//! (libgit2 reads neither SHA-256 nor reftable repositories), a warning is logged
//! once and callers fall back: no language bar, and lumis' own detection.

use std::collections::HashMap;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

const SCRIPT: &str = include_str!("linguist.rb");
const RUBY: &str = "ruby";

/// How long a single file's detection may take.
const DETECT_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a language breakdown may take (below the page timeout).
const STATS_TIMEOUT: Duration = Duration::from_secs(20);
/// How long the helper may take to start (loading Linguist).
const START_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Deserialize)]
pub struct Lang {
    pub name: String,
    pub color: Option<String>,
    #[serde(default)]
    aliases: Vec<String>,
    tm_scope: Option<String>,
    ace_mode: Option<String>,
    codemirror_mode: Option<String>,
}

impl Lang {
    /// Names a highlighter may know this language by, best first: the name,
    /// the aliases, then the editor modes and the TextMate scope.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        let scope = self
            .tm_scope
            .as_deref()
            .filter(|s| *s != "none")
            .map(|s| s.rsplit('.').next().unwrap_or(s));
        std::iter::once(self.name.as_str())
            .chain(self.aliases.iter().map(String::as_str))
            .chain(self.ace_mode.as_deref())
            .chain(self.codemirror_mode.as_deref())
            .chain(scope)
    }
}

/// Linguist's languages.
#[derive(Debug, Deserialize)]
pub struct Table {
    pub version: String,
    languages: Vec<Lang>,
    /// Lowercased names and aliases -> name, as `Linguist::Language[]` uses.
    index: HashMap<String, String>,
    #[serde(skip)]
    by_name: HashMap<String, usize>,
}

impl Table {
    pub fn get(&self, name: &str) -> Option<&Lang> {
        self.by_name.get(name).map(|&i| &self.languages[i])
    }

    /// `Linguist::Language[name]`: a name or an alias, case-insensitive; failing
    /// that, the part before the first comma.
    pub fn lookup(&self, name: &str) -> Option<&Lang> {
        if name.is_empty() {
            return None;
        }
        let found = self.index.get(&name.to_lowercase()).or_else(|| {
            let first = name.split(',').next().unwrap_or(name);
            self.index.get(&first.to_lowercase())
        })?;
        self.get(found)
    }
}

fn ruby() -> Command {
    let mut cmd = Command::new(RUBY);
    cmd.arg("-e").arg(SCRIPT).arg("--");
    // Linguist reads the repository named on the command line, not one from
    // the environment.
    for var in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
    ] {
        cmd.env_remove(var);
    }
    cmd.stderr(Stdio::inherit());
    cmd
}

fn load_table() -> Result<Table, String> {
    let out = ruby()
        .arg("table")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run {RUBY}: {e}"))?;
    let value: Value = serde_json::from_slice(&out.stdout)
        .map_err(|e| format!("unexpected output from Linguist: {e}"))?;
    if let Some(err) = value.get("error").and_then(Value::as_str) {
        return Err(err.to_string());
    }
    let mut table: Table = serde_json::from_value(value)
        .map_err(|e| format!("unexpected output from Linguist: {e}"))?;
    table.by_name = (table.languages.iter().enumerate())
        .map(|(i, l)| (l.name.clone(), i))
        .collect();
    Ok(table)
}

/// Linguist's language table, read on first use. `None` if Linguist cannot run.
pub fn table() -> Option<&'static Table> {
    static TABLE: OnceLock<Option<Table>> = OnceLock::new();
    TABLE
        .get_or_init(|| match load_table() {
            Ok(t) => {
                tracing::info!(version = %t.version, "using GitHub Linguist");
                Some(t)
            }
            Err(e) => {
                tracing::warn!(error = %e, "GitHub Linguist is unavailable; using fallback language detection");
                None
            }
        })
        .as_ref()
}

/// A running helper for one repository.
struct Process {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
}

impl Process {
    fn start(git_dir: &Path) -> Result<Process, String> {
        let mut child = ruby()
            .arg("repo")
            .arg(git_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot run {RUBY}: {e}"))?;
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut p = Process {
            child,
            stdin,
            lines,
        };
        match p.read(START_TIMEOUT) {
            Ok(v) if v.get("ok").is_some() => Ok(p),
            Ok(v) => Err(error_of(&v)),
            Err(e) => Err(e),
        }
    }

    fn read(&mut self, timeout: Duration) -> Result<Value, String> {
        let line = self.lines.recv_timeout(timeout).map_err(|e| match e {
            mpsc::RecvTimeoutError::Timeout => "Linguist timed out".to_string(),
            mpsc::RecvTimeoutError::Disconnected => "Linguist exited".to_string(),
        })?;
        serde_json::from_str(&line).map_err(|e| format!("unexpected output from Linguist: {e}"))
    }

    fn call(&mut self, request: &Value, timeout: Duration) -> Result<Value, String> {
        let mut line = request.to_string();
        line.push('\n');
        self.stdin
            .write_all(line.as_bytes())
            .and_then(|()| self.stdin.flush())
            .map_err(|e| format!("Linguist exited: {e}"))?;
        self.read(timeout)
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn error_of(v: &Value) -> String {
    v.get("error")
        .and_then(Value::as_str)
        .unwrap_or("unexpected output from Linguist")
        .to_string()
}

/// One helper process, started on first use and restarted after a failure.
#[derive(Default)]
struct Helper {
    process: Mutex<Option<Process>>,
}

impl Helper {
    /// Send `request`. `Err(true)` means Linguist cannot be used for this
    /// repository at all; `Err(false)` that this request failed.
    fn call(&self, git_dir: &Path, request: &Value, timeout: Duration) -> Result<Value, bool> {
        let mut slot = self.process.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            match Process::start(git_dir) {
                Ok(p) => *slot = Some(p),
                Err(e) => {
                    tracing::warn!(error = %e, "GitHub Linguist is unavailable; using fallback language detection");
                    return Err(true);
                }
            }
        }
        let p = slot.as_mut().expect("started above");
        match p.call(request, timeout) {
            Ok(v) if v.get("error").is_none() => Ok(v),
            Ok(v) => {
                tracing::warn!(error = %error_of(&v), "Linguist request failed");
                Err(false)
            }
            Err(e) => {
                // A timed-out or dead helper is replaced on the next request.
                tracing::warn!(error = %e, "Linguist request failed");
                *slot = None;
                Err(false)
            }
        }
    }
}

/// One language of a commit's breakdown.
pub struct LanguageFiles {
    pub name: String,
    pub bytes: u64,
    /// Paths of the files counted as this language.
    pub files: Vec<String>,
}

/// GitHub Linguist for one repository.
pub struct Linguist {
    git_dir: PathBuf,
    unavailable: AtomicBool,
    stats: Helper,
    detect: Helper,
}

impl Linguist {
    pub fn new(git_dir: PathBuf) -> Linguist {
        Linguist {
            git_dir,
            unavailable: AtomicBool::new(false),
            stats: Helper::default(),
            detect: Helper::default(),
        }
    }

    fn call(&self, helper: &Helper, request: Value, timeout: Duration) -> Option<Value> {
        if self.unavailable.load(Ordering::Relaxed) || table().is_none() {
            return None;
        }
        match helper.call(&self.git_dir, &request, timeout) {
            Ok(v) => Some(v),
            Err(unavailable) => {
                if unavailable {
                    self.unavailable.store(true, Ordering::Relaxed);
                }
                None
            }
        }
    }

    /// `Linguist::Repository#languages` and `#breakdown_by_file` for `commit`:
    /// bytes and files per language, as on GitHub (vendored, generated and
    /// documentation files and data/prose languages excluded, `.gitattributes`
    /// applied). `None` if Linguist failed.
    pub fn languages(&self, commit: gix::ObjectId) -> Option<Vec<LanguageFiles>> {
        let request = json!({"op": "stats", "commit": commit.to_string()});
        let v = self.call(&self.stats, request, STATS_TIMEOUT)?;
        let langs = v.get("languages")?.as_object()?;
        let files = v.get("files")?.as_object()?;
        Some(
            langs
                .iter()
                .filter_map(|(name, bytes)| {
                    let files = (files.get(name)?.as_array()?.iter())
                        .filter_map(|p| Some(p.as_str()?.to_string()))
                        .collect();
                    Some(LanguageFiles {
                        name: name.clone(),
                        bytes: bytes.as_u64()?,
                        files,
                    })
                })
                .collect(),
        )
    }

    /// The language Linguist gives the blob `oid` at `path` in `commit`
    /// (`.gitattributes` of that commit applied). `Ok(None)`: no language;
    /// `Err(())`: Linguist failed.
    pub fn detect(
        &self,
        commit: gix::ObjectId,
        path: &str,
        oid: gix::ObjectId,
        executable: bool,
    ) -> Result<Option<&'static Lang>, ()> {
        let request = json!({
            "op": "detect",
            "commit": commit.to_string(),
            "path": path,
            "oid": oid.to_string(),
            "mode": if executable { "100755" } else { "100644" },
        });
        let v = self.call(&self.detect, request, DETECT_TIMEOUT).ok_or(())?;
        let table = table().ok_or(())?;
        Ok(v.get("language")
            .and_then(Value::as_str)
            .and_then(|name| table.get(name)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // These need Ruby with the github-linguist gem, like the integration tests.

    #[test]
    fn table_lookup() {
        let t = table().expect("GitHub Linguist");
        assert_eq!(t.lookup("rs").map(|l| l.name.as_str()), Some("Rust"));
        assert_eq!(t.lookup("C++").map(|l| l.name.as_str()), Some("C++"));
        assert_eq!(t.lookup("cpp,ignore").map(|l| l.name.as_str()), Some("C++"));
        assert!(t.lookup("no-such-language").is_none());
        assert!(t.lookup("").is_none());
        assert_eq!(t.get("Rust").unwrap().color.as_deref(), Some("#dea584"));
        let shell: Vec<&str> = t.get("Shell").unwrap().names().collect();
        assert!(shell.contains(&"bash"), "{shell:?}");
    }

    #[test]
    fn missing_repository() {
        let l = Linguist::new(PathBuf::from("/nonexistent/repo.git"));
        assert!(
            l.languages(gix::ObjectId::empty_tree(gix::hash::Kind::Sha1))
                .is_none()
        );
        assert!(l.unavailable.load(Ordering::Relaxed));
    }
}

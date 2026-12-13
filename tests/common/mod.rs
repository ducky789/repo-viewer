//! Test helpers: an isolated environment, working repositories and a running server.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

pub const BIN: &str = env!("CARGO_BIN_EXE_repo-viewer");

pub struct Env {
    pub dir: tempfile::TempDir,
    pub root: PathBuf,
    pub cache_dir: PathBuf,
    pub home: PathBuf,
    pub port: u16,
    /// Options passed to every `repo-viewer` run.
    pub options: Vec<String>,
}

impl Env {
    pub fn new() -> Env {
        Self::with_options(&[])
    }

    /// `extra` command-line options are added to the defaults (listen address,
    /// time zone UTC, cache directory).
    pub fn with_options(extra: &[&str]) -> Env {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let cache_dir = root.join("cache");
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let port = free_port();
        let mut options: Vec<String> = vec![
            "--listen".into(),
            format!("127.0.0.1:{port}"),
            "--timezone".into(),
            "UTC".into(),
            "--cache-dir".into(),
            cache_dir.display().to_string(),
        ];
        options.extend(extra.iter().map(|s| s.to_string()));
        Env {
            dir,
            root,
            cache_dir,
            home,
            port,
            options,
        }
    }

    pub fn http_url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    fn base_git(&self) -> Command {
        let mut cmd = Command::new("git");
        cmd.env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", &self.home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_AUTHOR_NAME", "Test Author")
            .env("GIT_AUTHOR_EMAIL", "author@example.com")
            .env("GIT_COMMITTER_NAME", "Test Committer")
            .env("GIT_COMMITTER_EMAIL", "committer@example.com")
            .stdin(Stdio::null());
        cmd
    }

    /// Run git in `cwd`; returns the output whatever the exit status.
    pub fn git_output(&self, cwd: &Path, args: &[&str]) -> Output {
        self.base_git()
            .current_dir(cwd)
            .args(args)
            .output()
            .unwrap()
    }

    /// Like [`Env::git`] with extra environment variables (e.g. fixed dates).
    pub fn git_env(&self, cwd: &Path, args: &[&str], vars: &[(&str, &str)]) -> String {
        let out = self
            .base_git()
            .current_dir(cwd)
            .envs(vars.iter().copied())
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// Run git in `cwd` and require success; returns stdout.
    pub fn git(&self, cwd: &Path, args: &[&str]) -> String {
        let out = self.git_output(cwd, args);
        assert!(
            out.status.success(),
            "git {args:?} failed:\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    /// An empty working repository `work/<name>` on `branch`.
    pub fn init_repo(&self, name: &str, branch: &str, format: &str) -> PathBuf {
        let path = self.root.join("work").join(name);
        std::fs::create_dir_all(&path).unwrap();
        self.git(
            &path,
            &[
                "init",
                "-q",
                &format!("--initial-branch={branch}"),
                &format!("--object-format={format}"),
            ],
        );
        path
    }

    /// Create a working repository with one commit on `branch`.
    pub fn work_repo(&self, name: &str, branch: &str) -> PathBuf {
        self.work_repo_with_format(name, branch, "sha1")
    }

    pub fn work_repo_with_format(&self, name: &str, branch: &str, format: &str) -> PathBuf {
        let path = self.init_repo(name, branch, format);
        self.commit(&path, "README.md", "# hello\n", "Initial commit");
        path
    }

    /// Write files (`(path, bytes)`), stage everything and commit with a fixed date.
    pub fn commit_files(
        &self,
        repo: &Path,
        files: &[(&str, &[u8])],
        message: &str,
        date: &str,
    ) -> String {
        for (file, content) in files {
            let p = repo.join(file);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(p, content).unwrap();
        }
        self.git(repo, &["add", "-A"]);
        let out = self
            .base_git()
            .current_dir(repo)
            .env("GIT_AUTHOR_DATE", date)
            .env("GIT_COMMITTER_DATE", date)
            .args(["commit", "-q", "-m", message])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        self.git(repo, &["rev-parse", "HEAD"]).trim().to_string()
    }

    pub fn commit(&self, repo: &Path, file: &str, content: &str, message: &str) -> String {
        let p = repo.join(file);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(p, content).unwrap();
        self.git(repo, &["add", file]);
        self.git(repo, &["commit", "-q", "-m", message]);
        self.git(repo, &["rev-parse", "HEAD"]).trim().to_string()
    }

    /// `repo-viewer <options> <args>` run in `cwd`.
    pub fn repo_viewer(&self, cwd: &Path, args: &[&str]) -> Command {
        let mut cmd = Command::new(BIN);
        cmd.current_dir(cwd)
            .env("HOME", &self.home)
            .args(&self.options)
            .args(args)
            .stdin(Stdio::null());
        cmd
    }

    /// Start `repo-viewer` in `cwd` and wait until it answers.
    pub fn serve(&self, cwd: &Path) -> Server {
        let mut cmd = self.repo_viewer(cwd, &[]);
        wait_for(cmd.env("RUST_LOG", "warn"), self.port)
    }
}

/// Spawn `cmd` (a `repo-viewer` server) and wait until `port` accepts connections.
pub fn wait_for(cmd: &mut Command, port: u16) -> Server {
    let child = cmd
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut server = Server { child };
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return server;
        }
        if let Ok(Some(status)) = server.child.try_wait() {
            panic!("server exited with {status}");
        }
        assert!(Instant::now() < deadline, "server did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
}

pub struct Server {
    child: Child,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

pub fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

pub fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

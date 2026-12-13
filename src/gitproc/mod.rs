//! Spawning `git` subprocesses (SPEC §9.4).
//!
//! Every git invocation goes through [`Git`], which clears the environment down to the
//! minimum and always names the repository explicitly (`--git-dir=` or an absolute path
//! argument). The only exception is finding the repository at startup
//! ([`crate::web::Repo::discover`]).

pub mod limiter;

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::config::Config;

/// Minimum supported git version (SPEC §3.3).
pub const MIN_VERSION: Version = Version(2, 34, 0);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u32, pub u32, pub u32);

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

impl Version {
    /// Parse the output of `git version`, e.g. `git version 2.39.2 (Apple Git-143)`.
    pub fn parse(output: &str) -> Option<Version> {
        let rest = output.trim().strip_prefix("git version ")?;
        let token = rest.split_whitespace().next()?;
        let mut parts = token.split('.').map(|p| {
            let digits: String = p.chars().take_while(|c| c.is_ascii_digit()).collect();
            digits.parse::<u32>().ok()
        });
        let major = parts.next()??;
        let minor = parts.next()??;
        let patch = parts.next().flatten().unwrap_or(0);
        Some(Version(major, minor, patch))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("failed to run git: {0}")]
    Spawn(#[from] std::io::Error),
    #[error("git {args} failed ({status}): {stderr}")]
    Failed {
        args: String,
        status: std::process::ExitStatus,
        stderr: String,
    },
    #[error("unexpected output from git: {0}")]
    Output(String),
}

/// Factory for git commands with a restricted environment.
#[derive(Debug, Clone)]
pub struct Git {
    binary: String,
    home: PathBuf,
}

impl Git {
    pub fn new(config: &Config) -> Git {
        Git {
            binary: config.git.binary.clone(),
            // Keeps the user's global configuration (aliases, hooks, ...) out.
            home: config.storage.cache_dir.clone(),
        }
    }

    fn env_pairs(&self) -> Vec<(&'static str, std::ffi::OsString)> {
        let mut env = vec![
            ("HOME", self.home.clone().into_os_string()),
            ("GIT_CONFIG_NOSYSTEM", "1".into()),
            ("GIT_TERMINAL_PROMPT", "0".into()),
        ];
        if let Some(path) = std::env::var_os("PATH") {
            env.push(("PATH", path));
        }
        env
    }

    /// A synchronous git command with no repository.
    pub fn command(&self) -> std::process::Command {
        let mut cmd = std::process::Command::new(&self.binary);
        cmd.env_clear().envs(self.env_pairs()).stdin(Stdio::null());
        cmd
    }

    /// An asynchronous git command with no repository. `kill_on_drop` is enabled.
    pub fn tokio_command(&self) -> tokio::process::Command {
        let mut cmd = tokio::process::Command::new(&self.binary);
        cmd.env_clear()
            .envs(self.env_pairs())
            .stdin(Stdio::null())
            .kill_on_drop(true);
        cmd
    }

    /// The installed git version.
    pub fn version(&self) -> Result<Version, GitError> {
        let mut cmd = self.command();
        cmd.arg("version");
        let out = run_capture(cmd)?;
        Version::parse(&out).ok_or(GitError::Output(out))
    }
}

/// `--git-dir=<path>` as a single argument.
pub fn git_dir_arg(git_dir: &Path) -> std::ffi::OsString {
    let mut arg = std::ffi::OsString::from("--git-dir=");
    arg.push(git_dir);
    arg
}

fn run_capture(mut cmd: std::process::Command) -> Result<String, GitError> {
    let out = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).output()?;
    if out.status.success() {
        String::from_utf8(out.stdout).map_err(|e| GitError::Output(e.to_string()))
    } else {
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        Err(GitError::Failed {
            args: args.join(" "),
            status: out.status,
            stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_versions() {
        assert_eq!(
            Version::parse("git version 2.54.0\n"),
            Some(Version(2, 54, 0))
        );
        assert_eq!(
            Version::parse("git version 2.39.2 (Apple Git-143)"),
            Some(Version(2, 39, 2))
        );
        assert_eq!(
            Version::parse("git version 2.45.0.windows.1"),
            Some(Version(2, 45, 0))
        );
        assert_eq!(Version::parse("git version 3.0"), Some(Version(3, 0, 0)));
        assert_eq!(
            Version::parse("git version 2.47.0-rc1"),
            Some(Version(2, 47, 0))
        );
        assert_eq!(Version::parse("hello"), None);
        assert!(Version(2, 34, 0) >= MIN_VERSION);
        assert!(Version(2, 33, 9) < MIN_VERSION);
    }
}

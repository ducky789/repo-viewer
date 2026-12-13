//! Read-only repository access with gix (synchronous; call from `spawn_blocking`).

pub mod blob;
pub mod commit;
pub mod diff;
pub mod languages;
pub mod log;
pub mod refs;
pub mod revspec;
pub mod tree;

use std::collections::HashMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

/// Object cache per repository (SPEC §15.1).
const OBJECT_CACHE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum BrowseError {
    #[error("not found")]
    NotFound,
    #[error(transparent)]
    Git(#[from] anyhow::Error),
}

impl BrowseError {
    pub fn git(e: impl std::error::Error + Send + Sync + 'static) -> BrowseError {
        BrowseError::Git(anyhow::Error::new(e))
    }
}

pub type Result<T> = std::result::Result<T, BrowseError>;

/// File-system state used to detect that a cached handle is stale.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    ino: u64,
    mtimes: Vec<Option<SystemTime>>,
}

fn stamp(path: &Path) -> Option<Stamp> {
    let ino = std::fs::metadata(path).ok()?.ino();
    let mtimes = [
        "refs",
        "refs/heads",
        "refs/tags",
        "packed-refs",
        "HEAD",
        "config",
    ]
    .iter()
    .map(|p| {
        std::fs::metadata(path.join(p))
            .and_then(|m| m.modified())
            .ok()
    })
    .collect();
    Some(Stamp { ino, mtimes })
}

/// Cache of opened repositories, keyed by path.
#[derive(Default)]
pub struct RepoCache {
    map: Mutex<HashMap<PathBuf, (gix::ThreadSafeRepository, Stamp)>>,
}

impl RepoCache {
    /// Open (or reuse) the repository at `path`.
    pub fn open(&self, path: &Path) -> Result<gix::Repository> {
        let current = stamp(path).ok_or(BrowseError::NotFound)?;
        {
            let map = self.map.lock().unwrap();
            if let Some((repo, s)) = map.get(path)
                && *s == current
            {
                return Ok(local(repo));
            }
        }
        let repo = open_path(path)?;
        let handle = local(&repo);
        self.map
            .lock()
            .unwrap()
            .insert(path.to_path_buf(), (repo, current));
        Ok(handle)
    }
}

fn local(repo: &gix::ThreadSafeRepository) -> gix::Repository {
    let mut r = repo.to_thread_local();
    r.object_cache_size(OBJECT_CACHE_BYTES);
    r
}

/// Open a repository by its git directory without consulting environment, system or
/// global config.
pub fn open_path(path: &Path) -> Result<gix::ThreadSafeRepository> {
    let opts = gix::open::Options::isolated().strict_config(false);
    gix::ThreadSafeRepository::open_opts(PathBuf::from(path), opts).map_err(BrowseError::git)
}

/// First 7 hex digits of an object id (SPEC §8.1).
pub fn short_hex(id: &gix::oid) -> String {
    id.to_hex_with_len(7).to_string()
}

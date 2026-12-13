//! Two-level cache for last-commit results: in-memory LRU and files under
//! `<cache_dir>/last-commit/` (SPEC §8.6.1).
//!
//! Layout:
//! - `<repo>/<tip>/<sha256(dir)>.json` — results (complete or partial)
//! - `<repo>/index/<sha256(ref \0 dir)>` — latest tip computed for a ref and directory

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use sha2::{Digest, Sha256};

use super::DirResult;

const MEMORY_ENTRIES: u64 = 10_000;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Key {
    pub repo: String,
    pub tip: String,
    pub dir: String,
}

impl Key {
    pub fn new(repo: &str, tip: gix::ObjectId, dir: &str) -> Key {
        Key {
            repo: repo.to_string(),
            tip: tip.to_string(),
            dir: dir.to_string(),
        }
    }

    fn memory_key(&self) -> String {
        format!("{}\0{}\0{}", self.repo, self.tip, self.dir)
    }
}

fn hash(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub struct Cache {
    memory: moka::sync::Cache<String, Arc<DirResult>>,
    root: PathBuf,
    max_bytes: u64,
}

impl Cache {
    pub fn new(root: PathBuf, max_bytes: u64) -> Cache {
        Cache {
            memory: moka::sync::Cache::new(MEMORY_ENTRIES),
            root,
            max_bytes,
        }
    }

    fn file(&self, key: &Key) -> PathBuf {
        self.root
            .join(&key.repo)
            .join(&key.tip)
            .join(format!("{}.json", hash(&key.dir)))
    }

    fn index_file(&self, repo: &str, ref_name: &str, dir: &str) -> PathBuf {
        self.root
            .join(repo)
            .join("index")
            .join(hash(&format!("{ref_name}\0{dir}")))
    }

    pub fn get(&self, key: &Key) -> Option<Arc<DirResult>> {
        let mk = key.memory_key();
        if let Some(r) = self.memory.get(&mk) {
            return Some(r);
        }
        let text = std::fs::read_to_string(self.file(key)).ok()?;
        let r: DirResult = serde_json::from_str(&text).ok()?;
        if r.tip != key.tip {
            return None;
        }
        let r = Arc::new(r);
        self.memory.insert(mk, r.clone());
        Some(r)
    }

    pub fn put(&self, key: &Key, result: &DirResult) {
        self.memory
            .insert(key.memory_key(), Arc::new(result.clone()));
        if let Ok(json) = serde_json::to_vec(result) {
            let _ = write_file(&self.file(key), &json);
        }
    }

    pub fn get_index(&self, repo: &str, ref_name: &str, dir: &str) -> Option<String> {
        let s = std::fs::read_to_string(self.index_file(repo, ref_name, dir)).ok()?;
        Some(s.trim().to_string())
    }

    pub fn set_index(&self, repo: &str, ref_name: &str, dir: &str, tip: &str) {
        let _ = write_file(&self.index_file(repo, ref_name, dir), tip.as_bytes());
    }

    /// Delete the oldest files until the total size is within the limit.
    pub fn prune(&self) {
        let mut files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
        collect(&self.root, &mut files);
        let mut total: u64 = files.iter().map(|f| f.1).sum();
        if total <= self.max_bytes {
            return;
        }
        files.sort_by_key(|f| f.0);
        let mut removed = 0usize;
        for (_, size, path) in files {
            if total <= self.max_bytes {
                break;
            }
            if std::fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(size);
                removed += 1;
                if let Some(parent) = path.parent() {
                    let _ = std::fs::remove_dir(parent);
                }
            }
        }
        self.memory.invalidate_all();
        tracing::info!(removed, "pruned last-commit cache");
    }
}

fn collect(dir: &Path, out: &mut Vec<(SystemTime, u64, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let Ok(meta) = e.metadata() else { continue };
        if meta.is_dir() {
            collect(&e.path(), out);
        } else {
            let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            out.push((mtime, meta.len(), e.path()));
        }
    }
}

fn write_file(path: &Path, content: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().expect("cache file has a parent");
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::Builder::new().prefix(".tmp-").tempfile_in(dir)?;
    std::io::Write::write_all(&mut tmp, content)?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

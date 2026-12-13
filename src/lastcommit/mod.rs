//! Last commit per directory entry (SPEC §8.6.1).
//!
//! One history walk resolves all entries of a directory at once. Results are cached
//! by (repository, tip commit, directory); a request computes within a time budget and
//! leaves the rest to a background job.

pub mod cache;
pub mod jobs;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::browse::log::Walker;
use crate::browse::tree::{self, EntryKind};
use crate::browse::{BrowseError, RepoCache, Result, commit};
use crate::config::Config;
use cache::Cache;
use jobs::Jobs;

/// Progress of one (tip, directory) computation. Serialized to the disk cache.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DirResult {
    pub tip: String,
    /// Entry name → commit id (hex).
    pub resolved: BTreeMap<String, String>,
    /// Nothing more to compute (all resolved, history exhausted, or limit reached).
    pub complete: bool,
    pub scanned: u64,
    /// Walk state to resume a partial computation.
    walker: Option<Walker>,
    /// Results of an older tip to inherit after walking `new ^old` (incremental mode).
    inherit: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub sync_budget: Duration,
    pub max_commits: u64,
    pub background_timeout: Duration,
}

impl Settings {
    pub fn from_config(config: &Config) -> Settings {
        Settings {
            sync_budget: Duration::from_millis(config.web.last_commit_sync_budget_ms),
            max_commits: config.web.last_commit_max_commits,
            background_timeout: Duration::from_secs(config.web.last_commit_background_timeout_secs),
        }
    }
}

type Entries = HashMap<String, (EntryKind, gix::ObjectId)>;

/// Per-run memo of directory trees, so parents are not looked up twice.
#[derive(Default)]
struct Memo {
    dir_tree: HashMap<gix::ObjectId, Option<gix::ObjectId>>,
    entries: HashMap<gix::ObjectId, Arc<Entries>>,
}

impl Memo {
    fn dir_tree(
        &mut self,
        repo: &gix::Repository,
        commit: gix::ObjectId,
        dir: &str,
    ) -> Option<gix::ObjectId> {
        if let Some(v) = self.dir_tree.get(&commit) {
            return *v;
        }
        let v = match tree::lookup(repo, commit, dir) {
            Ok(tree::Lookup::Tree(id)) => Some(id),
            _ => None,
        };
        if self.dir_tree.len() > 100_000 {
            self.dir_tree.clear();
        }
        self.dir_tree.insert(commit, v);
        v
    }

    fn entries(&mut self, repo: &gix::Repository, tree_id: gix::ObjectId) -> Result<Arc<Entries>> {
        if let Some(e) = self.entries.get(&tree_id) {
            return Ok(e.clone());
        }
        let t = repo.find_tree(tree_id).map_err(BrowseError::git)?;
        let decoded = t.decode().map_err(BrowseError::git)?;
        let map: Entries = decoded
            .entries
            .iter()
            .map(|e| {
                (
                    String::from_utf8_lossy(e.filename).into_owned(),
                    (tree::kind_of(e.mode), e.oid.to_owned()),
                )
            })
            .collect();
        let map = Arc::new(map);
        if self.entries.len() > 2_000 {
            self.entries.clear();
        }
        self.entries.insert(tree_id, map.clone());
        Ok(map)
    }
}

fn parse_id(hex: &str) -> Result<gix::ObjectId> {
    gix::ObjectId::from_hex(hex.as_bytes()).map_err(BrowseError::git)
}

impl DirResult {
    /// A fresh full computation.
    pub fn start(repo: &gix::Repository, tip: gix::ObjectId) -> Result<DirResult> {
        Ok(DirResult {
            tip: tip.to_string(),
            walker: Some(Walker::new(repo, &[tip], &[])?),
            ..DirResult::default()
        })
    }

    /// An incremental computation over `tip ^old`, inheriting `old`'s results.
    pub fn start_incremental(
        repo: &gix::Repository,
        tip: gix::ObjectId,
        old: &DirResult,
    ) -> Result<DirResult> {
        let old_tip = parse_id(&old.tip)?;
        Ok(DirResult {
            tip: tip.to_string(),
            walker: Some(Walker::new(repo, &[tip], &[old_tip])?),
            inherit: Some(old.resolved.clone()),
            ..DirResult::default()
        })
    }

    /// Continue the computation for `names` in `dir` until done or `deadline`.
    /// Returns `true` when complete.
    pub fn run(
        &mut self,
        repo: &gix::Repository,
        dir: &str,
        names: &[String],
        deadline: Instant,
        max_commits: u64,
    ) -> Result<bool> {
        if self.complete {
            return Ok(true);
        }
        let tip = parse_id(&self.tip)?;
        let mut memo = Memo::default();
        let mut walker = match self.walker.take() {
            Some(w) => w,
            None => Walker::new(repo, &[tip], &[])?,
        };
        loop {
            let unresolved: Vec<&String> = names
                .iter()
                .filter(|n| !self.resolved.contains_key(*n))
                .collect();
            if unresolved.is_empty() || self.scanned >= max_commits {
                self.complete = true;
                return Ok(true);
            }
            if Instant::now() >= deadline {
                self.walker = Some(walker);
                return Ok(false);
            }
            let Some((c, parents)) = walker.next(repo)? else {
                if let Some(inherit) = self.inherit.take() {
                    // End of the `new ^old` range: take the old results for the rest.
                    for n in &unresolved {
                        if let Some(v) = inherit.get(*n) {
                            self.resolved.insert((*n).clone(), v.clone());
                        }
                    }
                    if names.iter().all(|n| self.resolved.contains_key(n)) {
                        self.complete = true;
                        return Ok(true);
                    }
                    // Something new that the old result does not know: walk everything.
                    walker = Walker::new(repo, &[tip], &[])?;
                    continue;
                }
                self.complete = true;
                return Ok(true);
            };
            self.scanned += 1;
            let Some(dir_c) = memo.dir_tree(repo, c, dir) else {
                continue;
            };
            let parent_dirs: Vec<Option<gix::ObjectId>> = parents
                .iter()
                .map(|p| memo.dir_tree(repo, *p, dir))
                .collect();
            if parent_dirs.contains(&Some(dir_c)) {
                // Nothing below this directory changed in this commit.
                continue;
            }
            let mine = memo.entries(repo, dir_c)?;
            let theirs: Vec<Option<Arc<Entries>>> = parent_dirs
                .iter()
                .map(|d| d.map(|id| memo.entries(repo, id)).transpose())
                .collect::<Result<_>>()?;
            for name in unresolved {
                let Some(entry) = mine.get(name) else {
                    continue;
                };
                let changed = theirs
                    .iter()
                    .all(|t| t.as_ref().and_then(|t| t.get(name)) != Some(entry));
                if changed {
                    self.resolved.insert(name.clone(), c.to_string());
                }
            }
        }
    }
}

/// Last commits for the entries of a directory listing.
pub struct Lookup {
    pub commits: HashMap<String, commit::CommitInfo>,
    pub complete: bool,
}

/// Entry point used by the tree page.
pub struct LastCommits {
    cache: Cache,
    jobs: Jobs,
    settings: Settings,
    repos: Arc<RepoCache>,
    git_dir: PathBuf,
    /// Directory name in the disk cache: identifies the repository by its path, so
    /// that repositories served at different times never share entries.
    cache_id: String,
}

/// What the tree page asks for.
pub struct Request<'a> {
    /// `refs/heads/x` or `refs/tags/x` when browsing by name (for incremental updates).
    pub ref_name: Option<String>,
    pub tip: gix::ObjectId,
    pub dir: &'a str,
    pub names: Vec<String>,
}

impl LastCommits {
    pub fn new(config: &Config, repo: &crate::web::Repo, repos: Arc<RepoCache>) -> LastCommits {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(repo.git_dir.as_os_str().as_encoded_bytes());
        let cache_id = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
        LastCommits {
            cache: Cache::new(
                config.storage.cache_dir.join("last-commit"),
                config.web.last_commit_cache_max_bytes,
            ),
            jobs: Jobs::new(config.web.last_commit_max_background_jobs as usize),
            settings: Settings::from_config(config),
            repos,
            git_dir: repo.git_dir.clone(),
            cache_id,
        }
    }

    pub fn cache(&self) -> &Cache {
        &self.cache
    }

    /// Resolve as much as possible within the budget; continue in the background.
    pub fn lookup(self: &Arc<Self>, repo: &gix::Repository, req: Request<'_>) -> Lookup {
        let key = cache::Key::new(&self.cache_id, req.tip, req.dir);
        let state = match self.cache.get(&key) {
            Some(r) if r.complete => return self.to_lookup(repo, &r, true),
            Some(partial) => Some(partial),
            None => None,
        };
        let state = match state {
            Some(s) => Ok((*s).clone()),
            None => self.initial_state(repo, &req),
        };
        let mut state = match state {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("last commit computation failed: {e}");
                return Lookup {
                    commits: HashMap::new(),
                    complete: true,
                };
            }
        };
        let deadline = Instant::now() + self.settings.sync_budget;
        match state.run(
            repo,
            req.dir,
            &req.names,
            deadline,
            self.settings.max_commits,
        ) {
            Ok(true) => {
                self.cache.put(&key, &state);
                if let Some(r) = &req.ref_name {
                    self.cache.set_index(&self.cache_id, r, req.dir, &state.tip);
                }
                self.to_lookup(repo, &state, true)
            }
            Ok(false) => {
                let lookup = self.to_lookup(repo, &state, false);
                self.spawn_background(key, req, state);
                lookup
            }
            Err(e) => {
                tracing::warn!("last commit computation failed: {e}");
                Lookup {
                    commits: HashMap::new(),
                    complete: true,
                }
            }
        }
    }

    fn initial_state(&self, repo: &gix::Repository, req: &Request<'_>) -> Result<DirResult> {
        if let Some(ref_name) = &req.ref_name
            && let Some(old_tip_hex) = self.cache.get_index(&self.cache_id, ref_name, req.dir)
            && let Ok(old_tip) = parse_id(&old_tip_hex)
            && old_tip != req.tip
            && let Some(old) = self
                .cache
                .get(&cache::Key::new(&self.cache_id, old_tip, req.dir))
            && old.complete
            && is_ancestor(repo, old_tip, req.tip)
        {
            return DirResult::start_incremental(repo, req.tip, &old);
        }
        DirResult::start(repo, req.tip)
    }

    fn spawn_background(self: &Arc<Self>, key: cache::Key, req: Request<'_>, mut state: DirResult) {
        let Some(guard) = self.jobs.try_start(&key) else {
            return;
        };
        let this = self.clone();
        let dir = req.dir.to_string();
        let names = req.names;
        let ref_name = req.ref_name;
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        handle.spawn_blocking(move || {
            let _guard = guard;
            let Ok(repo) = this.repos.open(&this.git_dir) else {
                return;
            };
            let deadline = Instant::now() + this.settings.background_timeout;
            match state.run(&repo, &dir, &names, deadline, this.settings.max_commits) {
                Ok(done) => {
                    // A timed-out run is saved as a partial result and resumed next time.
                    this.cache.put(&key, &state);
                    if done && let Some(r) = &ref_name {
                        this.cache.set_index(&this.cache_id, r, &dir, &state.tip);
                    }
                }
                Err(e) => tracing::warn!("background last commit computation failed: {e}"),
            }
        });
    }

    fn to_lookup(&self, repo: &gix::Repository, r: &DirResult, complete: bool) -> Lookup {
        let mut infos: HashMap<String, commit::CommitInfo> = HashMap::new();
        let mut by_id: HashMap<&str, commit::CommitInfo> = HashMap::new();
        for (name, id) in &r.resolved {
            let info = match by_id.get(id.as_str()) {
                Some(i) => i.clone(),
                None => {
                    let Ok(oid) = parse_id(id) else { continue };
                    let Ok(i) = commit::info(repo, oid) else {
                        continue;
                    };
                    by_id.insert(id, i.clone());
                    i
                }
            };
            infos.insert(name.clone(), info);
        }
        Lookup {
            commits: infos,
            complete,
        }
    }
}

/// Whether `old` is an ancestor of (or equal to) `new`.
fn is_ancestor(repo: &gix::Repository, old: gix::ObjectId, new: gix::ObjectId) -> bool {
    matches!(repo.merge_base(old, new), Ok(Some(base)) if base.detach() == old)
}

#[cfg(test)]
mod tests;

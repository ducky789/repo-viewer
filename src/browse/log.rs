//! Commit history in committer-date order (SPEC §8.9).

use std::collections::{BinaryHeap, HashSet};

use serde::{Deserialize, Serialize};

use super::commit::{self, CommitInfo};
use super::tree::{self, EntryKind};
use super::{BrowseError, Result};

/// Maximum commits examined for a path history (SPEC §8.9).
pub const PATH_SEARCH_LIMIT: usize = 10_000;

/// Commit walker: newest committer date first, like `git log`. Commits that are
/// "hidden" (reachable from an excluded tip) are walked but not yielded, which gives
/// `new ^old` ranges. The state can be serialized to resume later.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Walker {
    /// (committer time, id hex, hidden)
    queue: BinaryHeap<(i64, String, bool)>,
    seen: HashSet<String>,
    hidden: HashSet<String>,
}

impl Walker {
    pub fn new(
        repo: &gix::Repository,
        tips: &[gix::ObjectId],
        hide: &[gix::ObjectId],
    ) -> Result<Walker> {
        let mut w = Walker::default();
        for id in hide {
            w.push(repo, *id, true)?;
        }
        for id in tips {
            w.push(repo, *id, false)?;
        }
        Ok(w)
    }

    fn push(&mut self, repo: &gix::Repository, id: gix::ObjectId, hidden: bool) -> Result<()> {
        let hex = id.to_string();
        if hidden {
            self.hidden.insert(hex.clone());
        }
        if !self.seen.insert(hex.clone()) {
            return Ok(());
        }
        let (time, _) = commit::walk_info(repo, id)?;
        self.queue.push((time, hex, hidden));
        Ok(())
    }

    /// Next visible commit with its parents, or `None` when the walk is over.
    pub fn next(
        &mut self,
        repo: &gix::Repository,
    ) -> Result<Option<(gix::ObjectId, Vec<gix::ObjectId>)>> {
        loop {
            // Stop once only hidden commits remain.
            if self.queue.iter().all(|(_, _, hidden)| *hidden) {
                return Ok(None);
            }
            let Some((_, hex, _)) = self.queue.pop() else {
                return Ok(None);
            };
            let id = gix::ObjectId::from_hex(hex.as_bytes()).map_err(BrowseError::git)?;
            let hidden = self.hidden.contains(&hex);
            let (_, parents) = commit::walk_info(repo, id)?;
            for p in &parents {
                if hidden {
                    let ph = p.to_string();
                    if self.hidden.insert(ph.clone()) && self.seen.contains(&ph) {
                        // Already queued as visible: mark the queued entry hidden.
                        let items: Vec<_> = std::mem::take(&mut self.queue).into_vec();
                        self.queue = items
                            .into_iter()
                            .map(|(t, h, hid)| {
                                let hid = hid || h == ph;
                                (t, h, hid)
                            })
                            .collect();
                    }
                }
                self.push(repo, *p, hidden)?;
            }
            if !hidden {
                return Ok(Some((id, parents)));
            }
        }
    }
}

/// The tree entry at `path` in a commit: kind and object id.
pub fn entry_at(
    repo: &gix::Repository,
    commit: gix::ObjectId,
    path: &str,
) -> Option<(EntryKind, gix::ObjectId)> {
    match tree::lookup(repo, commit, path).ok()? {
        tree::Lookup::Tree(id) => Some((EntryKind::Dir, id)),
        tree::Lookup::Blob { id, kind } => Some((kind, id)),
        tree::Lookup::Submodule => None,
    }
}

/// Whether `commit` changed `path`: the entry differs from every parent, or the commit
/// is a root commit containing it (SPEC §8.6.1, §8.9).
pub fn touches(
    repo: &gix::Repository,
    commit: gix::ObjectId,
    parents: &[gix::ObjectId],
    path: &str,
) -> bool {
    let mine = entry_at(repo, commit, path);
    if parents.is_empty() {
        return mine.is_some();
    }
    parents.iter().all(|p| entry_at(repo, *p, path) != mine)
}

pub struct LogPage {
    pub commits: Vec<CommitInfo>,
    pub has_more: bool,
    pub limit_reached: bool,
}

/// One page of history from `tip`, optionally limited to commits touching `path`.
pub fn log(
    repo: &gix::Repository,
    tip: gix::ObjectId,
    path: &str,
    skip: usize,
    take: usize,
) -> Result<LogPage> {
    let mut walker = Walker::new(repo, &[tip], &[])?;
    let mut matched = 0usize;
    let mut scanned = 0usize;
    let mut commits = Vec::new();
    let mut has_more = false;
    let mut limit_reached = false;
    while let Some((id, parents)) = walker.next(repo)? {
        if !path.is_empty() {
            scanned += 1;
            if scanned > PATH_SEARCH_LIMIT {
                limit_reached = true;
                break;
            }
            if !touches(repo, id, &parents, path) {
                continue;
            }
        }
        matched += 1;
        if matched <= skip {
            continue;
        }
        if commits.len() == take {
            has_more = true;
            break;
        }
        commits.push(commit::info(repo, id)?);
    }
    Ok(LogPage {
        commits,
        has_more,
        limit_reached,
    })
}

//! Commit diffs: tree diff with rename detection (gix-diff) and line diff
//! (imara-diff) (SPEC §8.10).

use gix::diff::blob::{Algorithm, Diff, InternedInput, sources};
use gix::object::tree::EntryMode;
use gix::object::tree::diff::ChangeDetached as Change;

use super::{BrowseError, Result};

const CONTEXT: u32 = 3;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_files: usize,
    pub max_lines: usize,
    pub max_lines_per_file: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Context,
    Add,
    Del,
}

#[derive(Debug, Clone)]
pub struct Line {
    pub kind: LineKind,
    pub old_no: Option<u32>,
    pub new_no: Option<u32>,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct Hunk {
    pub header: String,
    pub lines: Vec<Line>,
}

#[derive(Debug, Clone)]
pub struct FileDiff {
    /// `A`, `M`, `D`, `R` or `T`.
    pub status: char,
    pub old_path: Option<String>,
    pub new_path: Option<String>,
    pub old_mode: Option<String>,
    pub new_mode: Option<String>,
    /// Blob ids of the old and new side (`None` when absent or a submodule).
    pub old_id: Option<gix::ObjectId>,
    pub new_id: Option<gix::ObjectId>,
    /// The new side is an executable file.
    pub new_exec: bool,
    pub additions: usize,
    pub deletions: usize,
    pub binary: bool,
    pub hunks: Vec<Hunk>,
    /// Lines were left out because of a limit.
    pub truncated: bool,
}

impl FileDiff {
    pub fn path(&self) -> &str {
        self.new_path
            .as_deref()
            .or(self.old_path.as_deref())
            .unwrap_or("")
    }

    pub fn mode_changed(&self) -> bool {
        matches!((&self.old_mode, &self.new_mode), (Some(a), Some(b)) if a != b)
    }
}

#[derive(Debug, Clone, Default)]
pub struct CommitDiff {
    pub files: Vec<FileDiff>,
    pub additions: usize,
    pub deletions: usize,
    /// Files or lines were left out.
    pub truncated: bool,
}

fn mode_str(mode: EntryMode) -> String {
    format!("{:06o}", mode.value())
}

fn is_blob_like(mode: EntryMode) -> bool {
    !mode.is_tree()
}

/// Content used for diffing: blobs as-is, submodules like git (`Subproject commit <id>`).
fn content(repo: &gix::Repository, mode: EntryMode, id: gix::ObjectId) -> Result<Vec<u8>> {
    if mode.is_commit() {
        return Ok(format!("Subproject commit {id}\n").into_bytes());
    }
    let mut blob = repo.find_blob(id).map_err(BrowseError::git)?;
    Ok(blob.take_data())
}

fn is_binary(data: &[u8]) -> bool {
    super::blob::is_binary(data)
}

/// Diff `commit` against its first parent (or the empty tree for a root commit).
pub fn commit_diff(
    repo: &gix::Repository,
    commit: gix::ObjectId,
    limits: Limits,
) -> Result<CommitDiff> {
    let c = repo
        .find_commit(commit)
        .map_err(|_| BrowseError::NotFound)?;
    let new_tree = c.tree().map_err(BrowseError::git)?;
    let parent = c.parent_ids().next().map(|p| p.detach());
    let old_tree = match parent {
        Some(p) => Some(
            repo.find_commit(p)
                .map_err(BrowseError::git)?
                .tree()
                .map_err(BrowseError::git)?,
        ),
        None => None,
    };
    let mut opts = gix::diff::Options::default().with_rewrites(Some(Default::default()));
    opts.track_path();
    let changes = repo
        .diff_tree_to_tree(old_tree.as_ref(), Some(&new_tree), opts)
        .map_err(|e| BrowseError::Git(anyhow::anyhow!("{e}")))?;

    let mut out = CommitDiff::default();
    let mut lines_left = limits.max_lines;
    for change in changes {
        let (status, old, new) = match change {
            Change::Addition {
                location,
                entry_mode,
                id,
                ..
            } => ('A', None, Some((location.to_string(), entry_mode, id))),
            Change::Deletion {
                location,
                entry_mode,
                id,
                ..
            } => ('D', Some((location.to_string(), entry_mode, id)), None),
            Change::Modification {
                location,
                previous_entry_mode,
                previous_id,
                entry_mode,
                id,
            } => {
                let status = if previous_entry_mode.kind() != entry_mode.kind()
                    && !(previous_entry_mode.is_blob() && entry_mode.is_blob())
                {
                    'T'
                } else {
                    'M'
                };
                let loc = location.to_string();
                (
                    status,
                    Some((loc.clone(), previous_entry_mode, previous_id)),
                    Some((loc, entry_mode, id)),
                )
            }
            Change::Rewrite {
                source_location,
                source_entry_mode,
                source_id,
                entry_mode,
                id,
                location,
                copy,
                ..
            } => (
                if copy { 'C' } else { 'R' },
                Some((source_location.to_string(), source_entry_mode, source_id)),
                Some((location.to_string(), entry_mode, id)),
            ),
        };
        let mode_of =
            |x: &Option<(String, EntryMode, gix::ObjectId)>| x.as_ref().map(|(_, m, _)| *m);
        if !mode_of(&old).is_none_or(is_blob_like) || !mode_of(&new).is_none_or(is_blob_like) {
            // Directory entries are reported along with their contents; skip them.
            continue;
        }
        if out.files.len() == limits.max_files {
            out.truncated = true;
            break;
        }
        let old_data = match &old {
            Some((_, m, id)) => content(repo, *m, *id)?,
            None => Vec::new(),
        };
        let new_data = match &new {
            Some((_, m, id)) => content(repo, *m, *id)?,
            None => Vec::new(),
        };
        let blob_id = |x: &Option<(String, EntryMode, gix::ObjectId)>| match x {
            Some((_, m, id)) if !m.is_commit() => Some(*id),
            _ => None,
        };
        let mut file = FileDiff {
            status,
            old_path: old.as_ref().map(|(p, _, _)| p.clone()),
            new_path: new.as_ref().map(|(p, _, _)| p.clone()),
            old_mode: old.as_ref().map(|(_, m, _)| mode_str(*m)),
            new_mode: new.as_ref().map(|(_, m, _)| mode_str(*m)),
            old_id: blob_id(&old),
            new_id: blob_id(&new),
            new_exec: new.as_ref().is_some_and(|(_, m, _)| m.is_executable()),
            additions: 0,
            deletions: 0,
            binary: is_binary(&old_data) || is_binary(&new_data),
            hunks: Vec::new(),
            truncated: false,
        };
        if !file.binary {
            let budget = limits.max_lines_per_file.min(lines_left);
            line_diff(&old_data, &new_data, budget, &mut file);
            let shown: usize = file.hunks.iter().map(|h| h.lines.len()).sum();
            lines_left = lines_left.saturating_sub(shown);
            if file.truncated {
                out.truncated = true;
            }
        }
        out.additions += file.additions;
        out.deletions += file.deletions;
        out.files.push(file);
    }
    Ok(out)
}

fn split_lines(data: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(data)
        .split_inclusive('\n')
        .map(|l| l.trim_end_matches('\n').trim_end_matches('\r').to_string())
        .collect()
}

/// Unified line diff with 3 lines of context. Counts all changes but keeps at most
/// `budget` lines in the hunks.
pub fn line_diff(old: &[u8], new: &[u8], budget: usize, file: &mut FileDiff) {
    let old_s = String::from_utf8_lossy(old);
    let new_s = String::from_utf8_lossy(new);
    let input = InternedInput::new(sources::lines(&old_s), sources::lines(&new_s));
    let mut diff = Diff::compute(Algorithm::Histogram, &input);
    diff.postprocess_lines(&input);
    file.additions = diff.count_additions() as usize;
    file.deletions = diff.count_removals() as usize;

    let old_lines = split_lines(old);
    let new_lines = split_lines(new);
    let changes: Vec<_> = diff.hunks().collect();
    let mut shown = 0usize;

    // Group changes whose context overlaps into one hunk.
    let mut i = 0;
    while i < changes.len() {
        let mut j = i;
        while j + 1 < changes.len()
            && changes[j + 1].before.start <= changes[j].before.end + 2 * CONTEXT
        {
            j += 1;
        }
        let first = &changes[i];
        let last = &changes[j];
        let old_start = first.before.start.saturating_sub(CONTEXT);
        let new_start = first
            .after
            .start
            .saturating_sub(first.before.start - old_start);
        let old_end = (last.before.end + CONTEXT).min(old_lines.len() as u32);
        let new_end = (last.after.end + (old_end - last.before.end)).min(new_lines.len() as u32);

        let mut hunk = Hunk {
            header: format!(
                "@@ -{} +{} @@",
                range(old_start, old_end - old_start),
                range(new_start, new_end - new_start)
            ),
            lines: Vec::new(),
        };
        let (mut o, mut n) = (old_start, new_start);
        for c in &changes[i..=j] {
            while o < c.before.start {
                hunk.lines.push(Line {
                    kind: LineKind::Context,
                    old_no: Some(o + 1),
                    new_no: Some(n + 1),
                    text: old_lines[o as usize].clone(),
                });
                o += 1;
                n += 1;
            }
            for k in c.before.clone() {
                hunk.lines.push(Line {
                    kind: LineKind::Del,
                    old_no: Some(k + 1),
                    new_no: None,
                    text: old_lines[k as usize].clone(),
                });
            }
            for k in c.after.clone() {
                hunk.lines.push(Line {
                    kind: LineKind::Add,
                    old_no: None,
                    new_no: Some(k + 1),
                    text: new_lines[k as usize].clone(),
                });
            }
            o = c.before.end;
            n = c.after.end;
        }
        while o < old_end {
            hunk.lines.push(Line {
                kind: LineKind::Context,
                old_no: Some(o + 1),
                new_no: Some(n + 1),
                text: old_lines[o as usize].clone(),
            });
            o += 1;
            n += 1;
        }
        if shown + hunk.lines.len() > budget {
            let room = budget - shown;
            hunk.lines.truncate(room);
            if !hunk.lines.is_empty() {
                file.hunks.push(hunk);
            }
            file.truncated = true;
            return;
        }
        shown += hunk.lines.len();
        file.hunks.push(hunk);
        i = j + 1;
    }
}

/// `start,len` in unified diff notation (1-based; `0,0` for empty).
fn range(start: u32, len: u32) -> String {
    let s = if len == 0 { start } else { start + 1 };
    if len == 1 {
        s.to_string()
    } else {
        format!("{s},{len}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diff(a: &str, b: &str) -> FileDiff {
        let mut f = FileDiff {
            status: 'M',
            old_path: None,
            new_path: None,
            old_mode: None,
            new_mode: None,
            old_id: None,
            new_id: None,
            new_exec: false,
            additions: 0,
            deletions: 0,
            binary: false,
            hunks: Vec::new(),
            truncated: false,
        };
        line_diff(a.as_bytes(), b.as_bytes(), 1000, &mut f);
        f
    }

    #[test]
    fn unified_hunks() {
        let a: String = (1..=20).map(|i| format!("line {i}\n")).collect();
        let b = a
            .replace("line 5\n", "line five\n")
            .replace("line 18\n", "");
        let f = diff(&a, &b);
        assert_eq!((f.additions, f.deletions), (1, 2));
        assert_eq!(f.hunks.len(), 2);
        assert_eq!(f.hunks[0].header, "@@ -2,7 +2,7 @@");
        assert_eq!(f.hunks[1].header, "@@ -15,6 +15,5 @@");
        let h = &f.hunks[0];
        assert_eq!(h.lines[3].kind, LineKind::Del);
        assert_eq!(h.lines[3].old_no, Some(5));
        assert_eq!(h.lines[4].kind, LineKind::Add);
        assert_eq!(h.lines[4].new_no, Some(5));
        assert_eq!(h.lines[4].text, "line five");
    }

    #[test]
    fn additions_from_empty_and_truncation() {
        let f = diff("", "a\nb\n");
        assert_eq!(f.hunks[0].header, "@@ -0,0 +1,2 @@");
        assert_eq!(f.additions, 2);

        let big: String = (0..100).map(|i| format!("{i}\n")).collect();
        let mut f2 = diff("", "");
        line_diff(b"", big.as_bytes(), 10, &mut f2);
        assert!(f2.truncated);
        assert_eq!(f2.hunks[0].lines.len(), 10);
        assert_eq!(f2.additions, 100);
    }

    #[test]
    fn nearby_changes_merge() {
        let a = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n";
        let b = "1\nX\n3\n4\n5\n6\n7\nY\n9\n10\n";
        let f = diff(a, b);
        assert_eq!(f.hunks.len(), 1);
        assert_eq!(f.hunks[0].header, "@@ -1,10 +1,10 @@");
    }
}

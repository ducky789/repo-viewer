//! Trees: path lookup and directory listings (SPEC §8.6).

use gix::object::tree::EntryKind as GixKind;

use super::{BrowseError, Result, short_hex};

/// Maximum number of single-directory levels joined into one row (`a/b/c`).
const MAX_CHAIN: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    Dir,
    File,
    Exec,
    Symlink,
    Submodule,
}

/// Kind of a tree entry mode.
pub fn kind_of(mode: gix::object::tree::EntryMode) -> EntryKind {
    EntryKind::from_mode(mode)
}

impl EntryKind {
    fn from_mode(mode: gix::object::tree::EntryMode) -> EntryKind {
        match mode.kind() {
            GixKind::Tree => EntryKind::Dir,
            GixKind::Blob => EntryKind::File,
            GixKind::BlobExecutable => EntryKind::Exec,
            GixKind::Link => EntryKind::Symlink,
            GixKind::Commit => EntryKind::Submodule,
        }
    }

    pub fn is_dir(self) -> bool {
        self == EntryKind::Dir
    }
}

#[derive(Debug, Clone)]
pub struct TreeEntry {
    /// Name shown in the listing (`a/b/c` for chained directories).
    pub name: String,
    /// Full path from the repository root to the (last) entry.
    pub path: String,
    pub kind: EntryKind,
    pub id: gix::ObjectId,
    pub size: Option<u64>,
    pub link_target: Option<String>,
    /// Submodule commit (short) and its `https://` URL from `.gitmodules`.
    pub submodule: Option<(String, Option<String>)>,
}

/// What a path points to in a commit.
#[derive(Debug, Clone)]
pub enum Lookup {
    Tree(gix::ObjectId),
    Blob { id: gix::ObjectId, kind: EntryKind },
    Submodule,
}

fn root_tree(repo: &gix::Repository, commit: gix::ObjectId) -> Result<gix::Tree<'_>> {
    let commit = repo
        .find_commit(commit)
        .map_err(|_| BrowseError::NotFound)?;
    commit.tree().map_err(BrowseError::git)
}

/// Resolve `path` (empty for the root) in `commit`.
pub fn lookup(repo: &gix::Repository, commit: gix::ObjectId, path: &str) -> Result<Lookup> {
    let tree = root_tree(repo, commit)?;
    if path.is_empty() {
        return Ok(Lookup::Tree(tree.id));
    }
    let entry = tree
        .lookup_entry_by_path(path)
        .map_err(BrowseError::git)?
        .ok_or(BrowseError::NotFound)?;
    let id = entry.object_id();
    Ok(match EntryKind::from_mode(entry.mode()) {
        EntryKind::Dir => Lookup::Tree(id),
        EntryKind::Submodule => Lookup::Submodule,
        kind => Lookup::Blob { id, kind },
    })
}

/// Kind of the entry at `path`, if it exists (used for Markdown link rewriting).
pub fn kind_at(repo: &gix::Repository, commit: gix::ObjectId, path: &str) -> Option<EntryKind> {
    match lookup(repo, commit, path).ok()? {
        Lookup::Tree(_) => Some(EntryKind::Dir),
        Lookup::Blob { kind, .. } => Some(kind),
        Lookup::Submodule => Some(EntryKind::Submodule),
    }
}

struct RawEntry {
    name: String,
    kind: EntryKind,
    id: gix::ObjectId,
}

fn read_entries(repo: &gix::Repository, tree: gix::ObjectId) -> Result<Vec<RawEntry>> {
    let tree = repo.find_tree(tree).map_err(BrowseError::git)?;
    let decoded = tree.decode().map_err(BrowseError::git)?;
    Ok(decoded
        .entries
        .iter()
        .map(|e| RawEntry {
            name: String::from_utf8_lossy(e.filename).into_owned(),
            kind: EntryKind::from_mode(e.mode),
            id: e.oid.to_owned(),
        })
        .collect())
}

/// List the directory `tree` located at `dir` (empty for the root) in `commit`.
pub fn list(
    repo: &gix::Repository,
    commit: gix::ObjectId,
    tree: gix::ObjectId,
    dir: &str,
) -> Result<Vec<TreeEntry>> {
    let join = |base: &str, name: &str| {
        if base.is_empty() {
            name.to_string()
        } else {
            format!("{base}/{name}")
        }
    };
    let mut submodule_urls: Option<Vec<(String, String)>> = None;
    let mut out = Vec::new();
    for raw in read_entries(repo, tree)? {
        let mut entry = TreeEntry {
            path: join(dir, &raw.name),
            name: raw.name,
            kind: raw.kind,
            id: raw.id,
            size: None,
            link_target: None,
            submodule: None,
        };
        match raw.kind {
            EntryKind::Dir => {
                // Join chains of directories that contain exactly one directory.
                for _ in 0..MAX_CHAIN {
                    let children = read_entries(repo, entry.id)?;
                    match children.as_slice() {
                        [only] if only.kind == EntryKind::Dir => {
                            entry.name = format!("{}/{}", entry.name, only.name);
                            entry.path = format!("{}/{}", entry.path, only.name);
                            entry.id = only.id;
                        }
                        _ => break,
                    }
                }
            }
            EntryKind::File | EntryKind::Exec => {
                entry.size = repo.find_header(raw.id).ok().map(|h| h.size());
            }
            EntryKind::Symlink => {
                entry.link_target = repo
                    .find_blob(raw.id)
                    .ok()
                    .map(|b| String::from_utf8_lossy(&b.data).into_owned());
            }
            EntryKind::Submodule => {
                let urls = submodule_urls.get_or_insert_with(|| gitmodules(repo, commit));
                let url = urls
                    .iter()
                    .find(|(p, _)| *p == entry.path)
                    .map(|(_, u)| u.clone())
                    .filter(|u| u.starts_with("https://"));
                entry.submodule = Some((short_hex(&raw.id), url));
            }
        }
        out.push(entry);
    }
    out.sort_by(|a, b| {
        b.kind
            .is_dir()
            .cmp(&a.kind.is_dir())
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(out)
}

/// `(path, url)` pairs from `.gitmodules` at the root of `commit`.
fn gitmodules(repo: &gix::Repository, commit: gix::ObjectId) -> Vec<(String, String)> {
    let Ok(Lookup::Blob { id, .. }) = lookup(repo, commit, ".gitmodules") else {
        return Vec::new();
    };
    let Ok(blob) = repo.find_blob(id) else {
        return Vec::new();
    };
    parse_gitmodules(&String::from_utf8_lossy(&blob.data))
}

pub fn parse_gitmodules(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut path: Option<String> = None;
    let mut url: Option<String> = None;
    let mut flush = |path: &mut Option<String>, url: &mut Option<String>| {
        if let (Some(p), Some(u)) = (path.take(), url.take()) {
            out.push((p, u));
        }
    };
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            flush(&mut path, &mut url);
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim().trim_matches('"').to_string();
        match key.trim() {
            "path" => path = Some(value),
            "url" => url = Some(value),
            _ => {}
        }
    }
    flush(&mut path, &mut url);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gitmodules_parsing() {
        let text = "[submodule \"a\"]\n\tpath = vendor/a\n\turl = https://example.com/a.git\n\
                    [submodule \"b\"]\n\turl = git@example.com:b.git\n\tpath = b\n";
        assert_eq!(
            parse_gitmodules(text),
            vec![
                ("vendor/a".into(), "https://example.com/a.git".into()),
                ("b".into(), "git@example.com:b.git".into())
            ]
        );
    }
}

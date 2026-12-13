//! Splitting `{rev}/{path}` from URLs (SPEC §8.4).

use super::{BrowseError, Result, refs};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevKind {
    Branch,
    Tag,
    Commit,
}

#[derive(Debug, Clone)]
pub struct Resolved {
    /// The rev as written in the URL (branch, tag or hash).
    pub rev: String,
    pub kind: RevKind,
    pub commit: gix::ObjectId,
    /// Remaining path segments.
    pub path: Vec<String>,
}

impl Resolved {
    pub fn path_str(&self) -> String {
        self.path.join("/")
    }

    /// The URL names the commit by its full hash, so the content can never change.
    pub fn is_full_hash(&self) -> bool {
        self.kind == RevKind::Commit && self.rev.eq_ignore_ascii_case(&self.commit.to_string())
    }
}

/// Whether `s` looks like an abbreviated or full object id.
pub fn is_hex_id(s: &str) -> bool {
    (7..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Resolve a 7–64 digit hex string to a commit. `Ok(None)` if missing, ambiguous or
/// not a commit.
pub fn resolve_commit_hex(repo: &gix::Repository, hex: &str) -> Result<Option<gix::ObjectId>> {
    if !is_hex_id(hex) {
        return Ok(None);
    }
    let hex = hex.to_ascii_lowercase();
    let id = if hex.len() == repo.object_hash().len_in_hex() {
        match gix::ObjectId::from_hex(hex.as_bytes()) {
            Ok(id) => id,
            Err(_) => return Ok(None),
        }
    } else if hex.len() < repo.object_hash().len_in_hex() {
        let Ok(prefix) = gix::hash::Prefix::from_hex(&hex) else {
            return Ok(None);
        };
        match repo
            .objects
            .lookup_prefix(prefix, None)
            .map_err(BrowseError::git)?
        {
            Some(Ok(id)) => id,
            _ => return Ok(None),
        }
    } else {
        return Ok(None);
    };
    match repo.find_header(id) {
        Ok(h) if h.kind() == gix::object::Kind::Commit => Ok(Some(id)),
        _ => Ok(None),
    }
}

/// Resolve URL segments into a rev and a path.
pub fn resolve(repo: &gix::Repository, segments: &[String]) -> Result<Resolved> {
    for k in (1..=segments.len()).rev() {
        let candidate = segments[..k].join("/");
        for (prefix, kind) in [
            ("refs/heads/", RevKind::Branch),
            ("refs/tags/", RevKind::Tag),
        ] {
            if let Some(commit) = refs::find_commit_ref(repo, &format!("{prefix}{candidate}"))? {
                return Ok(Resolved {
                    rev: candidate,
                    kind,
                    commit,
                    path: segments[k..].to_vec(),
                });
            }
        }
    }
    if let Some(first) = segments.first()
        && let Some(commit) = resolve_commit_hex(repo, first)?
    {
        return Ok(Resolved {
            rev: first.clone(),
            kind: RevKind::Commit,
            commit,
            path: segments[1..].to_vec(),
        });
    }
    Err(BrowseError::NotFound)
}

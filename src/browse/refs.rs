//! Branches, tags and HEAD.

use super::{BrowseError, Result};

#[derive(Debug, Clone)]
pub struct RefInfo {
    /// Short name (`main`, `v1.0`).
    pub name: String,
    /// Commit the ref points to (annotated tags are peeled).
    pub commit: gix::ObjectId,
}

/// Branch `HEAD` points to (short name), even if the branch does not exist yet.
pub fn head_branch(repo: &gix::Repository) -> Result<Option<String>> {
    let name = repo.head_name().map_err(BrowseError::git)?;
    Ok(name.and_then(|n| {
        n.as_bstr()
            .strip_prefix(b"refs/heads/")
            .map(|s| String::from_utf8_lossy(s).into_owned())
    }))
}

fn collect<'a, E: std::error::Error + Send + Sync + 'static>(
    iter: impl Iterator<Item = std::result::Result<gix::Reference<'a>, E>>,
    prefix: &[u8],
) -> Result<Vec<RefInfo>> {
    let mut out = Vec::new();
    for r in iter {
        let mut r = r.map_err(BrowseError::git)?;
        let full = r.name().as_bstr().to_owned();
        let Some(short) = full.strip_prefix(prefix) else {
            continue;
        };
        let Ok(name) = std::str::from_utf8(short) else {
            continue;
        };
        // Refs that do not lead to a commit (tags of trees/blobs) are skipped.
        let Ok(commit) = r.peel_to_commit() else {
            continue;
        };
        out.push(RefInfo {
            name: name.to_string(),
            commit: commit.id,
        });
    }
    Ok(out)
}

/// All branches, sorted by name.
pub fn branches(repo: &gix::Repository) -> Result<Vec<RefInfo>> {
    let platform = repo.references().map_err(BrowseError::git)?;
    let iter = platform.local_branches().map_err(BrowseError::git)?;
    let mut v = collect(iter, b"refs/heads/")?;
    v.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(v)
}

/// All tags pointing (eventually) to commits, sorted by name.
pub fn tags(repo: &gix::Repository) -> Result<Vec<RefInfo>> {
    let platform = repo.references().map_err(BrowseError::git)?;
    let iter = platform.tags().map_err(BrowseError::git)?;
    let mut v = collect(iter, b"refs/tags/")?;
    v.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(v)
}

/// Resolve `refs/heads/<name>` or `refs/tags/<name>` to a commit.
pub fn find_commit_ref(repo: &gix::Repository, full_name: &str) -> Result<Option<gix::ObjectId>> {
    let Ok(Some(mut r)) = repo.try_find_reference(full_name) else {
        return Ok(None);
    };
    match r.peel_to_commit() {
        Ok(c) => Ok(Some(c.id)),
        Err(_) => Ok(None),
    }
}

/// A tag with the details shown on the refs page (SPEC §8.11).
#[derive(Debug, Clone)]
pub struct TagDetail {
    pub name: String,
    /// Tagger date for annotated tags, commit date otherwise.
    pub time: jiff::Timestamp,
    /// First line of the annotated tag message.
    pub subject: Option<String>,
}

/// Tags with dates and messages, newest first.
pub fn tag_details(repo: &gix::Repository) -> Result<Vec<TagDetail>> {
    let mut out = Vec::new();
    for t in tags(repo)? {
        let full = format!("refs/tags/{}", t.name);
        let target = repo
            .find_reference(full.as_str())
            .ok()
            .and_then(|r| r.target().try_id().map(|id| id.to_owned()));
        let mut time = None;
        let mut subject = None;
        if let Some(id) = target
            && let Ok(obj) = repo.find_object(id)
            && obj.kind == gix::object::Kind::Tag
        {
            let tag = obj.into_tag();
            if let Ok(decoded) = tag.decode() {
                if let Ok(Some(tagger)) = decoded.tagger()
                    && let Ok(t) = tagger.time()
                {
                    time = jiff::Timestamp::from_second(t.seconds).ok();
                }
                let first = decoded.message.to_string();
                let first = first.lines().next().unwrap_or("").trim().to_string();
                if !first.is_empty() {
                    subject = Some(first);
                }
            }
        }
        let time = match time {
            Some(t) => t,
            None => super::commit::committer_time(repo, t.commit)?,
        };
        out.push(TagDetail {
            name: t.name,
            time,
            subject,
        });
    }
    out.sort_by(|a, b| b.time.cmp(&a.time).then_with(|| a.name.cmp(&b.name)));
    Ok(out)
}

/// Message of an annotated tag without its signature, or `None` for lightweight tags.
pub fn tag_message(repo: &gix::Repository, name: &str) -> Option<String> {
    let r = repo
        .find_reference(format!("refs/tags/{name}").as_str())
        .ok()?;
    let id = r.target().try_id()?.to_owned();
    let obj = repo.find_object(id).ok()?;
    if obj.kind != gix::object::Kind::Tag {
        return None;
    }
    let tag = obj.into_tag();
    let decoded = tag.decode().ok()?;
    let msg = decoded.message.to_string();
    let msg = msg.trim_end().to_string();
    (!msg.is_empty()).then_some(msg)
}

//! Commit metadata.

use jiff::Timestamp;

use super::{BrowseError, Result, short_hex};

#[derive(Debug, Clone)]
pub struct CommitInfo {
    pub id: gix::ObjectId,
    pub short: String,
    pub summary: String,
    pub author_name: String,
    pub author_time: Timestamp,
}

#[derive(Debug, Clone)]
pub struct Person {
    pub name: String,
    pub email: String,
    pub time: Timestamp,
}

/// Everything the commit page shows.
#[derive(Debug, Clone)]
pub struct CommitDetail {
    pub info: CommitInfo,
    pub body: String,
    pub author: Person,
    pub committer: Person,
    pub parents: Vec<gix::ObjectId>,
    pub signed: bool,
}

fn ts(seconds: i64) -> Timestamp {
    Timestamp::from_second(seconds).unwrap_or(Timestamp::UNIX_EPOCH)
}

fn person(sig: gix::actor::SignatureRef<'_>) -> Result<Person> {
    Ok(Person {
        name: sig.name.to_string(),
        email: sig.email.to_string(),
        time: ts(sig.time().map_err(BrowseError::git)?.seconds),
    })
}

pub fn info(repo: &gix::Repository, id: gix::ObjectId) -> Result<CommitInfo> {
    Ok(detail(repo, id)?.info)
}

pub fn detail(repo: &gix::Repository, id: gix::ObjectId) -> Result<CommitDetail> {
    let commit = repo.find_commit(id).map_err(|_| BrowseError::NotFound)?;
    let decoded = commit.decode().map_err(BrowseError::git)?;
    let message = decoded.message();
    let summary = message.summary().to_string();
    let body = message
        .body()
        .map(|b| b.to_string())
        .unwrap_or_default()
        .trim_end()
        .to_string();
    let author = person(decoded.author().map_err(BrowseError::git)?)?;
    let committer = person(decoded.committer().map_err(BrowseError::git)?)?;
    let signed = decoded
        .extra_headers
        .iter()
        .any(|(k, _)| *k == "gpgsig" || *k == "gpgsig-sha256");
    Ok(CommitDetail {
        info: CommitInfo {
            id,
            short: short_hex(&id),
            summary,
            author_name: author.name.clone(),
            author_time: author.time,
        },
        body,
        parents: decoded.parents().collect(),
        author,
        committer,
        signed,
    })
}

/// Committer time and parents (what history walks need).
pub fn walk_info(repo: &gix::Repository, id: gix::ObjectId) -> Result<(i64, Vec<gix::ObjectId>)> {
    let commit = repo.find_commit(id).map_err(|_| BrowseError::NotFound)?;
    let decoded = commit.decode().map_err(BrowseError::git)?;
    let time = decoded
        .committer()
        .map_err(BrowseError::git)?
        .time()
        .map_err(BrowseError::git)?
        .seconds;
    Ok((time, decoded.parents().collect()))
}

/// Committer time only.
pub fn committer_time(repo: &gix::Repository, id: gix::ObjectId) -> Result<Timestamp> {
    Ok(ts(walk_info(repo, id)?.0))
}

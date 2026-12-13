//! Atom feeds: commits and tags (SPEC §8.13).

use askama::Template;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, Uri, header};
use axum::response::{IntoResponse, Response};
use jiff::Timestamp;

use super::repo::{Ctx, blocking, page_target};
use crate::browse::{commit, log, refs, revspec};
use crate::error::WebError;
use crate::render::url::repo_path;
use crate::web::AppState;

const FEED_LIMIT: usize = 50;

pub struct FeedEntry {
    pub title: String,
    pub id: String,
    pub url: String,
    pub updated: String,
    pub author: Option<String>,
    pub content_type: &'static str,
    pub content: String,
}

#[derive(Template)]
#[template(path = "atom.xml", escape = "html")]
pub struct Feed {
    pub title: String,
    pub id: String,
    pub alternate: String,
    pub self_url: String,
    pub updated: String,
    pub author: String,
    pub entries: Vec<FeedEntry>,
}

fn rfc3339(t: Timestamp) -> String {
    t.to_string()
}

pub(crate) fn respond(feed: &Feed) -> Result<Response, WebError> {
    let body = feed.render().map_err(WebError::internal)?;
    let mut resp = body.into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/atom+xml; charset=utf-8"),
    );
    Ok(resp)
}

fn newest(entries: &[FeedEntry]) -> String {
    entries
        .iter()
        .map(|e| e.updated.clone())
        .max()
        .unwrap_or_else(|| rfc3339(Timestamp::UNIX_EPOCH))
}

/// `/commits/{rev}.atom` (called from the commits handler).
pub fn commits_feed(ctx: &Ctx, segments: &[String]) -> Result<Response, WebError> {
    let repo = ctx.open()?;
    let resolved = revspec::resolve(&repo, segments).map_err(|e| ctx.map(e))?;
    if !resolved.path.is_empty() {
        return Err(ctx.not_found());
    }
    let v = ctx.page_validator(&repo, Some(&resolved))?;
    if let Some(r) = ctx.fresh(&v) {
        return Ok(r);
    }
    let base = &ctx.st.config.site.base_url;
    let name = &ctx.name;
    let page = log::log(&repo, resolved.commit, "", 0, FEED_LIMIT).map_err(|e| ctx.map(e))?;
    let mut entries = Vec::new();
    for c in page.commits {
        let d = commit::detail(&repo, c.id).map_err(|e| ctx.map(e))?;
        let url = format!("{base}/commit/{}", c.id);
        entries.push(FeedEntry {
            title: d.info.summary.clone(),
            id: url.clone(),
            url,
            updated: rfc3339(d.committer.time),
            author: Some(d.author.name.clone()),
            content_type: "text",
            content: d.body.clone(),
        });
    }
    respond(&Feed {
        title: format!("{name}: commits on {}", resolved.rev),
        id: format!("{base}{}.atom", repo_path("commits", &resolved.rev, "")),
        alternate: format!("{base}{}", repo_path("commits", &resolved.rev, "")),
        self_url: format!("{base}{}.atom", repo_path("commits", &resolved.rev, "")),
        updated: newest(&entries),
        author: ctx.st.config.site.name.clone(),
        entries,
    })
    .map(|r| v.apply(r))
}

/// `GET /tags.atom`
pub async fn tags(
    State(st): State<AppState>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, WebError> {
    let (ctx, _) = page_target(&st, &uri, &headers);
    blocking(move || {
        let repo = ctx.open()?;
        let v = ctx.page_validator(&repo, None)?;
        if let Some(r) = ctx.fresh(&v) {
            return Ok(r);
        }
        let base = &ctx.st.config.site.base_url;
        let name = &ctx.name;
        let entries: Vec<FeedEntry> = refs::tag_details(&repo)
            .map_err(|e| ctx.map(e))?
            .into_iter()
            .take(FEED_LIMIT)
            .map(|t| {
                let url = format!("{base}{}", repo_path("tree", &t.name, ""));
                FeedEntry {
                    title: t.name.clone(),
                    id: url.clone(),
                    url,
                    updated: rfc3339(t.time),
                    author: None,
                    content_type: "text",
                    content: refs::tag_message(&repo, &t.name).unwrap_or_default(),
                }
            })
            .collect();
        respond(&Feed {
            title: format!("{name}: tags"),
            id: format!("{base}/tags.atom"),
            alternate: format!("{base}/refs"),
            self_url: format!("{base}/tags.atom"),
            updated: newest(&entries),
            author: ctx.st.config.site.name.clone(),
            entries,
        })
        .map(|r| v.apply(r))
    })
    .await
}

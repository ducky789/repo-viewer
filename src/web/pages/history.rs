//! History pages: commit list, commit detail, `.patch` / `.diff`, refs
//! (SPEC §8.9–§8.12).

use askama::Template;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};

use super::common::{
    AuthorView, Layout, Tab, TimeView, breadcrumbs, html, rev_selector, split_rest,
};
use super::repo::{Ctx, Nav, blocking, page_target};
use crate::browse::diff::{self, Limits, LineKind};
use crate::browse::revspec;
use crate::browse::{commit, log, refs};
use crate::error::WebError;
use crate::render::highlight::{self, escape};
use crate::render::url::repo_path;
use crate::web::{AppState, gitstream};

pub struct CommitRow {
    /// Full hash (for the copy button).
    pub id: String,
    pub url: String,
    pub short: String,
    pub summary: String,
    pub author: AuthorView,
    pub time: TimeView,
    pub tree_url: String,
}

pub struct DayGroup {
    pub date: String,
    pub commits: Vec<CommitRow>,
}

#[derive(Template)]
#[template(path = "repo/commits.html")]
pub struct CommitsPage {
    pub l: Layout,
    pub nav: Nav,
    pub groups: Vec<DayGroup>,
    pub newer: Option<String>,
    pub older: Option<String>,
    pub limit_reached: bool,
}

fn page_number(uri: &Uri) -> Result<usize, WebError> {
    let Some(q) = uri.query() else {
        return Ok(1);
    };
    for kv in q.split('&') {
        if let Some(v) = kv.strip_prefix("page=") {
            return match v.parse::<usize>() {
                Ok(n) if n >= 1 => Ok(n),
                _ => Err(WebError::BadRequest),
            };
        }
    }
    Ok(1)
}

/// `GET /commits`: the default branch's history.
pub async fn commits_default(
    State(st): State<AppState>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, WebError> {
    let (ctx, _) = page_target(&st, &uri, &headers);
    blocking(move || {
        let repo = ctx.open()?;
        let branches = refs::branches(&repo).map_err(|e| ctx.map(e))?;
        let head = refs::head_branch(&repo).map_err(|e| ctx.map(e))?;
        let branch = head
            .filter(|h| branches.iter().any(|b| &b.name == h))
            .or_else(|| branches.first().map(|b| b.name.clone()))
            .ok_or_else(|| ctx.not_found())?;
        let url = repo_path("commits", &branch, "");
        Ok((StatusCode::FOUND, [(header::LOCATION, url)]).into_response())
    })
    .await
}

/// `GET /commits/{rev}[/{path}]`
pub async fn commits(
    State(st): State<AppState>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, WebError> {
    let (ctx, rest) = page_target(&st, &uri, &headers);
    let rest = rest.unwrap_or_default();
    if let Some(rev) = rest.strip_suffix(".atom") {
        let segments = split_rest(rev)?;
        return blocking(move || super::feed::commits_feed(&ctx, &segments)).await;
    }
    let segments = split_rest(&rest)?;
    let page = page_number(&uri)?;
    blocking(move || {
        let repo = ctx.open()?;
        let resolved = revspec::resolve(&repo, &segments).map_err(|e| ctx.map(e))?;
        let v = ctx.page_validator(&repo, Some(&resolved))?;
        if let Some(r) = ctx.fresh(&v) {
            return Ok(r);
        }
        let path = resolved.path_str();
        if !path.is_empty() && log::entry_at(&repo, resolved.commit, &path).is_none() {
            return Err(ctx.not_found());
        }
        let size = ctx.st.config.web.log_page_size as usize;
        let result = log::log(&repo, resolved.commit, &path, (page - 1) * size, size)
            .map_err(|e| ctx.map(e))?;
        let tz = &ctx.st.config.tz;
        let name = &ctx.name;
        let mut groups: Vec<DayGroup> = Vec::new();
        for c in result.commits {
            let date = c
                .author_time
                .to_zoned_datetime(tz.clone())
                .strftime("%b %-d, %Y")
                .to_string();
            let row = CommitRow {
                id: c.id.to_string(),
                url: format!("/commit/{}", c.id),
                tree_url: repo_path("tree", &c.id.to_string(), ""),
                short: c.short,
                summary: c.summary,
                author: AuthorView::new(&c.author_name),
                time: TimeView::new(c.author_time, tz),
            };
            match groups.last_mut() {
                Some(g) if g.date == date => g.commits.push(row),
                _ => groups.push(DayGroup {
                    date,
                    commits: vec![row],
                }),
            }
        }
        let base = repo_path("commits", &resolved.rev, &path);
        let link = |p: usize| {
            if p == 1 {
                base.clone()
            } else {
                format!("{base}?page={p}")
            }
        };
        let branches = refs::branches(&repo).map_err(|e| ctx.map(e))?;
        let tags = refs::tags(&repo).map_err(|e| ctx.map(e))?;
        let head = refs::head_branch(&repo).map_err(|e| ctx.map(e))?;
        let (crumbs, last) = breadcrumbs(name, &resolved.rev, &path);
        let title = if path.is_empty() {
            format!("Commits · {name}")
        } else {
            format!("History of {path} · {name}")
        };
        html(&CommitsPage {
            l: ctx.layout_tab(title, Tab::Commits),
            nav: Nav {
                selector: rev_selector(
                    "commits",
                    &path,
                    &resolved,
                    &branches,
                    &tags,
                    head.as_deref(),
                ),
                crumbs,
                last,
            },
            groups,
            newer: (page > 1).then(|| link(page - 1)),
            older: result.has_more.then(|| link(page + 1)),
            limit_reached: result.limit_reached,
        })
        .map(|r| v.apply(r))
    })
    .await
}

pub struct PersonView {
    pub who: AuthorView,
    pub time: TimeView,
}

pub struct LineView {
    pub class: &'static str,
    pub old: String,
    pub new: String,
    pub sign: &'static str,
    /// HTML: escaped text, with syntax highlighting when available.
    pub html: String,
}

pub struct HunkView {
    pub header: String,
    pub lines: Vec<LineView>,
}

pub struct FileView {
    pub status: char,
    /// Lucide icon for the change type, and its description.
    pub icon: &'static str,
    pub status_title: &'static str,
    pub path: String,
    pub additions: usize,
    pub deletions: usize,
    pub binary: bool,
    pub mode_change: Option<String>,
    pub view_url: Option<String>,
    pub hunks: Vec<HunkView>,
    pub truncated: bool,
}

#[derive(Template)]
#[template(path = "repo/commit.html")]
pub struct CommitPage {
    pub l: Layout,
    pub summary: String,
    pub body_html: String,
    pub author: PersonView,
    pub committer: Option<PersonView>,
    pub signed: bool,
    pub id: String,
    pub parents: Vec<(String, String)>,
    pub browse_url: String,
    pub patch_url: String,
    pub diff_url: String,
    pub files: Vec<FileView>,
    pub additions: usize,
    pub deletions: usize,
    pub truncated: bool,
}

fn status_icon(status: char) -> (&'static str, &'static str) {
    use crate::render::icons;
    match status {
        'A' => (icons::FILE_PLUS, "Added"),
        'D' => (icons::FILE_MINUS, "Deleted"),
        'R' => (icons::FILE_INPUT, "Renamed"),
        'C' => (icons::FILE_INPUT, "Copied"),
        'T' => (icons::FILE_COG, "Type changed"),
        _ => (icons::FILE_DIFF, "Modified"),
    }
}

/// Escape text and turn `http(s)://` URLs into links (commit messages).
pub fn linkify_text(text: &str) -> String {
    let mut finder = linkify::LinkFinder::new();
    finder.kinds(&[linkify::LinkKind::Url]);
    let mut out = String::new();
    for span in finder.spans(text) {
        let s = span.as_str();
        if span.kind().is_some() && (s.starts_with("http://") || s.starts_with("https://")) {
            let e = escape(s);
            out.push_str(&format!(
                "<a href=\"{e}\" rel=\"nofollow noopener noreferrer\">{e}</a>"
            ));
        } else {
            out.push_str(&escape(s));
        }
    }
    out
}

enum CommitFormat {
    Html,
    Patch,
    Diff,
}

/// `GET /commit/{sha}[.patch|.diff]`
pub async fn commit_page(
    State(st): State<AppState>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, WebError> {
    let (ctx, rest) = page_target(&st, &uri, &headers);
    let rest = rest.unwrap_or_default();
    let (sha, format, suffix) = if let Some(s) = rest.strip_suffix(".patch") {
        (s.to_string(), CommitFormat::Patch, ".patch")
    } else if let Some(s) = rest.strip_suffix(".diff") {
        (s.to_string(), CommitFormat::Diff, ".diff")
    } else {
        (rest.clone(), CommitFormat::Html, "")
    };
    if !revspec::is_hex_id(&sha) {
        return Err(ctx.not_found());
    }
    let resolve_ctx = ctx.clone();
    let sha_for_lookup = sha.clone();
    let resolved = tokio::task::spawn_blocking(move || -> Result<_, WebError> {
        let repo = resolve_ctx.open()?;
        let id = revspec::resolve_commit_hex(&repo, &sha_for_lookup)
            .map_err(|e| resolve_ctx.map(e))?
            .ok_or_else(|| resolve_ctx.not_found())?;
        let parent = commit::walk_info(&repo, id)
            .map_err(|e| resolve_ctx.map(e))?
            .1
            .first()
            .copied();
        Ok((id, parent))
    })
    .await
    .map_err(WebError::internal)??;
    let (id, first_parent) = resolved;
    let full = id.to_string();
    if full != sha {
        let url = format!("/commit/{full}{suffix}");
        return Ok(crate::web::moved_permanently(&url));
    }
    let v = ctx.commit_validator(&id, true);
    if let Some(r) = ctx.fresh(&v) {
        return Ok(r);
    }

    let resp = match format {
        CommitFormat::Patch | CommitFormat::Diff => {
            let mut cmd = ctx.st.git.tokio_command();
            cmd.arg(crate::gitproc::git_dir_arg(&ctx.st.repo.git_dir));
            if matches!(format, CommitFormat::Patch) {
                cmd.args([
                    "format-patch",
                    "-1",
                    "--stdout",
                    "--no-color",
                    "--root",
                    &full,
                ]);
            } else {
                cmd.args(["diff-tree", "-p", "--no-color", "-M"]);
                match first_parent {
                    Some(p) => {
                        cmd.arg(p.to_string()).arg(&full);
                    }
                    None => {
                        cmd.arg("--root").arg(&full);
                    }
                }
            }
            gitstream::stream(
                &ctx.st,
                cmd,
                vec![(header::CONTENT_TYPE, "text/plain; charset=utf-8".into())],
            )
            .await
        }
        CommitFormat::Html => blocking(move || commit_html(&ctx, id)).await,
    };
    resp.map(|r| v.apply(r))
}

fn commit_html(ctx: &Ctx, id: gix::ObjectId) -> Result<Response, WebError> {
    let repo = ctx.open()?;
    let d = commit::detail(&repo, id).map_err(|e| ctx.map(e))?;
    let web = &ctx.st.config.web;
    let limits = Limits {
        max_files: web.max_diff_files as usize,
        max_lines: web.max_diff_lines as usize,
        max_lines_per_file: web.max_diff_lines_per_file as usize,
    };
    let cd = diff::commit_diff(&repo, id, limits).map_err(|e| ctx.map(e))?;
    let tz = &ctx.st.config.tz;
    let name = &ctx.name;
    let full = id.to_string();
    let committer = (d.committer.name != d.author.name
        || d.committer.email != d.author.email
        || d.committer.time != d.author.time)
        .then(|| PersonView {
            who: AuthorView::new(&d.committer.name),
            time: TimeView::new(d.committer.time, tz),
        });
    let parent = d.parents.first().copied();
    let files = cd
        .files
        .iter()
        .map(|f| (f, highlight_sides(ctx, &repo, id, parent, f)))
        .map(|(f, (old_hl, new_hl))| FileView {
            status: f.status,
            icon: status_icon(f.status).0,
            status_title: status_icon(f.status).1,
            path: match (&f.old_path, &f.new_path) {
                (Some(o), Some(n)) if o != n => format!("{o} → {n}"),
                _ => f.path().to_string(),
            },
            additions: f.additions,
            deletions: f.deletions,
            binary: f.binary,
            mode_change: if f.mode_changed() {
                Some(format!(
                    "{} → {}",
                    f.old_mode.clone().unwrap_or_default(),
                    f.new_mode.clone().unwrap_or_default()
                ))
            } else {
                None
            },
            view_url: f.new_path.as_ref().map(|p| repo_path("blob", &full, p)),
            truncated: f.truncated,
            hunks: f
                .hunks
                .iter()
                .map(|h| HunkView {
                    header: h.header.clone(),
                    lines: h
                        .lines
                        .iter()
                        .map(|l| LineView {
                            class: match l.kind {
                                LineKind::Add => "add",
                                LineKind::Del => "del",
                                LineKind::Context => "ctx",
                            },
                            old: l.old_no.map(|n| n.to_string()).unwrap_or_default(),
                            new: l.new_no.map(|n| n.to_string()).unwrap_or_default(),
                            sign: match l.kind {
                                LineKind::Add => "+",
                                LineKind::Del => "-",
                                LineKind::Context => " ",
                            },
                            html: {
                                let (side, no) = match l.kind {
                                    LineKind::Add => (&new_hl, l.new_no),
                                    _ => (&old_hl, l.old_no),
                                };
                                side.as_ref()
                                    .zip(no)
                                    .and_then(|(lines, n)| lines.get(n as usize - 1))
                                    .cloned()
                                    .unwrap_or_else(|| escape(&l.text))
                            },
                        })
                        .collect(),
                })
                .collect(),
        })
        .collect();
    html(&CommitPage {
        l: ctx.layout_tab(
            format!("{} · {name}@{}", d.info.summary, d.info.short),
            Tab::Commits,
        ),
        body_html: linkify_text(&d.body),
        summary: d.info.summary.clone(),
        author: PersonView {
            who: AuthorView::new(&d.author.name),
            time: TimeView::new(d.author.time, tz),
        },
        committer,
        signed: d.signed,
        parents: d
            .parents
            .iter()
            .map(|p| (p.to_string(), format!("/commit/{p}")))
            .collect(),
        browse_url: repo_path("tree", &full, ""),
        patch_url: format!("/commit/{full}.patch"),
        diff_url: format!("/commit/{full}.diff"),
        id: full,
        files,
        additions: cd.additions,
        deletions: cd.deletions,
        truncated: cd.truncated,
    })
}

/// Syntax-highlighted lines of the old and new side of a file diff (SPEC §8.10),
/// indexed by line number - 1. A side is `None` when it is absent, too large,
/// in an unknown language, or highlighting fails.
fn highlight_sides(
    ctx: &Ctx,
    repo: &gix::Repository,
    commit: gix::ObjectId,
    parent: Option<gix::ObjectId>,
    f: &diff::FileDiff,
) -> (Option<Vec<String>>, Option<Vec<String>>) {
    if f.binary || f.hunks.is_empty() {
        return (None, None);
    }
    let max = ctx.st.config.web.max_highlight_bytes;
    let text = |id: Option<gix::ObjectId>| -> Option<String> {
        let id = id?;
        if crate::browse::blob::size(repo, id).ok()? > max {
            return None;
        }
        let data = crate::browse::blob::read(repo, id).ok()?;
        Some(String::from_utf8_lossy(&data).replace("\r\n", "\n"))
    };
    let (old_text, new_text) = (text(f.old_id), text(f.new_id));
    // The language is decided by the new side, or the old side for deletions.
    let lang = match (f.new_id, &new_text, f.old_id, &old_text, parent) {
        (Some(id), Some(t), ..) => {
            let path = f.new_path.as_deref().unwrap_or("");
            match ctx.st.linguist.detect(commit, path, id, f.new_exec) {
                Ok(lang) => lang.and_then(highlight::language_for_linguist),
                Err(()) => highlight::language_for_path(path, t),
            }
        }
        (None, _, Some(id), Some(t), Some(parent)) => {
            let path = f.old_path.as_deref().unwrap_or("");
            match ctx.st.linguist.detect(parent, path, id, false) {
                Ok(lang) => lang.and_then(highlight::language_for_linguist),
                Err(()) => highlight::language_for_path(path, t),
            }
        }
        _ => None,
    };
    let Some(lang) = lang else {
        return (None, None);
    };
    let hl = |t: Option<String>| {
        let t = t?;
        let lines = highlight::highlight_lines(lang, &t)?;
        // Only use the result if it lines up with the diff's line numbers.
        (lines.len() == t.lines().count()).then_some(lines)
    };
    (hl(old_text), hl(new_text))
}

pub struct BranchRow {
    pub name: String,
    pub url: String,
    pub default: bool,
    pub summary: String,
    pub commit_url: String,
    pub time: TimeView,
}

pub struct TagRow {
    pub name: String,
    pub url: String,
    pub time: TimeView,
    pub subject: Option<String>,
}

#[derive(Template)]
#[template(path = "repo/refs.html")]
pub struct RefsPage {
    pub l: Layout,
    pub branches: Vec<BranchRow>,
    pub tags: Vec<TagRow>,
}

/// `GET /refs`
pub async fn refs_page(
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
        let tz = &ctx.st.config.tz;
        let name = &ctx.name;
        let head = refs::head_branch(&repo).map_err(|e| ctx.map(e))?;
        let mut branches = Vec::new();
        for b in refs::branches(&repo).map_err(|e| ctx.map(e))? {
            let info = commit::detail(&repo, b.commit).map_err(|e| ctx.map(e))?;
            branches.push((
                info.committer.time,
                BranchRow {
                    url: repo_path("tree", &b.name, ""),
                    default: head.as_deref() == Some(b.name.as_str()),
                    summary: info.info.summary,
                    commit_url: format!("/commit/{}", b.commit),
                    time: TimeView::new(info.committer.time, tz),
                    name: b.name,
                },
            ));
        }
        // Default branch first, then newest tip first.
        branches.sort_by(|a, b| {
            b.1.default
                .cmp(&a.1.default)
                .then_with(|| b.0.cmp(&a.0))
                .then_with(|| a.1.name.cmp(&b.1.name))
        });
        let tags = refs::tag_details(&repo)
            .map_err(|e| ctx.map(e))?
            .into_iter()
            .map(|t| TagRow {
                url: repo_path("tree", &t.name, ""),
                time: TimeView::new(t.time, tz),
                subject: t.subject,
                name: t.name,
            })
            .collect();
        html(&RefsPage {
            l: ctx.layout_tab(format!("Refs · {name}"), Tab::Refs),
            branches: branches.into_iter().map(|(_, b)| b).collect(),
            tags,
        })
        .map(|r| v.apply(r))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        assert_eq!(
            linkify_text("See https://example.com/a?b=1&c <x>"),
            "See <a href=\"https://example.com/a?b=1&amp;c\" rel=\"nofollow noopener noreferrer\">https://example.com/a?b=1&amp;c</a> &lt;x&gt;"
        );
    }
}

//! Repository pages: summary, tree, blob, raw (SPEC §8.6–§8.8).

use askama::Template;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};

use super::common::{
    AuthorView, Crumb, Layout, RevSelector, Tab, TimeView, breadcrumbs, html, human_size,
    lines_label, rev_selector, split_rest,
};
use crate::browse::languages::LanguageBytes;
use crate::browse::refs::{self, RefInfo};
use crate::browse::revspec::{self, Resolved, RevKind};
use crate::browse::tree::{self, EntryKind, Lookup};
use crate::browse::{BrowseError, blob};
use crate::browse::{commit, log};
use crate::error::WebError;
use crate::render::markdown::{self, LinkContext};
use crate::render::url::repo_path;
use crate::render::{highlight, icons};
use crate::web::AppState;
use crate::web::cache::{self, KeyBuilder, Policy, Validator};

/// README candidates in priority order (SPEC §11.3). `true` = Markdown.
const README_NAMES: &[(&str, bool)] = &[
    ("readme.md", true),
    ("readme.markdown", true),
    ("readme.mkd", true),
    ("readme.txt", false),
    ("readme", false),
    ("readme.rst", false),
    ("readme.adoc", false),
    ("readme.org", false),
];

pub struct Nav {
    pub selector: RevSelector,
    pub crumbs: Vec<Crumb>,
    pub last: Option<String>,
}

pub struct CommitView {
    pub short: String,
    pub url: String,
    pub summary: String,
    pub author: AuthorView,
    pub time: TimeView,
}

pub struct EntryView {
    /// Inline SVG (Lucide).
    pub icon: &'static str,
    pub name: String,
    pub url: Option<String>,
    pub class: &'static str,
    pub exec: bool,
    pub suffix: String,
    /// Lines of code of a file (SPEC §8.6.3).
    pub lines: Option<String>,
    pub commit_summary: String,
    pub commit_url: Option<String>,
    pub commit_time: Option<TimeView>,
}

pub struct ReadmeView {
    pub name: String,
    pub url: String,
    pub html: Option<String>,
    pub markdown: bool,
}

pub struct SummaryView {
    pub branches: usize,
    pub tags: usize,
    pub refs_url: String,
    pub languages: Vec<LanguageView>,
    /// Sidebar: latest commits, branches and tags (SPEC §8.6).
    pub recent: Vec<RecentCommit>,
    pub branch_list: Vec<SideRef>,
    pub tag_list: Vec<SideRef>,
}

pub struct RecentCommit {
    pub summary: String,
    pub url: String,
    pub author: AuthorView,
    pub short: String,
    pub time: TimeView,
}

pub struct SideRef {
    pub name: String,
    pub url: String,
    pub time: TimeView,
    /// "Default" for the default branch, "Latest" for the newest tag.
    pub badge: Option<&'static str>,
}

const SIDEBAR_COMMITS: usize = 3;
const SIDEBAR_BRANCHES: usize = 3;
const SIDEBAR_TAGS: usize = 5;

/// Sidebar lists of the summary page. Errors leave a list empty.
fn sidebar(
    ctx: &Ctx,
    repo: &gix::Repository,
    branches: &[RefInfo],
    head: Option<&str>,
    tip: gix::ObjectId,
) -> (Vec<RecentCommit>, Vec<SideRef>, Vec<SideRef>) {
    let tz = &ctx.st.config.tz;
    let recent = log::log(repo, tip, "", 0, SIDEBAR_COMMITS)
        .map(|p| p.commits)
        .unwrap_or_default()
        .into_iter()
        .map(|c| RecentCommit {
            url: format!("/commit/{}", c.id),
            summary: c.summary,
            author: AuthorView::new(&c.author_name),
            short: c.short,
            time: TimeView::new(c.author_time, tz),
        })
        .collect();
    // Default branch first, then the most recently updated.
    let mut with_time: Vec<(&RefInfo, jiff::Timestamp)> = branches
        .iter()
        .filter_map(|b| Some((b, commit::committer_time(repo, b.commit).ok()?)))
        .collect();
    with_time.sort_by(|a, b| {
        (Some(b.0.name.as_str()) == head)
            .cmp(&(Some(a.0.name.as_str()) == head))
            .then_with(|| b.1.cmp(&a.1))
    });
    let branch_list = with_time
        .into_iter()
        .take(SIDEBAR_BRANCHES)
        .map(|(b, t)| SideRef {
            url: repo_path("tree", &b.name, ""),
            time: TimeView::new(t, tz),
            badge: (Some(b.name.as_str()) == head).then_some("Default"),
            name: b.name.clone(),
        })
        .collect();
    let tag_list = refs::tag_details(repo)
        .unwrap_or_default()
        .into_iter()
        .take(SIDEBAR_TAGS)
        .enumerate()
        .map(|(i, t)| SideRef {
            url: repo_path("tree", &t.name, ""),
            time: TimeView::new(t.time, tz),
            badge: (i == 0).then_some("Latest"),
            name: t.name,
        })
        .collect();
    (recent, branch_list, tag_list)
}

/// One entry of the language bar (SPEC §8.6.2). `x` / `width` are in 1/1000 of
/// the bar, drawn with SVG attributes (inline styles are blocked by the CSP).
pub struct LanguageView {
    pub name: String,
    pub color: &'static str,
    pub percent: String,
    /// Lines of code (SPEC §8.6.3).
    pub lines: String,
    pub x: u32,
    pub width: u32,
}

/// Languages listed individually; the rest are shown as "Other".
const MAX_LANGUAGES: usize = 6;
/// Languages below 0.1 % go to "Other".
const MIN_PER_MILLE: u64 = 1;
/// Minimum segment width in the bar (1/1000), so that tiny languages stay visible
/// next to the 2px separators. Taken from the larger segments in proportion.
const MIN_SEGMENT: f64 = 20.0;
const OTHER_COLOR: &str = "#ededed";
pub const NO_COLOR: &str = "#cccccc";

pub fn language_views(langs: &[LanguageBytes]) -> Vec<LanguageView> {
    let total: u64 = langs.iter().map(|l| l.bytes).sum();
    if total == 0 {
        return Vec::new();
    }
    let mut shown: Vec<(String, &'static str, u64, u64)> = Vec::new();
    let (mut other, mut other_lines) = (0, 0);
    for (i, l) in langs.iter().enumerate() {
        if i < MAX_LANGUAGES && l.bytes * 1000 / total >= MIN_PER_MILLE {
            let color = l.color.unwrap_or(NO_COLOR);
            shown.push((l.name.to_string(), color, l.bytes, l.lines));
        } else {
            other += l.bytes;
            other_lines += l.lines;
        }
    }
    if other > 0 {
        shown.push(("Other".to_string(), OTHER_COLOR, other, other_lines));
    }
    let widths = segment_widths(
        &shown
            .iter()
            .map(|(_, _, b, _)| *b as f64 * 1000.0 / total as f64)
            .collect::<Vec<_>>(),
    );
    let mut cum: f64 = 0.0;
    shown
        .into_iter()
        .zip(widths)
        .map(|((name, color, bytes, lines), w)| {
            let x = cum.round() as u32;
            cum += w;
            let end = cum.round() as u32;
            LanguageView {
                name,
                color,
                percent: format!("{:.1}%", bytes as f64 * 100.0 / total as f64),
                lines: lines_label(lines),
                x,
                width: end - x,
            }
        })
        .collect()
}

/// Widths (summing to 1000) with every segment at least [`MIN_SEGMENT`]: the
/// shortfall of small segments is taken from the others in proportion to how much
/// they exceed the minimum.
fn segment_widths(raw: &[f64]) -> Vec<f64> {
    let deficit: f64 = raw.iter().map(|w| (MIN_SEGMENT - w).max(0.0)).sum();
    let surplus: f64 = raw.iter().map(|w| (w - MIN_SEGMENT).max(0.0)).sum();
    if deficit == 0.0 || surplus <= deficit {
        return raw.to_vec();
    }
    raw.iter()
        .map(|&w| {
            if w < MIN_SEGMENT {
                MIN_SEGMENT
            } else {
                w - deficit * (w - MIN_SEGMENT) / surplus
            }
        })
        .collect()
}

/// Language breakdown of `commit`, cached per commit. A failure (Linguist
/// missing, or too slow for this commit) is cached as no languages, so the page
/// does not wait for Linguist again.
fn languages(ctx: &Ctx, repo: &gix::Repository, commit: gix::ObjectId) -> Vec<LanguageView> {
    let st = &ctx.st;
    let code_lines = |path: &str, lang: &str| match tree::lookup(repo, commit, path) {
        Ok(Lookup::Blob { id, .. }) => cached_code_lines(st, repo, id, path, Some(lang)),
        _ => None,
    };
    let langs = st.languages.get_with(commit, || {
        std::sync::Arc::new(
            crate::browse::languages::breakdown(&st.linguist, commit, code_lines)
                .unwrap_or_default(),
        )
    });
    language_views(&langs)
}

/// Lines of code of the blob `id` at `path` (SPEC §8.6.3), cached by content,
/// file name and language. `None` for binary or unreadable blobs.
fn cached_code_lines(
    st: &AppState,
    repo: &gix::Repository,
    id: gix::ObjectId,
    path: &str,
    linguist: Option<&str>,
) -> Option<u64> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let key = (id, format!("{name}\0{}", linguist.unwrap_or("")));
    st.code_lines.get_with(key, || {
        let data = blob::read(repo, id).ok()?;
        crate::render::loc::code_lines(name, &data, linguist)
    })
}

/// Feeds linked from the summary page (SPEC §8.13).
fn summary_feeds(name: &str, branch: Option<&str>) -> Vec<(String, String)> {
    let mut v = Vec::new();
    if let Some(b) = branch {
        v.push((
            format!("{name} commits"),
            format!("{}.atom", repo_path("commits", b, "")),
        ));
    }
    v.push((format!("{name} tags"), "/tags.atom".to_string()));
    v
}

#[derive(Template)]
#[template(path = "repo/tree.html")]
pub struct TreePage {
    pub l: Layout,
    pub nav: Option<Nav>,
    pub summary: Option<SummaryView>,
    /// The repository has no branches yet.
    pub empty: bool,
    pub latest: Option<CommitView>,
    pub entries: Vec<EntryView>,
    pub parent_url: Option<String>,
    pub readme: Option<ReadmeView>,
    pub permalink: String,
    /// Some last-commit information is still being computed.
    pub computing: bool,
}

pub enum BlobBody {
    Symlink(String),
    Lfs(String),
    Image(String),
    Binary,
    TooLarge,
    Markdown(String),
    Code {
        lines: Vec<String>,
        highlighted: bool,
        invalid_utf8: bool,
    },
}

#[derive(Template)]
#[template(path = "repo/blob.html")]
pub struct BlobPage {
    pub l: Layout,
    pub nav: Nav,
    pub name: String,
    pub size: String,
    pub lines: Option<usize>,
    pub toggle: Option<(String, String)>,
    pub raw_url: String,
    /// Text content that the copy button can fetch from `raw_url`.
    pub copyable: bool,
    pub history_url: String,
    pub permalink: String,
    pub body: BlobBody,
}

/// A request for a page of an existing repository.
#[derive(Clone)]
pub(crate) struct Ctx {
    pub st: AppState,
    pub name: String,
    /// Request path and query: part of every ETag key.
    pub target: String,
    pub if_none_match: Option<HeaderValue>,
}

impl Ctx {
    fn new(st: AppState, uri: &Uri, headers: &HeaderMap) -> Ctx {
        Ctx {
            name: st.repo.name.clone(),
            st,
            target: uri
                .path_and_query()
                .map(|p| p.as_str().to_string())
                .unwrap_or_default(),
            if_none_match: headers.get(header::IF_NONE_MATCH).cloned(),
        }
    }

    pub(crate) fn key(&self, policy: Policy) -> KeyBuilder {
        KeyBuilder::new(&self.st.etag_seed, policy)
            .part(&self.name)
            .part(&self.target)
    }

    /// Validator for a response fixed by `commit` and the URL (raw,
    /// `.patch`). `immutable` when the URL names the commit by its full hash.
    pub fn commit_validator(&self, commit: &gix::oid, immutable: bool) -> Validator {
        let policy = if immutable {
            Policy::Immutable
        } else {
            Policy::Revalidate
        };
        self.key(policy).part(commit.as_bytes()).finish()
    }

    /// Validator for an HTML page. Pages at a full commit hash are cached for a day;
    /// others depend on the refs and metadata of the repository (SPEC §15.3).
    pub fn page_validator(
        &self,
        repo: &gix::Repository,
        resolved: Option<&Resolved>,
    ) -> Result<Validator, WebError> {
        if let Some(r) = resolved
            && r.is_full_hash()
        {
            return Ok(self.commit_validator(&r.commit, true));
        }
        let mut key = self.key(Policy::Revalidate);
        cache::add_repo_state(&mut key, repo, &self.st.repo.git_dir).map_err(WebError::Internal)?;
        Ok(key.finish())
    }

    /// `304 Not Modified` if the client already has this version.
    pub fn fresh(&self, v: &Validator) -> Option<Response> {
        v.not_modified(self.if_none_match.as_ref())
    }

    pub fn not_found(&self) -> WebError {
        WebError::NotFound
    }

    pub fn map(&self, e: BrowseError) -> WebError {
        match e {
            BrowseError::NotFound => self.not_found(),
            BrowseError::Git(e) => WebError::Internal(e),
        }
    }

    pub fn open(&self) -> Result<gix::Repository, WebError> {
        self.st
            .repos
            .open(&self.st.repo.git_dir)
            .map_err(|e| self.map(e))
    }

    pub fn description(&self) -> Option<String> {
        read_description(&self.st.repo.git_dir)
    }

    pub fn layout(&self, title: impl Into<String>) -> Layout {
        self.layout_tab(title, Tab::Code)
    }

    pub fn layout_tab(&self, title: impl Into<String>, tab: Tab) -> Layout {
        Layout::for_repo(&self.st.config, title, &self.name, self.description(), tab)
    }
}

/// Default text written by `git init`; treated as "no description".
const GIT_DEFAULT_DESCRIPTION: &str =
    "Unnamed repository; edit this file 'description' to name the repository.";

/// The repository's `description` file (as used by gitweb), or `None` if it is
/// missing, empty or git's default text.
pub fn read_description(git_dir: &std::path::Path) -> Option<String> {
    let text = std::fs::read_to_string(git_dir.join("description")).ok()?;
    let text = text.trim();
    if text.is_empty() || text == GIT_DEFAULT_DESCRIPTION {
        None
    } else {
        Some(text.to_string())
    }
}

/// The page context and the part of `/{view}/{rest}` after the view.
pub(crate) fn page_target(st: &AppState, uri: &Uri, headers: &HeaderMap) -> (Ctx, Option<String>) {
    let rest = uri.path().splitn(3, '/').nth(2).map(str::to_string);
    (Ctx::new(st.clone(), uri, headers), rest)
}

pub(crate) async fn blocking<F>(f: F) -> Result<Response, WebError>
where
    F: FnOnce() -> Result<Response, WebError> + Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(WebError::internal)?
}

pub(crate) fn query_flag(uri: &Uri, key: &str) -> bool {
    uri.query()
        .is_some_and(|q| q.split('&').any(|kv| kv == format!("{key}=1") || kv == key))
}

/// `GET /`
pub async fn summary(
    State(st): State<AppState>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, WebError> {
    let ctx = Ctx::new(st, &uri, &headers);
    blocking(move || summary_page(&ctx)).await
}

fn summary_page(ctx: &Ctx) -> Result<Response, WebError> {
    let repo = ctx.open()?;
    let v = ctx.page_validator(&repo, None)?;
    if let Some(r) = ctx.fresh(&v) {
        return Ok(r);
    }
    let branches = refs::branches(&repo).map_err(|e| ctx.map(e))?;
    let tags = refs::tags(&repo).map_err(|e| ctx.map(e))?;
    let head = refs::head_branch(&repo).map_err(|e| ctx.map(e))?;
    let description = ctx.description();

    let Some(branch) = head
        .as_ref()
        .and_then(|h| branches.iter().find(|b| &b.name == h))
        .or_else(|| branches.first())
    else {
        let mut l = ctx.layout(ctx.name.clone());
        l.feeds = summary_feeds(&ctx.name, None);
        let page = TreePage {
            l,
            nav: None,
            summary: Some(SummaryView {
                branches: 0,
                tags: tags.len(),
                refs_url: "/refs".to_string(),
                languages: Vec::new(),
                recent: Vec::new(),
                branch_list: Vec::new(),
                tag_list: Vec::new(),
            }),
            empty: true,
            latest: None,
            entries: Vec::new(),
            parent_url: None,
            readme: None,
            permalink: String::new(),
            computing: false,
        };
        return html(&page).map(|r| v.apply(r));
    };

    let resolved = Resolved {
        rev: branch.name.clone(),
        kind: RevKind::Branch,
        commit: branch.commit,
        path: Vec::new(),
    };
    let (recent, branch_list, tag_list) =
        sidebar(ctx, &repo, &branches, head.as_deref(), branch.commit);
    let summary = SummaryView {
        branches: branches.len(),
        tags: tags.len(),
        refs_url: "/refs".to_string(),
        languages: languages(ctx, &repo, branch.commit),
        recent,
        branch_list,
        tag_list,
    };
    let title = match &description {
        Some(d) => format!("{}: {d}", ctx.name),
        None => ctx.name.clone(),
    };
    tree_page(
        ctx,
        &repo,
        resolved,
        &branches,
        &tags,
        head.as_deref(),
        Some(summary),
        title,
    )
    .map(|r| v.apply(r))
}

/// `GET /tree/{rev}[/{path}]`
pub async fn tree(
    State(st): State<AppState>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, WebError> {
    let (ctx, rest) = page_target(&st, &uri, &headers);
    let segments = split_rest(rest.as_deref().unwrap_or(""))?;
    let fragment = query_flag(&uri, "entries");
    blocking(move || {
        let repo = ctx.open()?;
        let resolved = revspec::resolve(&repo, &segments).map_err(|e| ctx.map(e))?;
        let v = ctx.page_validator(&repo, Some(&resolved))?;
        if let Some(r) = ctx.fresh(&v) {
            return Ok(r);
        }
        if fragment {
            return entries_fragment(&ctx, &repo, &resolved).map(|r| v.apply(r));
        }
        let branches = refs::branches(&repo).map_err(|e| ctx.map(e))?;
        let tags = refs::tags(&repo).map_err(|e| ctx.map(e))?;
        let head = refs::head_branch(&repo).map_err(|e| ctx.map(e))?;
        let path = resolved.path_str();
        let title = if path.is_empty() {
            format!("{} at {}", ctx.name, resolved.rev)
        } else {
            format!("{path} at {} · {}", resolved.rev, ctx.name)
        };
        tree_page(
            &ctx,
            &repo,
            resolved,
            &branches,
            &tags,
            head.as_deref(),
            None,
            title,
        )
        .map(|r| v.apply(r))
    })
    .await
}

/// The entry list of a directory alone (`/tree/…?entries=1`), which `app.js`
/// inserts when a directory is expanded in place (SPEC §8.6).
#[derive(Template)]
#[template(path = "partials/entries.html")]
pub struct EntriesFragment {
    pub entries: Vec<EntryView>,
    pub parent_url: Option<String>,
}

fn entries_fragment(
    ctx: &Ctx,
    repo: &gix::Repository,
    resolved: &Resolved,
) -> Result<Response, WebError> {
    let path = resolved.path_str();
    let tree_id = match tree::lookup(repo, resolved.commit, &path).map_err(|e| ctx.map(e))? {
        Lookup::Tree(id) => id,
        _ => return Err(ctx.not_found()),
    };
    let entries = tree::list(repo, resolved.commit, tree_id, &path).map_err(|e| ctx.map(e))?;
    let (entries, complete) = entry_views(ctx, repo, resolved, &entries);
    let mut resp = html(&EntriesFragment {
        entries,
        parent_url: None,
    })?;
    if !complete {
        resp.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    Ok(resp)
}

#[allow(clippy::too_many_arguments)]
fn tree_page(
    ctx: &Ctx,
    repo: &gix::Repository,
    resolved: Resolved,
    branches: &[RefInfo],
    tags: &[RefInfo],
    head: Option<&str>,
    summary: Option<SummaryView>,
    title: String,
) -> Result<Response, WebError> {
    let name = &ctx.name;
    let path = resolved.path_str();
    let tree_id = match tree::lookup(repo, resolved.commit, &path).map_err(|e| ctx.map(e))? {
        Lookup::Tree(id) => id,
        Lookup::Blob { .. } => {
            let url = repo_path("blob", &resolved.rev, &path);
            return Ok((StatusCode::FOUND, [(header::LOCATION, url)]).into_response());
        }
        Lookup::Submodule => return Err(ctx.not_found()),
    };
    let entries = tree::list(repo, resolved.commit, tree_id, &path).map_err(|e| ctx.map(e))?;
    let info = commit::info(repo, resolved.commit).map_err(|e| ctx.map(e))?;
    let tz = &ctx.st.config.tz;
    let rev = &resolved.rev;

    let readme = find_readme(ctx, repo, &resolved, &entries);

    let (entry_views, complete) = entry_views(ctx, repo, &resolved, &entries);
    let parent_url = (!path.is_empty()).then(|| {
        let parent = path.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
        repo_path("tree", rev, parent)
    });
    let (crumbs, last) = breadcrumbs(name, rev, &path);
    let mut l = ctx.layout(title);
    if summary.is_some() {
        l.feeds = summary_feeds(name, Some(rev));
    }
    let page = TreePage {
        l,
        nav: Some(Nav {
            selector: rev_selector("tree", &path, &resolved, branches, tags, head),
            crumbs,
            last,
        }),
        summary,
        empty: false,
        latest: Some(CommitView {
            url: format!("/commit/{}", info.id),
            short: info.short,
            summary: info.summary,
            author: AuthorView::new(&info.author_name),
            time: TimeView::new(info.author_time, tz),
        }),
        entries: entry_views,
        parent_url,
        readme,
        permalink: repo_path("tree", &resolved.commit.to_string(), &path),
        computing: !complete,
    };
    let mut resp = html(&page)?;
    if page.computing {
        resp.headers_mut().insert(
            header::CACHE_CONTROL,
            axum::http::HeaderValue::from_static("no-store"),
        );
    }
    Ok(resp)
}

/// Entry rows of a directory and whether their last commits are all known.
fn entry_views(
    ctx: &Ctx,
    repo: &gix::Repository,
    resolved: &Resolved,
    entries: &[tree::TreeEntry],
) -> (Vec<EntryView>, bool) {
    let path = resolved.path_str();
    let tz = &ctx.st.config.tz;
    let rev = &resolved.rev;
    // Last commit per entry (SPEC §8.6.1). Chained directories use their first component.
    let first = |e: &tree::TreeEntry| e.name.split('/').next().unwrap_or(&e.name).to_string();
    let ref_name = match resolved.kind {
        RevKind::Branch => Some(format!("refs/heads/{rev}")),
        RevKind::Tag => Some(format!("refs/tags/{rev}")),
        RevKind::Commit => None,
    };
    let last_commits = ctx.st.lastcommit.lookup(
        repo,
        crate::lastcommit::Request {
            ref_name,
            tip: resolved.commit,
            dir: &path,
            names: entries.iter().map(first).collect(),
        },
    );
    let views = entries
        .iter()
        .map(|e| {
            let mut v = entry_view(rev, e);
            let max = ctx.st.config.web.max_display_bytes;
            if matches!(e.kind, EntryKind::File | EntryKind::Exec)
                && e.size.is_some_and(|s| s <= max)
            {
                v.lines = cached_code_lines(&ctx.st, repo, e.id, &e.path, None).map(lines_label);
            }
            if let Some(c) = last_commits.commits.get(&first(e)) {
                v.commit_summary = truncate(&c.summary, 60);
                v.commit_url = Some(format!("/commit/{}", c.id));
                v.commit_time = Some(TimeView::new(c.author_time, tz));
            }
            v
        })
        .collect();
    (views, last_commits.complete)
}

/// Shorten to `max` characters, ending with `…`.
fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(max).collect();
        t.push('…');
        t
    }
}

fn entry_view(rev: &str, e: &tree::TreeEntry) -> EntryView {
    let mut v = EntryView {
        icon: icons::FILE,
        name: e.name.clone(),
        url: Some(repo_path("blob", rev, &e.path)),
        class: "file",
        exec: false,
        suffix: String::new(),
        lines: None,
        commit_summary: String::new(),
        commit_url: None,
        commit_time: None,
    };
    match e.kind {
        EntryKind::Dir => {
            v.icon = icons::FOLDER;
            v.class = "dir";
            v.url = Some(repo_path("tree", rev, &e.path));
        }
        EntryKind::File => {}
        EntryKind::Exec => v.exec = true,
        EntryKind::Symlink => {
            v.icon = icons::FILE_SYMLINK;
            v.suffix = format!("→ {}", e.link_target.clone().unwrap_or_default());
        }
        EntryKind::Submodule => {
            v.icon = icons::FOLDER_GIT_2;
            let (short, url) = e.submodule.clone().unwrap_or_default();
            v.suffix = format!("@ {short}");
            v.url = url;
        }
    }
    v
}

fn link_resolver<'a>(
    repo: &'a gix::Repository,
    commit: gix::ObjectId,
) -> impl Fn(&str) -> Option<EntryKind> + 'a {
    move |p: &str| tree::kind_at(repo, commit, p)
}

fn find_readme(
    ctx: &Ctx,
    repo: &gix::Repository,
    resolved: &Resolved,
    entries: &[tree::TreeEntry],
) -> Option<ReadmeView> {
    let (entry, is_md) = README_NAMES.iter().find_map(|(candidate, md)| {
        entries
            .iter()
            .find(|e| {
                matches!(e.kind, EntryKind::File | EntryKind::Exec)
                    && e.name.to_lowercase() == *candidate
            })
            .map(|e| (e, *md))
    })?;
    let url = repo_path("blob", &resolved.rev, &entry.path);
    let too_large = entry
        .size
        .is_none_or(|s| s > ctx.st.config.web.max_readme_bytes);
    let html = if too_large {
        None
    } else {
        let data = blob::read(repo, entry.id).ok()?;
        let text = String::from_utf8_lossy(&data);
        if is_md {
            let base_dir = resolved.path_str();
            let resolve = link_resolver(repo, resolved.commit);
            let lctx = LinkContext {
                rev: &resolved.rev,
                base_dir: &base_dir,
                resolve: &resolve,
            };
            Some(markdown::render(&text, Some(&lctx)))
        } else {
            Some(text.into_owned())
        }
    };
    Some(ReadmeView {
        name: entry.name.clone(),
        url,
        html,
        markdown: is_md,
    })
}

/// `GET /blob/{rev}/{path}`
pub async fn blob_page(
    State(st): State<AppState>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, WebError> {
    let (ctx, rest) = page_target(&st, &uri, &headers);
    let segments = split_rest(rest.as_deref().unwrap_or(""))?;
    let plain = query_flag(&uri, "plain");
    blocking(move || {
        let repo = ctx.open()?;
        let resolved = revspec::resolve(&repo, &segments).map_err(|e| ctx.map(e))?;
        let v = ctx.page_validator(&repo, Some(&resolved))?;
        if let Some(r) = ctx.fresh(&v) {
            return Ok(r);
        }
        let path = resolved.path_str();
        if path.is_empty() {
            return Err(ctx.not_found());
        }
        let (id, kind) =
            match tree::lookup(&repo, resolved.commit, &path).map_err(|e| ctx.map(e))? {
                Lookup::Blob { id, kind } => (id, kind),
                Lookup::Tree(_) => {
                    let url = repo_path("tree", &resolved.rev, &path);
                    return Ok((StatusCode::FOUND, [(header::LOCATION, url)]).into_response());
                }
                Lookup::Submodule => return Err(ctx.not_found()),
            };
        let branches = refs::branches(&repo).map_err(|e| ctx.map(e))?;
        let tags = refs::tags(&repo).map_err(|e| ctx.map(e))?;
        let head = refs::head_branch(&repo).map_err(|e| ctx.map(e))?;
        let size = blob::size(&repo, id).map_err(|e| ctx.map(e))?;
        let name = &ctx.name;
        let rev = &resolved.rev;
        let web = &ctx.st.config.web;
        let raw_url = repo_path("raw", rev, &path);
        let blob_url = repo_path("blob", rev, &path);

        let mut toggle = None;
        let mut line_count = None;
        let body = if kind == EntryKind::Symlink {
            let data = blob::read(&repo, id).map_err(|e| ctx.map(e))?;
            BlobBody::Symlink(String::from_utf8_lossy(&data).into_owned())
        } else if size > web.max_display_bytes {
            BlobBody::TooLarge
        } else {
            let data = blob::read(&repo, id).map_err(|e| ctx.map(e))?;
            if blob::is_lfs_pointer(&data) {
                BlobBody::Lfs(String::from_utf8_lossy(&data).into_owned())
            } else if blob::is_image(&path) {
                BlobBody::Image(raw_url.clone())
            } else if blob::is_binary(&data) {
                BlobBody::Binary
            } else if blob::is_markdown(&path) && !plain {
                toggle = Some(("Source".to_string(), format!("{blob_url}?plain=1")));
                let text = String::from_utf8_lossy(&data);
                let base_dir = path
                    .rsplit_once('/')
                    .map(|(d, _)| d)
                    .unwrap_or("")
                    .to_string();
                let resolve = link_resolver(&repo, resolved.commit);
                let lctx = LinkContext {
                    rev,
                    base_dir: &base_dir,
                    resolve: &resolve,
                };
                line_count = Some(text.lines().count());
                BlobBody::Markdown(markdown::render(&text, Some(&lctx)))
            } else {
                if blob::is_markdown(&path) {
                    toggle = Some(("Preview".to_string(), blob_url.clone()));
                }
                let invalid_utf8 = std::str::from_utf8(&data).is_err();
                let text = String::from_utf8_lossy(&data).replace("\r\n", "\n");
                let highlighted = if size <= web.max_highlight_bytes {
                    let exec = kind == EntryKind::Exec;
                    let lang = match ctx.st.linguist.detect(resolved.commit, &path, id, exec) {
                        Ok(lang) => lang.and_then(highlight::language_for_linguist),
                        Err(()) => highlight::language_for_path(&path, &text),
                    };
                    lang.and_then(|lang| highlight::highlight_lines(lang, &text))
                } else {
                    None
                };
                let (lines, highlighted) = match highlighted {
                    Some(lines) => (lines, true),
                    None => (text.lines().map(str::to_string).collect(), false),
                };
                line_count = Some(lines.len());
                BlobBody::Code {
                    lines,
                    highlighted,
                    invalid_utf8,
                }
            }
        };

        let (crumbs, last) = breadcrumbs(name, rev, &path);
        let page = BlobPage {
            l: ctx.layout(format!("{path} at {rev} · {name}")),
            nav: Nav {
                selector: rev_selector("blob", &path, &resolved, &branches, &tags, head.as_deref()),
                crumbs,
                last,
            },
            name: path.rsplit('/').next().unwrap_or(&path).to_string(),
            size: human_size(size),
            lines: line_count,
            toggle,
            copyable: matches!(
                body,
                BlobBody::Code { .. } | BlobBody::Markdown(_) | BlobBody::Symlink(_)
            ),
            history_url: repo_path("commits", rev, &path),
            permalink: repo_path("blob", &resolved.commit.to_string(), &path),
            raw_url,
            body,
        };
        html(&page).map(|r| v.apply(r))
    })
    .await
}

/// CSP for `/raw` (SPEC §8.8).
const RAW_CSP: &str = "default-src 'none'; img-src 'self'; style-src 'unsafe-inline'; sandbox";

/// `GET /raw/{rev}/{path}`
pub async fn raw(
    State(st): State<AppState>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, WebError> {
    let (ctx, rest) = page_target(&st, &uri, &headers);
    let segments = split_rest(rest.as_deref().unwrap_or(""))?;
    blocking(move || {
        let repo = ctx.open()?;
        let resolved = revspec::resolve(&repo, &segments).map_err(|e| ctx.map(e))?;
        let v = ctx.commit_validator(&resolved.commit, resolved.is_full_hash());
        if let Some(r) = ctx.fresh(&v) {
            return Ok(r);
        }
        let path = resolved.path_str();
        let (id, kind) = match tree::lookup(&repo, resolved.commit, &path) {
            Ok(Lookup::Blob { id, kind }) => (id, kind),
            Ok(_) | Err(BrowseError::NotFound) => return Err(ctx.not_found()),
            Err(e) => return Err(ctx.map(e)),
        };
        let data = blob::read(&repo, id).map_err(|e| ctx.map(e))?;
        let file_name = path.rsplit('/').next().unwrap_or(&path);
        let content_type = if kind == EntryKind::Symlink {
            "text/plain; charset=utf-8"
        } else {
            blob::raw_content_type(&path, &data)
        };
        let inline = content_type.starts_with("image/") || content_type.starts_with("text/");
        let disposition = if inline {
            "inline".to_string()
        } else {
            let safe: String = file_name
                .chars()
                .map(|c| {
                    if c == '"' || c == '\\' || c.is_control() {
                        '_'
                    } else {
                        c
                    }
                })
                .collect();
            format!("attachment; filename=\"{safe}\"")
        };
        let mut resp = data.into_response();
        let h = resp.headers_mut();
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
        if let Ok(v) = HeaderValue::from_str(&disposition) {
            h.insert(header::CONTENT_DISPOSITION, v);
        }
        h.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(RAW_CSP),
        );
        Ok(v.apply(resp))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lang(name: &'static str, bytes: u64) -> LanguageBytes {
        LanguageBytes {
            name,
            color: Some("#000000"),
            bytes,
            lines: bytes / 10,
        }
    }

    #[test]
    fn language_bar() {
        let v = language_views(&[lang("A", 1400), lang("B", 599), lang("C", 1)]);
        let names: Vec<&str> = v.iter().map(|l| l.name.as_str()).collect();
        // C is below 0.1 %: folded into Other.
        assert_eq!(names, ["A", "B", "Other"]);
        assert_eq!(v[0].percent, "70.0%");
        assert_eq!(v[2].percent, "0.1%");
        // Other (0.5/1000) is widened to the minimum, taken from A and B.
        assert_eq!(v[2].width, MIN_SEGMENT as u32);
        assert_eq!((v[0].x, v[1].x), (0, v[0].width));
        assert!(v[0].width < 700 && v[0].width > 680, "{}", v[0].width);
        assert_eq!(v.iter().map(|l| l.width).sum::<u32>(), 1000);
        assert_eq!(v[2].color, OTHER_COLOR);
        // Large segments only: unchanged.
        let v = language_views(&[lang("A", 700), lang("B", 300)]);
        assert_eq!((v[0].width, v[1].width), (700, 300));

        let many: Vec<LanguageBytes> = ["a", "b", "c", "d", "e", "f", "g", "h"]
            .iter()
            .map(|n| lang(n, 100))
            .collect();
        let v = language_views(&many);
        assert_eq!(v.len(), MAX_LANGUAGES + 1);
        assert_eq!(v.last().unwrap().percent, "25.0%");
        assert!(language_views(&[]).is_empty());
    }
}

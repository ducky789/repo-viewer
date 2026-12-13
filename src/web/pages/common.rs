//! Shared page pieces: layout, rev selector, breadcrumbs, time display.

use askama::Template;
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::browse::refs::RefInfo;
use crate::browse::revspec::{Resolved, RevKind};
use crate::browse::short_hex;
use crate::config::Config;
use crate::error::WebError;
use crate::render::highlight::escape;
use crate::render::url::repo_path;
use crate::render::{icons, time};

pub const STYLE_HASH: &str = env!("REPO_VIEWER_STYLE_HASH");
pub const SCRIPT_HASH: &str = env!("REPO_VIEWER_SCRIPT_HASH");
/// Maximum branches / tags listed in the rev selector (SPEC §8.2).
const SELECTOR_LIMIT: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Code,
    Commits,
    Refs,
}

pub struct RepoHeader {
    pub name: String,
    pub description: Option<String>,
    pub tab: Tab,
}

pub struct Layout {
    pub title: String,
    pub site_name: String,
    pub style_url: String,
    pub script_url: String,
    pub repo: Option<RepoHeader>,
    /// Atom feeds for `<link rel="alternate">`: (title, URL).
    pub feeds: Vec<(String, String)>,
}

impl Layout {
    pub fn new(config: &Config, title: impl Into<String>) -> Layout {
        Layout {
            title: title.into(),
            site_name: config.site.name.clone(),
            style_url: format!("/static/style.css?v={STYLE_HASH}"),
            script_url: format!("/static/app.js?v={SCRIPT_HASH}"),
            repo: None,
            feeds: Vec::new(),
        }
    }

    pub fn for_repo(
        config: &Config,
        title: impl Into<String>,
        repo: &str,
        description: Option<String>,
        tab: Tab,
    ) -> Layout {
        let mut l = Layout::new(config, title);
        l.repo = Some(RepoHeader {
            name: repo.to_string(),
            description,
            tab,
        });
        l
    }

    pub fn full_title(&self) -> String {
        if self.title.is_empty() {
            self.site_name.clone()
        } else {
            format!("{} - {}", self.title, self.site_name)
        }
    }

    pub fn tab_class(&self, tab: &str) -> &'static str {
        let current = match self.repo.as_ref().map(|r| r.tab) {
            Some(Tab::Code) => "code",
            Some(Tab::Commits) => "commits",
            Some(Tab::Refs) => "refs",
            None => "",
        };
        if current == tab { "active" } else { "" }
    }
}

/// `<time>` contents (SPEC §8.1).
pub struct TimeView {
    pub iso: String,
    pub full: String,
    pub text: String,
    /// `YYYY-MM-DD`, for compact lists.
    pub date: String,
}

impl TimeView {
    pub fn new(ts: Timestamp, tz: &TimeZone) -> TimeView {
        TimeView {
            iso: ts
                .to_zoned_datetime(tz.clone())
                .strftime("%Y-%m-%dT%H:%M:%S%:z")
                .to_string(),
            full: time::full(ts, tz),
            text: time::minute(ts, tz),
            date: ts
                .to_zoned_datetime(tz.clone())
                .strftime("%Y-%m-%d")
                .to_string(),
        }
    }
}

/// A commit author with the name's initial shown next to the name (SPEC §8.1).
pub struct AuthorView {
    pub name: String,
    pub initial: String,
}

impl AuthorView {
    pub fn new(name: &str) -> AuthorView {
        let initial = name
            .trim()
            .chars()
            .next()
            .map(|c| c.to_uppercase().collect())
            .unwrap_or_else(|| "?".to_string());
        AuthorView {
            name: name.to_string(),
            initial,
        }
    }
}

pub struct Link {
    pub name: String,
    pub url: String,
    pub current: bool,
}

pub struct RevSelector {
    pub label: String,
    pub branches: Vec<Link>,
    pub tags: Vec<Link>,
    pub refs_url: String,
}

/// Build the rev selector; links keep the page `view` and `path`.
pub fn rev_selector(
    view: &str,
    path: &str,
    resolved: &Resolved,
    branches: &[RefInfo],
    tags: &[RefInfo],
    default_branch: Option<&str>,
) -> RevSelector {
    let mut branch_list: Vec<&RefInfo> = branches.iter().collect();
    // Default branch first.
    branch_list.sort_by_key(|b| Some(b.name.as_str()) != default_branch);
    let mut tag_list: Vec<&RefInfo> = tags.iter().collect();
    tag_list.reverse();
    let link = |r: &&RefInfo, kind: RevKind| Link {
        name: r.name.clone(),
        url: repo_path(view, &r.name, path),
        current: resolved.kind == kind && resolved.rev == r.name,
    };
    let label = match resolved.kind {
        RevKind::Commit => short_hex(&resolved.commit),
        _ => resolved.rev.clone(),
    };
    RevSelector {
        label,
        branches: branch_list
            .iter()
            .take(SELECTOR_LIMIT)
            .map(|r| link(r, RevKind::Branch))
            .collect(),
        tags: tag_list
            .iter()
            .take(SELECTOR_LIMIT)
            .map(|r| link(r, RevKind::Tag))
            .collect(),
        refs_url: "/refs".to_string(),
    }
}

/// A copy-to-clipboard button for `text` (SPEC §8.1). Hidden until
/// `/static/app.js` runs, so pages without JavaScript show nothing.
pub fn copy_button(text: &str, label: &str) -> String {
    copy_html(&format!("data-copy=\"{}\"", escape(text)), label)
}

/// A copy button that copies the response of `url` (e.g. a file's raw content).
pub fn copy_url_button(url: &str, label: &str) -> String {
    copy_html(&format!("data-copy-url=\"{}\"", escape(url)), label)
}

fn copy_html(data: &str, label: &str) -> String {
    let label = escape(label);
    format!(
        "<button type=\"button\" class=\"btn btn-icon copy\" {data} title=\"{label}\" aria-label=\"{label}\" hidden>{}{}</button>",
        icons::COPY,
        icons::CHECK
    )
}

pub struct Crumb {
    pub name: String,
    pub url: String,
}

/// Breadcrumbs: repository root (shown as `repo`) and each directory; the last
/// segment is plain text.
pub fn breadcrumbs(repo: &str, rev: &str, path: &str) -> (Vec<Crumb>, Option<String>) {
    let mut crumbs = vec![Crumb {
        name: repo.to_string(),
        url: repo_path("tree", rev, ""),
    }];
    if path.is_empty() {
        return (crumbs, None);
    }
    let segments: Vec<&str> = path.split('/').collect();
    let (last, dirs) = segments.split_last().unwrap();
    let mut acc = String::new();
    for d in dirs {
        if !acc.is_empty() {
            acc.push('/');
        }
        acc.push_str(d);
        crumbs.push(Crumb {
            name: d.to_string(),
            url: repo_path("tree", rev, &acc),
        });
    }
    (crumbs, Some(last.to_string()))
}

/// Split the part of the URL after `/{view}/` into decoded segments
/// (SPEC §8.4: `.`, `..` and empty segments are rejected).
pub fn split_rest(rest: &str) -> Result<Vec<String>, WebError> {
    if rest.is_empty() {
        return Err(WebError::NotFound);
    }
    rest.split('/')
        .map(|s| {
            let d = crate::render::url::decode(s);
            if d.is_empty() || d == "." || d == ".." || d.contains('/') || d.contains('\0') {
                Err(WebError::BadRequest)
            } else {
                Ok(d)
            }
        })
        .collect()
}

/// Render a template to an HTML response.
pub fn html<T: Template>(t: &T) -> Result<Response, WebError> {
    let body = t.render().map_err(WebError::internal)?;
    Ok((
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        )],
        body,
    )
        .into_response())
}

/// A count with thousands separators: `12,345`.
pub fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// "1 line", "12,345 lines".
pub fn lines_label(n: u64) -> String {
    format!("{} line{}", thousands(n), if n == 1 { "" } else { "s" })
}

/// Human-readable byte size: `512 B`, `1.2 MiB`.
pub fn human_size(n: u64) -> String {
    const UNITS: [&str; 5] = ["KiB", "MiB", "GiB", "TiB", "PiB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut value = n as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1000), "1,000");
        assert_eq!(thousands(1234567), "1,234,567");
        assert_eq!(lines_label(1), "1 line");
        assert_eq!(lines_label(1200), "1,200 lines");
    }

    #[test]
    fn rest_splitting() {
        assert_eq!(
            split_rest("main/src/a%20b.rs").unwrap(),
            vec!["main", "src", "a b.rs"]
        );
        for bad in [
            "main//x",
            "main/./x",
            "main/../x",
            "main/",
            "main/a%2Fb",
            "main/%2e%2e",
        ] {
            assert!(
                matches!(split_rest(bad), Err(WebError::BadRequest)),
                "{bad}"
            );
        }
    }

    #[test]
    fn sizes() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(1024), "1.0 KiB");
        assert_eq!(human_size(1258291), "1.2 MiB");
        assert_eq!(human_size(1 << 30), "1.0 GiB");
    }

    #[test]
    fn crumbs() {
        let (c, last) = breadcrumbs("foo", "main", "src/web/mod.rs");
        let names: Vec<&str> = c.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["foo", "src", "web"]);
        assert_eq!(c[2].url, "/tree/main/src/web");
        assert_eq!(last.as_deref(), Some("mod.rs"));
    }
}

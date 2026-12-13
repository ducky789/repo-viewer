//! Markdown rendering (SPEC §11): pulldown-cmark, event rewriting, ammonia.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use pulldown_cmark::{
    BlockQuoteKind, CodeBlockKind, CowStr, Event, LinkType, Options, Parser, Tag, TagEnd,
};

use super::highlight::{escape, highlight_fenced};
use super::url;
use crate::browse::tree::EntryKind;

/// Where relative links point to.
pub struct LinkContext<'a> {
    pub rev: &'a str,
    /// Directory of the document (empty for the repository root).
    pub base_dir: &'a str,
    /// Kind of the tree entry at a repository path, if it exists.
    pub resolve: &'a dyn Fn(&str) -> Option<EntryKind>,
}

fn options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_GFM
}

/// Render Markdown to sanitized HTML.
pub fn render(markdown: &str, ctx: Option<&LinkContext<'_>>) -> String {
    let events = transform(Parser::new_ext(markdown, options()), ctx);
    let mut html = String::with_capacity(markdown.len() * 3 / 2);
    pulldown_cmark::html::push_html(&mut html, events.into_iter());
    sanitize(&html)
}

fn transform<'a>(parser: Parser<'a>, ctx: Option<&LinkContext<'_>>) -> Vec<Event<'a>> {
    let mut out: Vec<Event<'a>> = Vec::new();
    let mut slugs = Slugger::default();
    let mut heading_start: Option<usize> = None;
    let mut link_depth = 0usize;
    let mut code_block: Option<(String, String)> = None;

    for event in parser {
        if let Some((info, text)) = code_block.as_mut() {
            match event {
                Event::Text(t) => text.push_str(&t),
                Event::End(TagEnd::CodeBlock) => {
                    let (info, text) = code_block.take().unwrap();
                    out.push(Event::Html(code_block_html(&info, &text).into()));
                }
                _ => {
                    let _ = info;
                }
            }
            continue;
        }
        match event {
            Event::Start(Tag::CodeBlock(kind)) => {
                let info = match kind {
                    CodeBlockKind::Fenced(info) => info.to_string(),
                    CodeBlockKind::Indented => String::new(),
                };
                code_block = Some((info, String::new()));
            }
            Event::Start(Tag::Heading { .. }) => {
                heading_start = Some(out.len());
                out.push(event);
            }
            Event::End(TagEnd::Heading(level)) => {
                if let Some(start) = heading_start.take() {
                    let text: String = out[start + 1..]
                        .iter()
                        .filter_map(|e| match e {
                            Event::Text(t) | Event::Code(t) => Some(t.as_ref()),
                            _ => None,
                        })
                        .collect();
                    let slug = slugs.slug(&text);
                    let n = level as usize;
                    out[start] = Event::Html(format!("<h{n} id=\"{}\">", escape(&slug)).into());
                    out.push(Event::Html(
                        format!(
                            "<a class=\"anchor\" href=\"#{}\">#</a></h{n}>\n",
                            escape(&url::encode_fragment(&slug))
                        )
                        .into(),
                    ));
                } else {
                    out.push(Event::End(TagEnd::Heading(level)));
                }
            }
            Event::Start(Tag::BlockQuote(Some(kind))) => {
                let (class, title) = alert(kind);
                out.push(Event::Html(
                    format!(
                        "<div class=\"markdown-alert markdown-alert-{class}\"><p class=\"markdown-alert-title\">{title}</p>\n"
                    )
                    .into(),
                ));
            }
            Event::End(TagEnd::BlockQuote(Some(_))) => out.push(Event::Html("</div>\n".into())),
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                title,
                id,
            }) => {
                link_depth += 1;
                let dest = match (ctx, link_type) {
                    (Some(ctx), t) if t != LinkType::Email => rewrite(&dest_url, ctx, false),
                    _ => dest_url.to_string(),
                };
                out.push(Event::Start(Tag::Link {
                    link_type,
                    dest_url: dest.into(),
                    title,
                    id,
                }));
            }
            Event::End(TagEnd::Link) => {
                link_depth = link_depth.saturating_sub(1);
                out.push(event);
            }
            Event::Start(Tag::Image {
                link_type,
                dest_url,
                title,
                id,
            }) => {
                let dest = match ctx {
                    Some(ctx) => rewrite(&dest_url, ctx, true),
                    None => dest_url.to_string(),
                };
                out.push(Event::Start(Tag::Image {
                    link_type,
                    dest_url: dest.into(),
                    title,
                    id,
                }));
            }
            Event::Text(text) if link_depth == 0 => linkify_into(&mut out, text),
            other => out.push(other),
        }
    }
    out
}

fn alert(kind: BlockQuoteKind) -> (&'static str, &'static str) {
    match kind {
        BlockQuoteKind::Note => ("note", "Note"),
        BlockQuoteKind::Tip => ("tip", "Tip"),
        BlockQuoteKind::Important => ("important", "Important"),
        BlockQuoteKind::Warning => ("warning", "Warning"),
        BlockQuoteKind::Caution => ("caution", "Caution"),
    }
}

fn code_block_html(info: &str, text: &str) -> String {
    let lang = info.split_whitespace().next().unwrap_or("");
    let class = if lang.is_empty() {
        String::new()
    } else {
        format!(" class=\"language-{}\"", escape(lang))
    };
    match highlight_fenced(info, text) {
        Some(html) => format!("<pre class=\"hl\"><code{class}>{html}\n</code></pre>\n"),
        None => format!("<pre><code{class}>{}</code></pre>\n", escape(text)),
    }
}

/// Turn bare `http(s)://` URLs in text into links.
fn linkify_into<'a>(out: &mut Vec<Event<'a>>, text: CowStr<'a>) {
    static FINDER: LazyLock<linkify::LinkFinder> = LazyLock::new(|| {
        let mut f = linkify::LinkFinder::new();
        f.kinds(&[linkify::LinkKind::Url]);
        f
    });
    let mut last = 0;
    let mut found = false;
    for link in FINDER.links(&text) {
        let s = link.as_str();
        if !(s.starts_with("http://") || s.starts_with("https://")) {
            continue;
        }
        found = true;
        if link.start() > last {
            out.push(Event::Text(text[last..link.start()].to_string().into()));
        }
        out.push(Event::Start(Tag::Link {
            link_type: LinkType::Autolink,
            dest_url: s.to_string().into(),
            title: "".into(),
            id: "".into(),
        }));
        out.push(Event::Text(s.to_string().into()));
        out.push(Event::End(TagEnd::Link));
        last = link.end();
    }
    if !found {
        out.push(Event::Text(text));
    } else if last < text.len() {
        out.push(Event::Text(text[last..].to_string().into()));
    }
}

fn has_scheme(s: &str) -> bool {
    let Some((scheme, _)) = s.split_once(':') else {
        return false;
    };
    let mut chars = scheme.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
}

/// Normalize a repository path, resolving `.` and `..` (never above the root).
pub fn normalize_path(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

/// Rewrite a link or image destination relative to the repository (SPEC §11.2).
fn rewrite(dest: &str, ctx: &LinkContext<'_>, image: bool) -> String {
    if dest.is_empty() || dest.starts_with('#') || dest.starts_with("//") || has_scheme(dest) {
        return dest.to_string();
    }
    let (rest, fragment) = match dest.find('#') {
        Some(i) => (&dest[..i], &dest[i..]),
        None => (dest, ""),
    };
    let (path, query) = match rest.find('?') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let path = url::decode(path);
    let full = if let Some(root_relative) = path.strip_prefix('/') {
        normalize_path(root_relative)
    } else if ctx.base_dir.is_empty() {
        normalize_path(&path)
    } else {
        normalize_path(&format!("{}/{}", ctx.base_dir, path))
    };
    let view = if image {
        "raw"
    } else if full.is_empty() || (ctx.resolve)(&full).is_some_and(EntryKind::is_dir) {
        "tree"
    } else {
        "blob"
    };
    format!("{}{query}{fragment}", url::repo_path(view, ctx.rev, &full))
}

/// GitHub-compatible heading slugs.
#[derive(Default)]
struct Slugger {
    seen: HashMap<String, usize>,
}

impl Slugger {
    fn slug(&mut self, text: &str) -> String {
        let base = slugify(text);
        match self.seen.get_mut(&base) {
            None => {
                self.seen.insert(base.clone(), 0);
                base
            }
            Some(n) => {
                *n += 1;
                let s = format!("{base}-{n}");
                self.seen.insert(s.clone(), 0);
                s
            }
        }
    }
}

pub fn slugify(text: &str) -> String {
    text.trim()
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '-' || *c == '_' || *c == ' ')
        .map(|c| if c == ' ' { '-' } else { c })
        .collect()
}

fn keep_classes<'a>(value: &'a str, ok: impl Fn(&str) -> bool) -> Option<Cow<'a, str>> {
    let kept: Vec<&str> = value.split_whitespace().filter(|c| ok(c)).collect();
    if kept.is_empty() {
        None
    } else {
        Some(kept.join(" ").into())
    }
}

static SANITIZER: LazyLock<ammonia::Builder<'static>> = LazyLock::new(|| {
    let tags: HashSet<&str> = [
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "p",
        "ul",
        "ol",
        "li",
        "dl",
        "dt",
        "dd",
        "table",
        "thead",
        "tbody",
        "tfoot",
        "tr",
        "th",
        "td",
        "a",
        "img",
        "code",
        "pre",
        "blockquote",
        "details",
        "summary",
        "kbd",
        "sup",
        "sub",
        "br",
        "hr",
        "del",
        "ins",
        "s",
        "strike",
        "em",
        "strong",
        "b",
        "i",
        "input",
        "picture",
        "source",
        "div",
        "span",
    ]
    .into();
    let mut tag_attributes: HashMap<&str, HashSet<&str>> = HashMap::new();
    let mut add = |tag: &'static str, attrs: &[&'static str]| {
        tag_attributes
            .entry(tag)
            .or_default()
            .extend(attrs.iter().copied());
    };
    add("a", &["href", "title", "class"]);
    add("img", &["src", "alt", "title", "width", "height"]);
    for h in ["h1", "h2", "h3", "h4", "h5", "h6"] {
        add(h, &["id"]);
    }
    add("code", &["class"]);
    add("pre", &["class"]);
    add("span", &["class"]);
    add("div", &["class", "id"]);
    add("p", &["class"]);
    add("sup", &["class", "id"]);
    add("li", &["id"]);
    add("ol", &["start"]);
    add("input", &["type", "checked", "disabled"]);
    add("details", &["open"]);
    add("source", &["srcset", "media"]);

    let mut b = ammonia::Builder::default();
    b.tags(tags)
        .clean_content_tags(["script", "style"].into())
        .tag_attributes(tag_attributes)
        .generic_attributes(["align"].into())
        .url_schemes(["http", "https", "mailto"].into())
        .link_rel(Some("nofollow noopener noreferrer"))
        .strip_comments(true)
        .attribute_filter(|element, attribute, value| match (element, attribute) {
            ("code", "class") => keep_classes(value, |c| {
                c.strip_prefix("language-").is_some_and(|l| {
                    !l.is_empty()
                        && l.chars()
                            .all(|ch| ch.is_ascii_alphanumeric() || "_+-#.".contains(ch))
                })
            }),
            ("pre", "class") => keep_classes(value, |c| c == "hl"),
            ("span", "class") => keep_classes(value, |c| c.starts_with("l-")),
            ("div", "class") => keep_classes(value, |c| {
                c.starts_with("markdown-alert") || c == "footnote-definition"
            }),
            ("div" | "li", "id") => {
                // Footnote targets only.
                (!value.is_empty()).then_some(value.into())
            }
            ("p", "class") => keep_classes(value, |c| c == "markdown-alert-title"),
            ("a", "class") => keep_classes(value, |c| c == "anchor"),
            ("sup", "class") => keep_classes(value, |c| c.starts_with("footnote-")),
            ("input", "type") => Some("checkbox".into()),
            _ => Some(value.into()),
        });
    b
});

pub fn sanitize(html: &str) -> String {
    SANITIZER.clean(html).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx_render(md: &str, base_dir: &str) -> String {
        let resolve = |p: &str| match p {
            "docs" | "src" => Some(EntryKind::Dir),
            "docs/guide.md" | "README.md" | "a b.md" => Some(EntryKind::File),
            _ => None,
        };
        let ctx = LinkContext {
            rev: "main",
            base_dir,
            resolve: &resolve,
        };
        render(md, Some(&ctx))
    }

    #[test]
    fn relative_links() {
        let h = ctx_render("[g](docs/guide.md#sec) [d](docs) [m](missing.txt?x=1)", "");
        assert!(h.contains("href=\"/blob/main/docs/guide.md#sec\""), "{h}");
        assert!(h.contains("href=\"/tree/main/docs\""), "{h}");
        assert!(h.contains("href=\"/blob/main/missing.txt?x=1\""), "{h}");

        let h = ctx_render(
            "[up](../README.md) [root](/src) [top](..) [sp](../a%20b.md)",
            "docs",
        );
        assert!(h.contains("href=\"/blob/main/README.md\""), "{h}");
        assert!(h.contains("href=\"/tree/main/src\""), "{h}");
        assert!(h.contains("href=\"/tree/main\""), "{h}");
        assert!(h.contains("href=\"/blob/main/a%20b.md\""), "{h}");

        let h = ctx_render("![logo](img/logo.png)", "docs");
        assert!(h.contains("src=\"/raw/main/docs/img/logo.png\""), "{h}");

        let h = ctx_render("[a](#local) [b](https://example.com) [c](mailto:a@b.c)", "");
        assert!(h.contains("href=\"#local\""), "{h}");
        assert!(h.contains("href=\"https://example.com\""), "{h}");
        assert!(h.contains("rel=\"nofollow noopener noreferrer\""), "{h}");
        assert!(h.contains("href=\"mailto:a@b.c\""), "{h}");
    }

    #[test]
    fn heading_slugs() {
        let h = render(
            "# Hello, World!\n## Hello, World!\n### `code` & More_x\n",
            None,
        );
        assert!(h.contains("<h1 id=\"hello-world\">"), "{h}");
        assert!(h.contains("<h2 id=\"hello-world-1\">"), "{h}");
        assert!(h.contains("<h3 id=\"code--more_x\">"), "{h}");
        assert!(
            h.contains("<a class=\"anchor\" href=\"#hello-world\""),
            "{h}"
        );
        assert_eq!(slugify("日本語 タイトル"), "日本語-タイトル");
    }

    #[test]
    fn autolinks_outside_code() {
        let h = render(
            "see https://example.com/x and `https://no.example`\n\n[l](https://a.example) https://b.example",
            None,
        );
        assert!(h.contains("<a href=\"https://example.com/x\""), "{h}");
        assert!(h.contains("<code>https://no.example</code>"), "{h}");
        assert_eq!(h.matches("https://a.example").count(), 1, "{h}");
        assert!(h.contains("<a href=\"https://b.example\""), "{h}");
    }

    #[test]
    fn code_blocks_and_alerts() {
        let h = render("```rust\nfn main() {}\n```\n\n```\n<b>x</b>\n```\n", None);
        assert!(
            h.contains("<pre class=\"hl\"><code class=\"language-rust\">"),
            "{h}"
        );
        assert!(h.contains("l-keyword"), "{h}");
        assert!(h.contains("&lt;b&gt;x&lt;/b&gt;"), "{h}");

        let h = render("> [!WARNING]\n> Careful\n", None);
        assert!(
            h.contains("<div class=\"markdown-alert markdown-alert-warning\">"),
            "{h}"
        );
        assert!(
            h.contains("<p class=\"markdown-alert-title\">Warning</p>"),
            "{h}"
        );

        let h = render("- [x] done\n- [ ] todo\n", None);
        assert!(h.contains("type=\"checkbox\""), "{h}");
        assert!(h.contains("disabled"), "{h}");
    }

    #[test]
    fn xss_payloads_are_removed() {
        let payloads = [
            "<script>alert(1)</script>",
            "<img src=x onerror=alert(1)>",
            "[x](javascript:alert(1))",
            "<a href=\"javascript:alert(1)\">x</a>",
            "<iframe src=\"https://evil\"></iframe>",
            "<div style=\"background:url(x)\">x</div>",
            "<form action=\"/x\"><input type=\"text\"></form>",
            "<svg><script>alert(1)</script></svg>",
            "<object data=\"x\"></object>",
            "<span class=\"evil l-keyword\" onclick=\"x()\">t</span>",
            "<a href=\"data:text/html,<script>alert(1)</script>\">d</a>",
            "<style>body{}</style>",
        ];
        for p in payloads {
            let h = render(p, None);
            let lower = h.to_lowercase();
            for bad in [
                "<script",
                "onerror",
                "javascript:",
                "<iframe",
                "style=",
                "<form",
                "<object",
                "onclick",
                "data:text",
                "<style",
                "class=\"evil",
            ] {
                assert!(!lower.contains(bad), "{p} -> {h}");
            }
        }
        let h = render("<input type=\"text\" value=\"x\">", None);
        assert!(!h.contains("type=\"text\""), "{h}");
    }

    #[test]
    fn path_normalization() {
        assert_eq!(normalize_path("a/./b/../c"), "a/c");
        assert_eq!(normalize_path("../../x"), "x");
        assert_eq!(normalize_path("/a//b/"), "a/b");
    }
}

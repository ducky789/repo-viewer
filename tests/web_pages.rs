//! Web UI pages against a running server (SPEC §8, §19.2). Every check runs on a
//! SHA-1 and a SHA-256 repository.

mod common;

use std::os::unix::fs::PermissionsExt;

use common::Env;
use reqwest::blocking::{Client, Response};
use reqwest::redirect::Policy;

const README: &str = "# Demo Project\n\nSee the [guide](docs/guide.md), the [docs](docs) \
and ![logo](img/logo.png).\n\nVisit https://example.com today.\n\n\
```rust\nfn main() {}\n```\n\n<script>alert(1)</script>\n";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";
const LFS: &[u8] = b"version https://git-lfs.github.com/spec/v1\noid sha256:4d7a214614ab2935c943f9e0ff69d22eadbb8f32b1258daaa5e2ca24d17e2393\nsize 12345\n";

struct Fixture {
    env: Env,
    _server: common::Server,
    head: String,
}

/// Working repository `demo` with a varied tree, a branch with a slash and an
/// annotated tag, served from its work tree.
fn fixture(format: &str) -> Fixture {
    let env = Env::new();
    let work = env.init_repo("demo", "main", format);
    let mut latin1 = b"caf".to_vec();
    latin1.push(0xe9);
    latin1.push(b'\n');
    let files: Vec<(&str, &[u8])> = vec![
        ("README.md", README.as_bytes()),
        ("docs/guide.md", b"# Guide\n\n[Back](../README.md)\n"),
        (
            "src/main.rs",
            b"fn main() {\n    /* multi\n       line */\n    println!(\"hi\");\n}\n",
        ),
        ("bin/run.sh", b"#!/bin/sh\necho run\n"),
        ("img/logo.png", PNG),
        ("data.bin", b"\0\x01\x02binary"),
        ("big.lfs", LFS),
        ("crlf.txt", b"one\r\ntwo\r\nthree\r\n"),
        ("latin1.txt", &latin1),
        ("a/b/c/deep.txt", b"deep\n"),
        ("index.html", b"<html><script>alert(1)</script></html>\n"),
        ("Makefile", b"all:\n\techo hi\n"),
    ];
    for (f, c) in &files {
        let p = work.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, c).unwrap();
    }
    std::fs::set_permissions(
        work.join("bin/run.sh"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::os::unix::fs::symlink("README.md", work.join("link")).unwrap();
    let head = env.commit_files(
        &work,
        &[],
        "Initial import\n\nBody text.",
        "2026-03-04T05:06:07Z",
    );
    // Fixed tagger date: the tag's time appears in the HTML snapshots.
    env.git_env(
        &work,
        &["tag", "-a", "v1.0", "-m", "Version 1.0"],
        &[("GIT_COMMITTER_DATE", "2026-03-04T06:00:00Z")],
    );
    env.git(&work, &["branch", "feature/x"]);
    std::fs::write(work.join(".git/description"), "Demo repository\n").unwrap();

    let server = env.serve(&work);
    Fixture {
        env,
        _server: server,
        head,
    }
}

fn client() -> Client {
    Client::builder().redirect(Policy::none()).build().unwrap()
}

impl Fixture {
    fn get(&self, path: &str) -> Response {
        client().get(self.env.http_url(path)).send().unwrap()
    }
    fn page(&self, path: &str) -> String {
        let r = self.get(path);
        assert_eq!(r.status(), 200, "{path}");
        r.text().unwrap()
    }
    fn status(&self, path: &str) -> u16 {
        self.get(path).status().as_u16()
    }
    /// Status for a path sent verbatim (no client-side dot-segment normalization).
    fn raw_status(&self, path: &str) -> u16 {
        use std::io::{Read, Write};
        let mut s = std::net::TcpStream::connect(("127.0.0.1", self.env.port)).unwrap();
        write!(
            s,
            "GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut buf = String::new();
        let _ = s.read_to_string(&mut buf);
        buf.split_whitespace().nth(1).unwrap().parse().unwrap()
    }
}

fn run_all(format: &str) {
    let f = fixture(format);
    summary(&f, format);
    tree(&f);
    blob(&f);
    raw(&f);
    misc(&f);
    snapshots(&f, format);
}

/// HTML snapshots (SPEC §19.2). Commit dates are fixed, so hashes are stable; the
/// server port and the stylesheet hash are redacted. Pages showing the annotated
/// tag's (unfixed) tagger date are left out. Update with
/// `INSTA_UPDATE=always cargo test --test web_pages` or `cargo insta review`.
fn snapshots(f: &Fixture, format: &str) {
    let pages = [
        ("summary", "/".to_string()),
        ("tree_docs", "/tree/main/docs".to_string()),
        ("blob_code", "/blob/main/src/main.rs".to_string()),
        ("blob_markdown", "/blob/main/docs/guide.md".to_string()),
        ("commits", "/commits/main".to_string()),
        ("commit", format!("/commit/{}", f.head)),
        ("feed", "/commits/main.atom".to_string()),
    ];
    let mut settings = insta::Settings::clone_current();
    settings.set_snapshot_suffix(format);
    settings.set_prepend_module_to_snapshot(false);
    settings.add_filter(r"127\.0\.0\.1:\d+", "[host]");
    settings.add_filter(r"\?v=[0-9a-f]{12}", "?v=[hash]");
    settings.bind(|| {
        for (name, path) in &pages {
            insta::assert_snapshot!(*name, f.page(path), path);
        }
        let r = f.get("/nope");
        assert_eq!(r.status(), 404);
        insta::assert_snapshot!("not_found", r.text().unwrap());
    });
}

fn summary(f: &Fixture, format: &str) {
    let html = f.page("/");
    assert!(
        html.contains("<title>demo: Demo repository - repo-viewer</title>"),
        "{html}"
    );
    assert!(!html.contains("clone"));
    assert!(html.contains("Branches <span class=\"count\">2</span>"));
    assert!(html.contains("Tags <span class=\"count\">1</span>"));
    // Language bar by GitHub Linguist (SPEC §8.6.2): Markdown, text and docs/
    // are not counted. Linguist (libgit2) cannot open SHA-256 repositories, so
    // there is no bar for them.
    if format == "sha256" {
        assert!(!html.contains("Languages</h2>"));
    } else {
        let langs = &html[html.find("Languages</h2>").expect("languages")..];
        let langs = &langs[..langs.find("</section>").unwrap()];
        let order: Vec<usize> = ["Rust", "HTML", "Shell", "Makefile"]
            .iter()
            .map(|l| {
                langs
                    .find(&format!(">{l}</span>"))
                    .unwrap_or_else(|| panic!("{l}"))
            })
            .collect();
        assert!(order.windows(2).all(|w| w[0] < w[1]), "{langs}");
        for p in ["46.3%", "29.1%", "14.2%", "10.4%"] {
            assert!(langs.contains(p), "{p}: {langs}");
        }
        assert!(langs.contains("fill=\"#dea584\""));
        assert!(!langs.contains("Markdown") && !langs.contains("Text"));
        // Lines of code per language: comments and blank lines are not counted.
        assert!(langs.contains("lang-lines\">(3 lines)</span>"), "{langs}");
    }
    // Lines of code per file in the listing (SPEC §8.6.3).
    assert!(
        html.contains(
            "title=\"Makefile\">Makefile</a>\n    <span class=\"muted entry-lines\">(2 lines)</span>"
        ),
        "{html}"
    );
    // README with rewritten links, sanitized.
    assert!(html.contains("href=\"/blob/main/docs/guide.md\""), "{html}");
    assert!(html.contains("href=\"/tree/main/docs\""));
    assert!(html.contains("src=\"/raw/main/img/logo.png\""));
    assert!(html.contains("<a href=\"https://example.com\" rel=\"nofollow noopener noreferrer\">"));
    assert!(html.contains("<h1 id=\"demo-project\">"));
    assert!(html.contains("l-keyword"));
    assert!(!html.contains("<script>"));
    // Rev selector.
    assert!(html.contains("<a href=\"/tree/main\" class=\"current\">main</a>"));
    assert!(html.contains("<a href=\"/tree/feature/x\">feature/x</a>"));
    assert!(html.contains("<a href=\"/tree/v1.0\">v1.0</a>"));
    // Latest commit.
    assert!(html.contains(&format!("href=\"/commit/{}\"", f.head)));
    assert!(html.contains(&format!(">{}</a>", &f.head[..7])));
    assert!(html.contains("Initial import"));
    // Header: repository name (the work tree's directory) and tabs; no site header
    // or footer.
    assert!(!html.contains("site-header") && !html.contains("<footer"));
    assert!(html.contains("<a class=\"name\" href=\"/\">demo</a>"));
    assert!(html.contains("href=\"/commits\""));
    assert!(html.contains("href=\"/refs\""));
    assert!(!html.contains("Releases"));
    assert!(
        html.contains(
            "<time datetime=\"2026-03-04T05:06:07+00:00\" title=\"2026-03-04 05:06:07 +00:00\">2026-03-04 05:06</time>"
        ),
        "{html}"
    );

    assert_eq!(f.status("/nope"), 404);
    assert_eq!(f.status("/demo"), 404);
}

fn tree(f: &Fixture) {
    let html = f.page("/tree/main");
    // Directories first (case-insensitive), then files.
    let pos = |s: &str| html.find(s).unwrap_or_else(|| panic!("{s} missing"));
    // Directory names have no trailing slash; icons are inline Lucide SVGs.
    assert!(pos(">a/b/c<") < pos(">bin<"));
    assert!(pos(">src<") < pos(">big.lfs<"));
    assert!(!html.contains(">src/<"));
    assert!(html.contains("<svg class=\"icon-svg\""));
    assert!(pos(">big.lfs<") < pos(">crlf.txt<"));
    assert!(pos(">index.html<") < pos(">Makefile<"));
    assert!(html.contains("href=\"/tree/main/a/b/c\""));
    assert!(html.contains("→ README.md"));
    assert!(html.contains(&format!("href=\"/tree/{}\" title=\"Permalink\"", f.head)));
    assert!(!html.contains(">..</a>"));

    let html = f.page("/tree/main/bin");
    assert!(html.contains("title=\"executable\""));
    assert!(html.contains("<a class=\"entry-name\" href=\"/tree/main\">..</a>"));
    assert!(html.contains("<span class=\"current\">bin</span>"));
    assert!(
        html.contains("<a href=\"/tree/main/bin\" class=\"current\">main</a>")
            || html.contains("href=\"/tree/main/bin\"")
    );

    // The entry list alone, for expanding a directory in place (SPEC §8.6).
    let frag = f.page("/tree/main/bin?entries=1");
    assert!(frag.starts_with("<ul class=\"entries\">"), "{frag}");
    assert!(frag.contains("title=\"executable\""));
    assert!(!frag.contains(">..</a>") && !frag.contains("<html"));
    assert_eq!(f.status("/tree/main/Makefile?entries=1"), 404);
    let root = f.page("/tree/main?entries=1");
    assert!(root.contains("href=\"/tree/main/a/b/c\""));

    // Branch with a slash, tag, short and full hashes.
    for rev in ["feature/x", "v1.0", &f.head[..7], &f.head] {
        let html = f.page(&format!("/tree/{rev}/docs"));
        assert!(html.contains("guide.md"), "{rev}");
    }
    let html = f.page(&format!("/tree/{}", &f.head[..7]));
    assert!(html.contains(&format!("<span class=\"label\">{}</span>", &f.head[..7])));

    // Docs README is rendered relative to its directory.
    let html = f.page("/tree/main/docs");
    assert!(html.contains("guide.md"));

    assert_eq!(f.status("/tree/nope"), 404);
    assert_eq!(f.status("/tree/main/nope"), 404);
    assert_eq!(f.raw_status("/tree/main/%2e%2e/x"), 400);
    assert_eq!(f.raw_status("/tree/main/../x"), 400);
    assert_eq!(f.raw_status("/tree/main/./x"), 400);
    assert_eq!(f.status("/tree/main//x"), 400);
    let r = f.get("/tree/main/README.md");
    assert_eq!(r.status(), 302);
    assert_eq!(r.headers()["location"], "/blob/main/README.md");
}

fn blob(f: &Fixture) {
    let html = f.page("/blob/main/src/main.rs");
    assert!(html.contains("<tr id=\"L1\"><td class=\"ln\"><a href=\"#L1\">1</a></td>"));
    assert!(html.contains("l-keyword"));
    assert!(html.contains("5 lines"));
    assert!(html.contains("href=\"/raw/main/src/main.rs\" title=\"Raw\""));
    assert!(html.contains("href=\"/commits/main/src/main.rs\" title=\"History\""));
    assert!(html.contains(&format!(
        "href=\"/blob/{}/src/main.rs\" title=\"Permalink\"",
        f.head
    )));
    assert!(html.contains("<a href=\"/tree/main/src\">src</a>"));

    let html = f.page("/blob/main/Makefile");
    assert!(
        html.contains("class=\"code hl\""),
        "Makefile is highlighted"
    );

    let html = f.page("/blob/main/docs/guide.md");
    assert!(
        html.contains("href=\"/blob/main/README.md\""),
        "relative to docs/"
    );
    assert!(html.contains("?plain=1\">") && html.contains("</svg>Source</a>"));
    let html = f.page("/blob/main/docs/guide.md?plain=1");
    assert!(html.contains("# Guide"));
    assert!(html.contains(">Preview</a>"));

    assert!(
        f.page("/blob/main/img/logo.png")
            .contains("<img src=\"/raw/main/img/logo.png\"")
    );
    assert!(
        f.page("/blob/main/data.bin")
            .contains("Binary file not shown.")
    );
    assert!(
        f.page("/blob/main/big.lfs")
            .contains("This file is stored with Git LFS, which is not supported.")
    );
    let html = f.page("/blob/main/latin1.txt");
    assert!(html.contains("This file contains invalid UTF-8 sequences."));
    assert!(html.contains("caf\u{fffd}"));
    let html = f.page("/blob/main/crlf.txt");
    assert!(html.contains("3 lines"));
    assert!(!html.contains('\r'));
    let html = f.page("/blob/main/link");
    assert!(html.contains("<pre class=\"plain-pre\">README.md</pre>"));
    let html = f.page("/blob/main/index.html");
    assert!(!html.contains("<script>alert"));

    let r = f.get("/blob/main/src");
    assert_eq!(r.status(), 302);
    assert_eq!(f.status("/blob/main/nope.rs"), 404);
}

fn raw(f: &Fixture) {
    let r = f.get("/raw/main/src/main.rs");
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["content-type"], "text/plain; charset=utf-8");
    assert_eq!(r.headers()["content-disposition"], "inline");
    assert_eq!(
        r.headers()["content-security-policy"],
        "default-src 'none'; img-src 'self'; style-src 'unsafe-inline'; sandbox"
    );
    assert!(r.text().unwrap().starts_with("fn main() {"));

    let r = f.get("/raw/main/index.html");
    assert_eq!(r.headers()["content-type"], "text/plain; charset=utf-8");
    let r = f.get("/raw/main/img/logo.png");
    assert_eq!(r.headers()["content-type"], "image/png");
    assert_eq!(r.bytes().unwrap().as_ref(), PNG);
    let r = f.get("/raw/main/data.bin");
    assert_eq!(r.headers()["content-type"], "application/octet-stream");
    assert_eq!(
        r.headers()["content-disposition"],
        "attachment; filename=\"data.bin\""
    );
    let r = f.get("/raw/main/link");
    assert_eq!(r.text().unwrap(), "README.md");
    assert_eq!(f.status("/raw/main/src"), 404);
    assert_eq!(f.status("/raw/v1.0/a/b/c/deep.txt"), 200);
}

fn misc(f: &Fixture) {
    // Script for copy buttons, relative times and diff controls (SPEC §8.1).
    let html = f.page("/");
    let start = html.find("/static/app.js?v=").expect("script tag");
    let url = &html[start..html[start..].find('"').unwrap() + start];
    let r = f.get(url);
    assert_eq!(r.status(), 200);
    assert_eq!(
        r.headers()["content-type"],
        "text/javascript; charset=utf-8"
    );
    assert_eq!(
        r.headers()["cache-control"],
        "public, max-age=31536000, immutable"
    );
    assert!(r.text().unwrap().contains("data-copy"));
    // Copy buttons start hidden (no JavaScript: nothing to show).
    let commits = f.page("/commits/main");
    assert!(commits.contains(&format!(
        "data-copy=\"{}\" title=\"Copy commit hash\" aria-label=\"Copy commit hash\" hidden>",
        f.head
    )));
    let blob = f.page("/blob/main/src/main.rs");
    assert!(blob.contains("data-copy-url=\"/raw/main/src/main.rs\""));
    assert!(!f.page("/blob/main/data.bin").contains("data-copy-url"));
    let commit = f.page(&format!("/commit/{}", f.head));
    assert!(commit.contains(&format!("data-copy=\"{}\"", f.head)));
    assert!(commit.contains("data-action=\"toggle-wrap\""));
    let csp = f.get("/").headers()["content-security-policy"]
        .to_str()
        .unwrap()
        .to_string();
    assert!(
        csp.contains("script-src 'self'") && !csp.contains("unsafe-inline"),
        "{csp}"
    );

    let r = f.get("/");
    let h = r.headers();
    assert_eq!(h["content-type"], "text/html; charset=utf-8");
    assert_eq!(h["x-frame-options"], "DENY");
    assert!(
        h["content-security-policy"]
            .to_str()
            .unwrap()
            .contains("style-src 'self'")
    );

    let html = r.text().unwrap();
    let css_href = html
        .split("rel=\"stylesheet\" href=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .to_string();
    assert!(css_href.starts_with("/static/style.css?v="));
    let r = f.get(&css_href);
    assert_eq!(r.status(), 200);
    assert_eq!(
        r.headers()["cache-control"],
        "public, max-age=31536000, immutable"
    );
    let css = r.text().unwrap();
    assert!(css.contains(".l-keyword"));
    assert!(css.contains("prefers-color-scheme: dark"));
    assert_eq!(f.status("/static/other.css"), 404);
    // JetBrains Mono for code, served from the binary with a hashed URL.
    let font = css
        .split("url(\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();
    assert!(
        font.starts_with("/static/JetBrainsMono-Regular.woff2?v="),
        "{font}"
    );
    let r = f.get(font);
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["content-type"], "font/woff2");
    assert!(r.bytes().unwrap().starts_with(b"wOF2"));

    // HTML is compressed when the client asks for it.
    let r = client()
        .get(f.env.http_url("/blob/main/src/main.rs"))
        .header("accept-encoding", "gzip")
        .send()
        .unwrap();
    assert_eq!(r.headers()["content-encoding"], "gzip");
    // Git Smart HTTP is not served.
    assert_eq!(f.status("/info/refs?service=git-upload-pack"), 404);

    // 404 pages link back to the repository.
    let html = f.get("/tree/main/missing").text().unwrap();
    assert!(html.contains("<a href=\"/\">Back to the repository</a>"));
}

/// A repository without commits (SPEC §8.6).
#[test]
fn empty_repository() {
    let env = Env::new();
    let work = env.init_repo("empty", "main", "sha1");
    let _server = env.serve(&work);
    let html = client()
        .get(env.http_url("/"))
        .send()
        .unwrap()
        .text()
        .unwrap();
    assert!(
        html.contains("This repository has no commits yet."),
        "{html}"
    );
    let mut settings = insta::Settings::clone_current();
    settings.set_prepend_module_to_snapshot(false);
    settings.add_filter(r"127\.0\.0\.1:\d+", "[host]");
    settings.add_filter(r"\?v=[0-9a-f]{12}", "?v=[hash]");
    settings.bind(|| insta::assert_snapshot!("empty", html));
    assert_eq!(
        client()
            .get(env.http_url("/commits"))
            .send()
            .unwrap()
            .status(),
        404
    );
}

#[test]
fn pages_sha1() {
    run_all("sha1");
}

#[test]
fn pages_sha256() {
    run_all("sha256");
}

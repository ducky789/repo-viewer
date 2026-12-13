//! HTTP caching (SPEC §15.3) and error pages (SPEC §8.16).

mod common;

use common::Env;
use reqwest::blocking::{Client, Response};
use reqwest::header::{CACHE_CONTROL, ETAG, IF_NONE_MATCH};
use reqwest::redirect::Policy;

fn client() -> Client {
    Client::builder().redirect(Policy::none()).build().unwrap()
}

fn get(env: &Env, path: &str) -> Response {
    client().get(env.http_url(path)).send().unwrap()
}

fn get_if(env: &Env, path: &str, etag: &str) -> Response {
    client()
        .get(env.http_url(path))
        .header(IF_NONE_MATCH, etag)
        .send()
        .unwrap()
}

/// Fetch `path`, check `Cache-Control`, and return the ETag.
fn etag(env: &Env, path: &str, cache_control: &str) -> String {
    let r = get(env, path);
    assert_eq!(r.status(), 200, "{path}");
    assert_eq!(r.headers()[CACHE_CONTROL], cache_control, "{path}");
    r.headers()[ETAG].to_str().unwrap().to_string()
}

fn assert_not_modified(env: &Env, path: &str, tag: &str) {
    assert_not_modified_by(env, path, tag, tag);
}

fn assert_not_modified_by(env: &Env, path: &str, if_none_match: &str, tag: &str) {
    let r = get_if(env, path, if_none_match);
    assert_eq!(r.status(), 304, "{path}");
    assert_eq!(r.headers()[ETAG].to_str().unwrap(), tag, "{path}");
    assert!(r.bytes().unwrap().is_empty());
}

#[test]
fn etags_and_revalidation() {
    let env = Env::new();
    let w = env.work_repo("foo", "main");
    env.git(&w, &["tag", "v1.0"]);
    let head = env.git(&w, &["rev-parse", "HEAD"]).trim().to_string();
    let _server = env.serve(&w);

    // Pages at a full commit hash: cached for a day.
    for path in [
        format!("/tree/{head}"),
        format!("/blob/{head}/README.md"),
        format!("/raw/{head}/README.md"),
        format!("/commit/{head}"),
        format!("/commit/{head}.patch"),
        format!("/commit/{head}.diff"),
        format!("/commits/{head}"),
    ] {
        let tag = etag(&env, &path, "public, max-age=86400");
        assert!(tag.starts_with("W/\""), "{path}: {tag}");
        assert_not_modified(&env, &path, &tag);
    }
    // A short hash may become ambiguous: revalidate.
    let short = &head[..7];
    etag(&env, &format!("/tree/{short}"), "no-cache");

    // Pages at a branch or tag and lists: always revalidated.
    let mutable = [
        "/",
        "/tree/main",
        "/blob/main/README.md",
        "/raw/main/README.md",
        "/commits/main",
        "/commits/main/README.md",
        "/commits/main.atom",
        "/refs",
        "/tags.atom",
    ];
    let before: Vec<String> = mutable
        .iter()
        .map(|p| {
            let tag = etag(&env, p, "no-cache");
            assert_not_modified(&env, p, &tag);
            tag
        })
        .collect();
    // Query strings are part of the key.
    let plain = etag(&env, "/blob/main/README.md?plain=1", "no-cache");
    assert_ne!(plain, before[2]);
    // A list of tags, one matching.
    assert_not_modified_by(&env, "/", &format!("\"nope\", {}", before[0]), &before[0]);

    // A new commit changes every page that shows the branch.
    env.commit(&w, "README.md", "# changed\n", "Second commit");
    for (p, old) in mutable.iter().zip(&before) {
        let r = get_if(&env, p, old);
        assert_eq!(r.status(), 200, "{p}");
        assert_ne!(r.headers()[ETAG].to_str().unwrap(), old, "{p}");
    }

    // The description (`.git/description`) is shown in the header.
    let summary = etag(&env, "/", "no-cache");
    std::fs::write(w.join(".git/description"), "Hello\n").unwrap();
    let after_desc = etag(&env, "/", "no-cache");
    assert_ne!(after_desc, summary);
    assert!(get(&env, "/").text().unwrap().contains("Hello"));
    // Switching the checked-out branch changes HEAD, hence the default branch.
    env.git(&w, &["checkout", "-q", "-b", "other"]);
    assert_ne!(etag(&env, "/", "no-cache"), after_desc);

    // Errors and redirects carry no validator.
    for p in ["/tree/nope", "/nope", "/commits"] {
        let r = get(&env, p);
        assert_ne!(r.status(), 200, "{p}");
        assert!(!r.headers().contains_key(ETAG), "{p}");
    }
}

#[test]
fn error_pages() {
    let env = Env::new();
    let w = env.work_repo("foo", "main");
    let _server = env.serve(&w);

    // Unknown pages link back to the repository.
    for p in [
        "/nope",
        "/tree/nope",
        "/blob/main/missing.txt",
        "/favicon.ico",
    ] {
        let r = get(&env, p);
        assert_eq!(r.status(), 404, "{p}");
        assert!(
            r.headers()["content-type"]
                .to_str()
                .unwrap()
                .starts_with("text/html")
        );
        let body = r.text().unwrap();
        assert!(body.contains("Not found"), "{p}");
        assert!(
            body.contains("<a href=\"/\">Back to the repository</a>"),
            "{p}: {body}"
        );
    }
    let r = get(&env, "/tree/main//x");
    assert_eq!(r.status(), 400);
    assert!(r.text().unwrap().contains("Bad request"));
    // Security headers on error pages too.
    let r = get(&env, "/nope");
    assert!(r.headers().contains_key("content-security-policy"));
}

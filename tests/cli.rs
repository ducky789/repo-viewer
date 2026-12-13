//! Command line: repository discovery and options (SPEC §4, §5, §6).

mod common;

use std::process::Command;

use common::{BIN, Env, free_port, stderr, stdout, wait_for};
use reqwest::blocking::Client;
use reqwest::redirect::Policy;

fn client() -> Client {
    Client::builder().redirect(Policy::none()).build().unwrap()
}

fn page(url: &str) -> String {
    let r = client().get(url).send().unwrap();
    assert_eq!(r.status(), 200, "{url}");
    r.text().unwrap()
}

#[test]
fn serves_from_a_subdirectory() {
    let env = Env::new();
    let work = env.work_repo("proj", "main");
    env.commit(&work, "src/lib.rs", "pub fn f() {}\n", "Add lib");
    let _server = env.serve(&work.join("src"));
    // The whole repository, named after the work tree.
    let html = page(&env.http_url("/"));
    assert!(
        html.contains("<a class=\"name\" href=\"/\">proj</a>"),
        "{html}"
    );
    assert!(html.contains("href=\"/blob/main/README.md\""), "{html}");
}

#[test]
fn serves_a_bare_repository() {
    let env = Env::new();
    let work = env.work_repo("proj", "main");
    let bare = env.root.join("mirror.git");
    env.git(
        &env.root,
        &[
            "clone",
            "-q",
            "--bare",
            work.to_str().unwrap(),
            bare.to_str().unwrap(),
        ],
    );
    let _server = env.serve(&bare);
    let html = page(&env.http_url("/"));
    assert!(
        html.contains("<a class=\"name\" href=\"/\">mirror</a>"),
        "{html}"
    );
}

#[test]
fn serves_from_a_linked_worktree() {
    let env = Env::new();
    let work = env.work_repo("proj", "main");
    let linked = env.root.join("linked");
    env.git(
        &work,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "side",
            linked.to_str().unwrap(),
        ],
    );
    let _server = env.serve(&linked);
    let html = page(&env.http_url("/refs"));
    assert!(html.contains("href=\"/tree/main\""), "{html}");
    assert!(html.contains("href=\"/tree/side\""), "{html}");
}

#[test]
fn outside_a_repository_fails() {
    let env = Env::new();
    let dir = env.root.join("plain");
    std::fs::create_dir_all(&dir).unwrap();
    // GIT_CEILING_DIRECTORIES keeps git from finding a repository above the temp dir.
    let out = env
        .repo_viewer(&dir, &[])
        .env("GIT_CEILING_DIRECTORIES", &env.root)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", stdout(&out));
    assert!(
        stderr(&out).contains("is not inside a git repository"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn runs_with_defaults() {
    let env = Env::new();
    let work = env.work_repo("proj", "main");
    let port = free_port();
    let listen = format!("127.0.0.1:{port}");
    let mut cmd = Command::new(BIN);
    cmd.current_dir(&work)
        .env_remove("XDG_CACHE_HOME")
        .env("HOME", &env.home)
        .env("RUST_LOG", "warn")
        .args(["--listen", &listen]);
    let _server = wait_for(&mut cmd, port);
    // The base URL (absolute URLs in the feeds) defaults to the listen address.
    let feed = page(&format!("http://{listen}/tags.atom"));
    assert!(
        feed.contains(&format!("<id>http://{listen}/tags.atom</id>")),
        "{feed}"
    );
    // The default cache directory is under $HOME.
    page(&format!("http://{listen}/tree/main"));
    assert!(env.home.join(".cache/repo-viewer/last-commit").is_dir());
}

#[test]
fn all_interfaces_use_a_reachable_url() {
    let env = Env::new();
    let work = env.work_repo("proj", "main");
    let port = free_port();
    let mut cmd = Command::new(BIN);
    cmd.current_dir(&work)
        .env("HOME", &env.home)
        .env("RUST_LOG", "warn")
        .args(["--listen", &format!("0.0.0.0:{port}")])
        .args(["--cache-dir", env.cache_dir.to_str().unwrap()]);
    let _server = wait_for(&mut cmd, port);
    let feed = page(&format!("http://127.0.0.1:{port}/tags.atom"));
    let start = feed.find("<id>").unwrap();
    let url = &feed[start..start + 80];
    assert!(url.contains(&format!(":{port}/tags.atom</id>")), "{url}");
    assert!(!url.contains("0.0.0.0"), "{url}");
}

#[test]
fn prints_the_url_at_startup() {
    let env = Env::with_options(&["--base-url", "https://git.example.com/"]);
    let work = env.work_repo("proj", "main");
    let mut child = env
        .repo_viewer(&work, &[])
        .env("RUST_LOG", "warn")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    std::io::BufRead::read_line(
        &mut std::io::BufReader::new(child.stdout.as_mut().unwrap()),
        &mut line,
    )
    .unwrap();
    let _ = child.kill();
    let _ = child.wait();
    // Not a terminal: the URL only, without the QR code.
    assert_eq!(line, "repo-viewer: https://git.example.com/\n");
}

#[test]
fn invalid_options_exit_with_2() {
    let env = Env::new();
    let work = env.work_repo("proj", "main");
    for args in [
        &["--base-url", "ftp://x"][..],
        &["--timezone", "Nowhere/City"],
        &["--listen", "nowhere"],
        &["--config", "x.toml"],
        &["serve"],
    ] {
        let out = Command::new(BIN)
            .current_dir(&work)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(stderr(&out).starts_with("error: "), "{}", stderr(&out));
    }
}

#[test]
fn help() {
    let out = Command::new(BIN).arg("--help").output().unwrap();
    assert!(out.status.success());
    let text = stdout(&out);
    for option in [
        "--listen",
        "--base-url",
        "--name",
        "--timezone",
        "--cache-dir",
    ] {
        assert!(text.contains(option), "{text}");
    }
    assert!(!text.contains("--log-page-size"), "{text}");
}

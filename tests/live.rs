//! Live reload: `/events` reports repository changes (SPEC §8.17).

mod common;

use std::io::{BufRead, BufReader};
use std::time::Duration;

use common::Env;
use reqwest::blocking::Client;

/// The data of the next `state` event (keep-alive comments are skipped).
fn next_state(lines: &mut impl Iterator<Item = std::io::Result<String>>) -> String {
    let mut is_state = false;
    for line in lines {
        let line = line.unwrap();
        if line == "event: state" {
            is_state = true;
        } else if let Some(data) = line.strip_prefix("data: ")
            && is_state
        {
            return data.to_string();
        } else if line.is_empty() {
            is_state = false;
        }
    }
    panic!("event stream ended");
}

#[test]
fn reports_repository_changes() {
    let env = Env::new();
    let work = env.work_repo("proj", "main");
    let _server = env.serve(&work);
    let r = Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap()
        .get(env.http_url("/events"))
        .send()
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["content-type"], "text/event-stream");
    assert!(r.headers().get("content-encoding").is_none());
    let mut lines = BufReader::new(r).lines();

    let first = next_state(&mut lines);
    assert!(!first.is_empty());
    env.commit(&work, "README.md", "# changed\n", "Second commit");
    let second = next_state(&mut lines);
    assert_ne!(second, first);
    std::fs::write(work.join(".git/description"), "Hello\n").unwrap();
    let third = next_state(&mut lines);
    assert_ne!(third, second);
}

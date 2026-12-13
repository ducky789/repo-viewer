//! History pages: commit list, commit detail, .patch/.diff, refs and the
//! last commit per directory entry (SPEC §8.6.1, §8.9–§8.12, §19.2).

mod common;

use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

use common::Env;
use reqwest::blocking::{Client, Response};
use reqwest::redirect::Policy;

struct Fixture {
    env: Env,
    _server: common::Server,
    /// Commits oldest first: c1 add, c2 modify, c3 rename+chmod+binary, c4 delete, merge.
    c: Vec<String>,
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
}

fn fixture(options: &[&str]) -> Fixture {
    let env = Env::with_options(options);
    let w = env.init_repo("hist", "main", "sha1");
    let mut c = Vec::new();
    c.push(env.commit_files(
        &w,
        &[
            ("a.txt", b"one\ntwo\nthree\n"),
            ("old.txt", b"rename me\nplease\n"),
            ("gone.txt", b"bye\n"),
            ("dir/sub/x.txt", b"x\n"),
        ],
        "Add files\n\nSee https://example.com/issue/1 for details.",
        "2026-01-01T10:00:00Z",
    ));
    c.push(env.commit_files(
        &w,
        &[("a.txt", b"one\nTWO\nthree\n")],
        "Change a",
        "2026-01-02T10:00:00Z",
    ));
    env.git(&w, &["mv", "old.txt", "new.txt"]);
    std::fs::set_permissions(w.join("a.txt"), std::fs::Permissions::from_mode(0o755)).unwrap();
    c.push(env.commit_files(
        &w,
        &[("img.bin", b"\0\x01\x02")],
        "Rename, chmod, binary",
        "2026-01-02T12:00:00Z",
    ));
    std::fs::remove_file(w.join("gone.txt")).unwrap();
    c.push(env.commit_files(&w, &[], "Delete gone", "2026-01-03T10:00:00Z"));
    // A side branch merged back with --no-ff: the merge itself changes nothing new.
    env.git(&w, &["checkout", "-q", "-b", "feature/x"]);
    c.push(env.commit_files(
        &w,
        &[("dir/sub/x.txt", b"x2\n")],
        "Feature work",
        "2026-01-04T10:00:00Z",
    ));
    env.git(&w, &["checkout", "-q", "main"]);
    let out = std::process::Command::new("git")
        .current_dir(&w)
        .env("HOME", &env.home)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Merger")
        .env("GIT_AUTHOR_EMAIL", "m@example.com")
        .env("GIT_COMMITTER_NAME", "Other Committer")
        .env("GIT_COMMITTER_EMAIL", "o@example.com")
        .env("GIT_AUTHOR_DATE", "2026-01-05T10:00:00Z")
        .env("GIT_COMMITTER_DATE", "2026-01-05T11:00:00Z")
        .args(["merge", "-q", "--no-ff", "-m", "Merge feature", "feature/x"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    c.push(env.git(&w, &["rev-parse", "HEAD"]).trim().to_string());
    env.git(
        &w,
        &["tag", "-a", "v1.0", "-m", "First release\n\nNotes", &c[1]],
    );
    env.git(&w, &["tag", "light", &c[3]]);
    let server = env.serve(&w);
    Fixture {
        env,
        _server: server,
        c,
    }
}

#[test]
fn commit_list_pagination_and_path_history() {
    let f = fixture(&["--log-page-size", "2"]);
    let r = f.get("/commits");
    assert_eq!(r.status(), 302);
    assert_eq!(r.headers()["location"], "/commits/main");

    let p1 = f.page("/commits/main");
    assert!(p1.contains("Merge feature"));
    assert!(p1.contains("Feature work"));
    assert!(!p1.contains("Delete gone"));
    assert!(p1.contains("href=\"/commits/main?page=2\">Older"));
    assert!(p1.contains("<span class=\"btn disabled\">← Newer</span>"));
    assert!(p1.contains("Commits on <code class=\"pill pill-mono\">main</code>"));
    assert!(p1.contains(&format!("href=\"/tree/{}\"", f.c[5])));

    let p2 = f.page("/commits/main?page=2");
    assert!(p2.contains("Delete gone") && p2.contains("Rename, chmod, binary"));
    assert!(p2.contains("href=\"/commits/main\">← Newer"));
    let p3 = f.page("/commits/main?page=3");
    assert!(p3.contains("Change a") && p3.contains("Add files"));
    assert!(p3.contains("href=\"/commits/main?page=2\">← Newer"));
    assert!(p3.contains("<span class=\"btn disabled\">Older →</span>"));
    assert!(f.page("/commits/main?page=9").contains("No commits found."));
    assert_eq!(f.get("/commits/main?page=0").status(), 400);

    // Path history: only commits that changed the path; the merge is not listed.
    let h = f.page("/commits/main/dir/sub/x.txt");
    assert!(h.contains("Feature work") && h.contains("Add files"), "{h}");
    assert!(!h.contains("Merge feature"));
    let h = f.page("/commits/main/a.txt");
    assert!(h.contains("Change a") && h.contains("Rename, chmod, binary"));
    assert_eq!(f.get("/commits/main/nope.txt").status(), 404);
    // Branch with a slash.
    assert!(f.page("/commits/feature/x").contains("Feature work"));
}

#[test]
fn commit_page_and_raw_formats() {
    let f = fixture(&[]);
    let c3 = &f.c[2];
    let r = f.get(&format!("/commit/{}", &c3[..7]));
    assert_eq!(r.status(), 301);
    assert_eq!(r.headers()["location"], format!("/commit/{c3}"));
    let r = f.get(&format!("/commit/{}.patch", &c3[..8]));
    assert_eq!(r.headers()["location"], format!("/commit/{c3}.patch"));

    let h = f.page(&format!("/commit/{c3}"));
    assert!(h.contains("Rename, chmod, binary"));
    assert!(h.contains("old.txt → new.txt"), "{h}");
    assert!(h.contains("status-R"));
    assert!(h.contains("100644 → 100755"));
    assert!(h.contains("Binary file changed."));
    assert!(h.contains(&format!(
        "<dt>Parent</dt><dd><a class=\"mono\" href=\"/commit/{0}\">{0}</a><button",
        f.c[1]
    )));
    assert!(h.contains(&format!("href=\"/tree/{c3}\">")));
    assert!(h.contains("Browse files</a>"));
    assert!(h.contains(&format!("<dt>Commit</dt><dd class=\"mono\">{c3}<button")));
    // Change types are shown as Lucide icons; files fold with <details>.
    assert!(h.contains("title=\"Renamed\"><svg class=\"icon-svg\""));
    assert!(h.contains("<details class=\"diff-file\" id=\"diff-1\" open>"));

    let h = f.page(&format!("/commit/{}", f.c[1]));
    assert!(
        h.contains("<td class=\"lc\"><span class=\"sign\">-</span>two</td>"),
        "{h}"
    );
    assert!(h.contains("<td class=\"lc\"><span class=\"sign\">+</span>TWO</td>"));
    assert!(h.contains("@@ -1,3 +1,3 @@"));
    assert!(h.contains("1 changed file<"));
    assert!(h.contains(
        "<span class=\"pill pill-add\">+1</span><span class=\"pill pill-del\">−1</span>"
    ));

    // Root commit with linked URL in the body.
    let h = f.page(&format!("/commit/{}", f.c[0]));
    assert!(
        h.contains("<a href=\"https://example.com/issue/1\" rel=\"nofollow noopener noreferrer\">")
    );
    assert!(h.contains("status-A"));
    assert!(h.contains("4 changed files"));

    // Merge: compared with the first parent; committer differs from author.
    let h = f.page(&format!("/commit/{}", f.c[5]));
    assert!(h.contains("dir/sub/x.txt"));
    assert!(h.contains("<dt>Committer</dt><dd><span class=\"author\" title=\"Other Committer\">"));
    // Authors get their initial.
    assert!(
        h.contains("<span class=\"author-avatar author-initial\" aria-hidden=\"true\">O</span>")
    );
    assert_eq!(h.matches("<dt>Parent</dt>").count(), 2);
    assert_eq!(h.matches("<a class=\"mono\" href=\"/commit/").count(), 2);

    let h = f.page(&format!("/commit/{}", f.c[3]));
    assert!(h.contains("status-D") && h.contains("gone.txt"));

    let patch = f.page(&format!("/commit/{}.patch", f.c[1]));
    assert!(patch.starts_with(&format!("From {}", f.c[1])), "{patch}");
    assert!(patch.contains("Subject: [PATCH] Change a"));
    let diff = f.page(&format!("/commit/{c3}.diff"));
    assert!(diff.contains("rename from old.txt"));
    let root_diff = f.page(&format!("/commit/{}.diff", f.c[0]));
    assert!(root_diff.contains("new file mode"));
    assert_eq!(
        f.get(&format!("/commit/{c3}.diff")).headers()["content-type"],
        "text/plain; charset=utf-8"
    );

    assert_eq!(f.get("/commit/0000000").status(), 404);
    assert_eq!(f.get("/commit/xyz").status(), 404);
}

#[test]
fn diff_limits() {
    let f = fixture(&["--max-diff-files", "1"]);
    let h = f.page(&format!("/commit/{}", f.c[0]));
    assert!(h.contains("Diff too large. View the"));
    assert!(h.contains("1 changed file"));
}

#[test]
fn refs() {
    let f = fixture(&[]);
    let h = f.page("/refs");
    let main = h.find("href=\"/tree/main\"").unwrap();
    let feature = h.find("href=\"/tree/feature/x\"").unwrap();
    assert!(main < feature, "default branch first");
    assert!(h.contains("<span class=\"pill\">Default</span>"));
    assert!(h.contains("First release"));
    assert!(!h.contains("/archive/"));
    // Tags newest first: light (commit date 01-03) before v1.0 (tagger date of push time
    // is newer) — just check both are present.
    assert!(h.contains("href=\"/tree/light\""));

    assert_eq!(f.get("/archive/main.zip").status(), 404);
}

#[test]
fn last_commit_per_entry() {
    let f = fixture(&[]);
    let h = f.page("/tree/main");
    let row = |name: &str| {
        let start = h
            .find(&format!(">{name}<"))
            .unwrap_or_else(|| panic!("{name}"));
        h[start..].split("</li>").next().unwrap().to_string()
    };
    assert!(
        row("a.txt").contains("Rename, chmod, binary"),
        "{}",
        row("a.txt")
    );
    assert!(row("new.txt").contains("Rename, chmod, binary"));
    // The merge only brings in the feature commit: that commit is shown.
    assert!(
        row("dir/sub").contains("Feature work"),
        "{}",
        row("dir/sub")
    );
    assert!(!h.contains("still being computed"));

    let h = f.page("/tree/v1.0");
    assert!(h.contains("Change a"));
}

#[test]
fn last_commit_background_computation() {
    let f = fixture(&["--last-commit-sync-budget-ms", "0"]);
    let r = f.get("/tree/main");
    assert_eq!(r.headers()["cache-control"], "no-store");
    let h = r.text().unwrap();
    assert!(
        h.contains("Some commit information is still being computed. Reload the page to see it.")
    );
    assert!(h.contains("<span class=\"entry-time\">—</span>"));

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let r = f.get("/tree/main");
        let no_store = r
            .headers()
            .get("cache-control")
            .is_some_and(|v| v == "no-store");
        let h = r.text().unwrap();
        if !no_store && !h.contains("still being computed") {
            assert!(h.contains("Feature work"));
            break;
        }
        assert!(
            Instant::now() < deadline,
            "background computation did not finish"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    // The result is on disk, in one directory for the repository.
    let dirs: Vec<_> = std::fs::read_dir(f.env.cache_dir.join("last-commit"))
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(dirs.len(), 1);
    assert!(dirs[0].path().is_dir());
}

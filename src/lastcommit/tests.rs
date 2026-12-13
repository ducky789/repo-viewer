use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use super::*;

struct Repo {
    _dir: tempfile::TempDir,
    path: PathBuf,
    clock: std::cell::Cell<i64>,
}

impl Repo {
    fn new() -> Repo {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let r = Repo {
            _dir: dir,
            path,
            clock: std::cell::Cell::new(1_700_000_000),
        };
        r.git(&["init", "-q", "-b", "main"]);
        r
    }

    fn git(&self, args: &[&str]) -> String {
        let t = self.clock.get();
        self.clock.set(t + 60);
        let date = format!("@{t} +0000");
        let out = Command::new("git")
            .current_dir(&self.path)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", &self.path)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "T")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "T")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .env("GIT_AUTHOR_DATE", &date)
            .env("GIT_COMMITTER_DATE", &date)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    fn write(&self, file: &str, content: &str) {
        let p = self.path.join(file);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
    }

    fn commit(&self, msg: &str) -> String {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "--allow-empty", "-m", msg]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn open(&self) -> gix::Repository {
        crate::browse::open_path(Path::new(&self.path))
            .unwrap()
            .to_thread_local()
    }
}

fn id(hex: &str) -> gix::ObjectId {
    gix::ObjectId::from_hex(hex.as_bytes()).unwrap()
}

fn names(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn compute(
    repo: &gix::Repository,
    tip: &str,
    dir: &str,
    entries: &[&str],
) -> BTreeMap<String, String> {
    let mut r = DirResult::start(repo, id(tip)).unwrap();
    let done = r
        .run(
            repo,
            dir,
            &names(entries),
            Instant::now() + Duration::from_secs(30),
            50_000,
        )
        .unwrap();
    assert!(done);
    r.resolved
}

#[test]
fn linear_history_and_root_commit() {
    let r = Repo::new();
    r.write("a.txt", "1");
    r.write("b.txt", "1");
    let c1 = r.commit("c1");
    r.write("a.txt", "2");
    let c2 = r.commit("c2");
    r.write("dir/x", "x");
    let c3 = r.commit("c3");
    let res = compute(&r.open(), &c3, "", &["a.txt", "b.txt", "dir"]);
    assert_eq!(res["a.txt"], c2);
    assert_eq!(res["b.txt"], c1);
    assert_eq!(res["dir"], c3);
}

#[test]
fn merges_report_the_real_change() {
    let r = Repo::new();
    r.write("a", "1");
    r.write("b", "1");
    r.commit("base");
    r.git(&["checkout", "-q", "-b", "feature"]);
    r.write("b", "feature");
    let cf = r.commit("feature change");
    r.git(&["checkout", "-q", "main"]);
    r.write("a", "main");
    let cm = r.commit("main change");
    r.git(&["merge", "-q", "--no-ff", "-m", "merge", "feature"]);
    let merge = r.git(&["rev-parse", "HEAD"]);
    let res = compute(&r.open(), &merge, "", &["a", "b"]);
    assert_eq!(res["a"], cm);
    assert_eq!(res["b"], cf);
}

#[test]
fn delete_and_readd_mode_change_and_subdirectories() {
    let r = Repo::new();
    r.write("a", "1");
    r.write("b", "1");
    r.write("dir/sub/deep/x", "x");
    r.commit("c1");
    std::fs::remove_file(r.path.join("b")).unwrap();
    r.commit("delete b");
    r.write("b", "1");
    let readd = r.commit("re-add b");
    std::fs::set_permissions(r.path.join("a"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let chmod = r.commit("chmod a");
    r.write("dir/sub/deep/x", "y");
    let deep = r.commit("change deep");
    let repo = r.open();
    let res = compute(&repo, &deep, "", &["a", "b", "dir"]);
    assert_eq!(res["b"], readd);
    assert_eq!(res["a"], chmod);
    assert_eq!(
        res["dir"], deep,
        "chained directories are judged by the first component"
    );
    let res = compute(&repo, &deep, "dir/sub", &["deep"]);
    assert_eq!(res["deep"], deep);
}

#[test]
fn incremental_matches_full_and_force_push_is_detected() {
    let r = Repo::new();
    r.write("a", "1");
    r.write("b", "1");
    let c1 = r.commit("c1");
    r.write("a", "2");
    let t1 = r.commit("t1");
    let repo = r.open();
    let old = {
        let mut s = DirResult::start(&repo, id(&t1)).unwrap();
        assert!(
            s.run(
                &repo,
                "",
                &names(&["a", "b"]),
                Instant::now() + Duration::from_secs(5),
                1000
            )
            .unwrap()
        );
        s
    };
    r.write("c", "new");
    r.write("a", "3");
    let t2 = r.commit("t2");
    let repo = r.open();
    assert!(is_ancestor(&repo, id(&t1), id(&t2)));
    let mut inc = DirResult::start_incremental(&repo, id(&t2), &old).unwrap();
    assert!(
        inc.run(
            &repo,
            "",
            &names(&["a", "b", "c"]),
            Instant::now() + Duration::from_secs(5),
            1000
        )
        .unwrap()
    );
    assert_eq!(inc.resolved, compute(&repo, &t2, "", &["a", "b", "c"]));
    assert_eq!(inc.resolved["b"], c1);
    assert!(inc.scanned <= 1, "only the new commit is walked");

    // Rewritten history: the old tip is no longer an ancestor.
    r.git(&["reset", "-q", "--hard", &c1]);
    r.write("a", "other");
    let forced = r.commit("forced");
    let repo = r.open();
    assert!(!is_ancestor(&repo, id(&t2), id(&forced)));
}

#[test]
fn partial_runs_resume() {
    let r = Repo::new();
    r.write("a", "1");
    let c1 = r.commit("c1");
    for i in 0..20 {
        r.write("b", &i.to_string());
        r.commit("b");
    }
    let tip = r.git(&["rev-parse", "HEAD"]);
    let repo = r.open();
    let mut s = DirResult::start(&repo, id(&tip)).unwrap();
    // Deadline already passed: nothing is done, the walker is kept.
    assert!(
        !s.run(&repo, "", &names(&["a", "b"]), Instant::now(), 1000)
            .unwrap()
    );
    let json = serde_json::to_string(&s).unwrap();
    let mut s: DirResult = serde_json::from_str(&json).unwrap();
    assert!(
        s.run(
            &repo,
            "",
            &names(&["a", "b"]),
            Instant::now() + Duration::from_secs(5),
            1000
        )
        .unwrap()
    );
    assert_eq!(s.resolved["a"], c1);
    assert_eq!(s.resolved["b"], tip);

    // Commit limit: `a` stays unresolved.
    let mut s = DirResult::start(&repo, id(&tip)).unwrap();
    assert!(
        s.run(
            &repo,
            "",
            &names(&["a", "b"]),
            Instant::now() + Duration::from_secs(5),
            3
        )
        .unwrap()
    );
    assert!(!s.resolved.contains_key("a"));
    assert!(s.complete);
}

//! Language detection by GitHub Linguist (SPEC §8.6.2, §12.4): content
//! heuristics and `.gitattributes` overrides, as on GitHub.

mod common;

use common::Env;

#[test]
fn detects_languages_like_github() {
    let env = Env::new();
    let work = env.init_repo("proj", "main", "sha1");
    let gitattributes = "*.tpl linguist-language=Rust\ngen.go linguist-generated\n";
    let files: Vec<(&str, &[u8])> = vec![
        (".gitattributes", gitattributes.as_bytes()),
        ("page.tpl", b"fn main() {\n    let x = 1;\n}\n"),
        // `.h` is C, Objective-C or C++; Linguist's heuristics decide.
        (
            "x.h",
            b"#include <iostream>\nnamespace demo {\nclass A {};\n}\n",
        ),
        // No extension: the shebang decides.
        (
            "tool",
            b"#!/usr/bin/env python3\nimport sys\nprint(sys.argv)\n",
        ),
        ("gen.go", b"package main\n\nfunc main() {}\n"),
    ];
    env.commit_files(&work, &files, "Add files", "2024-01-01T00:00:00Z");
    let _server = env.serve(&work);
    let get = |path: &str| {
        reqwest::blocking::get(env.http_url(path))
            .unwrap()
            .text()
            .unwrap()
    };

    let html = get("/");
    let langs = &html[html.find("Languages</h2>").expect("languages")..];
    let langs = &langs[..langs.find("</section>").unwrap()];
    for lang in ["Rust", "C++", "Python"] {
        assert!(
            langs.contains(&format!(">{lang}</span>")),
            "{lang}: {langs}"
        );
    }
    // Generated files are not counted.
    assert!(!langs.contains(">Go</span>"), "{langs}");

    for path in ["/blob/main/page.tpl", "/blob/main/tool", "/blob/main/x.h"] {
        let html = get(path);
        assert!(html.contains("l-keyword"), "{path}: {html}");
    }
}

//! Lines of code: code lines only, without blank and comment lines, counted
//! with tokei (SPEC §8.6.2, §8.6.3).

use std::path::Path;
use std::sync::LazyLock;

use tokei::{Config, LanguageType};

static CONFIG: LazyLock<Config> = LazyLock::new(Config::default);

/// The tokei language of a file: from the language Linguist detected, else from
/// the file name, else from the content (shebang, mode line) as the highlighter
/// guesses it.
fn language_type(name: &str, text: &str, linguist: Option<&str>) -> Option<LanguageType> {
    if let Some(t) = linguist.and_then(|n| LanguageType::from_name(n).or_else(|| n.parse().ok())) {
        return Some(t);
    }
    // tokei reads a file without an extension for its shebang; under a NUL
    // directory that cannot be opened, so only the name is used.
    if let Some(t) = LanguageType::from_path(Path::new("\0").join(name), &CONFIG) {
        return Some(t);
    }
    let guessed = lumis::languages::Language::guess(Some(name), text);
    if guessed == lumis::languages::Language::PlainText {
        return None;
    }
    LanguageType::from_name(guessed.name()).or_else(|| guessed.name().parse().ok())
}

/// Code lines in the file `name` (the last path component) with content `data`.
/// `None` for binary files and Git LFS pointers. Text in a language tokei does
/// not know has no comments: every non-blank line is code. So is prose
/// (Markdown, plain text, reStructuredText), which tokei counts as comments or
/// blanks.
pub fn code_lines(name: &str, data: &[u8], linguist: Option<&str>) -> Option<u64> {
    use crate::browse::blob;
    if blob::is_binary(data) || blob::is_lfs_pointer(data) {
        return None;
    }
    let text = String::from_utf8_lossy(data);
    let non_blank = text.lines().filter(|l| !l.trim().is_empty()).count();
    let lines = match language_type(name, &text, linguist) {
        // Embedded languages (a script in HTML) are counted separately and
        // added; a line shared by both must count once.
        Some(t) if !t.is_literate() => {
            let stats = t.parse_from_str(&*text, &CONFIG).summarise();
            if stats.code + stats.comments == 0 {
                non_blank
            } else {
                stats.code.min(non_blank)
            }
        }
        _ => non_blank,
    };
    Some(lines as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_code_lines_only() {
        let rust =
            b"// comment\n\nfn main() {\n    /* block\n       comment */\n    let x = 1;\n}\n";
        assert_eq!(code_lines("main.rs", rust, None), Some(3));
        assert_eq!(code_lines("x.tpl", rust, Some("Rust")), Some(3));
        let py = b"#!/usr/bin/env python3\n# comment\nprint(1)\n\n";
        assert_eq!(code_lines("tool", py, None), Some(1));
        assert_eq!(code_lines("notes.unknownext", b"a\n\n b\n", None), Some(2));
        // Prose: every non-blank line.
        let md = b"# Title\n\nSome text.\n\n```rust\nfn main() {}\n```\n";
        assert_eq!(code_lines("README.md", md, None), Some(5));
        assert_eq!(code_lines("notes.txt", b"a\n\nb\n", None), Some(2));
        assert_eq!(
            code_lines("doc.rst", b"Title\n=====\n\nText.\n", None),
            Some(3)
        );
        assert_eq!(code_lines("a.bin", b"\0\x01", None), None);
        let html = b"<html><script>alert(1)</script></html>\n";
        assert_eq!(code_lines("index.html", html, None), Some(1));
        let lfs = b"version https://git-lfs.github.com/spec/v1\noid sha256:00\nsize 1\n";
        assert_eq!(code_lines("big.psd", lfs, None), None);
    }
}

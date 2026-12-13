//! Build script: generate the syntax highlighting theme CSS (SPEC §12.3), append it to
//! `static/style.css`, and compute content hashes for cache busting (SPEC §8.15).

use std::fmt::Write as _;
use std::path::Path;

use lumis_core::themes::{self, CssBuilder};
use sha2::{Digest, Sha256};

const LIGHT_THEME: &str = "github_light";
const DARK_THEME: &str = "github_dark";

fn theme_css(name: &str) -> String {
    let theme = themes::get(name).unwrap_or_else(|_| panic!("lumis theme {name} not found"));
    let css = CssBuilder::new(&theme)
        .container_selector(".hl")
        .layout(false)
        .build();
    without_container_background(&css)
}

/// Drop the theme's background from the `.hl` container rule, so highlighted code
/// sits on the same background as the rest of the page (SPEC §12.3).
fn without_container_background(css: &str) -> String {
    let start = css.find(".hl {").expect("theme CSS has a .hl rule");
    let end = start + css[start..].find('}').expect("closed .hl rule");
    let rule: String = css[start..end]
        .lines()
        .filter(|l| !l.trim_start().starts_with("background-color:"))
        .map(|l| format!("{l}\n"))
        .collect();
    assert!(rule.len() < end - start, "the .hl rule has no background-color");
    format!("{}{}{}", &css[..start], rule, &css[end..])
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Lucide SVGs (`static/icons/*.svg`) as minified `pub const NAME: &str` items,
/// sized by CSS instead of `width` / `height`.
fn icons_rs() -> String {
    let mut files: Vec<_> = std::fs::read_dir("static/icons")
        .expect("read static/icons")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "svg"))
        .collect();
    files.sort();
    let mut out = String::new();
    for f in files {
        let svg = std::fs::read_to_string(&f).unwrap();
        let mut min = svg.split_whitespace().collect::<Vec<_>>().join(" ");
        min = min.replace("> <", "><").replace(" />", "/>");
        for attr in [" width=\"24\"", " height=\"24\""] {
            min = min.replace(attr, "");
        }
        min = min.replacen(
            "<svg ",
            "<svg class=\"icon-svg\" aria-hidden=\"true\" focusable=\"false\" ",
            1,
        );
        assert!(!min.contains("<script"), "{}", f.display());
        let name = f
            .file_stem()
            .unwrap()
            .to_string_lossy()
            .to_uppercase()
            .replace('-', "_");
        let _ = writeln!(out, "pub const {name}: &str = {min:?};");
    }
    out
}

/// Fonts in `static/fonts/`, served as `/static/<file>` (SPEC §8.15).
const FONTS: &[&str] = &[
    "JetBrainsMono-Regular.woff2",
    "JetBrainsMono-Italic.woff2",
    "JetBrainsMono-Bold.woff2",
    "JetBrainsMono-BoldItalic.woff2",
];

fn main() {
    println!("cargo::rerun-if-changed=static/style.css");
    println!("cargo::rerun-if-changed=templates");
    println!("cargo::rerun-if-changed=src");
    println!("cargo::rerun-if-changed=static/icons");
    println!("cargo::rerun-if-changed=static/app.js");
    println!("cargo::rerun-if-changed=static/fonts");
    println!("cargo::rerun-if-changed=build.rs");

    let base = std::fs::read_to_string("static/style.css").expect("read static/style.css");
    let light = theme_css(LIGHT_THEME);
    let dark = theme_css(DARK_THEME);
    let highlight = format!(
        "/* Syntax highlighting: {LIGHT_THEME} */\n{light}\n\
         /* Syntax highlighting: {DARK_THEME} */\n@media (prefers-color-scheme: dark) {{\n{dark}}}\n"
    );
    let mut css = format!("{base}\n{highlight}");
    // Fonts: `/static/<file>` URLs in the CSS get the file's content hash.
    for font in FONTS {
        let data = std::fs::read(Path::new("static/fonts").join(font)).expect("read font");
        let hash = &hex(&Sha256::digest(&data))[..12];
        let url = format!("/static/{font}\")");
        assert!(css.contains(&url), "{font} is not used in style.css");
        css = css.replace(&url, &format!("/static/{font}?v={hash}\")"));
    }

    let out = std::env::var("OUT_DIR").unwrap();
    let out = Path::new(&out);
    std::fs::write(out.join("icons.rs"), icons_rs()).unwrap();
    std::fs::write(out.join("style.css"), &css).unwrap();

    let style_hash = hex(&Sha256::digest(css.as_bytes()))[..12].to_string();
    println!("cargo::rustc-env=REPO_VIEWER_STYLE_HASH={style_hash}");
    let script = std::fs::read("static/app.js").expect("read static/app.js");
    let script_hash = hex(&Sha256::digest(&script))[..12].to_string();
    println!("cargo::rustc-env=REPO_VIEWER_SCRIPT_HASH={script_hash}");

    // Build hash (part of every ETag, SPEC §15.3): changes whenever templates, CSS,
    // sources or the package version change.
    let mut h = Sha256::new();
    h.update(css.as_bytes());
    h.update(std::env::var("CARGO_PKG_VERSION").unwrap().as_bytes());
    let mut stack = vec![
        Path::new("templates").to_path_buf(),
        Path::new("src").to_path_buf(),
    ];
    let mut files = Vec::new();
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p)
            } else {
                files.push(p)
            }
        }
    }
    // Dependency versions (e.g. the highlighter) also change the output.
    println!("cargo::rerun-if-changed=Cargo.lock");
    files.push(Path::new("Cargo.lock").to_path_buf());
    files.push(Path::new("static/app.js").to_path_buf());
    files.sort();
    for f in files {
        h.update(f.to_string_lossy().as_bytes());
        h.update(std::fs::read(&f).unwrap());
    }
    println!(
        "cargo::rustc-env=REPO_VIEWER_BUILD_HASH={}",
        &hex(&h.finalize())[..16]
    );
}

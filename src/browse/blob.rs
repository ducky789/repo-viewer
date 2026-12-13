//! Blob content classification (SPEC §8.7, §8.8).

use super::{BrowseError, Result};

const LFS_PREFIX: &[u8] = b"version https://git-lfs.github.com/spec/v1";
const IMAGE_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "avif", "bmp", "ico", "svg",
];
const MARKDOWN_EXTENSIONS: &[&str] = &["md", "markdown", "mkd", "mdown"];

pub fn read(repo: &gix::Repository, id: gix::ObjectId) -> Result<Vec<u8>> {
    let mut blob = repo.find_blob(id).map_err(BrowseError::git)?;
    Ok(blob.take_data())
}

pub fn size(repo: &gix::Repository, id: gix::ObjectId) -> Result<u64> {
    Ok(repo.find_header(id).map_err(BrowseError::git)?.size())
}

/// Same rule as git: a NUL byte in the first 8000 bytes.
pub fn is_binary(data: &[u8]) -> bool {
    data[..data.len().min(8000)].contains(&0)
}

pub fn is_lfs_pointer(data: &[u8]) -> bool {
    data.len() <= 1024 && data.starts_with(LFS_PREFIX)
}

/// Lower-case extension of the last path component.
pub fn extension(path: &str) -> Option<String> {
    let name = path.rsplit('/').next()?;
    let (stem, ext) = name.rsplit_once('.')?;
    if stem.is_empty() {
        return None;
    }
    Some(ext.to_ascii_lowercase())
}

pub fn is_image(path: &str) -> bool {
    extension(path).is_some_and(|e| IMAGE_EXTENSIONS.contains(&e.as_str()))
}

pub fn is_markdown(path: &str) -> bool {
    extension(path).is_some_and(|e| MARKDOWN_EXTENSIONS.contains(&e.as_str()))
}

/// `Content-Type` for `/raw` (never `text/html`).
pub fn raw_content_type(path: &str, data: &[u8]) -> &'static str {
    match extension(path).as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("avif") => "image/avif",
        Some("bmp") => "image/bmp",
        Some("ico") => "image/x-icon",
        Some("svg") => "image/svg+xml",
        _ if !is_binary(data) => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classification() {
        assert!(is_binary(b"abc\0def"));
        assert!(!is_binary(b"plain text"));
        let mut late_nul = vec![b'a'; 9000];
        late_nul[8500] = 0;
        assert!(!is_binary(&late_nul));

        assert!(is_lfs_pointer(
            b"version https://git-lfs.github.com/spec/v1\noid sha256:abc\nsize 12\n"
        ));
        assert!(!is_lfs_pointer(b"version 1"));
        let mut big = LFS_PREFIX.to_vec();
        big.extend(vec![b'x'; 2000]);
        assert!(!is_lfs_pointer(&big));

        assert!(is_image("a/b/Logo.PNG"));
        assert!(!is_image("a.png/readme"));
        assert!(is_markdown("README.md"));
        assert!(!is_markdown(".md"));
        assert_eq!(extension("Makefile"), None);
        assert_eq!(extension("x.tar.gz").as_deref(), Some("gz"));

        assert_eq!(
            raw_content_type("index.html", b"<html>"),
            "text/plain; charset=utf-8"
        );
        assert_eq!(raw_content_type("a.svg", b"<svg>"), "image/svg+xml");
        assert_eq!(
            raw_content_type("a.bin", b"\0\x01"),
            "application/octet-stream"
        );
    }
}

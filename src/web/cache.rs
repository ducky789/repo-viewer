//! HTTP caching: `ETag`, `Cache-Control` and `304 Not Modified` (SPEC §15.3).
//!
//! Handlers compute a [`Validator`] from cheap inputs (resolved commit, ref state,
//! file metadata) *before* rendering, so a matching `If-None-Match` skips page
//! generation entirely.

use std::os::unix::fs::MetadataExt;
use std::path::Path;

use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use sha2::{Digest, Sha256};

/// Changes whenever templates, CSS, sources or the package version change.
pub const BUILD_HASH: &str = env!("REPO_VIEWER_BUILD_HASH");

/// Pages whose content is fixed by a full commit hash in the URL.
const IMMUTABLE: &str = "public, max-age=86400";
/// Pages that depend on refs or other mutable state: always revalidate.
const REVALIDATE: &str = "no-cache";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    Immutable,
    Revalidate,
}

/// Builds a validator from the parts that determine a response.
pub struct KeyBuilder {
    hasher: Sha256,
    policy: Policy,
}

impl KeyBuilder {
    /// `seed` identifies the build and configuration (see [`seed`]).
    pub fn new(seed: &str, policy: Policy) -> KeyBuilder {
        let mut hasher = Sha256::new();
        hasher.update(seed.as_bytes());
        KeyBuilder { hasher, policy }
    }

    /// Add one part. Parts are length-prefixed, so boundaries cannot be confused.
    pub fn part(mut self, bytes: impl AsRef<[u8]>) -> KeyBuilder {
        self.add(bytes.as_ref());
        self
    }

    pub fn add(&mut self, bytes: &[u8]) {
        self.hasher.update((bytes.len() as u64).to_le_bytes());
        self.hasher.update(bytes);
    }

    pub fn finish(self) -> Validator {
        let digest = self.hasher.finalize();
        let hex: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
        // Weak: the body may be served with different content encodings.
        Validator {
            etag: format!("W/\"{hex}\""),
            policy: self.policy,
        }
    }
}

/// The `ETag` and `Cache-Control` of a response.
#[derive(Debug, Clone)]
pub struct Validator {
    etag: String,
    policy: Policy,
}

impl Validator {
    pub fn etag(&self) -> &str {
        &self.etag
    }

    fn cache_control(&self) -> &'static str {
        match self.policy {
            Policy::Immutable => IMMUTABLE,
            Policy::Revalidate => REVALIDATE,
        }
    }

    /// `304` if the request's `If-None-Match` already holds this version.
    pub fn not_modified(&self, if_none_match: Option<&HeaderValue>) -> Option<Response> {
        let inm = if_none_match?.to_str().ok()?;
        if !etag_matches(inm, &self.etag) {
            return None;
        }
        let mut resp = StatusCode::NOT_MODIFIED.into_response();
        self.set_headers(resp.headers_mut());
        Some(resp)
    }

    /// Add the headers to a successful response. Other responses (redirects,
    /// errors) and responses that opted out (`no-store`) are left alone.
    pub fn apply(&self, mut resp: Response) -> Response {
        if resp.status() == StatusCode::OK && !resp.headers().contains_key(header::CACHE_CONTROL) {
            self.set_headers(resp.headers_mut());
        }
        resp
    }

    fn set_headers(&self, h: &mut HeaderMap) {
        if let Ok(v) = HeaderValue::from_str(&self.etag) {
            h.insert(header::ETAG, v);
        }
        h.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(self.cache_control()),
        );
    }
}

/// Weak comparison of `If-None-Match` (a list of entity tags, or `*`) with `etag`.
pub fn etag_matches(if_none_match: &str, etag: &str) -> bool {
    let opaque = |t: &str| t.trim().trim_start_matches("W/").to_string();
    let want = opaque(etag);
    if_none_match
        .split(',')
        .map(str::trim)
        .any(|t| t == "*" || opaque(t) == want)
}

/// Build, configuration and repository identity: every ETag starts from this.
pub fn seed(config: &crate::config::Config, repo: &super::Repo) -> String {
    let digest = Sha256::new()
        .chain_update(BUILD_HASH.as_bytes())
        .chain_update(format!("{config:?}").as_bytes())
        .chain_update(format!("{repo:?}").as_bytes())
        .finalize();
    digest[..16].iter().map(|b| format!("{b:02x}")).collect()
}

/// Add the identity of a file (or its absence) to the key.
fn add_file(key: &mut KeyBuilder, path: &Path) {
    match std::fs::metadata(path) {
        Ok(m) => {
            let mtime = m.modified().ok().and_then(|t| {
                t.duration_since(std::time::UNIX_EPOCH)
                    .ok()
                    .map(|d| d.as_nanos())
            });
            key.add(format!("{}:{}:{}:{mtime:?}", path.display(), m.ino(), m.len()).as_bytes());
        }
        Err(_) => key.add(format!("{}:-", path.display()).as_bytes()),
    }
}

/// Mutable state of a repository shown on its pages: every ref and its target,
/// `HEAD` and the description.
pub fn add_repo_state(
    key: &mut KeyBuilder,
    repo: &gix::Repository,
    repo_path: &Path,
) -> anyhow::Result<()> {
    if let Ok(Some(head)) = repo.head_name() {
        key.add(head.as_bstr());
    }
    let platform = repo.references()?;
    let mut refs = Vec::new();
    for r in platform.all()? {
        let Ok(r) = r else { continue };
        let target = match r.target() {
            gix::refs::TargetRef::Object(id) => id.to_string(),
            gix::refs::TargetRef::Symbolic(name) => format!("-> {}", name.as_bstr()),
        };
        refs.push(format!("{} {target}", r.name().as_bstr()));
    }
    // Loose refs come before packed ones; sort for a stable key.
    refs.sort();
    for r in &refs {
        key.add(r.as_bytes());
    }
    add_file(key, &repo_path.join("description"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching() {
        assert!(etag_matches("W/\"abc\"", "W/\"abc\""));
        assert!(etag_matches("\"abc\"", "W/\"abc\""));
        assert!(etag_matches("\"x\", W/\"abc\"", "W/\"abc\""));
        assert!(etag_matches("*", "W/\"abc\""));
        assert!(!etag_matches("W/\"abd\"", "W/\"abc\""));
        assert!(!etag_matches("", "W/\"abc\""));
    }

    #[test]
    fn parts_are_delimited() {
        let a = KeyBuilder::new("s", Policy::Revalidate)
            .part("ab")
            .part("c")
            .finish();
        let b = KeyBuilder::new("s", Policy::Revalidate)
            .part("a")
            .part("bc")
            .finish();
        assert_ne!(a.etag(), b.etag());
    }

    #[test]
    fn not_modified_response() {
        let v = KeyBuilder::new("s", Policy::Immutable).part("x").finish();
        let inm = HeaderValue::from_str(v.etag()).unwrap();
        let r = v.not_modified(Some(&inm)).unwrap();
        assert_eq!(r.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(r.headers()[header::CACHE_CONTROL], IMMUTABLE);
        assert!(v.not_modified(None).is_none());
        // no-store responses keep their header and get no ETag.
        let mut resp = "x".into_response();
        resp.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        let resp = v.apply(resp);
        assert!(!resp.headers().contains_key(header::ETAG));
    }
}

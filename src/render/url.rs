//! URL building and percent-encoding.

use std::fmt::Write as _;

fn is_path_safe(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"-._~!$'()*+,;=:@".contains(&b)
}

fn encode_with(s: &str, safe: impl Fn(u8) -> bool) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if safe(b) {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// Percent-encode a path, keeping `/` separators.
pub fn encode_path(s: &str) -> String {
    encode_with(s, |b| b == b'/' || is_path_safe(b))
}

/// Percent-encode a URL fragment.
pub fn encode_fragment(s: &str) -> String {
    encode_with(s, |b| {
        b.is_ascii_alphanumeric() || b"-._~".contains(&b) || b >= 0x80
    })
}

/// Percent-decode (invalid escapes are kept; invalid UTF-8 is replaced).
pub fn decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push(h << 4 | l);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// `/{view}/{rev}[/{path}]`
pub fn repo_path(view: &str, rev: &str, path: &str) -> String {
    let mut s = format!("/{view}/{}", encode_path(rev));
    if !path.is_empty() {
        s.push('/');
        s.push_str(&encode_path(path));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoding() {
        assert_eq!(encode_path("a b#?%"), "a%20b%23%3F%25");
        assert_eq!(encode_path("src/my file.rs"), "src/my%20file.rs");
        assert_eq!(decode("a%20b%2fc%zz%"), "a b/c%zz%");
        assert_eq!(decode("%E6%97%A5"), "日");
        assert_eq!(
            repo_path("tree", "feature/x", "a b"),
            "/tree/feature/x/a%20b"
        );
        assert_eq!(repo_path("tree", "main", ""), "/tree/main");
    }
}

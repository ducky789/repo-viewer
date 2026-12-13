//! Lucide icons (ISC), inlined as SVG (SPEC §8.2). The SVG files live in
//! `static/icons/`; build.rs minifies them into `icons.rs`.

include!(concat!(env!("OUT_DIR"), "/icons.rs"));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minified() {
        for icon in [FOLDER, FILE, FILE_SYMLINK, FOLDER_GIT_2, CORNER_LEFT_UP] {
            assert!(icon.starts_with("<svg class=\"icon-svg\" aria-hidden=\"true\""));
            assert!(!icon.contains('\n'));
            assert!(!icon.contains("width=\"24\""));
        }
    }
}

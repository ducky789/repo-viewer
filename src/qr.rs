//! The startup banner: the URL of the site and its QR code (SPEC §6.1).

use std::io::{IsTerminal, Write};

use qrcode::{Color, QrCode};

/// Print the URL, and on a terminal also its QR code, to standard output.
pub fn print_banner(url: &str) {
    let mut out = std::io::stdout().lock();
    let qr = if out.is_terminal() { render(url) } else { None };
    let _ = writeln!(out, "repo-viewer: {url}");
    if let Some(qr) = qr {
        let _ = write!(out, "{qr}");
    }
    let _ = out.flush();
}

/// The QR code of `text` as terminal text: two modules per character cell with
/// half blocks, black on white (set explicitly so that dark terminal themes do
/// not invert it), with a 4-module quiet zone.
pub fn render(text: &str) -> Option<String> {
    const QUIET: usize = 4;
    let code = QrCode::new(text.as_bytes()).ok()?;
    let width = code.width();
    let colors = code.to_colors();
    let size = width + 2 * QUIET;
    let dark = |x: usize, y: usize| {
        x >= QUIET
            && y >= QUIET
            && x < QUIET + width
            && y < QUIET + width
            && colors[(y - QUIET) * width + (x - QUIET)] == Color::Dark
    };
    let mut s = String::new();
    for y in (0..size).step_by(2) {
        s.push_str("\x1b[30;107m");
        for x in 0..size {
            let top = dark(x, y);
            let bottom = y + 1 < size && dark(x, y + 1);
            s.push(match (top, bottom) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            });
        }
        s.push_str("\x1b[0m\n");
    }
    Some(s)
}

#[cfg(test)]
mod tests {
    #[test]
    fn renders_a_square() {
        let s = super::render("http://192.168.1.2:3000/").unwrap();
        let lines: Vec<&str> = s.lines().collect();
        // Version 2 (25 modules) + quiet zone: 33 columns, 17 rows.
        assert_eq!(lines.len(), 17);
        let cells = lines[0]
            .trim_start_matches("\x1b[30;107m")
            .trim_end_matches("\x1b[0m");
        assert_eq!(cells.chars().count(), 33);
        assert!(s.contains('█'));
    }
}

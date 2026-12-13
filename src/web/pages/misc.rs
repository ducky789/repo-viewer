//! `/healthz`, `/robots.txt` and static files (SPEC §8.3, §8.14, §8.15).

use axum::extract::{Path, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};

use crate::error::WebError;
use crate::web::AppState;

const TEXT: (header::HeaderName, &str) = (header::CONTENT_TYPE, "text/plain; charset=utf-8");

pub async fn healthz() -> impl IntoResponse {
    ([TEXT], "ok")
}

pub fn robots_txt(disallow_heavy_pages: bool) -> &'static str {
    if disallow_heavy_pages {
        "User-agent: *\n\
         Disallow: /commit/\n\
         Disallow: /commits/\n\
         Disallow: /raw/\n"
    } else {
        "User-agent: *\nAllow: /\n"
    }
}

pub async fn robots(State(state): State<AppState>) -> impl IntoResponse {
    ([TEXT], robots_txt(state.config.robots.disallow_heavy_pages))
}

const STYLE_CSS: &str = include_str!(concat!(env!("OUT_DIR"), "/style.css"));
const APP_JS: &str = include_str!("../../../static/app.js");

const JETBRAINS_MONO_REGULAR: &[u8] =
    include_bytes!("../../../static/fonts/JetBrainsMono-Regular.woff2");
const JETBRAINS_MONO_ITALIC: &[u8] =
    include_bytes!("../../../static/fonts/JetBrainsMono-Italic.woff2");
const JETBRAINS_MONO_BOLD: &[u8] = include_bytes!("../../../static/fonts/JetBrainsMono-Bold.woff2");
const JETBRAINS_MONO_BOLD_ITALIC: &[u8] =
    include_bytes!("../../../static/fonts/JetBrainsMono-BoldItalic.woff2");

fn font(data: &'static [u8]) -> Response {
    ([(header::CONTENT_TYPE, "font/woff2"), IMMUTABLE], data).into_response()
}

const IMMUTABLE: (header::HeaderName, &str) =
    (header::CACHE_CONTROL, "public, max-age=31536000, immutable");

/// `GET /static/{file}` (SPEC §8.15). The URL carries a content hash, so the
/// response can be cached forever.
pub async fn static_file(Path(file): Path<String>) -> Result<Response, WebError> {
    match file.as_str() {
        "style.css" => Ok((
            [(header::CONTENT_TYPE, "text/css; charset=utf-8"), IMMUTABLE],
            STYLE_CSS,
        )
            .into_response()),
        "app.js" => Ok((
            [
                (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
                IMMUTABLE,
            ],
            APP_JS,
        )
            .into_response()),
        "JetBrainsMono-Regular.woff2" => Ok(font(JETBRAINS_MONO_REGULAR)),
        "JetBrainsMono-Italic.woff2" => Ok(font(JETBRAINS_MONO_ITALIC)),
        "JetBrainsMono-Bold.woff2" => Ok(font(JETBRAINS_MONO_BOLD)),
        "JetBrainsMono-BoldItalic.woff2" => Ok(font(JETBRAINS_MONO_BOLD_ITALIC)),
        _ => Err(WebError::NotFound),
    }
}

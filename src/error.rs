//! HTTP error responses (SPEC §8.16).

use std::sync::OnceLock;

use askama::Template;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

use crate::web::pages::common::{Layout, SCRIPT_HASH, STYLE_HASH};

/// Site name for error pages (set once when the server starts).
pub static SITE_NAME: OnceLock<String> = OnceLock::new();

#[derive(Debug, thiserror::Error)]
pub enum WebError {
    #[error("Bad request")]
    BadRequest,
    #[error("Not found")]
    NotFound,
    #[error("Server is busy. Please try again later.")]
    Busy,
    #[error("Internal server error")]
    Internal(#[source] anyhow::Error),
}

#[derive(Template)]
#[template(path = "error.html")]
struct ErrorPage {
    l: Layout,
    message: String,
}

impl WebError {
    pub fn internal(e: impl Into<anyhow::Error>) -> WebError {
        WebError::Internal(e.into())
    }

    fn status(&self) -> StatusCode {
        match self {
            WebError::BadRequest => StatusCode::BAD_REQUEST,
            WebError::NotFound => StatusCode::NOT_FOUND,
            WebError::Busy => StatusCode::SERVICE_UNAVAILABLE,
            WebError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    fn html_page(&self) -> Option<String> {
        if !matches!(
            self,
            WebError::BadRequest | WebError::NotFound | WebError::Internal(_)
        ) {
            return None;
        }
        let site_name = SITE_NAME
            .get()
            .cloned()
            .unwrap_or_else(|| "repo-viewer".into());
        let message = self.to_string();
        ErrorPage {
            l: Layout {
                title: message.clone(),
                site_name,
                style_url: format!("/static/style.css?v={STYLE_HASH}"),
                script_url: format!("/static/app.js?v={SCRIPT_HASH}"),
                repo: None,
                feeds: Vec::new(),
            },
            message,
        }
        .render()
        .ok()
    }
}

impl From<crate::gitproc::limiter::Busy> for WebError {
    fn from(_: crate::gitproc::limiter::Busy) -> WebError {
        WebError::Busy
    }
}

impl IntoResponse for WebError {
    fn into_response(self) -> Response {
        if let WebError::Internal(e) = &self {
            tracing::error!(error = format!("{e:#}"), "internal error");
        }
        let status = self.status();
        let mut resp = match self.html_page() {
            Some(page) => (
                status,
                [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                page,
            )
                .into_response(),
            None => (
                status,
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                format!("{self}\n"),
            )
                .into_response(),
        };
        if status == StatusCode::SERVICE_UNAVAILABLE {
            resp.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("10"));
        }
        resp
    }
}

//! Streaming the output of a git subprocess as an HTTP response (SPEC §9.4).
//! Used by `.patch` and `.diff`.

use std::process::Stdio;
use std::time::Duration;

use axum::body::Body;
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::response::Response;
use bytes::Bytes;
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;
use tokio::time::Instant;

use super::AppState;
use crate::error::WebError;

const CHUNK: usize = 64 * 1024;

/// Run `cmd` under the concurrency limit and stream its stdout. If git fails before
/// producing output, the request fails with 500 instead.
pub async fn stream(
    state: &AppState,
    mut cmd: tokio::process::Command,
    headers: Vec<(HeaderName, String)>,
) -> Result<Response, WebError> {
    let permit = state.limiter.acquire().await?;
    let deadline = Instant::now() + Duration::from_secs(state.config.git.timeout_secs);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(WebError::internal)?;
    let mut stdout = child.stdout.take().expect("piped");
    let mut stderr = child.stderr.take().expect("piped");
    tokio::spawn(async move {
        let mut buf = Vec::new();
        let _ = stderr.read_to_end(&mut buf).await;
        let text = String::from_utf8_lossy(&buf);
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            tracing::warn!("git: {line}");
        }
    });

    let mut first = vec![0u8; CHUNK];
    let n = tokio::select! {
        n = stdout.read(&mut first) => n.map_err(WebError::internal)?,
        _ = tokio::time::sleep_until(deadline) => {
            return Err(WebError::internal(anyhow::anyhow!("git timed out")));
        }
    };
    if n == 0 {
        let status = child.wait().await.map_err(WebError::internal)?;
        if !status.success() {
            return Err(WebError::internal(anyhow::anyhow!(
                "git exited with {status}"
            )));
        }
    }
    first.truncate(n);

    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(4);
    tokio::spawn(async move {
        let _permit = permit;
        let mut child = child;
        if !first.is_empty() && tx.send(Ok(Bytes::from(first))).await.is_err() {
            return;
        }
        if n == 0 {
            return;
        }
        let mut buf = vec![0u8; CHUNK];
        loop {
            tokio::select! {
                r = stdout.read(&mut buf) => match r {
                    Ok(0) => break,
                    Ok(k) => {
                        if tx.send(Ok(Bytes::copy_from_slice(&buf[..k]))).await.is_err() {
                            return;
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e)).await;
                        return;
                    }
                },
                _ = tokio::time::sleep_until(deadline) => {
                    tracing::warn!("git timed out; killed");
                    let _ = child.kill().await;
                    let _ = tx.send(Err(std::io::Error::other("timeout"))).await;
                    return;
                }
            }
        }
        if let Ok(s) = child.wait().await
            && !s.success()
        {
            tracing::warn!("git exited with {s}");
        }
    });

    let mut resp = Response::new(Body::from_stream(
        tokio_stream::wrappers::ReceiverStream::new(rx),
    ));
    *resp.status_mut() = StatusCode::OK;
    for (name, value) in headers {
        if let Ok(v) = HeaderValue::from_str(&value) {
            resp.headers_mut().insert(name, v);
        }
    }
    Ok(resp)
}

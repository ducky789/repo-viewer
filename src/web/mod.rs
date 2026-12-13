//! HTTP server: router, middleware and graceful shutdown (SPEC §6.1, §8).

pub mod cache;
pub mod gitstream;
pub mod headers;
pub mod live;
pub mod pages;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::Request;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use tower_http::compression::CompressionLayer;
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::TraceLayer;

use crate::browse::RepoCache;
use crate::browse::languages::LanguageBytes;
use crate::lastcommit::LastCommits;
use crate::render::linguist::Linguist;

use crate::config::Config;
use crate::error::WebError;
use crate::gitproc::limiter::Limiter;
use crate::gitproc::{Git, MIN_VERSION};

/// How long in-flight requests may run after a shutdown signal.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(30);

/// The repository being served: the one repo-viewer was started in (SPEC §4).
#[derive(Debug, Clone)]
pub struct Repo {
    /// Display name: the work tree's directory name (bare: without `.git`).
    pub name: String,
    /// Absolute path of the (common) git directory.
    pub git_dir: PathBuf,
}

impl Repo {
    /// Find the repository containing `cwd`, as git itself would.
    pub fn discover(git: &Git, cwd: &Path) -> anyhow::Result<Repo> {
        let version = git
            .version()
            .map_err(|e| anyhow::anyhow!("cannot run git: {e}"))?;
        if version < MIN_VERSION {
            anyhow::bail!("git {version} is too old; {MIN_VERSION} or later is required");
        }
        let rev_parse = |args: &[&str]| -> anyhow::Result<String> {
            let out = git
                .command()
                .current_dir(cwd)
                .arg("rev-parse")
                .args(args)
                .output()?;
            if !out.status.success() {
                anyhow::bail!(
                    "{} is not inside a git repository: {}",
                    cwd.display(),
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
            Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
        };
        // The common directory: in a linked worktree, the main repository's.
        let git_dir = PathBuf::from(rev_parse(&["--path-format=absolute", "--git-common-dir"])?);
        let git_dir = git_dir.canonicalize().unwrap_or(git_dir);
        let name_dir = if rev_parse(&["--is-bare-repository"])? == "true" {
            git_dir.clone()
        } else {
            PathBuf::from(rev_parse(&["--show-toplevel"])?)
        };
        let name = name_dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .map(|n| n.strip_suffix(".git").map(str::to_string).unwrap_or(n))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "repository".into());
        Ok(Repo { name, git_dir })
    }
}

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub repo: Arc<Repo>,
    pub git: Git,
    pub limiter: Limiter,
    pub repos: Arc<RepoCache>,
    pub lastcommit: Arc<LastCommits>,
    /// Build and configuration identity for ETags (SPEC §15.3).
    pub etag_seed: Arc<str>,
    /// Language breakdown per commit; commits are immutable (SPEC §8.6.2).
    pub languages: moka::sync::Cache<gix::ObjectId, Arc<Vec<LanguageBytes>>>,
    /// Lines of code per (blob, file name and language) (SPEC §8.6.3).
    pub code_lines: moka::sync::Cache<(gix::ObjectId, String), Option<u64>>,
    /// Repository change notifications for open pages (SPEC §8.17).
    pub live: Arc<live::Live>,
    /// GitHub Linguist for this repository (SPEC §8.6.2, §12.4).
    pub linguist: Arc<Linguist>,
}

impl AppState {
    pub fn new(config: Config, repo: Repo) -> AppState {
        let git = Git::new(&config);
        let limiter = Limiter::new(config.git.max_concurrent as usize);
        let repos = Arc::new(RepoCache::default());
        let lastcommit = Arc::new(LastCommits::new(&config, &repo, repos.clone()));
        let etag_seed = cache::seed(&config, &repo).into();
        let languages = moka::sync::Cache::new(1000);
        let linguist = Arc::new(Linguist::new(repo.git_dir.clone()));
        AppState {
            config: Arc::new(config),
            repo: Arc::new(repo),
            git,
            limiter,
            repos,
            lastcommit,
            etag_seed,
            languages,
            code_lines: moka::sync::Cache::new(100_000),
            live: Arc::default(),
            linguist,
        }
    }
}

pub fn router(state: AppState) -> Router {
    // HTML and text pages: compressed and bounded by the page timeout (SPEC §9.3).
    let pages = Router::new()
        .route("/", get(pages::repo::summary))
        .route("/tree/{*rest}", get(pages::repo::tree))
        .route("/blob/{*rest}", get(pages::repo::blob_page))
        .route("/raw/{*rest}", get(pages::repo::raw))
        .route("/commits", get(pages::history::commits_default))
        .route("/commits/{*rest}", get(pages::history::commits))
        .route("/commit/{*rest}", get(pages::history::commit_page))
        .route("/refs", get(pages::history::refs_page))
        .route("/tags.atom", get(pages::feed::tags))
        .route("/static/{file}", get(pages::misc::static_file))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::SERVICE_UNAVAILABLE,
            Duration::from_secs(state.config.server.request_timeout_secs),
        ))
        .layer(axum::middleware::map_response(busy_page))
        .layer(CompressionLayer::new());

    let app = Router::new()
        .route("/healthz", get(pages::misc::healthz))
        .route("/robots.txt", get(pages::misc::robots))
        // A long-lived stream: neither compressed nor bounded by the page timeout.
        .route("/events", get(live::events))
        .merge(pages)
        .fallback(fallback);
    headers::apply(app)
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(|req: &Request| {
                    let forwarded = req
                        .headers()
                        .get("x-forwarded-for")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|v| v.split(',').next())
                        .map(|v| v.trim().to_string())
                        .unwrap_or_default();
                    tracing::info_span!(
                        "request",
                        method = %req.method(),
                        path = %req.uri().path(),
                        client = %forwarded,
                    )
                })
                .on_response(
                    |resp: &Response, latency: Duration, _span: &tracing::Span| {
                        use axum::body::HttpBody as _;
                        // Streaming bodies (patches) have no known size.
                        let size = resp
                            .body()
                            .size_hint()
                            .exact()
                            .map(|n| n.to_string())
                            .unwrap_or_else(|| "-".into());
                        tracing::info!(
                            status = resp.status().as_u16(),
                            latency_ms = latency.as_millis() as u64,
                            size,
                            "response"
                        );
                    },
                ),
        )
        .with_state(state)
}

async fn fallback() -> WebError {
    WebError::NotFound
}

/// The page timeout answers with an empty `503`; give it the busy page and
/// `Retry-After` (SPEC §8.16).
async fn busy_page(resp: Response) -> Response {
    if resp.status() == StatusCode::SERVICE_UNAVAILABLE
        && !resp.headers().contains_key(header::CONTENT_TYPE)
    {
        return WebError::Busy.into_response();
    }
    resp
}

/// `301 Moved Permanently` (rather than 308).
pub fn moved_permanently(location: &str) -> Response {
    (
        StatusCode::MOVED_PERMANENTLY,
        [(header::LOCATION, location)],
    )
        .into_response()
}

/// Run the HTTP server until SIGTERM / SIGINT.
pub async fn serve(config: Config, repo: Repo) -> anyhow::Result<()> {
    std::fs::create_dir_all(&config.storage.cache_dir).map_err(|e| {
        anyhow::anyhow!(
            "cannot create cache directory {}: {e}",
            config.storage.cache_dir.display()
        )
    })?;
    let listen = config.server.listen.clone();
    let listener = tokio::net::TcpListener::bind(&listen)
        .await
        .map_err(|e| anyhow::anyhow!("cannot listen on {listen}: {e}"))?;
    tracing::info!(
        "serving {} on http://{}",
        repo.git_dir.display(),
        listener.local_addr()?
    );
    crate::qr::print_banner(&config.site_url());
    let _ = crate::error::SITE_NAME.set(config.site.name.clone());
    let state = AppState::new(config, repo);
    // Keep the last-commit disk cache within its size limit: at start and hourly.
    let lc = state.lastcommit.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(3600));
        loop {
            tick.tick().await;
            let lc = lc.clone();
            let _ = tokio::task::spawn_blocking(move || lc.cache().prune()).await;
        }
    });
    live::spawn_watcher(state.clone());
    let live = state.live.clone();
    let app = router(state);
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal(live))
        .await?;
    Ok(())
}

async fn shutdown_signal(live: Arc<live::Live>) {
    use tokio::signal::unix::{SignalKind, signal};
    let mut term = signal(SignalKind::terminate()).expect("install SIGTERM handler");
    let mut int = signal(SignalKind::interrupt()).expect("install SIGINT handler");
    tokio::select! {
        _ = term.recv() => {}
        _ = int.recv() => {}
    }
    live.shut_down();
    tracing::info!(
        "shutting down; waiting up to {}s for requests",
        SHUTDOWN_GRACE.as_secs()
    );
    tokio::spawn(async {
        tokio::time::sleep(SHUTDOWN_GRACE).await;
        tracing::warn!("grace period elapsed; exiting");
        std::process::exit(0);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn timeout_becomes_busy_page() {
        let resp = busy_page(StatusCode::SERVICE_UNAVAILABLE.into_response()).await;
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(resp.headers()[header::RETRY_AFTER], "10");
        assert!(resp.headers().contains_key(header::CONTENT_TYPE));
        // Other responses pass through.
        let resp = busy_page(StatusCode::OK.into_response()).await;
        assert!(!resp.headers().contains_key(header::RETRY_AFTER));
    }
}

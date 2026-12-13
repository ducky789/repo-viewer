//! Live reload: `GET /events` tells open pages when the repository changes, and
//! `app.js` reloads them (SPEC §8.17).

use std::convert::Infallible;
use std::time::Duration;

use axum::extract::State;
use axum::response::sse::{Event, KeepAlive, Sse};
use futures_util::Stream;
use tokio::sync::watch;
use tokio::time::MissedTickBehavior;

use super::AppState;
use super::cache::{self, KeyBuilder, Policy};
use crate::error::WebError;

/// How often the repository is checked while a page is listening.
const POLL: Duration = Duration::from_secs(1);

pub struct Live {
    /// The latest repository state seen by the watcher; empty before the first check.
    state: watch::Sender<String>,
    shutdown: watch::Sender<bool>,
}

impl Default for Live {
    fn default() -> Live {
        Live {
            state: watch::Sender::new(String::new()),
            shutdown: watch::Sender::new(false),
        }
    }
}

impl Live {
    /// End every event stream, so that graceful shutdown does not wait for them.
    pub fn shut_down(&self) {
        self.shutdown.send_replace(true);
    }
}

/// Hash of what the pages show from the repository: every ref, `HEAD` and the
/// description (the same inputs as the page ETags, without the build).
fn repo_state(st: &AppState) -> anyhow::Result<String> {
    let repo = st
        .repos
        .open(&st.repo.git_dir)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let mut key = KeyBuilder::new("", Policy::Revalidate);
    cache::add_repo_state(&mut key, &repo, &st.repo.git_dir)?;
    Ok(key.finish().etag().to_string())
}

async fn current(st: &AppState) -> anyhow::Result<String> {
    let st = st.clone();
    tokio::task::spawn_blocking(move || repo_state(&st)).await?
}

/// Check the repository every [`POLL`] while at least one page is listening.
pub fn spawn_watcher(st: AppState) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(POLL);
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            if st.live.state.receiver_count() == 0 {
                continue;
            }
            match current(&st).await {
                Ok(s) => {
                    st.live.state.send_if_modified(|cur| {
                        let changed = *cur != s;
                        if changed {
                            *cur = s;
                        }
                        changed
                    });
                }
                Err(e) => tracing::warn!("checking the repository for changes: {e:#}"),
            }
        }
    });
}

fn state_event(state: &str) -> Result<Event, Infallible> {
    Ok(Event::default().event("state").data(state))
}

/// `GET /events`: a `state` event with the current state, then one whenever it
/// changes.
pub async fn events(
    State(st): State<AppState>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, WebError> {
    let rx = st.live.state.subscribe();
    let shutdown = st.live.shutdown.subscribe();
    let initial = current(&st).await.map_err(WebError::Internal)?;
    let first = Some(initial.clone());
    let stream = futures_util::stream::unfold(
        (rx, shutdown, initial, first),
        |(mut rx, mut shutdown, last, first)| async move {
            if let Some(s) = first {
                return Some((state_event(&s), (rx, shutdown, last, None)));
            }
            loop {
                if *shutdown.borrow() {
                    return None;
                }
                tokio::select! {
                    r = rx.changed() => r.ok()?,
                    _ = shutdown.changed() => return None,
                }
                let s = rx.borrow_and_update().clone();
                if !s.is_empty() && s != last {
                    return Some((state_event(&s), (rx, shutdown, s, None)));
                }
            }
        },
    );
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

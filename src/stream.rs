//! Server-Sent Events state stream with optional chart-window reserialization.
//!
//! The monitor publishes default-window JSON into a watch channel. Subscribers using the default
//! window share those frames directly; subscribers asking for another window get fresh JSON
//! serialized from the app on every update and initial connect.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::stream::{self, StreamExt};
use serde_json::json;

use crate::view::{DEFAULT_WINDOW_SECS, MAX_WINDOW_SECS};
use crate::web::WebState;

/// Upper bound on concurrent SSE subscribers so idle dashboard tabs cannot exhaust tasks/memory.
pub(crate) const MAX_SSE_CONNECTIONS: usize = 64;

/// Decrements the live SSE subscriber count when the response stream is dropped.
struct SseGuard(Arc<AtomicUsize>);

impl Drop for SseGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Parses and bounds the optional `window_s` query parameter (chart history window in seconds).
pub(crate) fn window_from_query(query: &HashMap<String, String>) -> Result<u64, Response> {
    match query.get("window_s") {
        None => Ok(DEFAULT_WINDOW_SECS),
        Some(raw) => match raw.parse::<u64>() {
            Ok(secs) if (1..=MAX_WINDOW_SECS).contains(&secs) => Ok(secs),
            _ => Err((
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "ok": false,
                    "error": format!("window_s must be between 1 and {MAX_WINDOW_SECS}")
                })),
            )
                .into_response()),
        },
    }
}

/// `GET /api/stream[?window_s=SECS]`.
pub(crate) async fn api_stream(
    State(state): State<WebState>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let window_secs = match window_from_query(&query) {
        Ok(secs) => secs,
        Err(response) => return response,
    };
    let active = state.sse_connections.fetch_add(1, Ordering::SeqCst);
    if active >= MAX_SSE_CONNECTIONS {
        state.sse_connections.fetch_sub(1, Ordering::SeqCst);
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "ok": false, "error": "too many stream subscribers" })),
        )
            .into_response();
    }
    let guard = SseGuard(state.sse_connections.clone());
    let rx = state.state_tx.subscribe();
    let first: Arc<String> = if window_secs == DEFAULT_WINDOW_SECS {
        rx.borrow().clone()
    } else {
        match state.current_json_window(window_secs) {
            Ok(body) => Arc::new(body),
            Err(error) => {
                eprintln!("error: could not serialize dashboard state: {error}");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "ok": false, "error": "could not serialize state" })),
                )
                    .into_response();
            }
        }
    };
    let initial = stream::once(async move { Ok::<_, Infallible>(state_event(first)) });
    let updates = if window_secs == DEFAULT_WINDOW_SECS {
        stream::unfold(rx, |mut rx| async move {
            match rx.changed().await {
                Ok(()) => {
                    let data = rx.borrow_and_update().clone();
                    Some((Ok(state_event(data)), rx))
                }
                Err(_) => None,
            }
        })
        .boxed()
    } else {
        let web = state.clone();
        stream::unfold(rx, move |mut rx| {
            let web = web.clone();
            async move {
                loop {
                    match rx.changed().await {
                        Ok(()) => match web.current_json_window(window_secs) {
                            Ok(body) => {
                                return Some((Ok(state_event(Arc::new(body))), rx));
                            }
                            Err(error) => {
                                eprintln!("error: could not serialize dashboard state: {error}");
                            }
                        },
                        Err(_) => return None,
                    }
                }
            }
        })
        .boxed()
    };
    let guarded = initial.chain(updates).map(move |item| {
        let _keep = &guard;
        item
    });
    Sse::new(guarded)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(15))
                .text("keep-alive"),
        )
        .into_response()
}

fn state_event(data: Arc<String>) -> Event {
    Event::default().event("state").data(data.as_str())
}

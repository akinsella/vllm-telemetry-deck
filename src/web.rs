//! Embedded HTTP surface: static UI assets, JSON state, SSE state stream, and controls.
//!
//! The UI is plain HTML/CSS/ES modules compiled into the binary with `include_str!`, so there is
//! no Node toolchain, no build step, and no CDN. The API key stays inside [`Api`] and never
//! appears in state frames, errors, or exports.

use std::collections::HashMap;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex, MutexGuard};

use axum::Json;
use axum::Router;
use axum::extract::{Query, Request, State};
use axum::http::header::{self, HeaderName, HeaderValue};
use axum::http::{Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc::{Sender, UnboundedSender};
use tokio::sync::watch;

use crate::api::Api;
use crate::app::App;
use crate::config::ExportFormat;
use crate::export::{ExportData, export_session};
use crate::format::now_ms;
use crate::poller::{AppEvent, PollCommand};
use crate::probe;
use crate::view::{DEFAULT_WINDOW_SECS, state_json, state_json_window};

const INDEX_HTML: &str = include_str!("../assets/index.html");
const APP_CSS: &str = include_str!("../assets/app.css");
const FORMAT_JS: &str = include_str!("../assets/format.js");
const ICONS_JS: &str = include_str!("../assets/icons.js");
const CHARTS_JS: &str = include_str!("../assets/charts.js");
const COMPONENTS_JS: &str = include_str!("../assets/components.js");
const NOTES_JS: &str = include_str!("../assets/notes.js");
const VIEWS_JS: &str = include_str!("../assets/views.js");
const PROBES_JS: &str = include_str!("../assets/probes.js");
const INSPECTOR_JS: &str = include_str!("../assets/inspector.js");
const APP_JS: &str = include_str!("../assets/app.js");

const NO_STORE: HeaderName = HeaderName::from_static("cache-control");
const NOSNIFF: HeaderName = HeaderName::from_static("x-content-type-options");
const CSP: HeaderName = HeaderName::from_static("content-security-policy");
const REFERRER_POLICY: HeaderName = HeaderName::from_static("referrer-policy");
const FRAME_OPTIONS: HeaderName = HeaderName::from_static("x-frame-options");
const CSP_VALUE: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'";

/// Everything the HTTP handlers share with the monitor loop.
#[derive(Clone)]
pub(crate) struct WebState {
    pub(crate) app: Arc<Mutex<App>>,
    pub(crate) state_tx: watch::Sender<Arc<String>>,
    pub(crate) poll_tx: Sender<PollCommand>,
    pub(crate) event_tx: UnboundedSender<AppEvent>,
    pub(crate) api: Api,
    pub(crate) sse_connections: Arc<AtomicUsize>,
}

impl WebState {
    fn app(&self) -> MutexGuard<'_, App> {
        self.app
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Serializes the latest state with a fresh `now_ms`.
    fn current_json(&self) -> Result<String, serde_json::Error> {
        self.current_json_window(DEFAULT_WINDOW_SECS)
    }

    /// Serializes the latest state for the selected chart window.
    pub(crate) fn current_json_window(
        &self,
        window_secs: u64,
    ) -> Result<String, serde_json::Error> {
        let app = self.app();
        if window_secs == DEFAULT_WINDOW_SECS {
            state_json(&app, now_ms())
        } else {
            state_json_window(&app, now_ms(), window_secs)
        }
    }

    /// Publishes the latest state to SSE subscribers, logging instead of hiding serialization errors.
    fn publish_current(&self) {
        match self.current_json() {
            Ok(body) => {
                self.state_tx.send_replace(Arc::new(body));
            }
            Err(error) => eprintln!("error: could not serialize dashboard state: {error}"),
        }
    }
}

/// Host allowlist derived from the configured listen address.
///
/// Loopback binds only accept loopback host names, which blocks DNS rebinding. A wildcard bind
/// (`0.0.0.0`/`::`) is an explicit network exposure and accepts any `Host`; a specific non-loopback
/// bind accepts that host plus loopback names.
#[derive(Clone, Debug)]
struct RequestGuard {
    allowed_hosts: Option<Vec<String>>,
}

impl RequestGuard {
    fn from_listen_host(host: &str) -> Self {
        let normalized = normalize_host(host);
        if normalized.is_empty() || matches!(normalized.as_str(), "0.0.0.0" | "::" | "*") {
            return Self {
                allowed_hosts: None,
            };
        }
        let mut allowed = vec![
            "localhost".to_string(),
            "127.0.0.1".to_string(),
            "::1".to_string(),
        ];
        if !allowed.contains(&normalized) {
            allowed.push(normalized);
        }
        Self {
            allowed_hosts: Some(allowed),
        }
    }

    fn allows(&self, host_header: Option<&str>, uri_host: Option<&str>) -> bool {
        let Some(raw) = host_header.or(uri_host) else {
            return false;
        };
        let Some((host, _)) = parse_authority(raw) else {
            return false;
        };
        match &self.allowed_hosts {
            Some(allowed) => allowed.iter().any(|candidate| candidate == &host),
            None => true,
        }
    }
}

fn normalize_host(value: &str) -> String {
    value
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase()
}

/// Parses `host[:port]` or `[ipv6][:port]`; rejects userinfo, paths and malformed ports.
fn parse_authority(value: &str) -> Option<(String, Option<u16>)> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.contains('@')
        || trimmed.contains('/')
        || trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed.chars().any(char::is_whitespace)
    {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        let host = normalize_host(host);
        if host.is_empty() {
            return None;
        }
        let port = if after.is_empty() {
            None
        } else {
            Some(after.strip_prefix(':')?.parse::<u16>().ok()?)
        };
        return Some((host, port));
    }
    let colons = trimmed.bytes().filter(|byte| *byte == b':').count();
    if colons > 1 {
        // An unbracketed IPv6 host can arrive from `Uri::host()`; it carries no port.
        let host = normalize_host(trimmed);
        return (!host.is_empty()).then_some((host, None));
    }
    let (host, port) = match trimmed.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (trimmed, None),
    };
    let host = normalize_host(host);
    if host.is_empty() {
        return None;
    }
    let port = match port {
        Some(port) => Some(port.parse::<u16>().ok()?),
        None => None,
    };
    Some((host, port))
}

fn origin_matches(origin: &str, request_host: &str) -> bool {
    let Some((scheme, authority)) = origin.split_once("://") else {
        return false;
    };
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return false;
    }
    // Origin serializes as scheme://host[:port] with no path, query, fragment or userinfo.
    if authority.is_empty() {
        return false;
    }
    let Some((origin_host, origin_port)) = parse_authority(authority) else {
        return false;
    };
    let Some((request_hostname, request_port)) = parse_authority(request_host) else {
        return false;
    };
    if origin_host != request_hostname {
        return false;
    }
    let default_port = if scheme == "http" { 80 } else { 443 };
    let origin_port = origin_port.unwrap_or(default_port);
    match request_port {
        Some(port) => origin_port == port,
        None => matches!(origin_port, 80 | 443),
    }
}

fn guard_rejection(status: StatusCode, message: &'static str) -> Response {
    (status, Json(json!({ "ok": false, "error": message }))).into_response()
}

/// Rejects cross-origin, non-JSON control requests and invalid `Host` headers.
async fn guard_request(
    State(guard): State<RequestGuard>,
    request: Request,
    next: Next,
) -> Response {
    let host_header = match request.headers().get(header::HOST) {
        Some(value) => match value.to_str() {
            Ok(text) => Some(text.to_string()),
            Err(_) => return guard_rejection(StatusCode::FORBIDDEN, "host not allowed"),
        },
        None => None,
    };
    if !guard.allows(host_header.as_deref(), request.uri().host()) {
        return guard_rejection(StatusCode::FORBIDDEN, "host not allowed");
    }

    let mutating = matches!(
        *request.method(),
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    );
    if mutating {
        let host = host_header
            .as_deref()
            .or(request.uri().host())
            .unwrap_or("");
        if let Some(value) = request.headers().get("sec-fetch-site") {
            let Ok(fetch_site) = value.to_str() else {
                return guard_rejection(
                    StatusCode::FORBIDDEN,
                    "invalid sec-fetch-site control request refused",
                );
            };
            if !matches!(fetch_site.trim(), "same-origin" | "none") {
                return guard_rejection(
                    StatusCode::FORBIDDEN,
                    "cross-site control request refused",
                );
            }
        }
        if let Some(value) = request.headers().get(header::ORIGIN) {
            let Ok(origin) = value.to_str() else {
                return guard_rejection(
                    StatusCode::FORBIDDEN,
                    "cross-origin control request refused",
                );
            };
            if !origin_matches(origin, host) {
                return guard_rejection(
                    StatusCode::FORBIDDEN,
                    "cross-origin control request refused",
                );
            }
        }
        let is_json = request
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .map(|media| media.trim().eq_ignore_ascii_case("application/json"))
            .unwrap_or(false);
        if !is_json {
            return guard_rejection(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "control requests must use application/json",
            );
        }
    }

    next.run(request).await
}

/// Adds baseline security headers to every response, including errors, 404s and SSE.
async fn security_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers
        .entry(NO_STORE.clone())
        .or_insert(HeaderValue::from_static("no-store"));
    headers
        .entry(NOSNIFF.clone())
        .or_insert(HeaderValue::from_static("nosniff"));
    headers
        .entry(CSP.clone())
        .or_insert(HeaderValue::from_static(CSP_VALUE));
    headers
        .entry(REFERRER_POLICY.clone())
        .or_insert(HeaderValue::from_static("no-referrer"));
    headers
        .entry(FRAME_OPTIONS.clone())
        .or_insert(HeaderValue::from_static("DENY"));
    response
}

/// Builds the complete dashboard router.
pub(crate) fn router(state: WebState) -> Router {
    let guard = RequestGuard::from_listen_host(&state.app().cfg.host);
    Router::new()
        .route("/", get(index))
        .route("/assets/app.css", get(app_css))
        .route("/assets/format.js", get(format_js))
        .route("/assets/icons.js", get(icons_js))
        .route("/assets/charts.js", get(charts_js))
        .route("/assets/components.js", get(components_js))
        .route("/assets/notes.js", get(notes_js))
        .route("/assets/views.js", get(views_js))
        .route("/assets/probes.js", get(probes_js))
        .route("/assets/inspector.js", get(inspector_js))
        .route("/assets/app.js", get(app_js))
        .route("/favicon.ico", get(favicon))
        .route("/health", get(health))
        .route("/api/state", get(api_state))
        .route("/api/stream", get(crate::stream::api_stream))
        .route("/api/refresh", post(api_refresh))
        .route("/api/probe", post(api_probe))
        .route("/api/probe/auto", post(api_probe_auto))
        .route("/api/model", post(api_model))
        .route("/api/export", get(api_export))
        .layer(middleware::from_fn_with_state(guard, guard_request))
        .layer(middleware::from_fn(security_headers))
        .with_state(state)
}

fn asset(body: &'static str, content_type: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, content_type),
            (NO_STORE, "no-cache"),
            (NOSNIFF, "nosniff"),
        ],
        body,
    )
        .into_response()
}

async fn index() -> Response {
    asset(INDEX_HTML, "text/html; charset=utf-8")
}

async fn app_css() -> Response {
    asset(APP_CSS, "text/css; charset=utf-8")
}

async fn format_js() -> Response {
    asset(FORMAT_JS, "text/javascript; charset=utf-8")
}

async fn icons_js() -> Response {
    asset(ICONS_JS, "text/javascript; charset=utf-8")
}

async fn charts_js() -> Response {
    asset(CHARTS_JS, "text/javascript; charset=utf-8")
}

async fn components_js() -> Response {
    asset(COMPONENTS_JS, "text/javascript; charset=utf-8")
}

async fn notes_js() -> Response {
    asset(NOTES_JS, "text/javascript; charset=utf-8")
}

async fn views_js() -> Response {
    asset(VIEWS_JS, "text/javascript; charset=utf-8")
}

async fn probes_js() -> Response {
    asset(PROBES_JS, "text/javascript; charset=utf-8")
}

async fn inspector_js() -> Response {
    asset(INSPECTOR_JS, "text/javascript; charset=utf-8")
}

async fn app_js() -> Response {
    asset(APP_JS, "text/javascript; charset=utf-8")
}

async fn favicon() -> StatusCode {
    StatusCode::NO_CONTENT
}

async fn health() -> Json<Value> {
    Json(json!({ "ok": true, "version": env!("CARGO_PKG_VERSION") }))
}

async fn api_state(
    State(state): State<WebState>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let window_secs = match crate::stream::window_from_query(&query) {
        Ok(secs) => secs,
        Err(response) => return response,
    };
    match state.current_json_window(window_secs) {
        Ok(body) => (
            [
                (header::CONTENT_TYPE, "application/json"),
                (NO_STORE, "no-store"),
                (NOSNIFF, "nosniff"),
            ],
            body,
        )
            .into_response(),
        Err(error) => {
            eprintln!("error: could not serialize dashboard state: {error}");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": "could not serialize state" })),
            )
                .into_response()
        }
    }
}

async fn api_refresh(State(state): State<WebState>) -> Response {
    // Coalesce bursts: a full bounded queue refuses instead of growing without bound.
    if state.poll_tx.try_send(PollCommand::RefreshNow).is_ok() {
        Json(json!({ "ok": true })).into_response()
    } else {
        (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({ "ok": false, "error": "refresh already queued" })),
        )
            .into_response()
    }
}

async fn api_probe(State(state): State<WebState>) -> Response {
    let now = now_ms();
    let started = {
        let mut app = state.app();
        app.begin_probe(now).map(|model| (model, app.cfg.clone()))
    };
    let (model, cfg) = match started {
        Ok(started) => started,
        Err(detail) => {
            return (
                StatusCode::CONFLICT,
                Json(json!({ "ok": false, "error": detail })),
            )
                .into_response();
        }
    };

    let api = state.api.clone();
    let tx = state.event_tx.clone();
    let probe_model = model.clone();
    tokio::spawn(async move {
        let result = probe::run(&api, &cfg, &probe_model).await;
        let _ = tx.send(AppEvent::ProbeDone(Box::new(result)));
    });
    state.publish_current();
    Json(json!({ "ok": true, "model": model })).into_response()
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct AutoProbeBody {
    enabled: bool,
}

async fn api_probe_auto(
    State(state): State<WebState>,
    Json(body): Json<AutoProbeBody>,
) -> Json<Value> {
    let enabled = body.enabled;
    {
        let mut app = state.app();
        app.set_auto_probe(enabled, now_ms());
    }
    state.publish_current();
    Json(json!({ "ok": true, "enabled": enabled }))
}

#[derive(Debug, Deserialize)]
struct ModelBody {
    model: String,
}

async fn api_model(State(state): State<WebState>, Json(body): Json<ModelBody>) -> Response {
    let result = {
        let mut app = state.app();
        app.select_model(body.model.trim())
    };
    match result {
        Ok(()) => {
            state.publish_current();
            Json(json!({ "ok": true })).into_response()
        }
        Err(error) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": error })),
        )
            .into_response(),
    }
}

async fn api_export(
    State(state): State<WebState>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let format = match query.get("format").map(String::as_str) {
        None | Some("json") => ExportFormat::Json,
        Some("csv") => ExportFormat::Csv,
        Some(other) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": format!("unknown export format '{other}'") })),
            )
                .into_response();
        }
    };
    // Copy the bounded session data under the lock, then serialize without blocking the monitor.
    let data = {
        let app = state.app();
        ExportData::capture(&app, now_ms())
    };
    let file = export_session(&data, format);
    let Ok(file) = file else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": "could not build export" })),
        )
            .into_response();
    };
    let disposition = HeaderValue::from_str(&format!("attachment; filename=\"{}\"", file.filename))
        .unwrap_or_else(|_| HeaderValue::from_static("attachment"));
    (
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static(file.content_type),
            ),
            (header::CONTENT_DISPOSITION, disposition),
            (NO_STORE, HeaderValue::from_static("no-store")),
            (NOSNIFF, HeaderValue::from_static("nosniff")),
        ],
        file.body,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::new_app_now;
    use crate::config::{Config, ProbeSection};
    use crate::metrics::{Backend, Snapshot};
    use crate::poller::ScrapePayload;
    use crate::stream::MAX_SSE_CONNECTIONS;
    use axum::body::Body;
    use axum::http::{Method, Request};
    use futures_util::StreamExt;
    use http_body_util::BodyExt;
    use std::path::PathBuf;
    use std::sync::atomic::Ordering;
    use std::time::Duration;
    use tokio::sync::mpsc::{Receiver, UnboundedReceiver, channel, unbounded_channel};
    use tower::ServiceExt;

    fn config() -> Config {
        Config {
            url: "http://localhost:8000".into(),
            api_key: Some(crate::config::ApiKey::new("super-secret-key")),
            host: "127.0.0.1".into(),
            port: 8080,
            refresh_ms: 1_000,
            timeout_ms: 1_000,
            theme: "default".into(),
            model: None,
            history: 20,
            probe: ProbeSection::default(),
            config_path: PathBuf::from("test.toml"),
            config_loaded: false,
        }
    }

    fn test_state() -> (WebState, Receiver<PollCommand>, UnboundedReceiver<AppEvent>) {
        test_state_with(config())
    }

    fn test_state_with(
        cfg: Config,
    ) -> (WebState, Receiver<PollCommand>, UnboundedReceiver<AppEvent>) {
        let api = Api::new(&cfg).expect("client");
        let mut app = new_app_now(cfg);
        app.apply_scrape(
            Ok(ScrapePayload {
                ts_ms: now_ms(),
                fetch_ms: 3.0,
                metrics: Some((
                    Backend::Vllm,
                    Snapshot {
                        model_name: "example-model".into(),
                        running: 2.0,
                        ..Snapshot::default()
                    },
                )),
                metrics_note: None,
                health_ok: Some(true),
                version: Some("0.34.0".into()),
                models: vec!["example-model".into()],
                fingerprint: Some("vllm-test".into()),
            }),
            now_ms(),
        );
        let initial = state_json(&app, now_ms()).expect("initial state");
        let (state_tx, _) = watch::channel(Arc::new(initial));
        let (poll_tx, poll_rx) = channel(8);
        let (event_tx, event_rx) = unbounded_channel();
        (
            WebState {
                app: Arc::new(Mutex::new(app)),
                state_tx,
                poll_tx,
                event_tx,
                api,
                sse_connections: Arc::new(AtomicUsize::new(0)),
            },
            poll_rx,
            event_rx,
        )
    }

    async fn send(
        router: &Router,
        request: Request<Body>,
    ) -> (StatusCode, axum::http::HeaderMap, String) {
        let response = router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, headers, String::from_utf8_lossy(&bytes).to_string())
    }

    async fn call(
        router: &Router,
        method: Method,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, axum::http::HeaderMap, String) {
        let mut request = Request::builder()
            .method(method.clone())
            .uri(uri)
            .header(header::HOST, "127.0.0.1:8080");
        let body = match body {
            Some(value) => {
                request = request.header(header::CONTENT_TYPE, "application/json");
                Body::from(value.to_string())
            }
            None if method == Method::POST => {
                // Control POSTs are JSON-only; a bodyless request is still valid JSON once `{}` is sent.
                request = request.header(header::CONTENT_TYPE, "application/json");
                Body::from("{}")
            }
            None => Body::empty(),
        };
        send(router, request.body(body).unwrap()).await
    }

    async fn call_with(
        router: &Router,
        method: Method,
        uri: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> (StatusCode, axum::http::HeaderMap, String) {
        let mut request = Request::builder().method(method).uri(uri);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        send(router, request.body(Body::from(body.to_string())).unwrap()).await
    }

    #[tokio::test]
    async fn index_and_assets_are_served_without_store() {
        let (state, _, _) = test_state();
        let router = router(state);
        for (uri, needle) in [
            ("/", "vllm-telemetry-deck"),
            ("/assets/app.css", "--"),
            ("/assets/app.js", "EventSource"),
            ("/assets/charts.js", "function"),
            ("/assets/components.js", "export function"),
            ("/assets/notes.js", "export function"),
            ("/assets/views.js", "export function"),
            ("/assets/probes.js", "export function"),
            ("/assets/inspector.js", "export function"),
            ("/assets/format.js", "function"),
            ("/assets/icons.js", "svg"),
        ] {
            let (status, headers, body) = call(&router, Method::GET, uri, None).await;
            assert_eq!(status, StatusCode::OK, "{uri}");
            assert_eq!(headers.get(NO_STORE).unwrap(), "no-cache");
            assert_eq!(headers.get(NOSNIFF).unwrap(), "nosniff");
            assert!(body.contains(needle), "{uri} should contain {needle}");
        }
    }

    #[tokio::test]
    async fn state_is_json_and_never_contains_the_api_key() {
        let (state, _, _) = test_state();
        let router = router(state);
        let (status, headers, body) = call(&router, Method::GET, "/api/state", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers.get(NO_STORE).unwrap(), "no-store");
        assert!(!body.contains("super-secret-key"));
        let value: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(value["online"], true);
        assert_eq!(value["snapshot"]["running"], 2.0);
        assert_eq!(value["cfg"]["api_key_set"], true);
    }

    #[tokio::test]
    async fn refresh_queues_a_poll_command() {
        let (state, mut poll_rx, _) = test_state();
        let router = router(state);
        let (status, _, body) = call(&router, Method::POST, "/api/refresh", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, r#"{"ok":true}"#);
        assert!(matches!(poll_rx.try_recv(), Ok(PollCommand::RefreshNow)));
    }

    #[tokio::test]
    async fn refresh_reports_busy_when_the_bounded_queue_is_full() {
        let (state, _poll_rx, _) = test_state();
        for _ in 0..8 {
            state
                .poll_tx
                .try_send(PollCommand::RefreshNow)
                .expect("queue has room");
        }
        let router = router(state);
        let (status, _, body) = call(&router, Method::POST, "/api/refresh", None).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        let value: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(value["ok"], false);
        assert_eq!(value["error"], "refresh already queued");
    }

    #[tokio::test]
    async fn auto_probe_toggles_and_advertises_state() {
        let (state, _, _) = test_state();
        let router = router(state.clone());
        let (status, _, body) = call(
            &router,
            Method::POST,
            "/api/probe/auto",
            Some(json!({ "enabled": true })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let value: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(value["enabled"], true);
        assert!(state.app().auto_probe);
        let latest: Value = serde_json::from_str(&state.state_tx.borrow()).unwrap();
        assert_eq!(latest["auto_probe"], true);

        let (_, _, body) = call(
            &router,
            Method::POST,
            "/api/probe/auto",
            Some(json!({ "enabled": false })),
        )
        .await;
        let value: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(value["enabled"], false);
        assert!(!state.app().auto_probe);
    }

    #[tokio::test]
    async fn model_selection_validates_against_the_model_list() {
        let (state, _, _) = test_state();
        let router = router(state.clone());
        let (status, _, _) = call(
            &router,
            Method::POST,
            "/api/model",
            Some(json!({ "model": "missing" })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        let (status, _, _) = call(
            &router,
            Method::POST,
            "/api/model",
            Some(json!({ "model": "example-model" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(state.app().selected_model.as_deref(), Some("example-model"));
    }

    #[tokio::test]
    async fn probe_starts_for_the_selected_model() {
        // A local streaming mock keeps the test off any real server listening on localhost:8000.
        let target = Router::new().route(
            "/v1/chat/completions",
            post(|| async {
                (
                    [(header::CONTENT_TYPE, "text/event-stream")],
                    include_str!("../tests/fixtures/sse_stream_basic.txt"),
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock");
        let addr = listener.local_addr().expect("mock address");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, target).await;
        });

        let mut cfg = config();
        cfg.url = format!("http://{addr}");
        let (state, _, mut event_rx) = test_state_with(cfg);
        let router = router(state.clone());
        let (status, _, body) = call(&router, Method::POST, "/api/probe", None).await;
        assert_eq!(status, StatusCode::OK);
        let value: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(value["model"], "example-model");
        assert!(state.app().probe_in_flight);

        // A second press while in flight is refused rather than stacked.
        let (status, _, body) = call(&router, Method::POST, "/api/probe", None).await;
        assert_eq!(status, StatusCode::CONFLICT);
        let value: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(value["error"], "probe already running");

        let event = tokio::time::timeout(Duration::from_secs(5), event_rx.recv())
            .await
            .expect("probe finishes")
            .expect("event");
        match event {
            AppEvent::ProbeDone(result) => {
                assert!(
                    result.ok,
                    "probe should succeed against the mock: {:?}",
                    result.error
                );
                assert_eq!(result.status, Some(200));
                assert!(result.completion_tokens.unwrap_or(0) > 0);
            }
            AppEvent::Scrape(_) => panic!("expected ProbeDone"),
        }
        server.abort();
    }

    #[tokio::test]
    async fn exports_are_downloads_in_both_formats() {
        let (state, _, _) = test_state();
        let router = router(state);
        let (status, headers, body) =
            call(&router, Method::GET, "/api/export?format=json", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            headers.get(header::CONTENT_TYPE).unwrap(),
            "application/json"
        );
        assert!(
            headers
                .get(header::CONTENT_DISPOSITION)
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("attachment; filename=\"vllm-telemetry-session-")
        );
        assert!(!body.contains("super-secret-key"));
        let value: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(value["polls"].as_array().unwrap().len(), 1);

        let (status, headers, body) =
            call(&router, Method::GET, "/api/export?format=csv", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            headers.get(header::CONTENT_TYPE).unwrap(),
            "text/csv; charset=utf-8"
        );
        assert!(body.lines().next().unwrap().starts_with("ts,ts_ms,ok"));

        let (status, _, _) = call(&router, Method::GET, "/api/export?format=xml", None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn stream_sends_the_latest_state_then_updates() {
        let (state, _, _) = test_state();
        let router = router(state.clone());
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/stream")
                    .header(header::HOST, "127.0.0.1:8080")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(content_type.starts_with("text/event-stream"));

        let mut body = response.into_body().into_data_stream();
        state
            .state_tx
            .send_replace(Arc::new(r#"{"tick":2}"#.to_string()));
        let mut text = String::new();
        while !text.contains(r#""tick":2"#) {
            let frame = tokio::time::timeout(Duration::from_secs(2), body.next())
                .await
                .expect("stream frame")
                .expect("stream open")
                .expect("frame bytes");
            text.push_str(&String::from_utf8_lossy(&frame));
        }
        assert!(text.contains("event: state"));
        assert!(text.contains(r#""snapshot""#), "initial state comes first");
    }

    #[tokio::test]
    async fn state_window_query_changes_history_bins_and_validates() {
        let (state, _, _) = test_state();
        let router = router(state);
        let (status, _, body) = call(&router, Method::GET, "/api/state?window_s=30", None).await;
        assert_eq!(status, StatusCode::OK);
        let value: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(value["history"]["window_ms"], 30_000);
        let keys = [
            "prefill_tps",
            "decode_tps",
            "prefix_hit",
            "ttft_p95_ms",
            "e2e_p95_ms",
            "spec_accept",
            "poll_error",
            "running",
            "waiting",
            "kv_percent",
        ];
        let expected = value["history"]["prefill_tps"].as_array().unwrap().len();
        assert!(expected <= 20);
        for key in keys {
            assert_eq!(
                value["history"][key].as_array().unwrap().len(),
                expected,
                "{key}"
            );
        }
        let (status, _, body) = call(&router, Method::GET, "/api/state?window_s=86400", None).await;
        assert_eq!(status, StatusCode::OK);
        let day: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(day["history"]["window_ms"], 86_400_000);
        let day_len = day["history"]["prefill_tps"].as_array().unwrap().len();
        assert!(day_len <= 20);
        for key in keys {
            assert_eq!(
                day["history"][key].as_array().unwrap().len(),
                day_len,
                "{key}"
            );
        }
        for uri in [
            "/api/state?window_s=0",
            "/api/state?window_s=86401",
            "/api/state?window_s=abc",
        ] {
            let (status, _, body) = call(&router, Method::GET, uri, None).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
            let value: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(value["ok"], false);
            assert!(value["error"].as_str().unwrap().contains("window_s"));
        }
    }

    #[tokio::test]
    async fn stream_window_query_serializes_selected_history_window() {
        let (state, _, _) = test_state();
        let router = router(state);
        let response = router
            .oneshot(
                Request::builder()
                    .uri("/api/stream?window_s=60")
                    .header(header::HOST, "127.0.0.1:8080")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let mut body = response.into_body().into_data_stream();
        let frame = tokio::time::timeout(Duration::from_secs(2), body.next())
            .await
            .expect("initial frame")
            .expect("stream open")
            .expect("frame bytes");
        let text = String::from_utf8_lossy(&frame);
        assert!(text.contains("event: state"));
        assert!(text.contains("\"window_ms\":60000"), "{text}");
    }

    #[tokio::test]
    async fn health_and_favicon_are_available() {
        let (state, _, _) = test_state();
        let router = router(state);
        let (status, _, body) = call(&router, Method::GET, "/health", None).await;
        assert_eq!(status, StatusCode::OK);
        let value: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(value["ok"], true);

        let (status, _, _) = call(&router, Method::GET, "/favicon.ico", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }

    #[tokio::test]
    async fn security_headers_cover_assets_health_404_and_rejections() {
        let (state, _, _) = test_state();
        let router = router(state);
        for (method, uri) in [
            (Method::GET, "/"),
            (Method::GET, "/assets/app.js"),
            (Method::GET, "/api/state"),
            (Method::GET, "/health"),
            (Method::GET, "/missing"),
        ] {
            let (_, headers, _) = call(&router, method, uri, None).await;
            assert!(headers.get(CSP).is_some(), "{uri} should carry CSP");
            assert_eq!(headers.get(NOSNIFF).unwrap(), "nosniff", "{uri}");
            assert_eq!(headers.get(REFERRER_POLICY).unwrap(), "no-referrer");
            assert_eq!(headers.get(FRAME_OPTIONS).unwrap(), "DENY");
            assert!(
                headers.get(NO_STORE).is_some(),
                "{uri} should not be cached"
            );
        }

        let (status, headers, _) = call_with(
            &router,
            Method::GET,
            "/api/state",
            &[("Host", "evil.example")],
            "",
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(headers.get(CSP).is_some());
        assert_eq!(headers.get(NOSNIFF).unwrap(), "nosniff");
    }

    #[tokio::test]
    async fn control_posts_reject_bad_hosts_cross_origin_and_non_json() {
        let (state, mut poll_rx, _) = test_state();
        let router = router(state);
        let good = [
            ("Host", "127.0.0.1:8080"),
            ("Origin", "http://127.0.0.1:8080"),
            ("Sec-Fetch-Site", "same-origin"),
            ("Content-Type", "application/json; charset=utf-8"),
        ];
        let (status, _, _) = call_with(&router, Method::POST, "/api/refresh", &good, "{}").await;
        assert_eq!(status, StatusCode::OK);
        assert!(matches!(poll_rx.try_recv(), Ok(PollCommand::RefreshNow)));

        type Case<'a> = (&'a [(&'a str, &'a str)], &'a str, StatusCode);
        let cases: [Case<'_>; 7] = [
            (
                &[
                    ("Host", "evil.example"),
                    ("Content-Type", "application/json"),
                ],
                "{}",
                StatusCode::FORBIDDEN,
            ),
            (
                &[
                    ("Host", "127.0.0.1:8080"),
                    ("Origin", "http://evil.example"),
                    ("Content-Type", "application/json"),
                ],
                "{}",
                StatusCode::FORBIDDEN,
            ),
            (
                &[
                    ("Host", "127.0.0.1:8080"),
                    ("Origin", "null"),
                    ("Content-Type", "application/json"),
                ],
                "{}",
                StatusCode::FORBIDDEN,
            ),
            (
                &[
                    ("Host", "127.0.0.1:8080"),
                    ("Sec-Fetch-Site", "cross-site"),
                    ("Content-Type", "application/json"),
                ],
                "{}",
                StatusCode::FORBIDDEN,
            ),
            (
                &[("Host", "127.0.0.1:8080"), ("Content-Type", "text/plain")],
                "{}",
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
            ),
            (
                &[("Host", "127.0.0.1:8080")],
                "",
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
            ),
            (
                &[("Content-Type", "application/json")],
                "{}",
                StatusCode::FORBIDDEN,
            ),
        ];
        for (headers, body, expected) in cases {
            let (status, headers_out, _) =
                call_with(&router, Method::POST, "/api/refresh", headers, body).await;
            assert_eq!(status, expected, "headers: {headers:?}");
            assert!(
                headers_out.get(CSP).is_some(),
                "rejection still carries CSP"
            );
        }
        assert!(
            poll_rx.try_recv().is_err(),
            "no rejected request queued a poll"
        );

        // Auto-probe requires a JSON body: no silent fallback to `enabled = false`.
        let plain = [("Host", "127.0.0.1:8080"), ("Content-Type", "text/plain")];
        let (status, _, _) = call_with(&router, Method::POST, "/api/probe/auto", &plain, "").await;
        assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);

        // Extractor rejections (malformed JSON) still pass through the security headers layer.
        let json_headers = [
            ("Host", "127.0.0.1:8080"),
            ("Content-Type", "application/json"),
        ];
        let (status, headers, _) =
            call_with(&router, Method::POST, "/api/model", &json_headers, "{").await;
        assert!(status.is_client_error(), "unexpected status {status}");
        assert!(headers.get(CSP).is_some());
        assert_eq!(headers.get(NOSNIFF).unwrap(), "nosniff");
        assert_eq!(headers.get(FRAME_OPTIONS).unwrap(), "DENY");
    }

    #[tokio::test]
    async fn malformed_non_utf8_guard_headers_are_rejected() {
        let (state, _poll_rx, _) = test_state();
        let router = router(state);
        for name in ["Host", "Origin", "Sec-Fetch-Site"] {
            let mut request = Request::builder().method(Method::POST).uri("/api/refresh");
            if name != "Host" {
                request = request.header(header::HOST, "127.0.0.1:8080");
            }
            let value = HeaderValue::from_bytes(&[0xff]).expect("opaque header value");
            let request = request
                .header(name, value)
                .header(header::CONTENT_TYPE, "application/json");
            let (status, headers, _) = send(&router, request.body(Body::from("{}")).unwrap()).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{name}");
            assert!(
                headers.get(CSP).is_some(),
                "{name} rejection still carries CSP"
            );
        }
    }

    #[test]
    fn origin_parser_rejects_paths_userinfo_and_other_schemes() {
        assert!(origin_matches("http://127.0.0.1:8080", "127.0.0.1:8080"));
        assert!(origin_matches("http://localhost:8080", "localhost:8080"));
        assert!(origin_matches("https://localhost", "localhost:443"));
        assert!(!origin_matches("http://localhost:9090", "localhost:8080"));
        assert!(!origin_matches("http://127.0.0.1:8080", "localhost:8080"));
        assert!(!origin_matches("http://evil.example", "127.0.0.1:8080"));
        assert!(!origin_matches("null", "127.0.0.1:8080"));
        // Strict parsing: only a bare scheme://host[:port] origin is accepted.
        assert!(!origin_matches("http://localhost:8080/", "localhost:8080"));
        assert!(!origin_matches(
            "http://localhost:8080/path",
            "localhost:8080"
        ));
        assert!(!origin_matches(
            "http://localhost:8080?x=1",
            "localhost:8080"
        ));
        assert!(!origin_matches(
            "http://user@localhost:8080",
            "localhost:8080"
        ));
        assert!(!origin_matches("ftp://localhost:8080", "localhost:8080"));
        assert!(!origin_matches(
            "http://localhost:notaport",
            "localhost:8080"
        ));
        assert!(!origin_matches(
            "http://localhost:8080",
            "localhost:notaport"
        ));
    }

    #[tokio::test]
    async fn stream_connections_are_capped() {
        let (state, _, _) = test_state();
        state
            .sse_connections
            .store(MAX_SSE_CONNECTIONS, Ordering::SeqCst);
        let router = router(state.clone());
        let response = router
            .oneshot(
                Request::builder()
                    .uri("/api/stream")
                    .header(header::HOST, "127.0.0.1:8080")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            state.sse_connections.load(Ordering::SeqCst),
            MAX_SSE_CONNECTIONS
        );
    }

    #[tokio::test]
    async fn stream_connections_are_counted_and_released() {
        let (state, _, _) = test_state();
        let router = router(state.clone());
        let response = router
            .oneshot(
                Request::builder()
                    .uri("/api/stream")
                    .header(header::HOST, "127.0.0.1:8080")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(state.sse_connections.load(Ordering::SeqCst), 1);
        drop(response);
        assert_eq!(state.sse_connections.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn request_guard_host_and_origin_rules() {
        let loopback = RequestGuard::from_listen_host("127.0.0.1");
        assert!(loopback.allows(Some("127.0.0.1:8080"), None));
        assert!(loopback.allows(Some("localhost:8080"), None));
        assert!(loopback.allows(Some("[::1]:8080"), None));
        assert!(!loopback.allows(Some("evil.example:8080"), None));
        assert!(!loopback.allows(Some("127.0.0.1:notaport"), None));
        assert!(!loopback.allows(Some("user@localhost:8080"), None));
        assert!(!loopback.allows(Some("localhost:8080/path"), None));
        assert!(!loopback.allows(None, None));

        let wildcard = RequestGuard::from_listen_host("0.0.0.0");
        assert!(wildcard.allows(Some("192.168.1.5:8080"), None));
        assert!(
            !wildcard.allows(None, None),
            "missing Host is always refused"
        );

        let specific = RequestGuard::from_listen_host("telemetry.internal");
        assert!(specific.allows(Some("telemetry.internal:8080"), None));
        assert!(specific.allows(Some("localhost:8080"), None));
        assert!(!specific.allows(Some("other.internal:8080"), None));

        assert!(origin_matches("http://127.0.0.1:8080", "127.0.0.1:8080"));
        assert!(origin_matches("http://localhost:8080", "localhost:8080"));
        assert!(!origin_matches("http://localhost:9090", "localhost:8080"));
        assert!(!origin_matches("http://127.0.0.1:8080", "localhost:8080"));
        assert!(!origin_matches("http://evil.example", "127.0.0.1:8080"));
        assert!(!origin_matches("null", "127.0.0.1:8080"));
    }
}

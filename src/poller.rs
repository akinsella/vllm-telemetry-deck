//! Background polling loop: scrapes metrics and server metadata, emits state events.

use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::mpsc::{Receiver, UnboundedSender};

use crate::api::Api;
use crate::config::Config;
use crate::format::now_ms;
use crate::metrics::{self, Backend, Snapshot};
use crate::probe;

/// Re-fetch the model list every so often; models can be served dynamically.
const MODELS_REFRESH_MS: i64 = 30_000;
/// Back off failed or absent model/version requests instead of retrying every scrape.
const MODELS_RETRY_MS: i64 = 60_000;
const VERSION_RETRY_MS: i64 = 60_000;
/// Re-check `/version` and `system_fingerprint` periodically so an upgraded target does not look stale.
const VERSION_REFRESH_MS: i64 = 300_000;
const FINGERPRINT_REFRESH_MS: i64 = 600_000;
const FINGERPRINT_RETRY_MS: i64 = 60_000;
/// Repeat a persistent poll failure in stderr at most this often.
const FAILURE_LOG_INTERVAL_MS: i64 = 60_000;
/// Forced refreshes never start scrapes closer together than this, capping target load.
const MIN_FORCED_REFRESH_GAP: Duration = Duration::from_millis(100);
/// Limits for target-controlled metadata fields.
const MAX_MODELS: usize = 64;
const MAX_MODEL_CHARS: usize = 128;
const MAX_VERSION_CHARS: usize = 64;

/// Commands the dashboard can send to the poller.
pub(crate) enum PollCommand {
    RefreshNow,
}

/// One successful scrape. `metrics` is `None` in API-only mode: the server answered, but has
/// no `/metrics` endpoint or one in a format this build does not understand.
#[derive(Debug)]
pub(crate) struct ScrapePayload {
    pub(crate) ts_ms: i64,
    pub(crate) fetch_ms: f64,
    pub(crate) metrics: Option<(Backend, Snapshot)>,
    pub(crate) metrics_note: Option<String>,
    /// `/health` result (`Some(false)` = answered but unhealthy, `None` = not implemented/unknown).
    pub(crate) health_ok: Option<bool>,
    pub(crate) version: Option<String>,
    pub(crate) models: Vec<String>,
    pub(crate) fingerprint: Option<String>,
}

/// Events delivered to the monitor loop.
pub(crate) enum AppEvent {
    Scrape(Box<Result<ScrapePayload, String>>),
    ProbeDone(Box<probe::ProbeResult>),
}

struct ScrapeState {
    version: Option<String>,
    models: Vec<String>,
    fingerprint: Option<String>,
    models_next_ms: i64,
    version_next_ms: i64,
    fingerprint_next_ms: i64,
    last_ok: Option<bool>,
    last_health_ok: Option<bool>,
    last_failure_log_ms: i64,
}

fn log_scrape_outcome(state: &mut ScrapeState, result: &Result<ScrapePayload, String>, ts_ms: i64) {
    match result {
        Ok(_) => {
            if state.last_ok == Some(false) {
                eprintln!("target reachable again");
            }
            state.last_ok = Some(true);
        }
        Err(error) => {
            let due = state.last_ok != Some(false)
                || ts_ms - state.last_failure_log_ms >= FAILURE_LOG_INTERVAL_MS;
            if due {
                eprintln!("poll failed: {error}");
                state.last_failure_log_ms = ts_ms;
            }
            state.last_ok = Some(false);
        }
    }
}

/// Runs until the monitor drops its receiver: scrape, emit, wait one interval (interruptible by
/// [`PollCommand::RefreshNow`]), repeat.
pub(crate) async fn run(
    api: Api,
    config: Config,
    tx: UnboundedSender<AppEvent>,
    mut commands: Receiver<PollCommand>,
) {
    let mut state = ScrapeState {
        version: None,
        models: Vec::new(),
        fingerprint: None,
        models_next_ms: 0,
        version_next_ms: 0,
        fingerprint_next_ms: 0,
        last_ok: None,
        last_health_ok: None,
        last_failure_log_ms: 0,
    };

    loop {
        let started = Instant::now();
        let ts_ms = now_ms();
        let result = scrape_once(&api, &config, &mut state, ts_ms, started).await;
        log_scrape_outcome(&mut state, &result, ts_ms);
        if tx.send(AppEvent::Scrape(Box::new(result))).is_err() {
            break;
        }

        let wait = Duration::from_millis(config.refresh_ms)
            .saturating_sub(started.elapsed())
            .max(Duration::from_millis(50));
        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            command = commands.recv() => match command {
                Some(PollCommand::RefreshNow) => {
                    if started.elapsed() < MIN_FORCED_REFRESH_GAP {
                        tokio::time::sleep(MIN_FORCED_REFRESH_GAP - started.elapsed()).await;
                    }
                }
                None => break,
            },
        }
    }
}

async fn scrape_once(
    api: &Api,
    config: &Config,
    state: &mut ScrapeState,
    ts_ms: i64,
    started: Instant,
) -> Result<ScrapePayload, String> {
    // A reconnect or unhealthy->healthy transition means the server may have restarted or been
    // upgraded: refresh deployment metadata and re-learn the fingerprint.
    let reconnect = state.last_ok == Some(false);
    if reconnect {
        state.fingerprint = None;
        state.models_next_ms = 0;
        state.version_next_ms = 0;
        state.fingerprint_next_ms = 0;
    }
    let models_due = ts_ms >= state.models_next_ms;
    let version_due = ts_ms >= state.version_next_ms;

    let (metrics_res, health_res, models_res, version_res) = tokio::join!(
        api.get_text("/metrics"),
        api.get_text("/health"),
        async {
            if models_due {
                Some(api.get_text("/v1/models").await)
            } else {
                None
            }
        },
        async {
            if version_due {
                Some(api.get_text("/version").await)
            } else {
                None
            }
        },
    );

    if let Some(result) = version_res {
        let now = now_ms();
        let parsed = result
            .ok()
            .and_then(|text| parse_version(&text))
            .map(|version| api.redact(&version));
        match parsed {
            Some(version) => {
                if state.version.as_deref() != Some(version.as_str()) {
                    state.fingerprint = None;
                    state.fingerprint_next_ms = 0;
                }
                state.version = Some(version);
                state.version_next_ms = now + VERSION_REFRESH_MS;
            }
            None => state.version_next_ms = now + VERSION_RETRY_MS,
        }
    }

    let mut models_ok_now = false;
    if let Some(result) = models_res {
        let now = now_ms();
        let parsed = result
            .ok()
            .and_then(|text| parse_models_strict(&text))
            .map(|models| {
                models
                    .into_iter()
                    .map(|model| api.redact(&model))
                    .collect::<Vec<_>>()
            });
        match parsed {
            Some(models) => {
                models_ok_now = true;
                if !models.is_empty() {
                    if state.models != models {
                        state.fingerprint = None;
                        state.fingerprint_next_ms = 0;
                    }
                    state.models = models;
                    state.models_next_ms = now + MODELS_REFRESH_MS;
                } else {
                    state.models_next_ms = now + MODELS_RETRY_MS;
                }
            }
            None => state.models_next_ms = now + MODELS_RETRY_MS,
        }
    }

    let (metrics, metrics_note) = match &metrics_res {
        Ok(text) => match metrics::parse(text) {
            Some((backend, mut snapshot)) => {
                snapshot.redact(|value| api.redact(value));
                (Some((backend, snapshot)), None)
            }
            None => (
                None,
                Some("no supported metrics in /metrics response".to_string()),
            ),
        },
        Err(error) => (None, Some(format!("/metrics unavailable: {error}"))),
    };
    let health_ok = match &health_res {
        Ok(_) => Some(true),
        Err(error) if error == "HTTP 404" || error == "HTTP 405" => None,
        Err(_) => Some(false),
    };

    // Reachable if health, metrics or the OpenAI model list answered. A server exposing only
    // OpenAI endpoints is checked against /v1/models even when the periodic check is not due.
    let mut alive = health_res.is_ok() || metrics.is_some() || models_ok_now;
    if !alive
        && !models_due
        && let Ok(text) = api.get_text("/v1/models").await
        && let Some(models) = parse_models_strict(&text)
    {
        alive = true;
        let models = models
            .into_iter()
            .map(|model| api.redact(&model))
            .collect::<Vec<_>>();
        if !models.is_empty() {
            if state.models != models {
                state.fingerprint = None;
                state.fingerprint_next_ms = 0;
            }
            state.models = models;
        }
        state.models_next_ms = now_ms() + MODELS_REFRESH_MS;
    }
    if !alive {
        let detail = match (&health_res, &metrics_res) {
            (Err(health), Err(metrics)) => format!("health: {health}; metrics: {metrics}"),
            (Err(health), _) => format!("health: {health}"),
            (_, Err(metrics)) => format!("metrics: {metrics}"),
            _ => "server did not answer".to_string(),
        };
        return Err(detail);
    }
    let fetch_ms = started.elapsed().as_secs_f64() * 1_000.0;

    if health_ok == Some(true) && state.last_health_ok == Some(false) {
        state.fingerprint = None;
        state.fingerprint_next_ms = 0;
        state.version_next_ms = 0;
    }
    state.last_health_ok = health_ok;

    // The OpenAI API only exposes `system_fingerprint` on completions, so fetch it with the
    // smallest possible request (one token). Failure never fails the scrape.
    let now = now_ms();
    if now >= state.fingerprint_next_ms {
        let model = config
            .model
            .clone()
            .or_else(|| state.models.first().cloned());
        if let Some(model) = model {
            match probe::fetch_fingerprint(api, &model).await {
                Some(fingerprint) => {
                    state.fingerprint = Some(fingerprint);
                    state.fingerprint_next_ms = now + FINGERPRINT_REFRESH_MS;
                }
                None => state.fingerprint_next_ms = now + FINGERPRINT_RETRY_MS,
            }
        } else {
            state.fingerprint_next_ms = now + FINGERPRINT_RETRY_MS;
        }
    }

    Ok(ScrapePayload {
        ts_ms,
        fetch_ms,
        metrics,
        metrics_note,
        health_ok,
        version: state.version.clone(),
        models: state.models.clone(),
        fingerprint: state.fingerprint.clone(),
    })
}

fn parse_version(text: &str) -> Option<String> {
    if let Ok(value) = serde_json::from_str::<Value>(text) {
        return value
            .get("version")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(|v| v.chars().take(MAX_VERSION_CHARS).collect());
    }
    let trimmed = text.trim();
    (!trimmed.is_empty() && trimmed.len() <= MAX_VERSION_CHARS && !trimmed.starts_with('<'))
        .then(|| trimmed.to_string())
}

fn parse_models_strict(text: &str) -> Option<Vec<String>> {
    let value = serde_json::from_str::<Value>(text).ok()?;
    let data = value.get("data")?.as_array()?;
    Some(
        data.iter()
            .filter_map(|model| model.get("id").and_then(Value::as_str))
            .map(|id| id.chars().take(MAX_MODEL_CHARS).collect::<String>())
            .take(MAX_MODELS)
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    use axum::Json;
    use axum::Router;
    use axum::http::StatusCode;
    use axum::routing::{get, post};
    use serde_json::json;

    use crate::config::{ApiKey, ProbeSection};

    fn test_config(url: &str) -> Config {
        Config {
            url: url.to_string(),
            api_key: Some(ApiKey::new("test-key")),
            host: "127.0.0.1".into(),
            port: 8080,
            refresh_ms: 1_000,
            timeout_ms: 2_000,
            theme: "default".into(),
            model: None,
            history: 20,
            probe: ProbeSection::default(),
            config_path: PathBuf::from("test.toml"),
            config_loaded: false,
        }
    }

    fn fresh_state() -> ScrapeState {
        ScrapeState {
            version: None,
            models: Vec::new(),
            fingerprint: None,
            models_next_ms: 0,
            version_next_ms: 0,
            fingerprint_next_ms: 0,
            last_ok: None,
            last_health_ok: None,
            last_failure_log_ms: 0,
        }
    }

    async fn start_mock(app: Router) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}"), server)
    }

    fn full_mock() -> Router {
        Router::new()
            .route(
                "/metrics",
                get(|| async { include_str!("../tests/fixtures/vllm_metrics.txt") }),
            )
            .route("/health", get(|| async { "OK" }))
            .route("/version", get(|| async { Json(json!({ "version": "0.34.0" })) }))
            .route(
                "/v1/models",
                get(|| async {
                    Json(json!({ "data": [{ "id": "example-model" }, { "id": "example-model-mini" }] }))
                }),
            )
            .route(
                "/v1/chat/completions",
                post(|| async { Json(json!({ "system_fingerprint": "vllm-mock" })) }),
            )
    }

    #[tokio::test]
    async fn scrape_collects_metrics_metadata_models_and_fingerprint() {
        let (url, server) = start_mock(full_mock()).await;
        let config = test_config(&url);
        let api = Api::new(&config).expect("api");
        let mut state = fresh_state();
        let payload = scrape_once(&api, &config, &mut state, now_ms(), Instant::now())
            .await
            .expect("scrape succeeds");
        assert!(payload.metrics.is_some());
        assert!(payload.metrics_note.is_none());
        assert_eq!(payload.version.as_deref(), Some("0.34.0"));
        assert_eq!(
            payload.models,
            vec![
                "example-model".to_string(),
                "example-model-mini".to_string()
            ]
        );
        assert_eq!(payload.fingerprint.as_deref(), Some("vllm-mock"));
        server.abort();
    }

    #[tokio::test]
    async fn scrape_without_metrics_succeeds_in_api_only_mode() {
        let app = Router::new()
            .route("/metrics", get(|| async { StatusCode::NOT_FOUND }))
            .route("/health", get(|| async { "OK" }))
            .route("/version", get(|| async { StatusCode::NOT_FOUND }))
            .route(
                "/v1/models",
                get(|| async { Json(json!({ "data": [{ "id": "example-model" }] })) }),
            );
        let (url, server) = start_mock(app).await;
        let config = test_config(&url);
        let api = Api::new(&config).expect("api");
        let mut state = fresh_state();
        let payload = scrape_once(&api, &config, &mut state, now_ms(), Instant::now())
            .await
            .expect("api-only scrape succeeds");
        assert!(payload.metrics.is_none());
        assert!(
            payload
                .metrics_note
                .as_deref()
                .is_some_and(|note| note.contains("/metrics unavailable: HTTP 404"))
        );
        assert_eq!(payload.models, vec!["example-model".to_string()]);
        server.abort();
    }

    #[tokio::test]
    async fn scrape_reports_failure_when_health_and_metrics_both_fail() {
        let app = Router::new()
            .route("/metrics", get(|| async { StatusCode::NOT_FOUND }))
            .route("/health", get(|| async { StatusCode::SERVICE_UNAVAILABLE }))
            .route("/version", get(|| async { StatusCode::NOT_FOUND }))
            .route("/v1/models", get(|| async { StatusCode::NOT_FOUND }));
        let (url, server) = start_mock(app).await;
        let config = test_config(&url);
        let api = Api::new(&config).expect("api");
        let mut state = fresh_state();
        let error = scrape_once(&api, &config, &mut state, now_ms(), Instant::now())
            .await
            .expect_err("both endpoints failing is an offline scrape");
        assert!(error.contains("health: HTTP 503"), "{error}");
        assert!(error.contains("metrics: HTTP 404"), "{error}");
        server.abort();
    }

    #[test]
    fn persistent_failures_are_logged_on_transition_and_throttled() {
        let mut state = fresh_state();
        let failure = Err("connection failed".to_string());
        log_scrape_outcome(&mut state, &failure, 1_000);
        assert_eq!(state.last_ok, Some(false));
        assert_eq!(state.last_failure_log_ms, 1_000);
        log_scrape_outcome(&mut state, &failure, 30_000);
        assert_eq!(
            state.last_failure_log_ms, 1_000,
            "throttled within a minute"
        );
        log_scrape_outcome(&mut state, &failure, 61_000);
        assert_eq!(
            state.last_failure_log_ms, 61_000,
            "re-logged after a minute"
        );
        let ok = Ok(ScrapePayload {
            ts_ms: 62_000,
            fetch_ms: 1.0,
            metrics: None,
            metrics_note: None,
            health_ok: None,
            version: None,
            models: Vec::new(),
            fingerprint: None,
        });
        log_scrape_outcome(&mut state, &ok, 62_000);
        assert_eq!(state.last_ok, Some(true));
    }

    #[tokio::test]
    async fn unhealthy_health_with_healthy_metrics_is_flagged_not_dropped() {
        let app = Router::new()
            .route(
                "/metrics",
                get(|| async { include_str!("../tests/fixtures/vllm_metrics.txt") }),
            )
            .route("/health", get(|| async { StatusCode::SERVICE_UNAVAILABLE }))
            .route("/version", get(|| async { StatusCode::NOT_FOUND }))
            .route("/v1/models", get(|| async { StatusCode::NOT_FOUND }))
            .route(
                "/v1/chat/completions",
                post(|| async { StatusCode::SERVICE_UNAVAILABLE }),
            );
        let (url, server) = start_mock(app).await;
        let config = test_config(&url);
        let api = Api::new(&config).expect("api");
        let mut state = fresh_state();
        let payload = scrape_once(&api, &config, &mut state, now_ms(), Instant::now())
            .await
            .expect("metrics still answer while the engine is unhealthy");
        assert!(payload.metrics.is_some());
        assert_eq!(payload.health_ok, Some(false));
        server.abort();
    }

    #[tokio::test]
    async fn api_only_server_without_health_is_live_via_models() {
        let app = Router::new()
            .route("/metrics", get(|| async { StatusCode::NOT_FOUND }))
            .route("/health", get(|| async { StatusCode::NOT_FOUND }))
            .route("/version", get(|| async { StatusCode::NOT_FOUND }))
            .route(
                "/v1/models",
                get(|| async { Json(json!({ "data": [{ "id": "example-model" }] })) }),
            );
        let (url, server) = start_mock(app).await;
        let config = test_config(&url);
        let api = Api::new(&config).expect("api");
        let mut state = fresh_state();
        let payload = scrape_once(&api, &config, &mut state, now_ms(), Instant::now())
            .await
            .expect("models endpoint proves liveness");
        assert!(payload.metrics.is_none());
        assert_eq!(payload.health_ok, None);
        assert_eq!(payload.models, vec!["example-model".to_string()]);
        server.abort();
    }

    #[tokio::test]
    async fn missing_version_and_models_are_not_retried_every_scrape() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let version_hits = Arc::new(AtomicUsize::new(0));
        let model_hits = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route("/metrics", get(|| async { "not metrics" }))
            .route("/health", get(|| async { "OK" }))
            .route(
                "/version",
                get({
                    let version_hits = version_hits.clone();
                    move || {
                        version_hits.fetch_add(1, Ordering::SeqCst);
                        async { StatusCode::NOT_FOUND }
                    }
                }),
            )
            .route(
                "/v1/models",
                get({
                    let model_hits = model_hits.clone();
                    move || {
                        model_hits.fetch_add(1, Ordering::SeqCst);
                        async { StatusCode::NOT_FOUND }
                    }
                }),
            );
        let (url, server) = start_mock(app).await;
        let config = test_config(&url);
        let api = Api::new(&config).expect("api");
        let mut state = fresh_state();
        scrape_once(&api, &config, &mut state, now_ms(), Instant::now())
            .await
            .expect("health answers");
        scrape_once(&api, &config, &mut state, now_ms(), Instant::now())
            .await
            .expect("health answers");
        assert_eq!(version_hits.load(Ordering::SeqCst), 1);
        assert_eq!(model_hits.load(Ordering::SeqCst), 1);
        server.abort();
    }

    #[tokio::test]
    async fn fallback_models_refresh_clears_stale_fingerprint() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let degraded = Arc::new(AtomicBool::new(false));
        let app = Router::new()
            .route(
                "/metrics",
                get({
                    let degraded = degraded.clone();
                    move || {
                        let degraded = degraded.clone();
                        async move {
                            if degraded.load(Ordering::SeqCst) {
                                Err(StatusCode::NOT_FOUND)
                            } else {
                                Ok(include_str!("../tests/fixtures/vllm_metrics.txt"))
                            }
                        }
                    }
                }),
            )
            .route(
                "/health",
                get({
                    let degraded = degraded.clone();
                    move || {
                        let degraded = degraded.clone();
                        async move {
                            if degraded.load(Ordering::SeqCst) {
                                Err(StatusCode::SERVICE_UNAVAILABLE)
                            } else {
                                Ok("OK")
                            }
                        }
                    }
                }),
            )
            .route(
                "/version",
                get(|| async { Ok::<_, StatusCode>(Json(json!({ "version": "0.34.0" }))) }),
            )
            .route(
                "/v1/models",
                get({
                    let degraded = degraded.clone();
                    move || {
                        let degraded = degraded.clone();
                        async move {
                            let id = if degraded.load(Ordering::SeqCst) {
                                "beta"
                            } else {
                                "alpha"
                            };
                            Ok::<_, StatusCode>(Json(json!({ "data": [{ "id": id }] })))
                        }
                    }
                }),
            )
            .route(
                "/v1/chat/completions",
                post({
                    let degraded = degraded.clone();
                    move || {
                        let degraded = degraded.clone();
                        async move {
                            if degraded.load(Ordering::SeqCst) {
                                Err(StatusCode::SERVICE_UNAVAILABLE)
                            } else {
                                Ok::<_, StatusCode>(Json(json!({
                                    "system_fingerprint": "old-fp"
                                })))
                            }
                        }
                    }
                }),
            );
        let (url, server) = start_mock(app).await;
        let config = test_config(&url);
        let api = Api::new(&config).expect("api");
        let mut state = fresh_state();
        let first = scrape_once(&api, &config, &mut state, 1, Instant::now())
            .await
            .expect("first scrape");
        assert_eq!(first.models, vec!["alpha".to_string()]);
        assert_eq!(first.fingerprint.as_deref(), Some("old-fp"));

        degraded.store(true, Ordering::SeqCst);
        let second = scrape_once(&api, &config, &mut state, 1, Instant::now())
            .await
            .expect("fallback models endpoint keeps the server alive");
        assert_eq!(second.health_ok, Some(false));
        assert!(second.metrics.is_none());
        assert_eq!(second.models, vec!["beta".to_string()]);
        assert_eq!(
            second.fingerprint, None,
            "old model fingerprint must be cleared"
        );
        assert_eq!(state.fingerprint, None);
        server.abort();
    }

    #[tokio::test]
    async fn scrape_redacts_the_api_key_reflected_by_upstream_metadata() {
        let metrics = "\
vllm:num_requests_running{model_name=\"test-key\",engine=\"test-key\"} 1
vllm:kv_cache_usage_perc 0.1
vllm:cache_config_info{cache_dtype=\"test-key\"} 1
vllm:request_success_total{finished_reason=\"test-key\"} 2
vllm:admission_rejections_total{reason=\"test-key\"} 1
";
        let app = Router::new()
            .route("/metrics", get(move || async move { metrics }))
            .route("/health", get(|| async { "OK" }))
            .route(
                "/version",
                get(|| async { Json(json!({ "version": "test-key" })) }),
            )
            .route(
                "/v1/models",
                get(|| async { Json(json!({ "data": [{ "id": "test-key" }] })) }),
            )
            .route(
                "/v1/chat/completions",
                post(|| async { Json(json!({ "system_fingerprint": "test-key" })) }),
            );
        let (url, server) = start_mock(app).await;
        let config = test_config(&url);
        let api = Api::new(&config).expect("api");
        let mut state = fresh_state();
        let payload = scrape_once(&api, &config, &mut state, 1, Instant::now())
            .await
            .expect("scrape succeeds");
        assert!(
            !format!("{payload:?}").contains("test-key"),
            "reflected key leaked: {payload:?}"
        );
        assert_eq!(payload.version.as_deref(), Some("[redacted]"));
        assert_eq!(payload.models, vec!["[redacted]".to_string()]);
        assert_eq!(payload.fingerprint.as_deref(), Some("[redacted]"));
        let (_, snapshot) = payload.metrics.as_ref().expect("metrics");
        assert_eq!(snapshot.model_name, "[redacted]");
        assert_eq!(snapshot.engine, "[redacted]");
        assert_eq!(snapshot.cache_dtype.as_deref(), Some("[redacted]"));
        assert_eq!(snapshot.finished.get("[redacted]"), Some(&2.0));
        assert!(
            snapshot
                .admission_rejections
                .as_ref()
                .is_some_and(|map| map.contains_key("[redacted]"))
        );
        server.abort();
    }

    #[test]
    fn version_accepts_json_and_plain_text_and_is_capped() {
        assert_eq!(
            parse_version("{\"version\":\"0.34.0\"}").as_deref(),
            Some("0.34.0")
        );
        assert_eq!(parse_version("0.34.0\n").as_deref(), Some("0.34.0"));
        assert_eq!(parse_version(""), None);
        assert_eq!(parse_version("<html>not found</html>"), None);
        let long = "9".repeat(MAX_VERSION_CHARS + 5);
        assert_eq!(
            parse_version(&format!("{{\"version\":\"{long}\"}}"))
                .unwrap()
                .chars()
                .count(),
            MAX_VERSION_CHARS
        );
        assert_eq!(parse_version(&long), None);
    }

    #[test]
    fn models_are_extracted_from_openai_shape_and_capped() {
        let text = r#"{"object":"list","data":[{"id":"alpha","object":"model"},{"id":"beta","object":"model"}]}"#;
        assert_eq!(
            parse_models_strict(text),
            Some(vec!["alpha".to_string(), "beta".to_string()])
        );
        assert!(parse_models_strict("not json").is_none());
        assert_eq!(parse_models_strict("{\"data\":[]}"), Some(Vec::new()));

        let mut data = Vec::new();
        for index in 0..(MAX_MODELS + 10) {
            data.push(format!("{{\"id\":\"m{index}\"}}"));
        }
        let models = parse_models_strict(&format!("{{\"data\":[{}]}}", data.join(","))).unwrap();
        assert_eq!(models.len(), MAX_MODELS);

        let long_id = "x".repeat(MAX_MODEL_CHARS + 30);
        let models =
            parse_models_strict(&format!("{{\"data\":[{{\"id\":\"{long_id}\"}}]}}")).unwrap();
        assert_eq!(models[0].chars().count(), MAX_MODEL_CHARS);
    }
}

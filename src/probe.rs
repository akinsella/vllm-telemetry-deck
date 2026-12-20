//! Optional live probe: one streaming Chat Completions request with real TTFT and decode rate.

use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde::Serialize;
use serde_json::{Value, json};

use crate::api::Api;
use crate::config::Config;
use crate::format::{now_ms, rfc3339_ms};

/// Upper bound on bytes read from one probe stream; a stuck or run-away target cannot buffer forever.
const MAX_PROBE_STREAM_BYTES: usize = 8 * 1024 * 1024;
/// Hard wall-clock limit for one probe, including connect, headers and the whole stream.
const MAX_PROBE_DURATION: Duration = Duration::from_secs(120);
/// Target-controlled metadata strings kept in probe results (fingerprint, finish reason).
const MAX_METADATA_CHARS: usize = 64;

/// Result of one probe request, in the shape the UI table and JSON export consume.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ProbeResult {
    pub(crate) ts: String,
    pub(crate) ts_ms: i64,
    pub(crate) model: String,
    pub(crate) ok: bool,
    pub(crate) status: Option<u16>,
    pub(crate) error: Option<String>,
    /// Time from send to the first token-bearing chunk, in milliseconds.
    pub(crate) ttft_ms: Option<f64>,
    /// Time from send to the end of the stream, in milliseconds.
    pub(crate) total_ms: f64,
    pub(crate) prompt_tokens: Option<u64>,
    pub(crate) completion_tokens: Option<u64>,
    /// Approximate decode rate: (tokens - 1) over the first-to-last token-chunk span.
    pub(crate) tokens_per_sec: Option<f64>,
    /// Mean spacing between token-bearing chunks, in milliseconds.
    pub(crate) inter_token_ms: Option<f64>,
    /// Number of chunks that carried at least one token of text or reasoning.
    pub(crate) chunks: u32,
    pub(crate) finish_reason: Option<String>,
    pub(crate) fingerprint: Option<String>,
}

impl ProbeResult {
    /// Removes any reflected API-key material from target-controlled fields.
    fn redacted(mut self, redact: impl Fn(&str) -> String) -> Self {
        self.model = redact(&self.model);
        for text in [
            &mut self.error,
            &mut self.finish_reason,
            &mut self.fingerprint,
        ]
        .into_iter()
        .flatten()
        {
            *text = redact(text);
        }
        self
    }
}

/// Incremental decoder for `text/event-stream` responses. Feed arbitrary byte chunks.
/// Keeps a consumed-prefix offset and a scan cursor so each byte is inspected a bounded number
/// of times instead of rescanning the whole buffer for every push.
#[derive(Debug, Default)]
struct SseDecoder {
    buffer: Vec<u8>,
    start: usize,
    scan: usize,
}

impl SseDecoder {
    fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buffer.extend_from_slice(chunk);
        let mut payloads = Vec::new();
        let mut cursor = self.scan.max(self.start);
        loop {
            let Some((index, separator_len)) = find_separator_from(&self.buffer, cursor) else {
                // A separator can straddle two pushes; re-check only the last three bytes.
                self.scan = self.buffer.len().saturating_sub(3);
                break;
            };
            let raw = &self.buffer[self.start..index];
            let text = String::from_utf8_lossy(raw);
            if let Some(payload) = event_data(&text) {
                payloads.push(payload);
            }
            self.start = index + separator_len;
            cursor = self.start;
            if cursor >= self.buffer.len() {
                self.scan = self.buffer.len();
                break;
            }
        }
        if self.start > 0 {
            self.buffer.drain(..self.start);
            self.scan = self.scan.saturating_sub(self.start);
            self.start = 0;
        }
        payloads
    }

    fn finish(&mut self) -> Option<String> {
        if self.start >= self.buffer.len() {
            self.buffer.clear();
            self.start = 0;
            self.scan = 0;
            return None;
        }
        let raw = self.buffer[self.start..].to_vec();
        self.buffer.clear();
        self.start = 0;
        self.scan = 0;
        event_data(&String::from_utf8_lossy(&raw))
    }
}

/// Finds a blank line ending an SSE event: `\n\n` or `\r\n\r\n`, starting at `from`.
fn find_separator_from(buffer: &[u8], from: usize) -> Option<(usize, usize)> {
    let mut index = from;
    while index < buffer.len() {
        if buffer[index] == b'\r'
            && index + 3 < buffer.len()
            && buffer[index + 1] == b'\n'
            && buffer[index + 2] == b'\r'
            && buffer[index + 3] == b'\n'
        {
            return Some((index, 4));
        }
        if buffer[index] == b'\n' && index + 1 < buffer.len() && buffer[index + 1] == b'\n' {
            return Some((index, 2));
        }
        index += 1;
    }
    None
}

/// Joins the `data:` lines of one event. Returns `None` for comments and keep-alives.
fn event_data(event: &str) -> Option<String> {
    let mut lines = Vec::new();
    for line in event.lines() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if let Some(rest) = line.strip_prefix("data:") {
            lines.push(rest.strip_prefix(' ').unwrap_or(rest));
        }
    }
    if lines.is_empty() {
        None
    } else {
        Some(lines.join("\n"))
    }
}

struct Accum {
    started: Instant,
    first_token: Option<Instant>,
    last_token: Option<Instant>,
    token_chunks: u32,
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
    fingerprint: Option<String>,
    finish_reason: Option<String>,
    saw_done: bool,
}

impl Accum {
    fn new(started: Instant) -> Self {
        Self {
            started,
            first_token: None,
            last_token: None,
            token_chunks: 0,
            prompt_tokens: None,
            completion_tokens: None,
            fingerprint: None,
            finish_reason: None,
            saw_done: false,
        }
    }

    fn ingest(&mut self, payload: &str, now: Instant) {
        if payload.trim() == "[DONE]" {
            self.saw_done = true;
            return;
        }
        let Ok(value) = serde_json::from_str::<Value>(payload) else {
            return;
        };
        if let Some(fingerprint) = value
            .get("system_fingerprint")
            .and_then(Value::as_str)
            .filter(|fingerprint| !fingerprint.is_empty())
        {
            self.fingerprint = Some(fingerprint.chars().take(MAX_METADATA_CHARS).collect());
        }
        if let Some(usage) = value.get("usage").filter(|u| !u.is_null()) {
            self.prompt_tokens = usage.get("prompt_tokens").and_then(Value::as_u64);
            self.completion_tokens = usage.get("completion_tokens").and_then(Value::as_u64);
        }
        let Some(choices) = value.get("choices").and_then(Value::as_array) else {
            return;
        };
        let mut token_chunk = false;
        for choice in choices {
            if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
                self.finish_reason = Some(reason.chars().take(MAX_METADATA_CHARS).collect());
            }
            if delta_has_text(choice.get("delta")) {
                token_chunk = true;
            }
        }
        if token_chunk {
            self.token_chunks += 1;
            self.first_token.get_or_insert(now);
            self.last_token = Some(now);
        }
    }

    fn into_result(
        self,
        ts_ms: i64,
        model: &str,
        status: Option<u16>,
        mut error: Option<String>,
    ) -> ProbeResult {
        let total_secs = self.started.elapsed().as_secs_f64();
        let completion = self
            .completion_tokens
            .or((self.token_chunks > 0).then_some(u64::from(self.token_chunks)));
        let completion_count = completion.unwrap_or(0) as f64;

        if error.is_none() && !status.is_some_and(|code| (200..300).contains(&code)) {
            error = Some(format!("HTTP {}", status.unwrap_or(0)));
        }
        if error.is_none() && completion_count <= 0.0 {
            error = Some("stream ended without tokens".to_string());
        }
        if error.is_none() && self.finish_reason.is_none() && !self.saw_done {
            error = Some("stream ended before finish_reason or [DONE]".to_string());
        }
        let ok = error.is_none();

        let ttft_secs = self
            .first_token
            .map(|first| (first - self.started).as_secs_f64());
        let span_secs = match (self.first_token, self.last_token) {
            (Some(first), Some(last)) => (last - first).as_secs_f64(),
            _ => 0.0,
        };
        let inter_token_ms = (self.token_chunks >= 2 && span_secs > 0.0)
            .then(|| span_secs * 1_000.0 / f64::from(self.token_chunks - 1));
        let decode_tail = ttft_secs
            .map(|ttft| (total_secs - ttft).max(0.0))
            .unwrap_or(0.0);
        let decode_window = decode_window_secs(span_secs, decode_tail);
        // N tokens span N-1 inter-token intervals; dividing N by the span would overcount.
        let tokens_per_sec = (completion_count >= 2.0 && decode_window > 0.0)
            .then(|| (completion_count - 1.0) / decode_window);

        ProbeResult {
            ts: rfc3339_ms(ts_ms),
            ts_ms,
            model: model.to_string(),
            ok,
            status,
            error,
            ttft_ms: ttft_secs.map(|secs| secs * 1_000.0),
            total_ms: total_secs * 1_000.0,
            prompt_tokens: self.prompt_tokens,
            completion_tokens: completion,
            tokens_per_sec,
            inter_token_ms,
            chunks: self.token_chunks,
            finish_reason: self.finish_reason,
            fingerprint: self.fingerprint,
        }
    }
}

/// Smallest decode window we trust: below this, chunk arrival was one buffered read or clock noise.
const MIN_DECODE_WINDOW_SECS: f64 = 0.0005;

/// Picks the first-to-last-token span when it is measurable, otherwise the time between the first
/// token and the end of the stream (a server that flushes several tokens in one read).
fn decode_window_secs(span_secs: f64, decode_tail_secs: f64) -> f64 {
    if span_secs >= MIN_DECODE_WINDOW_SECS {
        span_secs
    } else if decode_tail_secs >= MIN_DECODE_WINDOW_SECS {
        decode_tail_secs
    } else {
        0.0
    }
}

fn delta_has_text(delta: Option<&Value>) -> bool {
    let Some(delta) = delta else {
        return false;
    };
    let non_empty = |key: &str| {
        delta
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|text| !text.is_empty())
    };
    non_empty("content")
        || non_empty("reasoning")
        || non_empty("reasoning_content")
        || delta
            .get("tool_calls")
            .and_then(Value::as_array)
            .is_some_and(|calls| !calls.is_empty())
}

/// Sends one streaming probe and measures it. Optional: the dashboard never probes on its own
/// unless the user turns auto-probe on or presses `p`.
pub(crate) async fn run(api: &Api, config: &Config, model: &str) -> ProbeResult {
    run_with_deadline(api, config, model, MAX_PROBE_DURATION).await
}

async fn run_with_deadline(
    api: &Api,
    config: &Config,
    model: &str,
    max_duration: Duration,
) -> ProbeResult {
    let started = Instant::now();
    let ts_ms = now_ms();
    let mut accum = Accum::new(started);
    let total_deadline = tokio::time::Instant::from_std(started + max_duration);
    let redact = |text: &str| api.redact(text);
    let body = json!({
        "model": model,
        "messages": [{"role": "user", "content": config.probe.prompt}],
        "max_tokens": config.probe.max_tokens,
        "temperature": 0,
        "stream": true,
        "stream_options": {"include_usage": true},
    });

    let response = match tokio::time::timeout_at(
        total_deadline,
        api.post_stream("/v1/chat/completions", &body),
    )
    .await
    {
        Ok(Ok(response)) => response,
        Ok(Err((status, message))) => {
            return accum
                .into_result(ts_ms, model, status, Some(message))
                .redacted(redact);
        }
        Err(_) => {
            return accum
                .into_result(
                    ts_ms,
                    model,
                    None,
                    Some("probe exceeded the time limit".into()),
                )
                .redacted(redact);
        }
    };
    let status = response.status().as_u16();
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_string();
    let mut stream = response.bytes_stream();
    let mut decoder = SseDecoder::default();
    let mut error = None;
    let mut total_bytes = 0usize;
    let idle_timeout = Duration::from_millis(config.timeout_ms);
    if !content_type.is_empty()
        && !content_type
            .to_ascii_lowercase()
            .contains("text/event-stream")
    {
        error = Some(format!(
            "unexpected Content-Type: {}",
            content_type.chars().take(80).collect::<String>()
        ));
    }

    while error.is_none() {
        let idle_deadline = tokio::time::Instant::now() + idle_timeout;
        let next =
            match tokio::time::timeout_at(idle_deadline.min(total_deadline), stream.next()).await {
                Ok(next) => next,
                Err(_) => {
                    error = Some(if tokio::time::Instant::now() >= total_deadline {
                        "probe exceeded the time limit".to_string()
                    } else {
                        "stream timed out".to_string()
                    });
                    break;
                }
            };
        let Some(chunk) = next else {
            break;
        };
        match chunk {
            Ok(bytes) => {
                total_bytes = total_bytes.saturating_add(bytes.len());
                if total_bytes > MAX_PROBE_STREAM_BYTES {
                    error = Some(format!("stream exceeds {MAX_PROBE_STREAM_BYTES} bytes"));
                    break;
                }
                for payload in decoder.push(&bytes) {
                    accum.ingest(&payload, Instant::now());
                }
            }
            Err(err) => {
                error = Some(if err.is_timeout() {
                    "stream timed out".to_string()
                } else {
                    "stream interrupted".to_string()
                });
                break;
            }
        }
    }
    if error.is_none()
        && let Some(payload) = decoder.finish()
    {
        accum.ingest(&payload, Instant::now());
    }

    accum
        .into_result(ts_ms, model, Some(status), error)
        .redacted(redact)
}

/// One-token non-streaming request used to learn `system_fingerprint` once a model is known.
/// The OpenAI API only reports the fingerprint on completions, not on `/version` or `/metrics`.
pub(crate) async fn fetch_fingerprint(api: &Api, model: &str) -> Option<String> {
    let body = json!({
        "model": model,
        "messages": [{"role": "user", "content": "Reply with one word: ok"}],
        "max_tokens": 1,
        "temperature": 0,
        "stream": false,
    });
    let value = api.post_json("/v1/chat/completions", &body).await.ok()?;
    value
        .get("system_fingerprint")
        .and_then(Value::as_str)
        .filter(|fingerprint| !fingerprint.is_empty())
        .map(|fingerprint| {
            api.redact(
                &fingerprint
                    .chars()
                    .take(MAX_METADATA_CHARS)
                    .collect::<String>(),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Duration;

    use axum::Router;
    use axum::http::{StatusCode, header};
    use axum::response::IntoResponse;
    use axum::routing::post;

    use crate::config::{ApiKey, ProbeSection};

    const BASIC_SSE: &str = include_str!("../tests/fixtures/sse_stream_basic.txt");
    const USAGE_SSE: &str = include_str!("../tests/fixtures/sse_stream_usage.txt");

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

    #[tokio::test]
    async fn run_measures_a_local_streaming_mock_end_to_end() {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|| async {
                ([(header::CONTENT_TYPE, "text/event-stream")], USAGE_SSE).into_response()
            }),
        );
        let (url, server) = start_mock(app).await;
        let config = test_config(&url);
        let api = Api::new(&config).expect("api");
        let result = run(&api, &config, "example-model").await;
        assert!(result.ok, "probe failed: {:?}", result.error);
        assert_eq!(result.status, Some(200));
        assert_eq!(result.completion_tokens, Some(8));
        assert_eq!(result.prompt_tokens, Some(38));
        assert_eq!(result.finish_reason.as_deref(), Some("length"));
        assert_eq!(
            result.fingerprint.as_deref(),
            Some("vllm-0.0.0-tp8-ep-fixture")
        );
        assert!(result.ttft_ms.is_some());
        server.abort();
    }

    #[tokio::test]
    async fn run_allows_a_stream_longer_than_the_request_timeout() {
        use axum::body::Body;
        use futures_util::stream;

        let app = Router::new().route(
            "/v1/chat/completions",
            post(|| async {
                let chunks = stream::unfold(0u32, |step| async move {
                    if step >= 8 {
                        return None;
                    }
                    if step > 0 {
                        tokio::time::sleep(Duration::from_millis(75)).await;
                    }
                    let payload = if step == 7 {
                        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n"
                    } else {
                        "data: {\"choices\":[{\"delta\":{\"content\":\"x\"},\"finish_reason\":null}]}\n\n"
                    };
                    Some((Ok::<_, std::convert::Infallible>(payload.to_string()), step + 1))
                });
                (
                    [(header::CONTENT_TYPE, "text/event-stream")],
                    Body::from_stream(chunks),
                )
                    .into_response()
            }),
        );
        let (url, server) = start_mock(app).await;
        let mut config = test_config(&url);
        config.timeout_ms = 300;
        let api = Api::new(&config).expect("api");
        let result = run(&api, &config, "example-model").await;
        assert!(result.ok, "slow healthy stream failed: {:?}", result.error);
        assert!(
            result.total_ms > 300.0,
            "test stream must outlast timeout_ms, got {} ms",
            result.total_ms
        );
        assert_eq!(result.completion_tokens, Some(7));
        server.abort();
    }

    #[tokio::test]
    async fn consecutive_probes_do_not_reuse_a_streaming_connection() {
        use axum::extract::ConnectInfo;
        use std::collections::HashSet;
        use std::net::SocketAddr;
        use std::sync::{Arc, Mutex};

        let seen = Arc::new(Mutex::new(HashSet::<SocketAddr>::new()));
        let app = Router::new().route(
            "/v1/chat/completions",
            post({
                let seen = seen.clone();
                move |ConnectInfo(addr): ConnectInfo<SocketAddr>| {
                    let seen = seen.clone();
                    async move {
                        if !seen.lock().unwrap().insert(addr) {
                            return (
                                StatusCode::BAD_GATEWAY,
                                "connection reused for a second probe",
                            )
                                .into_response();
                        }
                        ([(header::CONTENT_TYPE, "text/event-stream")], USAGE_SSE).into_response()
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await;
        });

        let config = test_config(&format!("http://{addr}"));
        let api = Api::new(&config).expect("api");
        let first = run(&api, &config, "example-model").await;
        let second = run(&api, &config, "example-model").await;
        assert!(first.ok, "first probe failed: {:?}", first.error);
        assert!(
            second.ok,
            "second probe reused the streaming connection: {:?}",
            second.error
        );
        assert_eq!(seen.lock().unwrap().len(), 2);
        server.abort();
    }

    #[tokio::test]
    async fn run_surfaces_upstream_http_errors() {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|| async {
                (StatusCode::SERVICE_UNAVAILABLE, "model overloaded").into_response()
            }),
        );
        let (url, server) = start_mock(app).await;
        let config = test_config(&url);
        let api = Api::new(&config).expect("api");
        let result = run(&api, &config, "example-model").await;
        assert!(!result.ok);
        assert_eq!(result.status, Some(503));
        assert_eq!(result.error.as_deref(), Some("model overloaded"));
        server.abort();
    }

    #[tokio::test]
    async fn run_stops_a_stream_that_exceeds_the_byte_cap() {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|| async {
                (
                    [(header::CONTENT_TYPE, "text/event-stream")],
                    vec![b'x'; MAX_PROBE_STREAM_BYTES + 1],
                )
                    .into_response()
            }),
        );
        let (url, server) = start_mock(app).await;
        let config = test_config(&url);
        let api = Api::new(&config).expect("api");
        let result = run(&api, &config, "example-model").await;
        assert!(!result.ok);
        assert!(
            result
                .error
                .as_deref()
                .is_some_and(|error| error.contains("exceeds")),
            "unexpected probe error: {:?}",
            result.error
        );
        server.abort();
    }

    #[tokio::test]
    async fn run_stops_a_stream_that_trickles_past_the_total_deadline() {
        use axum::body::Body;
        use futures_util::stream;

        let app = Router::new().route(
            "/v1/chat/completions",
            post(|| async {
                let chunks = stream::unfold(0u32, |step| async move {
                    tokio::time::sleep(Duration::from_millis(30)).await;
                    let payload = "data: {\"choices\":[{\"delta\":{\"content\":\"x\"},\"finish_reason\":null}]}\n\n";
                    Some((
                        Ok::<_, std::convert::Infallible>(payload.to_string()),
                        step + 1,
                    ))
                });
                (
                    [(header::CONTENT_TYPE, "text/event-stream")],
                    Body::from_stream(chunks),
                )
                    .into_response()
            }),
        );
        let (url, server) = start_mock(app).await;
        let config = test_config(&url);
        let api = Api::new(&config).expect("api");
        let started = Instant::now();
        let result =
            run_with_deadline(&api, &config, "example-model", Duration::from_millis(200)).await;
        assert!(!result.ok);
        assert_eq!(
            result.error.as_deref(),
            Some("probe exceeded the time limit")
        );
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "deadline should stop the trickling stream promptly"
        );
        server.abort();
    }

    #[tokio::test]
    async fn run_redacts_the_api_key_reflected_in_stream_metadata() {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|| async {
                let body = "data: {\"system_fingerprint\":\"test-key\",\"choices\":[{\"delta\":{\"content\":\"x\"},\"finish_reason\":\"test-key\"}]}\n\ndata: [DONE]\n\n";
                ([(header::CONTENT_TYPE, "text/event-stream")], body).into_response()
            }),
        );
        let (url, server) = start_mock(app).await;
        let config = test_config(&url);
        let api = Api::new(&config).expect("api");
        let result = run(&api, &config, "example-model").await;
        assert!(result.ok, "probe failed: {:?}", result.error);
        assert_eq!(result.fingerprint.as_deref(), Some("[redacted]"));
        assert_eq!(result.finish_reason.as_deref(), Some("[redacted]"));
        let text = serde_json::to_string(&result).expect("serialize probe result");
        assert!(!text.contains("test-key"), "{text}");
        server.abort();
    }

    #[tokio::test]
    async fn run_redacts_the_api_key_reflected_in_content_type() {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|| async {
                (
                    [(header::CONTENT_TYPE, "text/plain; echo=test-key")],
                    "not a stream",
                )
                    .into_response()
            }),
        );
        let (url, server) = start_mock(app).await;
        let config = test_config(&url);
        let api = Api::new(&config).expect("api");
        let result = run(&api, &config, "example-model").await;
        assert!(!result.ok);
        assert!(
            result
                .error
                .as_deref()
                .is_some_and(|error| error.contains("[redacted]")),
            "unexpected error: {:?}",
            result.error
        );
        let text = serde_json::to_string(&result).expect("serialize probe result");
        assert!(!text.contains("test-key"), "{text}");
        server.abort();
    }

    #[test]
    fn finish_reason_and_fingerprint_are_capped() {
        let started = Instant::now();
        let mut accum = Accum::new(started);
        let huge = "x".repeat(4_096);
        let payload = format!(
            r#"{{"system_fingerprint":"{huge}","choices":[{{"delta":{{"content":"a"}},"finish_reason":"{huge}"}}]}}"#
        );
        accum.ingest(&payload, started + Duration::from_millis(10));
        let result = accum.into_result(1, "example-model", Some(200), None);
        assert!(result.ok);
        assert_eq!(
            result.finish_reason.unwrap().chars().count(),
            MAX_METADATA_CHARS
        );
        assert_eq!(
            result.fingerprint.unwrap().chars().count(),
            MAX_METADATA_CHARS
        );
    }

    #[test]
    fn decoder_reassembles_events_across_byte_boundaries() {
        let mut decoder = SseDecoder::default();
        let mut payloads = Vec::new();
        for chunk in USAGE_SSE.as_bytes().chunks(7) {
            payloads.extend(decoder.push(chunk));
        }
        payloads.extend(decoder.finish());
        assert_eq!(payloads.len(), 6);
        assert_eq!(payloads.last().unwrap(), "[DONE]");
        assert!(payloads[0].starts_with('{'));
        let value: Value = serde_json::from_str(&payloads[4]).expect("usage chunk is json");
        assert_eq!(value["usage"]["completion_tokens"], 8);
    }

    #[test]
    fn decoder_accepts_crlf_and_ignores_comments() {
        let mut decoder = SseDecoder::default();
        let text = ": keep-alive\r\n\r\ndata: {\"a\":1}\r\n\r\ndata: [DONE]\r\n\r\ndata: tail";
        let payloads = decoder.push(text.as_bytes());
        assert_eq!(
            payloads,
            vec!["{\"a\":1}".to_string(), "[DONE]".to_string()]
        );
        assert_eq!(decoder.finish().as_deref(), Some("tail"));
    }

    #[test]
    fn basic_stream_without_usage_counts_tokens_per_chunk() {
        let started = Instant::now();
        let mut accum = Accum::new(started);
        let mut now = started;
        for payload in SseDecoder::default().push(BASIC_SSE.as_bytes()) {
            now += Duration::from_millis(20);
            accum.ingest(&payload, now);
        }
        let result = accum.into_result(1, "example-model", Some(200), None);
        assert!(result.ok);
        assert_eq!(result.completion_tokens, Some(4));
        assert_eq!(result.prompt_tokens, None);
        assert_eq!(result.chunks, 4);
        assert_eq!(result.finish_reason.as_deref(), Some("length"));
        assert_eq!(
            result.fingerprint.as_deref(),
            Some("vllm-0.0.0-tp8-ep-fixture")
        );
        assert!(result.ttft_ms.is_some());
        assert!(result.inter_token_ms.is_some());
        assert!(result.tokens_per_sec.is_some());
    }

    #[test]
    fn usage_stream_reports_usage_and_fingerprint() {
        let started = Instant::now();
        let mut accum = Accum::new(started);
        let mut now = started;
        for payload in SseDecoder::default().push(USAGE_SSE.as_bytes()) {
            now += Duration::from_millis(25);
            accum.ingest(&payload, now);
        }
        let result = accum.into_result(2, "example-model", Some(200), None);
        assert!(result.ok);
        assert_eq!(result.completion_tokens, Some(8));
        assert_eq!(result.prompt_tokens, Some(38));
        assert_eq!(result.chunks, 3);
        assert_eq!(
            result.fingerprint.as_deref(),
            Some("vllm-0.0.0-tp8-ep-fixture")
        );
        assert_eq!(result.finish_reason.as_deref(), Some("length"));
        assert!(result.tokens_per_sec.unwrap() > 0.0);
        assert!((result.inter_token_ms.unwrap() - 25.0).abs() < 1e-9);
    }

    #[test]
    fn empty_or_errored_streams_are_not_successes() {
        let started = Instant::now();
        let accum = Accum::new(started);
        let result = accum.into_result(3, "example-model", Some(200), None);
        assert!(!result.ok);
        assert!(result.error.is_some());

        let accum = Accum::new(started);
        let result = accum.into_result(4, "example-model", Some(503), Some("HTTP 503".into()));
        assert!(!result.ok);
        assert_eq!(result.status, Some(503));
    }

    #[test]
    fn decode_window_prefers_span_and_falls_back_to_tail() {
        assert!((decode_window_secs(0.1, 0.2) - 0.1).abs() < 1e-12);
        assert!((decode_window_secs(0.000_068, 0.005_1) - 0.005_1).abs() < 1e-12);
        assert_eq!(decode_window_secs(0.000_1, 0.000_2), 0.0);
    }

    #[test]
    fn throughput_uses_n_minus_one_intervals_and_chunk_gap_or_done() {
        let started = Instant::now();
        let mut accum = Accum::new(started);
        for step in 1..=5 {
            let payload = format!(
                r#"{{"choices":[{{"delta":{{"content":"x"}},"finish_reason":{}}}]}}"#,
                if step == 5 { "\"length\"" } else { "null" }
            );
            accum.ingest(&payload, started + Duration::from_millis(step * 10));
        }
        let result = accum.into_result(1, "example-model", Some(200), None);
        assert!(result.ok, "{:?}", result.error);
        assert_eq!(result.chunks, 5);
        let inter = result.inter_token_ms.expect("chunk gap");
        assert!((inter - 10.0).abs() < 1e-6, "inter_token_ms={inter}");
        let rate = result.tokens_per_sec.expect("decode rate");
        assert!(
            (rate - 100.0).abs() < 1e-6,
            "expected 4 tokens / 0.04s, got {rate}"
        );
    }

    #[test]
    fn multi_choice_chunk_counts_once_and_unfinished_stream_fails() {
        let started = Instant::now();
        let mut accum = Accum::new(started);
        accum.ingest(
            r#"{"choices":[{"delta":{"content":"a"},"finish_reason":null},{"delta":{"content":"b"},"finish_reason":null}]}"#,
            started,
        );
        assert_eq!(accum.token_chunks, 1);
        let unfinished = accum.into_result(1, "example-model", Some(200), None);
        assert!(!unfinished.ok);
        assert!(
            unfinished
                .error
                .as_deref()
                .is_some_and(|error| error.contains("finish_reason"))
        );

        let mut accum = Accum::new(started);
        accum.ingest(
            r#"{"choices":[{"delta":{"content":"a"},"finish_reason":null}]}"#,
            started,
        );
        accum.ingest("[DONE]", started);
        assert!(accum.into_result(2, "example-model", Some(200), None).ok);
    }

    #[test]
    fn decoder_handles_many_events_without_losing_boundaries() {
        let mut text = String::new();
        for index in 0..500 {
            text.push_str(&format!("data: {{\"n\":{index}}}\n\n"));
        }
        let mut decoder = SseDecoder::default();
        let mut payloads = Vec::new();
        for chunk in text.as_bytes().chunks(13) {
            payloads.extend(decoder.push(chunk));
        }
        assert_eq!(payloads.len(), 500);
        assert_eq!(payloads[0], "{\"n\":0}");
        assert_eq!(payloads[499], "{\"n\":499}");
        assert_eq!(decoder.finish(), None);
    }

    #[test]
    fn decoder_handles_a_long_partial_event_without_rescanning_from_zero() {
        let payload = format!("data: {{\"text\":\"{}\"}}\n\n", "x".repeat(40_000));
        let mut decoder = SseDecoder::default();
        let mut payloads = Vec::new();
        for chunk in payload.as_bytes().chunks(97) {
            payloads.extend(decoder.push(chunk));
        }
        assert_eq!(payloads.len(), 1);
        assert!(payloads[0].starts_with("{\"text\":\"xxx"));
        assert!(payloads[0].ends_with("\"}"));
        assert_eq!(decoder.finish(), None);
    }

    #[test]
    fn role_only_chunk_is_not_a_token() {
        let started = Instant::now();
        let mut accum = Accum::new(started);
        accum.ingest(
            r#"{"choices":[{"delta":{"role":"assistant","content":""},"finish_reason":null}]}"#,
            started,
        );
        assert_eq!(accum.token_chunks, 0);
        assert!(accum.first_token.is_none());
    }
}

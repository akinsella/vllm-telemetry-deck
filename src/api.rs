//! Thin HTTP client for one OpenAI-compatible server: metrics, health, version, models.

use std::time::Duration;

use anyhow::{Context, Result};
use reqwest::RequestBuilder;
use serde_json::Value;

use crate::config::{ApiKey, Config};

/// Upper bound on text bodies fetched from the target (metrics, models, version).
const MAX_TEXT_BODY: usize = 16 * 1024 * 1024;
/// Upper bound on JSON bodies fetched from the target.
const MAX_JSON_BODY: usize = 8 * 1024 * 1024;
/// Only the start of an upstream error body is kept and shown to the browser.
const MAX_ERROR_BODY: usize = 4 * 1024;

/// Shared HTTP handle. Cloning is cheap and shares the connection pool.
#[derive(Clone)]
pub(crate) struct Api {
    client: reqwest::Client,
    /// Separate client for streaming probes: no whole-request timeout, only connect/header/idle limits.
    stream_client: reqwest::Client,
    base: String,
    api_key: Option<ApiKey>,
    timeout: Duration,
}

impl Api {
    /// Builds the client with the configured timeout and user agent.
    pub(crate) fn new(config: &Config) -> Result<Self> {
        // reqwest is built with `rustls-no-provider`; install the lighter `ring` provider once.
        static CRYPTO_PROVIDER: std::sync::Once = std::sync::Once::new();
        CRYPTO_PROVIDER.call_once(|| {
            // ring is chosen over aws-lc-rs to keep the build light (no cmake); it lacks
            // post-quantum key exchange, which is not needed for a localhost dashboard.
            #[allow(deprecated)]
            let _ = rustls::crypto::ring::default_provider().install_default();
        });
        let timeout = Duration::from_millis(config.timeout_ms);
        let base_url = reqwest::Url::parse(&config.url).context("parsing target URL")?;
        let user_agent = concat!("vllm-telemetry-deck/", env!("CARGO_PKG_VERSION"));
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .redirect(same_origin_policy(&base_url))
            .user_agent(user_agent)
            .build()
            .context("building HTTP client")?;
        let stream_client = reqwest::Client::builder()
            .connect_timeout(timeout)
            .redirect(same_origin_policy(&base_url))
            .user_agent(user_agent)
            // SSE probes get a fresh connection each time. Some gateways and proxies mishandle
            // a second request on a connection that just carried a streaming POST and answer
            // with 502, so never keep probe connections idle for reuse.
            .pool_max_idle_per_host(0)
            .build()
            .context("building streaming HTTP client")?;
        Ok(Self {
            client,
            stream_client,
            base: base_url.as_str().trim_end_matches('/').to_string(),
            api_key: config.api_key.clone().filter(|key| !key.is_empty()),
            timeout,
        })
    }

    fn get(&self, path: &str) -> RequestBuilder {
        let request = self.client.get(format!("{}{}", self.base, path));
        match &self.api_key {
            Some(key) => request.bearer_auth(key.expose()),
            None => request,
        }
    }

    fn post(&self, path: &str) -> RequestBuilder {
        self.request(&self.client, path)
    }

    fn request(&self, client: &reqwest::Client, path: &str) -> RequestBuilder {
        let request = client.post(format!("{}{}", self.base, path));
        match &self.api_key {
            Some(key) => request.bearer_auth(key.expose()),
            None => request,
        }
    }

    /// Replaces any occurrence of the configured key in target-controlled text.
    pub(crate) fn redact(&self, text: &str) -> String {
        redact_secret(text, self.api_key.as_ref().map(ApiKey::expose))
    }

    /// GETs a text body, treating any non-2xx status as an error.
    pub(crate) async fn get_text(&self, path: &str) -> Result<String, String> {
        let response = self
            .get(path)
            .send()
            .await
            .map_err(|error| self.redact(&friendly_error(error)))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("HTTP {}", status.as_u16()));
        }
        read_text_limited(response, MAX_TEXT_BODY)
            .await
            .map_err(|error| self.redact(&error))
    }

    /// POSTs JSON and parses a JSON response.
    pub(crate) async fn post_json(
        &self,
        path: &str,
        body: &Value,
    ) -> Result<Value, (Option<u16>, String)> {
        let response = self
            .post(path)
            .json(body)
            .send()
            .await
            .map_err(|error| (None, self.redact(&friendly_error(error))))?;
        let status = response.status();
        if !status.is_success() {
            return Err((Some(status.as_u16()), self.error_detail(response).await));
        }
        let text = read_text_limited(response, MAX_JSON_BODY)
            .await
            .map_err(|error| (Some(status.as_u16()), self.redact(&error)))?;
        serde_json::from_str::<Value>(&text)
            .map_err(|error| (Some(status.as_u16()), format!("invalid JSON: {error}")))
    }

    /// POSTs JSON and returns the streaming response, mapping failures to `(status, message)`.
    pub(crate) async fn post_stream(
        &self,
        path: &str,
        body: &Value,
    ) -> Result<reqwest::Response, (Option<u16>, String)> {
        let request = self
            .request(&self.stream_client, path)
            .header(reqwest::header::ACCEPT, "text/event-stream")
            .header(reqwest::header::CONNECTION, "close")
            .json(body);
        let response = tokio::time::timeout(self.timeout, request.send())
            .await
            .map_err(|_| (None, "request timed out".to_string()))?
            .map_err(|error| (None, self.redact(&friendly_error(error))))?;
        let status = response.status();
        if !status.is_success() {
            return Err((Some(status.as_u16()), self.error_detail(response).await));
        }
        Ok(response)
    }

    async fn error_detail(&self, response: reqwest::Response) -> String {
        match read_prefix(response, MAX_ERROR_BODY).await {
            Ok(detail) => snippet(&self.redact(&detail)),
            Err(error) => snippet(&self.redact(&format!(
                "could not read error body: {}",
                friendly_error(error)
            ))),
        }
    }
}

/// Replaces any occurrence of the configured key in upstream text with `[redacted]`.
fn redact_secret(text: &str, secret: Option<&str>) -> String {
    match secret {
        Some(secret) if !secret.is_empty() => text.replace(secret, "[redacted]"),
        _ => text.to_string(),
    }
}

/// Reads a whole body while enforcing `limit`; fails instead of buffering unbounded input.
async fn read_text_limited(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<String, String> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| format!("reading body: {}", friendly_error(error)))?
    {
        if bytes.len() + chunk.len() > limit {
            return Err(format!("response body exceeds {limit} bytes"));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Reads at most `limit` bytes from a response body (used for bounded error snippets).
async fn read_prefix(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<String, reqwest::Error> {
    let mut bytes = Vec::new();
    while bytes.len() < limit {
        let Some(chunk) = response.chunk().await? else {
            break;
        };
        let remaining = limit - bytes.len();
        let take = remaining.min(chunk.len());
        bytes.extend_from_slice(&chunk[..take]);
        if take < chunk.len() {
            break;
        }
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn same_origin_policy(base: &reqwest::Url) -> reqwest::redirect::Policy {
    let base = base.clone();
    reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= 4 {
            return attempt.error("too many redirects");
        }
        if same_origin(attempt.url(), &base) {
            attempt.follow()
        } else {
            attempt.error("cross-origin redirect refused")
        }
    })
}

fn same_origin(left: &reqwest::Url, right: &reqwest::Url) -> bool {
    left.scheme() == right.scheme()
        && left.host_str() == right.host_str()
        && left.port_or_known_default() == right.port_or_known_default()
}

/// Maps reqwest errors to short generic messages that never echo the target URL or credentials.
fn friendly_error(error: reqwest::Error) -> String {
    if error.is_timeout() {
        "request timed out".to_string()
    } else if error.is_connect() {
        "connection failed".to_string()
    } else if error.is_redirect() {
        "redirect refused".to_string()
    } else if error.is_body() || error.is_decode() {
        "response error".to_string()
    } else {
        "request failed".to_string()
    }
}

fn snippet(text: &str) -> String {
    let clean = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.is_empty() {
        "empty error body".to_string()
    } else if clean.chars().count() > 160 {
        let short: String = clean.chars().take(159).collect();
        format!("{short}…")
    } else {
        clean
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_snippets_are_single_line_and_bounded() {
        assert_eq!(snippet(""), "empty error body");
        assert_eq!(snippet(" line one\n  line two "), "line one line two");
        let long = "x".repeat(400);
        let short = snippet(&long);
        assert!(short.ends_with('…'));
        assert_eq!(short.chars().count(), 160);
    }

    #[test]
    fn secrets_are_redacted_from_upstream_text() {
        assert_eq!(
            redact_secret("bad key super-secret-key here", Some("super-secret-key")),
            "bad key [redacted] here"
        );
        assert_eq!(redact_secret("nothing to hide", None), "nothing to hide");
        assert_eq!(redact_secret("keep", Some("")), "keep");
    }

    #[tokio::test]
    async fn upstream_error_bodies_are_capped_and_redacted() {
        use axum::routing::post;
        use axum::{Router, http::StatusCode};
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|| async {
                (
                    StatusCode::UNAUTHORIZED,
                    format!("echo super-secret-key {}", "x".repeat(10_000)),
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let config = Config {
            url: format!("http://{addr}"),
            api_key: Some(ApiKey::new("super-secret-key")),
            host: "127.0.0.1".into(),
            port: 8080,
            refresh_ms: 1_000,
            timeout_ms: 1_000,
            theme: "default".into(),
            model: None,
            history: 20,
            probe: crate::config::ProbeSection::default(),
            config_path: std::path::PathBuf::from("test.toml"),
            config_loaded: false,
        };
        let api = Api::new(&config).expect("api");
        let (status, detail) = api
            .post_json("/v1/chat/completions", &serde_json::json!({}))
            .await
            .expect_err("401 is an error");
        assert_eq!(status, Some(401));
        assert!(!detail.contains("super-secret-key"), "{detail}");
        assert!(detail.contains("[redacted]"), "{detail}");
        assert!(detail.chars().count() <= 160, "{detail}");
        server.abort();
    }

    #[tokio::test]
    async fn cross_origin_redirects_are_refused() {
        use axum::Router;
        use axum::http::{HeaderMap, StatusCode};
        use axum::response::Redirect;
        use axum::routing::get;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};

        let second_auth = Arc::new(Mutex::new(None::<String>));
        let second_hits = Arc::new(AtomicUsize::new(0));
        let second_app = Router::new().route(
            "/metrics",
            get({
                let second_auth = second_auth.clone();
                let second_hits = second_hits.clone();
                move |headers: HeaderMap| {
                    let second_auth = second_auth.clone();
                    let second_hits = second_hits.clone();
                    async move {
                        second_hits.fetch_add(1, Ordering::SeqCst);
                        *second_auth.lock().unwrap() = headers
                            .get("authorization")
                            .and_then(|value| value.to_str().ok())
                            .map(str::to_string);
                        (StatusCode::OK, "redirected-ok")
                    }
                }
            }),
        );
        let second_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind second");
        let second_addr = second_listener.local_addr().expect("second addr");
        let second_server = tokio::spawn(async move {
            let _ = axum::serve(second_listener, second_app).await;
        });

        let first_auth = Arc::new(Mutex::new(None::<String>));
        let target = format!("http://{second_addr}/metrics");
        let first_app = Router::new().route(
            "/metrics",
            get({
                let first_auth = first_auth.clone();
                move |headers: HeaderMap| {
                    let first_auth = first_auth.clone();
                    let target = target.clone();
                    async move {
                        *first_auth.lock().unwrap() = headers
                            .get("authorization")
                            .and_then(|value| value.to_str().ok())
                            .map(str::to_string);
                        Redirect::temporary(&target)
                    }
                }
            }),
        );
        let first_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind first");
        let first_addr = first_listener.local_addr().expect("first addr");
        let first_server = tokio::spawn(async move {
            let _ = axum::serve(first_listener, first_app).await;
        });

        let config = test_config(&format!("http://{first_addr}"));
        let api = Api::new(&config).expect("api");
        let error = api
            .get_text("/metrics")
            .await
            .expect_err("cross-origin redirect must be refused");
        assert!(!error.contains("super-secret-key"), "{error}");
        assert_eq!(
            first_auth.lock().unwrap().as_deref(),
            Some("Bearer super-secret-key")
        );
        assert_eq!(
            second_hits.load(Ordering::SeqCst),
            0,
            "the redirected request must never reach another origin"
        );
        assert!(second_auth.lock().unwrap().is_none());
        first_server.abort();
        second_server.abort();
    }

    #[tokio::test]
    async fn same_origin_redirects_are_followed() {
        use axum::Router;
        use axum::response::Redirect;
        use axum::routing::get;

        let app = Router::new()
            .route(
                "/metrics",
                get(|| async { Redirect::temporary("/metrics-final") }),
            )
            .route("/metrics-final", get(|| async { "same-origin-ok" }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let config = test_config(&format!("http://{addr}"));
        let api = Api::new(&config).expect("api");
        assert_eq!(
            api.get_text("/metrics")
                .await
                .expect("same-origin redirect"),
            "same-origin-ok"
        );
        server.abort();
    }

    fn test_config(url: &str) -> Config {
        Config {
            url: url.to_string(),
            api_key: Some(ApiKey::new("super-secret-key")),
            host: "127.0.0.1".into(),
            port: 8080,
            refresh_ms: 1_000,
            timeout_ms: 2_000,
            theme: "default".into(),
            model: None,
            history: 20,
            probe: crate::config::ProbeSection::default(),
            config_path: std::path::PathBuf::from("test.toml"),
            config_loaded: false,
        }
    }
}

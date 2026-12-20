//! The JSON state view streamed to the browser over SSE and served at `/api/state`.

use serde::Serialize;

use crate::app::{App, MessageKind};
use crate::config::ProbeSection;
use crate::metrics::{Backend, Histogram, Percentiles, Snapshot};
use crate::probe::ProbeResult;
use crate::stats::{
    DECODE_TPS, E2E_P95_MS, IntervalStats, KV_PERCENT, POLL_ERROR, PREFILL_TPS, PREFIX_HIT,
    RECENT_WINDOW_MS, RUNNING, SPEC_ACCEPT, TTFT_P95_MS, WAITING,
};

#[derive(Serialize)]
pub(crate) struct CfgView<'a> {
    pub(crate) url: &'a str,
    pub(crate) listen: String,
    pub(crate) refresh_ms: u64,
    pub(crate) timeout_ms: u64,
    pub(crate) theme: &'a str,
    pub(crate) history: usize,
    pub(crate) probe: &'a ProbeSection,
    pub(crate) config_loaded: bool,
    pub(crate) api_key_set: bool,
}

#[derive(Serialize)]
pub(crate) struct MessageView<'a> {
    pub(crate) text: &'a str,
    pub(crate) kind: MessageKind,
    pub(crate) until_ms: i64,
}

/// Cumulative latency histograms (samples since the server started), if any.
#[derive(Serialize, Default)]
pub(crate) struct CumulativeView {
    pub(crate) ttft: Option<Percentiles>,
    pub(crate) e2e: Option<Percentiles>,
    pub(crate) inter_token: Option<Percentiles>,
    pub(crate) queue_time: Option<Percentiles>,
    pub(crate) prefill_time: Option<Percentiles>,
    pub(crate) decode_time: Option<Percentiles>,
}

impl CumulativeView {
    fn from_snapshot(snapshot: Option<&Snapshot>) -> Self {
        let percentiles = |histogram: Option<&Histogram>| {
            histogram
                .map(Histogram::cumulative_percentiles)
                .filter(|p| p.samples > 0)
        };
        let Some(snapshot) = snapshot else {
            return Self::default();
        };
        Self {
            ttft: percentiles(snapshot.ttft.as_ref()),
            e2e: percentiles(snapshot.e2e.as_ref()),
            inter_token: percentiles(snapshot.inter_token.as_ref()),
            queue_time: percentiles(snapshot.queue_time.as_ref()),
            prefill_time: percentiles(snapshot.prefill_time.as_ref()),
            decode_time: percentiles(snapshot.decode_time.as_ref()),
        }
    }
}

/// Rolling-window latency percentiles (default "Last 60s" source).
#[derive(Serialize)]
pub(crate) struct RecentView {
    pub(crate) window_ms: u64,
    pub(crate) ttft: Option<Percentiles>,
    pub(crate) e2e: Option<Percentiles>,
    pub(crate) inter_token: Option<Percentiles>,
    pub(crate) queue_time: Option<Percentiles>,
    pub(crate) prefill_time: Option<Percentiles>,
    pub(crate) decode_time: Option<Percentiles>,
}

impl RecentView {
    fn from_app(app: &App, now_ms: i64) -> Self {
        let snapshot = app.recent_latency.snapshot(now_ms);
        Self {
            window_ms: RECENT_WINDOW_MS as u64,
            ttft: snapshot.ttft,
            e2e: snapshot.e2e,
            inter_token: snapshot.inter_token,
            queue_time: snapshot.queue_time,
            prefill_time: snapshot.prefill_time,
            decode_time: snapshot.decode_time,
        }
    }
}

/// Selected chart window returned to the browser. Arrays are uniform time bins: live samples
/// enter at the right edge and every series has the same length.
pub(crate) const DEFAULT_WINDOW_SECS: u64 = 300;
pub(crate) const MAX_WINDOW_SECS: u64 = 24 * 60 * 60;

#[derive(Serialize)]
pub(crate) struct HistoryView {
    pub(crate) window_ms: u64,
    pub(crate) step_ms: u64,
    pub(crate) prefill_tps: Vec<Option<f64>>,
    pub(crate) decode_tps: Vec<Option<f64>>,
    pub(crate) prefix_hit: Vec<Option<f64>>,
    pub(crate) ttft_p95_ms: Vec<Option<f64>>,
    pub(crate) e2e_p95_ms: Vec<Option<f64>>,
    pub(crate) spec_accept: Vec<Option<f64>>,
    pub(crate) poll_error: Vec<Option<f64>>,
    pub(crate) running: Vec<Option<f64>>,
    pub(crate) waiting: Vec<Option<f64>>,
    pub(crate) kv_percent: Vec<Option<f64>>,
}

impl HistoryView {
    fn from_app(app: &App, now_ms: i64, window_secs: u64) -> Self {
        let window = app.history.window(now_ms, window_secs);
        let [
            prefill_tps,
            decode_tps,
            prefix_hit,
            ttft_p95_ms,
            e2e_p95_ms,
            spec_accept,
            poll_error,
            running,
            waiting,
            kv_percent,
        ] = window.series;
        debug_assert_eq!(PREFILL_TPS, 0);
        debug_assert_eq!(DECODE_TPS, 1);
        debug_assert_eq!(PREFIX_HIT, 2);
        debug_assert_eq!(TTFT_P95_MS, 3);
        debug_assert_eq!(E2E_P95_MS, 4);
        debug_assert_eq!(SPEC_ACCEPT, 5);
        debug_assert_eq!(POLL_ERROR, 6);
        debug_assert_eq!(RUNNING, 7);
        debug_assert_eq!(WAITING, 8);
        debug_assert_eq!(KV_PERCENT, 9);
        Self {
            window_ms: window.window_ms,
            step_ms: window.step_ms,
            prefill_tps,
            decode_tps,
            prefix_hit,
            ttft_p95_ms,
            e2e_p95_ms,
            spec_accept,
            poll_error,
            running,
            waiting,
            kv_percent,
        }
    }
}

/// Complete state of the dashboard as the browser sees it.
#[derive(Serialize)]
pub(crate) struct StateView<'a> {
    pub(crate) now_ms: i64,
    pub(crate) started_ms: i64,
    pub(crate) started_at: &'a str,
    pub(crate) cfg: CfgView<'a>,
    pub(crate) online: bool,
    pub(crate) ever_ok: bool,
    pub(crate) api_only: bool,
    pub(crate) backend: Option<&'static str>,
    pub(crate) backend_name: Option<&'static str>,
    pub(crate) metrics_note: Option<&'a str>,
    pub(crate) health_ok: Option<bool>,
    pub(crate) version: Option<&'a str>,
    pub(crate) fingerprint: Option<&'a str>,
    pub(crate) models: &'a [String],
    pub(crate) selected_model: Option<&'a str>,
    pub(crate) last_ok_ms: Option<i64>,
    pub(crate) last_attempt_ms: Option<i64>,
    pub(crate) last_fetch_ms: Option<f64>,
    pub(crate) last_error: Option<&'a str>,
    pub(crate) age_secs: Option<f64>,
    pub(crate) ok_polls: u64,
    pub(crate) failed_polls: u64,
    pub(crate) rolling_error_rate: Option<f64>,
    pub(crate) snapshot: Option<&'a Snapshot>,
    pub(crate) cumulative: CumulativeView,
    pub(crate) recent: RecentView,
    pub(crate) interval: Option<&'a IntervalStats>,
    pub(crate) history: HistoryView,
    pub(crate) probes: Vec<&'a ProbeResult>,
    pub(crate) probe_in_flight: bool,
    pub(crate) probe_started_ms: Option<i64>,
    pub(crate) auto_probe: bool,
    pub(crate) next_auto_probe_ms: Option<i64>,
    pub(crate) message: Option<MessageView<'a>>,
}

/// Builds the serializable view of `app` at `now_ms` with the default chart window.
#[cfg(test)]
pub(crate) fn state_view(app: &App, now_ms: i64) -> StateView<'_> {
    state_view_window(app, now_ms, DEFAULT_WINDOW_SECS)
}

/// Builds the serializable view of `app` at `now_ms` for the requested chart window.
pub(crate) fn state_view_window(app: &App, now_ms: i64, window_secs: u64) -> StateView<'_> {
    StateView {
        now_ms,
        started_ms: app.started_ms,
        started_at: &app.started_at,
        cfg: CfgView {
            url: &app.cfg.url,
            listen: format_host_port(&app.cfg.host, app.cfg.port),
            refresh_ms: app.cfg.refresh_ms,
            timeout_ms: app.cfg.timeout_ms,
            theme: &app.cfg.theme,
            history: app.cfg.history,
            probe: &app.cfg.probe,
            config_loaded: app.cfg.config_loaded,
            api_key_set: app.cfg.api_key.is_some(),
        },
        online: app.online,
        ever_ok: app.ever_ok,
        api_only: app.is_api_only(),
        backend: app.backend.map(|backend| match backend {
            Backend::Vllm => "vllm",
        }),
        backend_name: app.backend.map(Backend::name),
        metrics_note: app.metrics_note.as_deref(),
        health_ok: app.health_ok,
        version: app.version.as_deref(),
        fingerprint: app.fingerprint.as_deref(),
        models: &app.models,
        selected_model: app.selected_model.as_deref(),
        last_ok_ms: app.last_ok_ms,
        last_attempt_ms: app.last_attempt_ms,
        last_fetch_ms: app.last_fetch_ms,
        last_error: app.last_error.as_deref(),
        age_secs: app.age_secs(now_ms),
        ok_polls: app.ok_polls,
        failed_polls: app.failed_polls,
        rolling_error_rate: app.rolling_error_rate(now_ms),
        snapshot: app.snapshot.as_ref(),
        cumulative: CumulativeView::from_snapshot(app.snapshot.as_ref()),
        recent: RecentView::from_app(app, now_ms),
        interval: app.interval.as_ref(),
        history: HistoryView::from_app(app, now_ms, window_secs),
        probes: app.probes.iter().collect(),
        probe_in_flight: app.probe_in_flight,
        probe_started_ms: app.probe_started_ms,
        auto_probe: app.auto_probe,
        next_auto_probe_ms: app.next_auto_probe_ms,
        message: app
            .message
            .as_ref()
            .filter(|message| now_ms < message.until_ms)
            .map(|message| MessageView {
                text: &message.text,
                kind: message.kind,
                until_ms: message.until_ms,
            }),
    }
}

/// Formats a listen host and port, bracketing IPv6 literals (`[::1]:8080`).
pub(crate) fn format_host_port(host: &str, port: u16) -> String {
    let host = host.trim();
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// Serializes the default state view to JSON, surfacing serialization errors to the caller.
pub(crate) fn state_json(app: &App, now_ms: i64) -> Result<String, serde_json::Error> {
    state_json_window(app, now_ms, DEFAULT_WINDOW_SECS)
}

/// Serializes the state view for a chart window to JSON.
pub(crate) fn state_json_window(
    app: &App,
    now_ms: i64,
    window_secs: u64,
) -> Result<String, serde_json::Error> {
    serde_json::to_string(&state_view_window(app, now_ms, window_secs))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::metrics::Histogram;
    use crate::poller::ScrapePayload;
    use std::path::PathBuf;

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
            history: 3,
            probe: ProbeSection::default(),
            config_path: PathBuf::from("test.toml"),
            config_loaded: false,
        }
    }

    fn hist(cumulative: Vec<f64>) -> Histogram {
        Histogram {
            bounds: vec![0.1, 1.0, f64::INFINITY],
            count: cumulative[2],
            cumulative,
            sum: 2.0,
        }
    }

    #[test]
    fn state_view_carries_history_and_cumulative_percentiles() {
        let mut app = App::new(config(), 1_000);
        for (ts, factor) in [(1_000_i64, 0.0_f64), (2_000, 1.0)] {
            let snapshot = Snapshot {
                running: 2.0,
                prefill_tokens_total: 1_000.0 + factor * 400.0,
                decode_tokens_total: 500.0 + factor * 200.0,
                ttft: Some(hist(vec![
                    2.0 + factor * 2.0,
                    9.0 + factor * 9.0,
                    10.0 + factor * 10.0,
                ])),
                ..Snapshot::default()
            };
            app.apply_scrape(
                Ok(ScrapePayload {
                    ts_ms: ts,
                    fetch_ms: 3.0,
                    metrics: Some((Backend::Vllm, snapshot)),
                    metrics_note: None,
                    health_ok: Some(true),
                    version: Some("0.34.0".into()),
                    models: vec!["example-model".into()],
                    fingerprint: Some("vllm-test".into()),
                }),
                ts,
            );
        }
        let json = state_json(&app, 2_000).expect("state json");
        assert!(!json.contains("super-secret-key"));
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["online"], true);
        assert_eq!(value["backend"], "vllm");
        assert_eq!(value["backend_name"], "vLLM");
        assert_eq!(value["cfg"]["api_key_set"], true);
        let series = value["history"]["prefill_tps"].as_array().unwrap();
        assert!(!series.is_empty());
        assert_eq!(series.last(), Some(&serde_json::json!(400.0)));
        assert_eq!(value["history"]["window_ms"], 300_000);
        assert_eq!(value["history"]["step_ms"], 100_000);
        assert!(value["cumulative"]["ttft"]["p95"].as_f64().is_some());
        assert!(value["recent"]["ttft"]["p95"].as_f64().is_some());
        assert_eq!(value["recent"]["window_ms"], 60_000);
        assert!(value["interval"]["ttft"]["p95"].as_f64().is_some());
        assert_eq!(value["selected_model"], "example-model");
    }

    #[test]
    fn recent_latency_window_bridges_a_quiet_interval() {
        let mut app = App::new(config(), 1_000);
        let snapshots = [
            (1_000_i64, vec![2.0, 8.0, 10.0, 10.0]),
            (2_000, vec![4.0, 18.0, 20.0, 20.0]),
            (3_000, vec![4.0, 18.0, 20.0, 20.0]),
        ];
        for (ts, cumulative) in snapshots {
            let snapshot = Snapshot {
                running: 1.0,
                ttft: Some(Histogram {
                    bounds: vec![0.1, 0.5, 1.0, f64::INFINITY],
                    cumulative,
                    sum: 8.0,
                    count: 20.0,
                }),
                ..Snapshot::default()
            };
            app.apply_scrape(
                Ok(ScrapePayload {
                    ts_ms: ts,
                    fetch_ms: 3.0,
                    metrics: Some((Backend::Vllm, snapshot)),
                    metrics_note: None,
                    health_ok: Some(true),
                    version: Some("0.34.0".into()),
                    models: vec!["example-model".into()],
                    fingerprint: None,
                }),
                ts,
            );
        }
        let value: serde_json::Value =
            serde_json::from_str(&state_json(&app, 3_000).expect("state json")).unwrap();
        assert!(value["interval"]["ttft"].is_null(), "quiet scrape is empty");
        assert_eq!(value["recent"]["ttft"]["samples"], 10);
        assert_eq!(value["recent"]["window_ms"], 60_000);

        let expired: serde_json::Value =
            serde_json::from_str(&state_json(&app, 62_001).expect("state json")).unwrap();
        assert!(expired["recent"]["ttft"].is_null());
    }

    #[test]
    fn selected_window_resizes_every_history_series_uniformly() {
        let mut app = App::new(config(), 1_000);
        for (ts, factor) in [(1_000_i64, 0.0_f64), (2_000, 1.0)] {
            let snapshot = Snapshot {
                running: 2.0 + factor,
                waiting: 1.0,
                kv_cache_usage: Some(0.5),
                prefill_tokens_total: 1_000.0 + factor * 400.0,
                decode_tokens_total: 500.0 + factor * 200.0,
                prefix_queries_total: Some(100.0 + factor * 10.0),
                prefix_hits_total: Some(50.0 + factor * 5.0),
                spec_drafts_total: 10.0 + factor * 2.0,
                spec_draft_tokens_total: 50.0 + factor * 10.0,
                spec_accepted_tokens_total: 25.0 + factor * 5.0,
                ..Snapshot::default()
            };
            app.apply_scrape(
                Ok(ScrapePayload {
                    ts_ms: ts,
                    fetch_ms: 3.0,
                    metrics: Some((Backend::Vllm, snapshot)),
                    metrics_note: None,
                    health_ok: Some(true),
                    version: Some("0.34.0".into()),
                    models: vec!["example-model".into()],
                    fingerprint: None,
                }),
                ts,
            );
        }
        let value: serde_json::Value =
            serde_json::from_str(&state_json_window(&app, 2_000, 30).expect("state json")).unwrap();
        assert_eq!(value["history"]["window_ms"], 30_000);
        assert_eq!(value["history"]["step_ms"], 10_000);
        let series = [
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
        for key in series {
            let values = value["history"][key]
                .as_array()
                .unwrap_or_else(|| panic!("{key}"));
            assert_eq!(values.len(), 3, "{key} should use the same fixed bins");
        }
    }

    #[test]
    fn expired_messages_are_not_serialized() {
        let mut app = App::new(config(), 0);
        app.set_message("saved", MessageKind::Ok, 500);
        let early: serde_json::Value =
            serde_json::from_str(&state_json(&app, 100).expect("state json")).unwrap();
        assert_eq!(early["message"]["kind"], "ok");
        let late: serde_json::Value =
            serde_json::from_str(&state_json(&app, 500).expect("state json")).unwrap();
        assert!(late["message"].is_null());
    }

    #[test]
    fn ipv6_listen_address_is_bracketed() {
        assert_eq!(format_host_port("::1", 8080), "[::1]:8080");
        assert_eq!(format_host_port("127.0.0.1", 8080), "127.0.0.1:8080");
        assert_eq!(format_host_port("localhost", 80), "localhost:80");
    }

    #[test]
    fn api_only_state_is_online_without_a_snapshot() {
        let mut app = App::new(config(), 0);
        app.apply_scrape(
            Ok(ScrapePayload {
                ts_ms: 1_000,
                fetch_ms: 2.0,
                metrics: None,
                metrics_note: Some("/metrics unavailable: HTTP 404".into()),
                health_ok: None,
                version: None,
                models: vec!["example-model".into()],
                fingerprint: None,
            }),
            1_000,
        );
        let value: serde_json::Value =
            serde_json::from_str(&state_json(&app, 1_000).expect("state json")).unwrap();
        assert_eq!(value["online"], true);
        assert_eq!(value["api_only"], true);
        assert!(value["snapshot"].is_null());
        assert_eq!(value["metrics_note"], "/metrics unavailable: HTTP 404");
    }

    #[test]
    fn browser_fixture_keys_match_the_server_state_shape() {
        use std::collections::BTreeSet;
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../tests/js/state.fixture.json"))
                .expect("fixture json");
        let mut app = App::new(config(), 1_000);
        app.apply_scrape(
            Ok(ScrapePayload {
                ts_ms: 1_000,
                fetch_ms: 2.0,
                metrics: Some((Backend::Vllm, Snapshot::default())),
                metrics_note: None,
                health_ok: Some(true),
                version: Some("0.34.0".into()),
                models: vec!["example-model".into()],
                fingerprint: None,
            }),
            1_000,
        );
        let actual = serde_json::to_value(state_view(&app, 2_000)).expect("state value");
        let keys = |value: &serde_json::Value| -> BTreeSet<String> {
            value.as_object().expect("object").keys().cloned().collect()
        };
        assert_eq!(
            keys(&actual),
            keys(&fixture),
            "top-level state keys drifted"
        );
        assert_eq!(
            keys(&actual["cfg"]),
            keys(&fixture["cfg"]),
            "cfg keys drifted"
        );
        assert_eq!(
            keys(&actual["snapshot"]),
            keys(&fixture["snapshot"]),
            "snapshot keys drifted"
        );
        assert_eq!(
            keys(&actual["history"]),
            keys(&fixture["history"]),
            "history keys drifted"
        );
    }
}

//! Dashboard state and the transitions driven by poll results, probe results, and controls.

use std::collections::VecDeque;

use serde::Serialize;

use crate::config::Config;
use crate::format::{now_ms, rfc3339_ms};
use crate::metrics::{Backend, Snapshot};
use crate::poller::ScrapePayload;
use crate::probe::ProbeResult;
use crate::stats::{History, HistorySample, IntervalStats, LatencyDeltas, RecentLatency};

const MESSAGE_MS: i64 = 4_000;
const ERROR_WINDOW_MS: i64 = 60_000;
/// Bounded poll history: 4 hours at the default 1 s cadence (24 minutes at the 100 ms minimum).
const MAX_RECORDS: usize = 14_400;
const MAX_PROBES: usize = 200;

/// Severity of the transient footer message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum MessageKind {
    Info,
    Ok,
    Err,
}

/// Transient message shown in the footer for a few seconds.
#[derive(Debug, Clone)]
pub(crate) struct Message {
    pub(crate) text: String,
    pub(crate) kind: MessageKind,
    pub(crate) until_ms: i64,
}

/// One row of the exported session: a poll that succeeded or failed.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct PollRecord {
    pub(crate) ts: String,
    pub(crate) ts_ms: i64,
    pub(crate) ok: bool,
    pub(crate) error: Option<String>,
    pub(crate) fetch_ms: Option<f64>,
    /// Why metrics are missing in API-only mode (not an error).
    pub(crate) note: Option<String>,
    pub(crate) health_ok: Option<bool>,
    pub(crate) snapshot: Option<Snapshot>,
    pub(crate) interval: Option<IntervalStats>,
}

/// All session state rendered by the dashboard and written by event handlers.
pub(crate) struct App {
    pub(crate) cfg: Config,
    pub(crate) started_ms: i64,
    pub(crate) started_at: String,

    pub(crate) snapshot: Option<Snapshot>,
    pub(crate) interval: Option<IntervalStats>,
    /// Backend that produced the latest metrics (`None` in API-only mode).
    pub(crate) backend: Option<Backend>,
    /// Why metrics are unavailable in API-only mode.
    pub(crate) metrics_note: Option<String>,
    pub(crate) online: bool,
    /// `/health` result from the latest scrape: `Some(false)` means the target answered but
    /// its engine health endpoint reported unhealthy (e.g. vLLM 503 on a dead engine).
    pub(crate) health_ok: Option<bool>,
    pub(crate) ever_ok: bool,
    pub(crate) last_ok_ms: Option<i64>,
    pub(crate) last_attempt_ms: Option<i64>,
    pub(crate) last_fetch_ms: Option<f64>,
    pub(crate) last_error: Option<String>,

    pub(crate) version: Option<String>,
    pub(crate) fingerprint: Option<String>,
    pub(crate) models: Vec<String>,
    pub(crate) selected_model: Option<String>,

    pub(crate) history: History,
    pub(crate) recent_latency: RecentLatency,
    pub(crate) poll_outcomes: VecDeque<(i64, bool)>,
    pub(crate) ok_polls: u64,
    pub(crate) failed_polls: u64,
    pub(crate) records: VecDeque<PollRecord>,

    pub(crate) probes: VecDeque<ProbeResult>,
    pub(crate) probe_in_flight: bool,
    pub(crate) probe_started_ms: Option<i64>,
    pub(crate) auto_probe: bool,
    pub(crate) next_auto_probe_ms: Option<i64>,

    pub(crate) message: Option<Message>,
}

impl App {
    pub(crate) fn new(cfg: Config, now: i64) -> Self {
        let history = History::new(cfg.refresh_ms, cfg.history);
        let selected_model = cfg.model.clone();
        Self {
            cfg,
            started_ms: now,
            started_at: rfc3339_ms(now),
            snapshot: None,
            interval: None,
            backend: None,
            metrics_note: None,
            online: false,
            health_ok: None,
            ever_ok: false,
            last_ok_ms: None,
            last_attempt_ms: None,
            last_fetch_ms: None,
            last_error: None,
            version: None,
            fingerprint: None,
            models: Vec::new(),
            selected_model,
            history,
            recent_latency: RecentLatency::default(),
            poll_outcomes: VecDeque::new(),
            ok_polls: 0,
            failed_polls: 0,
            records: VecDeque::new(),
            probes: VecDeque::new(),
            probe_in_flight: false,
            probe_started_ms: None,
            auto_probe: false,
            next_auto_probe_ms: None,
            message: None,
        }
    }

    /// True when the server answers but exposes no metrics this build understands.
    pub(crate) fn is_api_only(&self) -> bool {
        self.online && self.backend.is_none()
    }

    /// Seconds since the last successful poll.
    pub(crate) fn age_secs(&self, now_ms: i64) -> Option<f64> {
        self.last_ok_ms
            .map(|last| ((now_ms - last) as f64 / 1_000.0).max(0.0))
    }

    /// Failure share among polls in the last 60 seconds.
    pub(crate) fn rolling_error_rate(&self, now_ms: i64) -> Option<f64> {
        let cutoff = now_ms - ERROR_WINDOW_MS;
        let mut total = 0_u32;
        let mut failed = 0_u32;
        for &(ts, ok) in &self.poll_outcomes {
            if ts >= cutoff {
                total += 1;
                if !ok {
                    failed += 1;
                }
            }
        }
        (total > 0).then(|| f64::from(failed) / f64::from(total))
    }

    pub(crate) fn set_message(
        &mut self,
        text: impl Into<String>,
        kind: MessageKind,
        until_ms: i64,
    ) {
        self.message = Some(Message {
            text: text.into(),
            kind,
            until_ms,
        });
    }

    /// Drops an expired footer message. Returns whether state changed.
    pub(crate) fn prune_message(&mut self, now_ms: i64) -> bool {
        if self
            .message
            .as_ref()
            .is_some_and(|message| now_ms >= message.until_ms)
        {
            self.message = None;
            return true;
        }
        false
    }

    fn record_outcome(&mut self, now_ms: i64, ok: bool) {
        self.poll_outcomes.push_back((now_ms, ok));
        let cutoff = now_ms - ERROR_WINDOW_MS;
        while self
            .poll_outcomes
            .front()
            .is_some_and(|(ts, _)| *ts < cutoff)
        {
            self.poll_outcomes.pop_front();
        }
    }

    fn trim_records(&mut self) {
        while self.records.len() > MAX_RECORDS {
            self.records.pop_front();
        }
    }

    fn update_models(&mut self, models: Vec<String>) {
        self.models = models;
        let configured = self.cfg.model.clone();
        let keep = self.selected_model.as_ref().is_some_and(|current| {
            self.models.iter().any(|model| model == current)
                || configured.as_deref() == Some(current.as_str())
        });
        if !keep {
            self.selected_model = configured
                .filter(|model| self.models.iter().any(|listed| listed == model))
                .or_else(|| self.models.first().cloned());
        }
    }

    /// Selects one of the models the server reported.
    pub(crate) fn select_model(&mut self, model: &str) -> Result<(), String> {
        let listed = self.models.iter().any(|listed| listed == model);
        let configured = self.models.is_empty() && self.cfg.model.as_deref() == Some(model);
        if listed || configured {
            self.selected_model = Some(model.to_string());
            Ok(())
        } else {
            Err(format!("model '{model}' is not in the server's model list"))
        }
    }

    /// Applies one poll result, advancing interval statistics and history.
    pub(crate) fn apply_scrape(&mut self, result: Result<ScrapePayload, String>, now_ms: i64) {
        self.last_attempt_ms = Some(now_ms);
        match result {
            Err(error) => {
                let previous_error = self.last_error.clone();
                self.online = false;
                self.health_ok = None;
                self.last_error = Some(error.clone());
                self.failed_polls += 1;
                self.record_outcome(now_ms, false);
                self.history.record(
                    now_ms,
                    &HistorySample {
                        poll_error: Some(self.rolling_error_rate(now_ms).unwrap_or(0.0) * 100.0),
                        ..HistorySample::default()
                    },
                );
                self.records.push_back(PollRecord {
                    ts: rfc3339_ms(now_ms),
                    ts_ms: now_ms,
                    ok: false,
                    error: Some(error.clone()),
                    fetch_ms: None,
                    note: None,
                    health_ok: None,
                    snapshot: None,
                    interval: None,
                });
                self.trim_records();
                // Announce only when the failure is new, not on every retry.
                if previous_error.as_deref() != Some(error.as_str()) {
                    self.set_message(
                        format!("poll failed: {error}"),
                        MessageKind::Err,
                        now_ms + MESSAGE_MS,
                    );
                }
            }
            Ok(payload) => {
                let ScrapePayload {
                    ts_ms,
                    fetch_ms,
                    metrics,
                    metrics_note,
                    health_ok,
                    version,
                    models,
                    fingerprint,
                } = payload;
                let was_online = self.online;
                let dt_secs = self
                    .last_ok_ms
                    .map(|previous| (ts_ms - previous) as f64 / 1_000.0)
                    .unwrap_or(0.0);
                let backend = metrics.as_ref().map(|(backend, _)| *backend);
                let snapshot = metrics.map(|(_, snapshot)| snapshot);
                let (interval, latencies) = match (&self.snapshot, &snapshot) {
                    (Some(previous), Some(current)) if dt_secs > 0.0 => {
                        let (interval, latencies) =
                            crate::stats::delta_with_latency(previous, current, dt_secs);
                        (Some(interval), latencies)
                    }
                    _ => (None, LatencyDeltas::default()),
                };

                self.online = true;
                self.health_ok = health_ok;
                self.ever_ok = true;
                self.ok_polls += 1;
                self.last_ok_ms = Some(ts_ms);
                self.last_fetch_ms = Some(fetch_ms);
                self.last_error = None;
                self.record_outcome(now_ms, true);
                self.record_metrics_history(now_ms, snapshot.as_ref(), interval.as_ref());
                if interval.is_some() {
                    self.recent_latency.record(ts_ms, latencies);
                }
                if version.is_some() {
                    self.version = version;
                }
                if !models.is_empty() {
                    self.update_models(models);
                }
                if fingerprint.is_some() {
                    self.fingerprint = fingerprint;
                }
                self.backend = backend;
                self.metrics_note = metrics_note.clone();
                self.records.push_back(PollRecord {
                    ts: rfc3339_ms(ts_ms),
                    ts_ms,
                    ok: true,
                    error: None,
                    fetch_ms: Some(fetch_ms),
                    note: metrics_note,
                    health_ok,
                    snapshot: snapshot.as_ref().map(Snapshot::without_histograms),
                    interval: interval.clone(),
                });
                self.trim_records();
                self.snapshot = snapshot;
                self.interval = interval;
                if !was_online {
                    self.set_message(
                        format!("connected · {} ms for the first poll", fetch_ms.round()),
                        MessageKind::Ok,
                        now_ms + 2_500,
                    );
                }
            }
        }
    }

    fn record_metrics_history(
        &mut self,
        now_ms: i64,
        snapshot: Option<&Snapshot>,
        interval: Option<&IntervalStats>,
    ) {
        let mut sample = HistorySample {
            poll_error: Some(self.rolling_error_rate(now_ms).unwrap_or(0.0) * 100.0),
            ..HistorySample::default()
        };
        if let Some(interval) = interval {
            sample.prefill_tps = interval.prefill_tps;
            sample.decode_tps = interval.decode_tps;
            sample.prefix_hit = interval.prefix_hit_rate.map(|rate| rate * 100.0);
            sample.ttft_p95_ms = interval.ttft.and_then(|p| p.p95).map(|secs| secs * 1_000.0);
            sample.e2e_p95_ms = interval.e2e.and_then(|p| p.p95).map(|secs| secs * 1_000.0);
            sample.spec_accept = interval.spec_acceptance.map(|rate| rate * 100.0);
        }
        if let Some(snapshot) = snapshot {
            sample.running = Some(snapshot.running);
            sample.waiting = Some(snapshot.waiting);
            sample.kv_percent = snapshot.kv_cache_usage.map(|usage| usage * 100.0);
        }
        self.history.record(now_ms, &sample);
    }

    /// Applies a finished probe result.
    pub(crate) fn on_probe_done(&mut self, result: ProbeResult, now_ms: i64) {
        self.probe_in_flight = false;
        self.probe_started_ms = None;
        if let Some(fingerprint) = result.fingerprint.clone() {
            self.fingerprint = Some(fingerprint);
        }
        self.probes.push_back(result);
        while self.probes.len() > MAX_PROBES {
            self.probes.pop_front();
        }
        if self.auto_probe {
            self.next_auto_probe_ms =
                Some(now_ms + self.cfg.probe.auto_interval_secs as i64 * 1_000);
        }
    }

    /// Marks a probe as started and returns the model to probe, or the reason it cannot start.
    pub(crate) fn begin_probe(&mut self, now_ms: i64) -> Result<String, String> {
        if self.probe_in_flight {
            let reason = "probe already running".to_string();
            self.set_message(&reason, MessageKind::Info, now_ms + 1_500);
            return Err(reason);
        }
        let Some(model) = self.selected_model.clone() else {
            let reason = "no model known yet — waiting for /v1/models or pass --model".to_string();
            self.set_message(&reason, MessageKind::Err, now_ms + MESSAGE_MS);
            return Err(reason);
        };
        self.probe_in_flight = true;
        self.probe_started_ms = Some(now_ms);
        if self.auto_probe {
            self.next_auto_probe_ms =
                Some(now_ms + self.cfg.probe.auto_interval_secs as i64 * 1_000);
        }
        Ok(model)
    }

    /// Turns auto-probe on (first probe due immediately) or off.
    pub(crate) fn set_auto_probe(&mut self, on: bool, now_ms: i64) {
        self.auto_probe = on;
        self.next_auto_probe_ms = on.then_some(now_ms);
        let text = if on {
            format!(
                "auto-probe on — every {}s",
                self.cfg.probe.auto_interval_secs
            )
        } else {
            "auto-probe off".to_string()
        };
        self.set_message(text, MessageKind::Info, now_ms + 2_500);
    }

    /// Returns the model to probe when auto-probe is due, marking the probe as started.
    pub(crate) fn maybe_auto_probe(&mut self, now_ms: i64) -> Option<String> {
        if !self.auto_probe || self.probe_in_flight || !self.online {
            return None;
        }
        let interval = self.cfg.probe.auto_interval_secs as i64 * 1_000;
        if self.next_auto_probe_ms.is_none_or(|next| now_ms < next) {
            return None;
        }
        if self.selected_model.is_none() {
            self.next_auto_probe_ms = Some(now_ms + interval);
            return None;
        }
        self.begin_probe(now_ms).ok()
    }
}

/// Current time and a fresh [`App`].
pub(crate) fn new_app(config: Config, now: i64) -> App {
    App::new(config, now)
}

/// Current time and a fresh [`App`].
pub(crate) fn new_app_now(config: Config) -> App {
    new_app(config, now_ms())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ProbeSection;
    use crate::metrics::{Histogram, Percentiles};
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    fn config() -> Config {
        Config {
            url: "http://localhost:8000".into(),
            api_key: None,
            host: "127.0.0.1".into(),
            port: 8080,
            refresh_ms: 1_000,
            timeout_ms: 1_000,
            theme: "default".into(),
            model: None,
            history: 50,
            probe: ProbeSection::default(),
            config_path: PathBuf::from("test.toml"),
            config_loaded: false,
        }
    }

    fn app() -> App {
        App::new(config(), 0)
    }

    fn payload(ts_ms: i64, snapshot: Snapshot) -> Result<ScrapePayload, String> {
        Ok(ScrapePayload {
            ts_ms,
            fetch_ms: 4.0,
            metrics: Some((Backend::Vllm, snapshot)),
            metrics_note: None,
            version: Some("0.34.0".into()),
            models: vec!["alpha".into(), "beta".into()],
            fingerprint: Some("vllm-test".into()),
            health_ok: Some(true),
        })
    }

    fn hist(bounds: &[f64], cumulative: &[f64]) -> Histogram {
        Histogram {
            bounds: bounds.to_vec(),
            cumulative: cumulative.to_vec(),
            sum: 1.0,
            count: *cumulative.last().unwrap(),
        }
    }

    #[test]
    fn successful_polls_build_interval_history() {
        let mut app = app();
        let mut first = Snapshot {
            prefill_tokens_total: 1_000.0,
            decode_tokens_total: 500.0,
            running: 2.0,
            ..Snapshot::default()
        };
        first.finished = BTreeMap::from([("stop".to_string(), 10.0)]);
        first.ttft = Some(hist(&[0.1, 1.0, f64::INFINITY], &[2.0, 9.0, 10.0]));
        app.apply_scrape(payload(1_000, first), 1_000);
        assert!(app.online);
        assert_eq!(app.ok_polls, 1);
        assert_eq!(app.records.len(), 1);
        assert_eq!(
            app.history.latest(crate::stats::PREFILL_TPS),
            None,
            "no interval before two polls"
        );

        let mut second = Snapshot {
            prefill_tokens_total: 1_400.0,
            decode_tokens_total: 700.0,
            running: 3.0,
            ..Snapshot::default()
        };
        second.finished = BTreeMap::from([("stop".to_string(), 14.0)]);
        second.ttft = Some(hist(&[0.1, 1.0, f64::INFINITY], &[4.0, 19.0, 20.0]));
        app.apply_scrape(payload(2_000, second), 2_000);

        let interval = app.interval.as_ref().expect("interval computed");
        assert_eq!(interval.prefill_tps, Some(400.0));
        assert_eq!(interval.decode_tps, Some(200.0));
        assert_eq!(interval.finished.get("stop"), Some(&4.0));
        assert!(interval.ttft.is_some());
        assert_eq!(app.history.latest(crate::stats::PREFILL_TPS), Some(400.0));
        let window = app.history.window(2_000, 300);
        assert_eq!(
            window.series[crate::stats::TTFT_P95_MS]
                .iter()
                .filter(|value| value.is_some())
                .count(),
            1
        );
        assert_eq!(app.selected_model.as_deref(), Some("alpha"));
        assert_eq!(app.fingerprint.as_deref(), Some("vllm-test"));
        assert!(
            app.snapshot.as_ref().unwrap().ttft.is_some(),
            "latest snapshot keeps histograms for interval math"
        );
        assert!(
            app.records
                .back()
                .unwrap()
                .snapshot
                .as_ref()
                .unwrap()
                .ttft
                .is_none(),
            "poll records omit histograms that serialization skips"
        );
    }

    #[test]
    fn missing_optional_metrics_are_not_recorded_as_zero() {
        let mut app = app();
        app.apply_scrape(payload(1_000, Snapshot::default()), 1_000);
        app.apply_scrape(payload(2_000, Snapshot::default()), 2_000);
        assert_eq!(app.history.latest(crate::stats::KV_PERCENT), None);
        assert_eq!(app.history.latest(crate::stats::PREFIX_HIT), None);
        assert_eq!(app.history.latest(crate::stats::SPEC_ACCEPT), None);
        assert_eq!(app.interval.as_ref().unwrap().prefix_hit_rate, None);
        assert_eq!(app.interval.as_ref().unwrap().admission_rejections, None);
    }

    #[test]
    fn interval_history_does_not_fall_back_to_cumulative_rates() {
        let mut app = app();
        let first = Snapshot {
            prefix_queries_total: Some(10.0),
            prefix_hits_total: Some(5.0),
            spec_drafts_total: 5.0,
            spec_draft_tokens_total: 10.0,
            spec_accepted_tokens_total: 5.0,
            ..Snapshot::default()
        };
        app.apply_scrape(payload(1_000, first.clone()), 1_000);
        app.apply_scrape(payload(2_000, first), 2_000);
        let interval = app.interval.as_ref().expect("interval computed");
        assert_eq!(interval.prefix_hit_rate, None);
        assert_eq!(interval.spec_acceptance, None);
        assert_eq!(interval.spec_mean_accepted, None);
        assert_eq!(app.history.latest(crate::stats::PREFIX_HIT), None);
        assert_eq!(app.history.latest(crate::stats::SPEC_ACCEPT), None);
    }

    #[test]
    fn failed_poll_marks_offline_and_keeps_last_snapshot() {
        let mut app = app();
        app.apply_scrape(
            payload(
                1_000,
                Snapshot {
                    running: 2.0,
                    ..Snapshot::default()
                },
            ),
            1_000,
        );
        app.apply_scrape(Err("connection failed".into()), 2_000);
        assert!(!app.online);
        assert!(app.snapshot.is_some(), "last good snapshot stays on screen");
        assert_eq!(app.failed_polls, 1);
        assert_eq!(app.last_error.as_deref(), Some("connection failed"));
        assert_eq!(app.rolling_error_rate(2_000), Some(0.5));
        assert!(app.message.is_some());
        assert!(!app.is_api_only());

        app.apply_scrape(payload(3_000, Snapshot::default()), 3_000);
        assert!(app.online);
        assert_eq!(app.last_error, None);
        assert_eq!(app.rolling_error_rate(3_000), Some(1.0 / 3.0));
    }

    #[test]
    fn api_only_scrape_is_online_but_clears_metrics() {
        let mut app = app();
        let scrape = Ok(ScrapePayload {
            ts_ms: 1_000,
            fetch_ms: 2.0,
            metrics: None,
            metrics_note: Some("/metrics unavailable: HTTP 404".into()),
            version: None,
            models: vec!["alpha".into()],
            fingerprint: None,
            health_ok: Some(true),
        });
        app.apply_scrape(scrape, 1_000);
        assert!(app.online);
        assert!(app.is_api_only());
        assert!(app.snapshot.is_none());
        assert!(app.metrics_note.is_some());
        assert!(app.records.back().unwrap().note.is_some());
    }

    #[test]
    fn model_selection_prefers_config_and_validates() {
        let mut cfg = config();
        cfg.model = Some("beta".into());
        let mut app = App::new(cfg, 0);
        app.apply_scrape(payload(1_000, Snapshot::default()), 1_000);
        assert_eq!(app.selected_model.as_deref(), Some("beta"));
        assert!(app.select_model("alpha").is_ok());
        assert_eq!(app.selected_model.as_deref(), Some("alpha"));
        assert!(app.select_model("missing").is_err());
    }

    #[test]
    fn probe_requires_a_model_and_runs_one_at_a_time() {
        let mut app = app();
        assert!(app.begin_probe(0).is_err(), "no model yet");

        app.apply_scrape(payload(1_000, Snapshot::default()), 1_000);
        assert_eq!(app.begin_probe(1_000).as_deref(), Ok("alpha"));
        assert!(app.probe_in_flight);
        assert_eq!(
            app.begin_probe(1_000),
            Err("probe already running".into()),
            "already in flight"
        );

        let result = ProbeResult {
            ts: "t".into(),
            ts_ms: 1_100,
            model: "alpha".into(),
            ok: true,
            status: Some(200),
            error: None,
            ttft_ms: Some(100.0),
            total_ms: 200.0,
            prompt_tokens: Some(5),
            completion_tokens: Some(8),
            tokens_per_sec: Some(80.0),
            inter_token_ms: Some(12.0),
            chunks: 8,
            finish_reason: Some("length".into()),
            fingerprint: Some("fp-from-probe".into()),
        };
        app.on_probe_done(result, 1_200);
        assert!(!app.probe_in_flight);
        assert_eq!(app.probes.len(), 1);
        assert_eq!(app.fingerprint.as_deref(), Some("fp-from-probe"));
    }

    #[test]
    fn auto_probe_waits_for_connectivity_and_reschedules() {
        let mut app = app();
        app.set_auto_probe(true, 0);
        assert_eq!(app.maybe_auto_probe(0), None, "offline");

        app.apply_scrape(payload(1_000, Snapshot::default()), 1_000);
        assert_eq!(app.maybe_auto_probe(1_000).as_deref(), Some("alpha"));
        assert!(app.probe_in_flight);
        assert_eq!(app.next_auto_probe_ms, Some(6_000));

        let done = ProbeResult {
            ts: "t".into(),
            ts_ms: 1_100,
            model: "alpha".into(),
            ok: false,
            status: None,
            error: Some("connection failed".into()),
            ttft_ms: None,
            total_ms: 1.0,
            prompt_tokens: None,
            completion_tokens: None,
            tokens_per_sec: None,
            inter_token_ms: None,
            chunks: 0,
            finish_reason: None,
            fingerprint: None,
        };
        app.on_probe_done(done, 1_100);
        assert_eq!(app.next_auto_probe_ms, Some(6_100));
        assert_eq!(app.maybe_auto_probe(6_099), None);
    }

    #[test]
    fn messages_prune_after_expiry() {
        let mut app = app();
        app.set_message("hello", MessageKind::Ok, 1_000);
        assert!(!app.prune_message(999));
        assert!(app.message.is_some());
        assert!(app.prune_message(1_000));
        assert!(app.message.is_none());
    }

    #[test]
    fn percentiles_default_to_none_when_absent() {
        let p = Percentiles::default();
        assert_eq!(p.p50, None);
    }

    #[test]
    fn retained_poll_records_are_bounded() {
        let mut app = app();
        for index in 0..(MAX_RECORDS + 25) {
            app.records.push_back(PollRecord {
                ts: "t".into(),
                ts_ms: index as i64,
                ok: true,
                error: None,
                fetch_ms: None,
                note: None,
                health_ok: None,
                snapshot: None,
                interval: None,
            });
            app.trim_records();
        }
        assert_eq!(app.records.len(), MAX_RECORDS);
        assert_eq!(app.records.front().unwrap().ts_ms, 25);
    }
}

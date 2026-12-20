//! Session exports: full JSON (polls + probes) and a flat CSV of poll time series.
//!
//! The web dashboard returns these as downloads instead of writing files on the server.

use std::collections::BTreeSet;

use anyhow::{Context, Result};
use serde::Serialize;

use crate::app::{App, PollRecord};
use crate::config::{ExportFormat, ProbeSection};
use crate::format::{compact_timestamp, now_ms, rfc3339_ms};
use crate::metrics::Backend;
use crate::probe::ProbeResult;

/// One downloadable session file.
pub(crate) struct ExportFile {
    pub(crate) filename: String,
    pub(crate) content_type: &'static str,
    pub(crate) body: String,
}

/// Owned copy of the session data needed for an export.
///
/// Captured briefly under the app lock, then serialized after the lock is released, so a large
/// download never blocks polling or probe updates. The API key is not part of this snapshot.
pub(crate) struct ExportData {
    exported_at_ms: i64,
    started_at: String,
    url: String,
    backend: Option<Backend>,
    version: Option<String>,
    fingerprint: Option<String>,
    models: Vec<String>,
    selected_model: Option<String>,
    refresh_ms: u64,
    timeout_ms: u64,
    theme: String,
    model: Option<String>,
    history: usize,
    probe: ProbeSection,
    ok_polls: u64,
    failed_polls: u64,
    rolling_error_rate: Option<f64>,
    records: Vec<PollRecord>,
    probes: Vec<ProbeResult>,
}

impl ExportData {
    /// Copies the bounded session state from `app` at `now_ms`.
    pub(crate) fn capture(app: &App, now_ms: i64) -> Self {
        Self {
            exported_at_ms: now_ms,
            started_at: app.started_at.clone(),
            url: app.cfg.url.clone(),
            backend: app.backend,
            version: app.version.clone(),
            fingerprint: app.fingerprint.clone(),
            models: app.models.clone(),
            selected_model: app.selected_model.clone(),
            refresh_ms: app.cfg.refresh_ms,
            timeout_ms: app.cfg.timeout_ms,
            theme: app.cfg.theme.clone(),
            model: app.cfg.model.clone(),
            history: app.cfg.history,
            probe: app.cfg.probe.clone(),
            ok_polls: app.ok_polls,
            failed_polls: app.failed_polls,
            rolling_error_rate: app.rolling_error_rate(now_ms),
            records: app.records.iter().cloned().collect(),
            probes: app.probes.iter().cloned().collect(),
        }
    }
}

/// Builds the session export in the requested format from a captured snapshot. The API key is
/// never included.
pub(crate) fn export_session(data: &ExportData, format: ExportFormat) -> Result<ExportFile> {
    let stamp = compact_timestamp(now_ms());
    let body = match format {
        ExportFormat::Json => export_json(data)?,
        ExportFormat::Csv => export_csv(data)?,
    };
    Ok(ExportFile {
        filename: format!("vllm-telemetry-session-{stamp}.{}", format.as_str()),
        content_type: format.content_type(),
        body,
    })
}

#[derive(Serialize)]
struct SessionExport<'a> {
    tool: &'static str,
    version: &'static str,
    exported_at: String,
    started_at: &'a str,
    server: ServerExport<'a>,
    config: ConfigExport<'a>,
    totals: TotalsExport,
    polls: &'a [PollRecord],
    probes: &'a [ProbeResult],
}

#[derive(Serialize)]
struct ServerExport<'a> {
    url: &'a str,
    backend: Option<&'static str>,
    version: Option<&'a str>,
    fingerprint: Option<&'a str>,
    models: &'a [String],
    selected_model: Option<&'a str>,
}

#[derive(Serialize)]
struct ConfigExport<'a> {
    refresh_ms: u64,
    timeout_ms: u64,
    theme: &'a str,
    model: Option<&'a str>,
    history: usize,
    probe: &'a ProbeSection,
}

#[derive(Serialize)]
struct TotalsExport {
    ok_polls: u64,
    failed_polls: u64,
    rolling_error_rate: Option<f64>,
}

fn export_json(data: &ExportData) -> Result<String> {
    let export = SessionExport {
        tool: "vllm-telemetry-deck",
        version: env!("CARGO_PKG_VERSION"),
        exported_at: rfc3339_ms(data.exported_at_ms),
        started_at: &data.started_at,
        server: ServerExport {
            url: &data.url,
            backend: data.backend.map(|backend| backend.name()),
            version: data.version.as_deref(),
            fingerprint: data.fingerprint.as_deref(),
            models: &data.models,
            selected_model: data.selected_model.as_deref(),
        },
        config: ConfigExport {
            refresh_ms: data.refresh_ms,
            timeout_ms: data.timeout_ms,
            theme: &data.theme,
            model: data.model.as_deref(),
            history: data.history,
            probe: &data.probe,
        },
        totals: TotalsExport {
            ok_polls: data.ok_polls,
            failed_polls: data.failed_polls,
            rolling_error_rate: data.rolling_error_rate,
        },
        polls: &data.records,
        probes: &data.probes,
    };
    serde_json::to_string_pretty(&export).context("serializing session")
}

trait CsvField {
    fn csv_field(&self) -> String;
}

impl CsvField for String {
    fn csv_field(&self) -> String {
        self.clone()
    }
}

impl CsvField for i64 {
    fn csv_field(&self) -> String {
        self.to_string()
    }
}

impl CsvField for bool {
    fn csv_field(&self) -> String {
        self.to_string()
    }
}

impl CsvField for Option<f64> {
    fn csv_field(&self) -> String {
        self.map(|value| serde_json::to_string(&value).unwrap_or_default())
            .unwrap_or_default()
    }
}

impl CsvField for Option<u64> {
    fn csv_field(&self) -> String {
        self.map(|value| value.to_string()).unwrap_or_default()
    }
}

macro_rules! csv_row {
    ($($field:ident: $ty:ty),* $(,)?) => {
        struct CsvRow {
            $($field: $ty,)*
        }

        impl CsvRow {
            fn header() -> Vec<&'static str> {
                vec![$(stringify!($field)),*]
            }

            fn fields(&self) -> Vec<String> {
                vec![$(self.$field.csv_field()),*]
            }
        }
    };
}

csv_row! {
    ts: String,
    ts_ms: i64,
    ok: bool,
    error: String,
    note: String,
    fetch_ms: Option<f64>,
    running: Option<f64>,
    waiting: Option<f64>,
    kv_cache_usage_pct: Option<f64>,
    prefill_tps: Option<f64>,
    decode_tps: Option<f64>,
    prefix_hit_rate_pct: Option<f64>,
    prefix_hit_rate_session_pct: Option<f64>,
    finished_stop: Option<f64>,
    finished_length: Option<f64>,
    finished_abort: Option<f64>,
    finished_error: Option<f64>,
    preemptions_total: Option<f64>,
    admission_rejections_total: Option<f64>,
    ttft_p50_ms: Option<f64>,
    ttft_p95_ms: Option<f64>,
    ttft_p99_ms: Option<f64>,
    ttft_samples: Option<u64>,
    e2e_p50_ms: Option<f64>,
    e2e_p95_ms: Option<f64>,
    e2e_p99_ms: Option<f64>,
    e2e_samples: Option<u64>,
    inter_token_p50_ms: Option<f64>,
    spec_accept_rate_pct: Option<f64>,
    spec_drafts_total: Option<f64>,
    spec_accepted_tokens_total: Option<f64>,
    queue_p50_ms: Option<f64>,
    queue_p95_ms: Option<f64>,
    queue_p99_ms: Option<f64>,
    prefill_p50_ms: Option<f64>,
    prefill_p95_ms: Option<f64>,
    prefill_p99_ms: Option<f64>,
    decode_p50_ms: Option<f64>,
    decode_p95_ms: Option<f64>,
    decode_p99_ms: Option<f64>,
    inter_token_p95_ms: Option<f64>,
    inter_token_p99_ms: Option<f64>,
}

const CORE_FINISH_REASONS: [&str; 4] = ["stop", "length", "abort", "error"];

fn extra_finished_reasons(records: &[PollRecord]) -> Vec<String> {
    let mut reasons = BTreeSet::new();
    for record in records {
        if let Some(snapshot) = &record.snapshot {
            for reason in snapshot.finished.keys() {
                if !CORE_FINISH_REASONS.contains(&reason.as_str()) {
                    reasons.insert(reason.clone());
                }
            }
        }
    }
    reasons.into_iter().collect()
}

fn export_csv(data: &ExportData) -> Result<String> {
    let extras = extra_finished_reasons(&data.records);
    let mut writer = csv::Writer::from_writer(Vec::new());
    if !data.records.is_empty() {
        let mut header: Vec<String> = CsvRow::header().into_iter().map(str::to_string).collect();
        header.extend(extras.iter().map(|reason| format!("finished_{reason}")));
        writer.write_record(&header)?;
    }
    for record in &data.records {
        let mut fields = csv_row(record).fields();
        for reason in &extras {
            let value = record
                .snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.finished.get(reason).copied());
            fields.push(value.csv_field());
        }
        writer.write_record(&fields)?;
    }
    writer.flush().context("flushing CSV")?;
    let bytes = writer.into_inner().context("finishing CSV")?;
    String::from_utf8(bytes).context("CSV export is not valid UTF-8")
}

/// Prevents spreadsheet formula injection from target-controlled error/note text.
fn csv_safe(value: &str) -> String {
    if value
        .chars()
        .next()
        .is_some_and(|first| matches!(first, '=' | '+' | '-' | '@' | '\t' | '\r'))
    {
        format!("'{value}")
    } else {
        value.to_string()
    }
}

fn to_ms(seconds: Option<f64>) -> Option<f64> {
    seconds.map(|value| value * 1_000.0)
}

fn csv_row(record: &PollRecord) -> CsvRow {
    let mut row = CsvRow {
        ts: record.ts.clone(),
        ts_ms: record.ts_ms,
        ok: record.ok,
        error: csv_safe(record.error.as_deref().unwrap_or_default()),
        note: csv_safe(record.note.as_deref().unwrap_or_default()),
        fetch_ms: record.fetch_ms,
        running: None,
        waiting: None,
        kv_cache_usage_pct: None,
        prefill_tps: None,
        decode_tps: None,
        prefix_hit_rate_pct: None,
        prefix_hit_rate_session_pct: None,
        finished_stop: None,
        finished_length: None,
        finished_abort: None,
        finished_error: None,
        preemptions_total: None,
        admission_rejections_total: None,
        ttft_p50_ms: None,
        ttft_p95_ms: None,
        ttft_p99_ms: None,
        ttft_samples: None,
        e2e_p50_ms: None,
        e2e_p95_ms: None,
        e2e_p99_ms: None,
        e2e_samples: None,
        inter_token_p50_ms: None,
        spec_accept_rate_pct: None,
        spec_drafts_total: None,
        spec_accepted_tokens_total: None,
        queue_p50_ms: None,
        queue_p95_ms: None,
        queue_p99_ms: None,
        prefill_p50_ms: None,
        prefill_p95_ms: None,
        prefill_p99_ms: None,
        decode_p50_ms: None,
        decode_p95_ms: None,
        decode_p99_ms: None,
        inter_token_p95_ms: None,
        inter_token_p99_ms: None,
    };

    if let Some(snapshot) = &record.snapshot {
        row.running = Some(snapshot.running);
        row.waiting = Some(snapshot.waiting);
        row.kv_cache_usage_pct = snapshot.kv_cache_usage.map(|value| value * 100.0);
        row.prefix_hit_rate_session_pct = snapshot.prefix_hit_rate().map(|value| value * 100.0);
        row.finished_stop = snapshot.finished.get("stop").copied();
        row.finished_length = snapshot.finished.get("length").copied();
        row.finished_abort = snapshot.finished.get("abort").copied();
        row.finished_error = snapshot.finished.get("error").copied();
        row.preemptions_total = Some(snapshot.preemptions_total);
        row.admission_rejections_total = snapshot.admission_rejections_total;
        row.spec_accept_rate_pct = snapshot.spec_acceptance().map(|value| value * 100.0);
        row.spec_drafts_total = Some(snapshot.spec_drafts_total);
        row.spec_accepted_tokens_total = Some(snapshot.spec_accepted_tokens_total);
    }

    if let Some(interval) = &record.interval {
        row.prefill_tps = interval.prefill_tps;
        row.decode_tps = interval.decode_tps;
        row.prefix_hit_rate_pct = interval.prefix_hit_rate.map(|value| value * 100.0);
        row.ttft_p50_ms = to_ms(interval.ttft.and_then(|p| p.p50));
        row.ttft_p95_ms = to_ms(interval.ttft.and_then(|p| p.p95));
        row.ttft_p99_ms = to_ms(interval.ttft.and_then(|p| p.p99));
        row.ttft_samples = interval.ttft.map(|p| p.samples);
        row.e2e_p50_ms = to_ms(interval.e2e.and_then(|p| p.p50));
        row.e2e_p95_ms = to_ms(interval.e2e.and_then(|p| p.p95));
        row.e2e_p99_ms = to_ms(interval.e2e.and_then(|p| p.p99));
        row.e2e_samples = interval.e2e.map(|p| p.samples);
        row.inter_token_p50_ms = to_ms(interval.inter_token.and_then(|p| p.p50));
        row.queue_p50_ms = to_ms(interval.queue_time.and_then(|p| p.p50));
        row.queue_p95_ms = to_ms(interval.queue_time.and_then(|p| p.p95));
        row.queue_p99_ms = to_ms(interval.queue_time.and_then(|p| p.p99));
        row.prefill_p50_ms = to_ms(interval.prefill_time.and_then(|p| p.p50));
        row.prefill_p95_ms = to_ms(interval.prefill_time.and_then(|p| p.p95));
        row.prefill_p99_ms = to_ms(interval.prefill_time.and_then(|p| p.p99));
        row.decode_p50_ms = to_ms(interval.decode_time.and_then(|p| p.p50));
        row.decode_p95_ms = to_ms(interval.decode_time.and_then(|p| p.p95));
        row.decode_p99_ms = to_ms(interval.decode_time.and_then(|p| p.p99));
        row.inter_token_p95_ms = to_ms(interval.inter_token.and_then(|p| p.p95));
        row.inter_token_p99_ms = to_ms(interval.inter_token.and_then(|p| p.p99));
    }

    row
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::metrics::{Backend, Histogram, Snapshot};
    use crate::poller::ScrapePayload;
    use std::path::PathBuf;

    fn test_app() -> App {
        let cfg = Config {
            url: "http://localhost:8000".into(),
            api_key: Some(crate::config::ApiKey::new("super-secret-key")),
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
        };
        App::new(cfg, 1_000)
    }

    fn export(app: &App, format: ExportFormat) -> Result<ExportFile> {
        export_session(&ExportData::capture(app, now_ms()), format)
    }

    fn scrape(ts_ms: i64, running: f64) -> Result<ScrapePayload, String> {
        let snapshot = Snapshot {
            running,
            prefill_tokens_total: 1_000.0,
            ..Snapshot::default()
        };
        Ok(ScrapePayload {
            ts_ms,
            fetch_ms: 3.0,
            metrics: Some((Backend::Vllm, snapshot)),
            metrics_note: None,
            health_ok: Some(true),
            version: Some("0.34.0".into()),
            models: vec!["example-model".into()],
            fingerprint: Some("vllm-test".into()),
        })
    }

    #[test]
    fn json_export_contains_session_without_the_api_key() {
        let mut app = test_app();
        app.apply_scrape(scrape(2_000, 2.0), 2_000);
        app.apply_scrape(scrape(3_000, 3.0), 3_000);
        app.apply_scrape(Err("connection failed".into()), 4_000);

        let file = export(&app, ExportFormat::Json).unwrap();
        assert!(file.filename.starts_with("vllm-telemetry-session-"));
        assert!(file.filename.ends_with(".json"));
        assert!(!file.body.contains("super-secret-key"));
        let value: serde_json::Value = serde_json::from_str(&file.body).unwrap();
        assert_eq!(value["tool"], "vllm-telemetry-deck");
        assert_eq!(value["server"]["backend"], "vLLM");
        assert_eq!(value["polls"].as_array().unwrap().len(), 3);
        assert_eq!(value["polls"][1]["interval"]["prefill_tps"], 0.0);
        assert_eq!(value["polls"][2]["ok"], false);
    }

    #[test]
    fn csv_export_has_one_row_per_poll() {
        let mut app = test_app();
        app.apply_scrape(scrape(2_000, 2.0), 2_000);
        app.apply_scrape(scrape(3_000, 3.0), 3_000);

        let file = export(&app, ExportFormat::Csv).unwrap();
        assert!(file.filename.ends_with(".csv"));
        let mut reader = csv::Reader::from_reader(file.body.as_bytes());
        let headers = reader.headers().unwrap().clone();
        assert!(headers.iter().any(|h| h == "ttft_p95_ms"));
        for column in [
            "queue_p95_ms",
            "prefill_p95_ms",
            "decode_p95_ms",
            "inter_token_p95_ms",
        ] {
            assert!(headers.iter().any(|h| h == column), "missing {column}");
        }
        let rows: Vec<csv::StringRecord> = reader.records().map(Result::unwrap).collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(&rows[1][6], "3.0");
        assert_eq!(&rows[1][9], "0.0");
    }

    #[test]
    fn csv_export_keeps_non_core_finish_reasons() {
        let mut app = test_app();
        let snapshot = Snapshot {
            running: 1.0,
            finished: std::collections::BTreeMap::from([
                ("stop".to_string(), 2.0),
                ("repetition".to_string(), 3.0),
                ("tool_budget".to_string(), 1.0),
            ]),
            ..Snapshot::default()
        };
        let payload = Ok(ScrapePayload {
            ts_ms: 2_000,
            fetch_ms: 3.0,
            metrics: Some((Backend::Vllm, snapshot)),
            metrics_note: None,
            health_ok: Some(true),
            version: Some("0.34.0".into()),
            models: vec!["example-model".into()],
            fingerprint: Some("vllm-test".into()),
        });
        app.apply_scrape(payload, 2_000);
        app.apply_scrape(Err("connection failed".into()), 3_000);

        let file = export(&app, ExportFormat::Csv).unwrap();
        let mut reader = csv::Reader::from_reader(file.body.as_bytes());
        let headers = reader.headers().unwrap().clone();
        let column = |name: &str| {
            headers
                .iter()
                .position(|header| header == name)
                .unwrap_or_else(|| panic!("missing {name} column"))
        };
        let stop = column("finished_stop");
        let repetition = column("finished_repetition");
        let tool_budget = column("finished_tool_budget");
        let rows: Vec<csv::StringRecord> = reader.records().map(Result::unwrap).collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(&rows[0][stop], "2.0");
        assert_eq!(&rows[0][repetition], "3.0");
        assert_eq!(&rows[0][tool_budget], "1.0");
        assert_eq!(&rows[1][repetition], "");

        let json_file = export(&app, ExportFormat::Json).unwrap();
        let value: serde_json::Value = serde_json::from_str(&json_file.body).unwrap();
        assert_eq!(value["polls"][0]["snapshot"]["finished"]["repetition"], 3.0);
        assert_eq!(
            value["polls"][0]["snapshot"]["finished"]["tool_budget"],
            1.0
        );
    }

    #[test]
    fn exports_include_engine_phase_percentiles() {
        let mut app = test_app();
        let histogram = |cumulative: Vec<f64>, sum: f64| Histogram {
            bounds: vec![0.1, 1.0, f64::INFINITY],
            count: cumulative[2],
            cumulative,
            sum,
        };
        for (ts_ms, factor) in [(2_000_i64, 0.0_f64), (3_000, 1.0)] {
            let snapshot = Snapshot {
                running: 1.0,
                prefill_tokens_total: 1_000.0 + factor * 100.0,
                queue_time: Some(histogram(
                    vec![
                        10.0 + factor * 2.0,
                        15.0 + factor * 3.0,
                        15.0 + factor * 3.0,
                    ],
                    3.0 + factor * 0.5,
                )),
                prefill_time: Some(histogram(
                    vec![
                        12.0 + factor * 2.0,
                        18.0 + factor * 3.0,
                        18.0 + factor * 3.0,
                    ],
                    6.0 + factor * 1.2,
                )),
                decode_time: Some(histogram(
                    vec![5.0 + factor, 9.0 + factor * 2.0, 9.0 + factor * 2.0],
                    8.0 + factor * 2.5,
                )),
                inter_token: Some(histogram(
                    vec![8.0 + factor * 4.0, 12.0 + factor * 6.0, 12.0 + factor * 6.0],
                    0.4 + factor * 0.2,
                )),
                ..Snapshot::default()
            };
            let payload = Ok(ScrapePayload {
                ts_ms,
                fetch_ms: 3.0,
                metrics: Some((Backend::Vllm, snapshot)),
                metrics_note: None,
                health_ok: Some(true),
                version: Some("0.34.0".into()),
                models: vec!["example-model".into()],
                fingerprint: Some("vllm-test".into()),
            });
            app.apply_scrape(payload, ts_ms);
        }

        let csv_file = export(&app, ExportFormat::Csv).unwrap();
        let mut reader = csv::Reader::from_reader(csv_file.body.as_bytes());
        let headers = reader.headers().unwrap().clone();
        let rows: Vec<csv::StringRecord> = reader.records().map(Result::unwrap).collect();
        for column in [
            "queue_p95_ms",
            "prefill_p95_ms",
            "decode_p95_ms",
            "inter_token_p50_ms",
        ] {
            let index = headers.iter().position(|h| h == column).unwrap();
            let value: f64 = rows[1][index].parse().expect("numeric phase percentile");
            assert!(value > 0.0, "{column} should be positive");
        }

        let json_file = export(&app, ExportFormat::Json).unwrap();
        let value: serde_json::Value = serde_json::from_str(&json_file.body).unwrap();
        let interval = &value["polls"][1]["interval"];
        for phase in ["queue_time", "prefill_time", "decode_time"] {
            assert!(
                interval[phase]["p95"].as_f64().is_some(),
                "missing {phase} p95 in JSON export"
            );
        }
    }

    #[test]
    fn csv_neutralizes_formula_prefixes_in_upstream_text() {
        assert_eq!(csv_safe("=SUM(A1:A2)"), "'=SUM(A1:A2)");
        assert_eq!(csv_safe("+cmd"), "'+cmd");
        assert_eq!(csv_safe("-1"), "'-1");
        assert_eq!(csv_safe("@evil"), "'@evil");
        assert_eq!(csv_safe("plain error"), "plain error");

        let mut app = test_app();
        app.apply_scrape(Err("=HYPERLINK(\"http://evil.example\")".into()), 2_000);
        let file = export(&app, ExportFormat::Csv).unwrap();
        let mut reader = csv::Reader::from_reader(file.body.as_bytes());
        let headers = reader.headers().unwrap().clone();
        let error_col = headers.iter().position(|h| h == "error").unwrap();
        let rows: Vec<csv::StringRecord> = reader.records().map(Result::unwrap).collect();
        assert!(rows[0][error_col].starts_with("'="));
    }

    #[test]
    fn captured_export_data_is_independent_of_later_polls() {
        let mut app = test_app();
        app.apply_scrape(scrape(2_000, 2.0), 2_000);
        let captured = ExportData::capture(&app, 2_500);
        app.apply_scrape(scrape(3_000, 3.0), 3_000);
        let file = export_session(&captured, ExportFormat::Json).unwrap();
        let value: serde_json::Value = serde_json::from_str(&file.body).unwrap();
        assert_eq!(value["polls"].as_array().unwrap().len(), 1);
        assert_eq!(value["totals"]["ok_polls"], 1);
    }
}

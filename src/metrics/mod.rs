//! Backend-neutral metrics snapshot and the registry of `/metrics` parsers.
//!
//! Each supported server backend maps its Prometheus exposition into the same [`Snapshot`],
//! so the dashboard, history, and exporters never need to know which server produced it.
//! To add another backend, add a module beside `vllm.rs`
//! that returns a `Snapshot`, register its prefix in [`parse`], and add a fixture test.

mod histogram;
mod vllm;

use std::collections::BTreeMap;

use serde::Serialize;

use crate::prometheus::{self, Sample};

pub(crate) use histogram::{Histogram, HistogramDelta, Percentiles};

/// Which server distribution produced a snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Backend {
    Vllm,
}

impl Backend {
    /// Display name used in the status bar and exports.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Backend::Vllm => "vLLM",
        }
    }
}

/// A backend-neutral view of one scrape, plus helper accessors the UI reads directly.
#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct Snapshot {
    pub(crate) model_name: String,
    pub(crate) engine: String,
    pub(crate) running: f64,
    pub(crate) waiting: f64,
    /// Waiting requests blocked by capacity, when the server exports a reason breakdown.
    pub(crate) waiting_capacity: Option<f64>,
    /// Waiting requests deferred by the scheduler, when the server exports a reason breakdown.
    pub(crate) waiting_deferred: Option<f64>,
    pub(crate) kv_cache_usage: Option<f64>,
    pub(crate) kv_cache_tokens: Option<f64>,
    pub(crate) num_gpu_blocks: Option<f64>,
    pub(crate) block_size: Option<f64>,
    pub(crate) cache_dtype: Option<String>,
    pub(crate) max_concurrency: Option<f64>,
    pub(crate) preemptions_total: f64,
    /// Admission rejections (`None` when the server does not export the family).
    pub(crate) admission_rejections_total: Option<f64>,
    pub(crate) admission_rejections: Option<BTreeMap<String, f64>>,
    pub(crate) prefill_tokens_total: f64,
    pub(crate) decode_tokens_total: f64,
    /// Cached prompt tokens (`None` when the server does not export `prompt_tokens_cached`).
    pub(crate) cached_prefill_tokens_total: Option<f64>,
    /// Prefix-cache query/hit counters (`None` when the server does not export them).
    pub(crate) prefix_queries_total: Option<f64>,
    pub(crate) prefix_hits_total: Option<f64>,
    /// Completed requests grouped by `finished_reason` (`stop`, `length`, `abort`, `error`, ...).
    pub(crate) finished: BTreeMap<String, f64>,
    #[serde(skip)]
    pub(crate) ttft: Option<Histogram>,
    #[serde(skip)]
    pub(crate) e2e: Option<Histogram>,
    #[serde(skip)]
    pub(crate) inter_token: Option<Histogram>,
    #[serde(skip)]
    pub(crate) queue_time: Option<Histogram>,
    #[serde(skip)]
    pub(crate) prefill_time: Option<Histogram>,
    #[serde(skip)]
    pub(crate) decode_time: Option<Histogram>,
    pub(crate) spec_drafts_total: f64,
    pub(crate) spec_draft_tokens_total: f64,
    pub(crate) spec_accepted_tokens_total: f64,
    /// Accepted speculative tokens per draft position.
    pub(crate) spec_accepted_per_pos: BTreeMap<u32, f64>,
    pub(crate) rss_bytes: Option<f64>,
    pub(crate) cpu_seconds_total: Option<f64>,
    pub(crate) engine_awake: Option<bool>,
}

impl Snapshot {
    /// Sum of all completed requests regardless of finish reason.
    pub(crate) fn finished_total(&self) -> f64 {
        self.finished.values().sum()
    }

    /// Cumulative prefix-cache hit rate over the server's lifetime.
    pub(crate) fn prefix_hit_rate(&self) -> Option<f64> {
        let queries = self.prefix_queries_total?;
        let hits = self.prefix_hits_total?;
        (queries > 0.0).then(|| (hits / queries).clamp(0.0, 1.0))
    }

    /// Cumulative speculative-token acceptance rate (accepted / draft tokens).
    pub(crate) fn spec_acceptance(&self) -> Option<f64> {
        (self.spec_draft_tokens_total > 0.0).then(|| {
            (self.spec_accepted_tokens_total / self.spec_draft_tokens_total).clamp(0.0, 1.0)
        })
    }

    /// Clone without the latency histograms that are skipped by serialization. Poll records
    /// only need the exported snapshot fields, so they do not keep parser histograms alive.
    pub(crate) fn without_histograms(&self) -> Self {
        let mut copy = self.clone();
        copy.ttft = None;
        copy.e2e = None;
        copy.inter_token = None;
        copy.queue_time = None;
        copy.prefill_time = None;
        copy.decode_time = None;
        copy
    }

    /// Scrubs a sensitive value from target-controlled string fields before they enter state.
    pub(crate) fn redact(&mut self, redact: impl Fn(&str) -> String) {
        self.model_name = redact(&self.model_name);
        self.engine = redact(&self.engine);
        if let Some(dtype) = self.cache_dtype.take() {
            self.cache_dtype = Some(redact(&dtype));
        }
        self.finished = redact_map(std::mem::take(&mut self.finished), &redact);
        if let Some(rejections) = &mut self.admission_rejections {
            *rejections = redact_map(std::mem::take(rejections), &redact);
        }
    }
}

fn redact_map(
    map: BTreeMap<String, f64>,
    redact: &impl Fn(&str) -> String,
) -> BTreeMap<String, f64> {
    let mut out = BTreeMap::new();
    for (key, value) in map {
        *out.entry(redact(&key)).or_insert(0.0) += value;
    }
    out
}

/// Parses a `/metrics` body from any supported backend.
///
/// Returns `None` when the payload is not in a format this build understands, which the caller
/// treats as API-only mode rather than an error.
pub(crate) fn parse(text: &str) -> Option<(Backend, Snapshot)> {
    let samples = prometheus::parse(text);
    if samples.iter().any(|s| s.name.starts_with("vllm:")) {
        return vllm::parse(&samples).map(|snapshot| (Backend::Vllm, snapshot));
    }
    None
}

/// Builds a histogram from the `_bucket`, `_count`, and `_sum` series of one metric family.
pub(crate) fn histogram_from_samples(samples: &[Sample], base: &str) -> Option<Histogram> {
    let bucket_name = format!("{base}_bucket");
    let mut buckets: Vec<(f64, f64)> = Vec::new();
    for sample in samples.iter().filter(|s| s.name == bucket_name) {
        let Some(le) = sample.label("le") else {
            continue;
        };
        let Ok(bound) = le.parse::<f64>() else {
            continue;
        };
        buckets.push((bound, sample.value));
    }
    if buckets.is_empty() {
        return None;
    }
    buckets.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut bounds = Vec::new();
    let mut cumulative = Vec::new();
    for (bound, value) in buckets {
        if bounds.last().is_some_and(|last| *last == bound) {
            if let Some(total) = cumulative.last_mut() {
                *total += value;
            }
        } else if bounds.len() < 2048 {
            bounds.push(bound);
            cumulative.push(value);
        }
    }
    if bounds.is_empty() {
        return None;
    }
    let count = prometheus::sum(samples, &format!("{base}_count"))
        .unwrap_or_else(|| cumulative.last().copied().unwrap_or(0.0));
    let sum = prometheus::sum(samples, &format!("{base}_sum")).unwrap_or(0.0);
    Some(Histogram {
        bounds,
        cumulative,
        sum,
        count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_metrics_are_not_an_error() {
        assert!(parse("# nothing here\nfoo 1\n").is_none());
    }
}

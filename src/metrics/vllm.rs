//! Maps vLLM's Prometheus metrics onto the backend-neutral [`Snapshot`].

use std::collections::{BTreeMap, BTreeSet};

use super::{Histogram, Snapshot, histogram_from_samples};
use crate::prometheus::{self, Sample};

const PREFIX: &str = "vllm:";
const MAX_ENGINE_VALUES: usize = 32;
const MAX_ENGINE_LABEL_CHARS: usize = 128;
const MAX_MODEL_NAME_CHARS: usize = 128;
const MAX_CACHE_DTYPE_CHARS: usize = 64;

/// Parses the samples of a vLLM `/metrics` response. Returns `None` if none of the core
/// metric families are present, so an unrelated (or newer, unknown) format degrades to API-only.
pub(crate) fn parse(samples: &[Sample]) -> Option<Snapshot> {
    let has_core = samples
        .iter()
        .any(|s| s.name == "vllm:num_requests_running" || s.name == "vllm:kv_cache_usage_perc");
    if !has_core {
        return None;
    }

    let prefix_queries = sum_counter(
        samples,
        &[
            "prefix_cache_queries_total",
            "prefix_cache_queries",
            "gpu_prefix_cache_queries_total",
            "gpu_prefix_cache_queries",
        ],
    );
    let prefix_hits = sum_counter(
        samples,
        &[
            "prefix_cache_hits_total",
            "prefix_cache_hits",
            "gpu_prefix_cache_hits_total",
            "gpu_prefix_cache_hits",
        ],
    );
    let external_queries = sum_counter(
        samples,
        &[
            "external_prefix_cache_queries_total",
            "external_prefix_cache_queries",
        ],
    );
    let external_hits = sum_counter(
        samples,
        &[
            "external_prefix_cache_hits_total",
            "external_prefix_cache_hits",
        ],
    );
    let prefix_queries_total = add_optional(prefix_queries, external_queries);
    let prefix_hits_total = add_optional(prefix_hits, external_hits);

    let admission_present = samples
        .iter()
        .any(|s| s.name == "vllm:admission_rejections_total");
    let waiting_present = samples
        .iter()
        .any(|s| s.name == "vllm:num_requests_waiting_by_reason");

    let mut snapshot = Snapshot {
        model_name: first_label(samples, "model_name")
            .map(|name| name.chars().take(MAX_MODEL_NAME_CHARS).collect())
            .unwrap_or_default(),
        engine: distinct_label(samples, "engine"),
        running: sum(samples, "num_requests_running"),
        waiting: sum(samples, "num_requests_waiting"),
        preemptions_total: sum(samples, "num_preemptions_total"),
        admission_rejections_total: admission_present
            .then(|| prometheus::sum(samples, "vllm:admission_rejections_total").unwrap_or(0.0)),
        admission_rejections: admission_present.then(|| {
            prometheus::sums_by_label(samples, "vllm:admission_rejections_total", "reason")
        }),
        prefill_tokens_total: sum(samples, "prompt_tokens_total"),
        decode_tokens_total: sum(samples, "generation_tokens_total"),
        cached_prefill_tokens_total: sum_named(samples, "prompt_tokens_cached_total"),
        prefix_queries_total,
        prefix_hits_total,
        finished: prometheus::sums_by_label(
            samples,
            "vllm:request_success_total",
            "finished_reason",
        ),
        spec_drafts_total: sum(samples, "spec_decode_num_drafts_total"),
        spec_draft_tokens_total: sum(samples, "spec_decode_num_draft_tokens_total"),
        spec_accepted_tokens_total: sum(samples, "spec_decode_num_accepted_tokens_total"),
        spec_accepted_per_pos: accepted_per_position(samples),
        rss_bytes: prometheus::sum(samples, "process_resident_memory_bytes"),
        cpu_seconds_total: prometheus::sum(samples, "process_cpu_seconds_total"),
        kv_cache_usage: average(samples, &["kv_cache_usage_perc", "gpu_cache_usage_perc"])
            .map(|value| value.clamp(0.0, 1.0)),
        ..Snapshot::default()
    };

    if waiting_present {
        let waiting_by_reason =
            prometheus::sums_by_label(samples, "vllm:num_requests_waiting_by_reason", "reason");
        snapshot.waiting_capacity = waiting_by_reason.get("capacity").copied();
        snapshot.waiting_deferred = waiting_by_reason.get("deferred").copied();
    }

    apply_cache_config(&mut snapshot, samples);

    snapshot.ttft = histogram(samples, "vllm:time_to_first_token_seconds");
    snapshot.e2e = histogram(samples, "vllm:e2e_request_latency_seconds");
    snapshot.inter_token = histogram(samples, "vllm:inter_token_latency_seconds")
        .or_else(|| histogram(samples, "vllm:time_per_output_token_seconds"));
    snapshot.queue_time = histogram(samples, "vllm:request_queue_time_seconds");
    snapshot.prefill_time = histogram(samples, "vllm:request_prefill_time_seconds");
    snapshot.decode_time = histogram(samples, "vllm:request_decode_time_seconds");

    snapshot.engine_awake = engine_awake(samples);

    Some(snapshot)
}

/// Sums one counter family, accepting the first name in `names` that is present.
fn sum_counter(samples: &[Sample], names: &[&str]) -> Option<f64> {
    for name in names {
        if let Some(total) = sum_named(samples, name) {
            return Some(total);
        }
    }
    None
}

fn add_optional(left: Option<f64>, right: Option<f64>) -> Option<f64> {
    match (left, right) {
        (None, None) => None,
        (left, right) => Some(left.unwrap_or(0.0) + right.unwrap_or(0.0)),
    }
}

fn sum_named(samples: &[Sample], short_name: &str) -> Option<f64> {
    prometheus::sum(samples, &format!("{PREFIX}{short_name}"))
}

fn sum(samples: &[Sample], short_name: &str) -> f64 {
    sum_named(samples, short_name).unwrap_or(0.0)
}

/// Averages a gauge family across series (one per engine), trying each alias in order.
/// Ratios such as KV usage must be averaged, not summed.
fn average(samples: &[Sample], names: &[&str]) -> Option<f64> {
    for short_name in names {
        let full = format!("{PREFIX}{short_name}");
        let mut total = 0.0;
        let mut count = 0_u32;
        for sample in samples.iter().filter(|s| s.name == full) {
            if sample.value.is_finite() {
                total += sample.value;
                count += 1;
            }
        }
        if count > 0 {
            return Some(total / f64::from(count));
        }
    }
    None
}

fn apply_cache_config(snapshot: &mut Snapshot, samples: &[Sample]) {
    let infos: Vec<&Sample> = samples
        .iter()
        .filter(|s| s.name == "vllm:cache_config_info")
        .collect();
    if infos.is_empty() {
        return;
    }
    snapshot.kv_cache_tokens = sum_labels(&infos, "kv_cache_size_tokens");
    snapshot.num_gpu_blocks = sum_labels(&infos, "num_gpu_blocks");
    snapshot.max_concurrency = sum_labels(&infos, "kv_cache_max_concurrency");
    snapshot.block_size = consistent_label(&infos, "block_size", |value| value.parse().ok());
    snapshot.cache_dtype = consistent_label(&infos, "cache_dtype", |value| {
        Some(value.chars().take(MAX_CACHE_DTYPE_CHARS).collect())
    });
}

fn sum_labels(samples: &[&Sample], key: &str) -> Option<f64> {
    let mut total = 0.0;
    let mut seen = false;
    for sample in samples {
        if let Some(value) = label_f64(sample, key) {
            total += value;
            seen = true;
        }
    }
    seen.then_some(total)
}

fn consistent_label<T: PartialEq>(
    samples: &[&Sample],
    key: &str,
    parse: impl Fn(&str) -> Option<T>,
) -> Option<T> {
    let mut agreed: Option<T> = None;
    for sample in samples {
        let value = parse(sample.label(key)?)?;
        match &agreed {
            Some(existing) if existing != &value => return None,
            Some(_) => {}
            None => agreed = Some(value),
        }
    }
    agreed
}

/// True only when every engine reported by `engine_sleep_state` is awake.
fn engine_awake(samples: &[Sample]) -> Option<bool> {
    let mut engines: BTreeMap<Option<&str>, bool> = BTreeMap::new();
    let mut seen = false;
    for sample in samples
        .iter()
        .filter(|s| s.name == "vllm:engine_sleep_state")
    {
        seen = true;
        let entry = engines.entry(sample.label("engine")).or_insert(false);
        if sample.label("sleep_state") == Some("awake") && sample.value >= 0.5 {
            *entry = true;
        }
    }
    seen.then(|| engines.values().all(|awake| *awake))
}

fn histogram(samples: &[Sample], base: &str) -> Option<Histogram> {
    histogram_from_samples(samples, base)
}

fn label_f64(sample: &Sample, key: &str) -> Option<f64> {
    sample.label(key).and_then(|v| v.parse().ok())
}

fn first_label(samples: &[Sample], key: &str) -> Option<String> {
    samples
        .iter()
        .filter(|s| s.name.starts_with(PREFIX))
        .find_map(|s| s.label(key))
        .map(str::to_string)
}

fn distinct_label(samples: &[Sample], key: &str) -> String {
    let values: BTreeSet<&str> = samples
        .iter()
        .filter(|s| s.name.starts_with(PREFIX))
        .filter_map(|s| s.label(key))
        .take(MAX_ENGINE_VALUES)
        .collect();
    let joined = values.into_iter().collect::<Vec<_>>().join(",");
    joined.chars().take(MAX_ENGINE_LABEL_CHARS).collect()
}

fn accepted_per_position(samples: &[Sample]) -> BTreeMap<u32, f64> {
    let raw = prometheus::sums_by_label(
        samples,
        "vllm:spec_decode_num_accepted_tokens_per_pos_total",
        "position",
    );
    let mut out = BTreeMap::new();
    for (position, count) in raw {
        if let Ok(position) = position.parse::<u32>()
            && position < 1024
        {
            *out.entry(position).or_insert(0.0) += count;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../tests/fixtures/vllm_metrics.txt");

    fn metric(line: &str) -> Snapshot {
        parse(&prometheus::parse(line)).expect("recognized as vLLM metrics")
    }

    #[test]
    fn parses_the_captured_fixture() {
        let samples = prometheus::parse(FIXTURE);
        let snapshot = parse(&samples).expect("fixture is vLLM metrics");

        assert_eq!(snapshot.model_name, "example-model");
        assert_eq!(snapshot.engine, "0");
        assert!(snapshot.kv_cache_usage.is_some());
        assert!(snapshot.max_concurrency.is_some());
        assert!(snapshot.kv_cache_tokens.is_some());
        assert_eq!(snapshot.waiting_capacity, Some(0.0));
        assert_eq!(snapshot.waiting_deferred, Some(0.0));
        assert_eq!(snapshot.admission_rejections_total, Some(0.0));
        assert!(snapshot.admission_rejections.is_some());
        assert!(snapshot.cached_prefill_tokens_total.is_some());
        assert!(snapshot.prefix_queries_total.is_some());
        assert!(snapshot.prefix_hits_total.is_some());

        let ttft = snapshot.ttft.as_ref().expect("ttft histogram");
        assert_eq!(ttft.bounds.len(), ttft.cumulative.len());
        assert!(ttft.bounds.last().unwrap().is_infinite());
        assert!(ttft.count > 0.0);
        assert!(ttft.cumulative.windows(2).all(|w| w[1] >= w[0]));

        let finished = snapshot.finished_total();
        assert!(finished > 0.0);
        assert!(snapshot.finished.contains_key("stop"));
        assert!(
            snapshot
                .prefix_hit_rate()
                .is_some_and(|r| (0.0..=1.0).contains(&r))
        );
        assert!(
            snapshot
                .spec_acceptance()
                .is_some_and(|r| (0.0..=1.0).contains(&r))
        );
        assert!(!snapshot.spec_accepted_per_pos.is_empty());
        assert_eq!(snapshot.engine_awake, Some(true));

        let cumulative = ttft.cumulative_percentiles();
        assert!(cumulative.p50.is_some());
        assert!(cumulative.samples > 0);
    }

    #[test]
    fn unrelated_metrics_are_rejected() {
        let samples = prometheus::parse("vllm:something_else 1\n");
        assert!(parse(&samples).is_none());
    }

    #[test]
    fn multi_engine_kv_usage_is_averaged_not_summed() {
        let snapshot = metric(
            "vllm:num_requests_running{engine=\"0\"} 1\n\
             vllm:kv_cache_usage_perc{engine=\"0\"} 0.5\n\
             vllm:kv_cache_usage_perc{engine=\"1\"} 0.5\n",
        );
        assert_eq!(snapshot.kv_cache_usage, Some(0.5));
    }

    #[test]
    fn multi_engine_cache_capacity_sums_and_sleep_requires_all_awake() {
        let snapshot = metric(
            "vllm:num_requests_running{engine=\"0\"} 1\n\
             vllm:cache_config_info{engine=\"0\",kv_cache_size_tokens=\"100\",num_gpu_blocks=\"10\",block_size=\"16\",cache_dtype=\"fp8\",kv_cache_max_concurrency=\"4\"} 1\n\
             vllm:cache_config_info{engine=\"1\",kv_cache_size_tokens=\"250\",num_gpu_blocks=\"20\",block_size=\"16\",cache_dtype=\"fp8\",kv_cache_max_concurrency=\"6\"} 1\n\
             vllm:engine_sleep_state{engine=\"0\",sleep_state=\"awake\"} 1\n\
             vllm:engine_sleep_state{engine=\"1\",sleep_state=\"awake\"} 0\n",
        );
        assert_eq!(snapshot.kv_cache_tokens, Some(350.0));
        assert_eq!(snapshot.num_gpu_blocks, Some(30.0));
        assert_eq!(snapshot.max_concurrency, Some(10.0));
        assert_eq!(snapshot.block_size, Some(16.0));
        assert_eq!(snapshot.cache_dtype.as_deref(), Some("fp8"));
        assert_eq!(snapshot.engine_awake, Some(false));
    }

    #[test]
    fn optional_families_are_absent_rather_than_zero() {
        let snapshot = metric(
            "vllm:num_requests_running{model_name=\"example-model\"} 3\n\
             vllm:num_requests_waiting{model_name=\"example-model\"} 2\n",
        );
        assert_eq!(snapshot.waiting_capacity, None);
        assert_eq!(snapshot.waiting_deferred, None);
        assert_eq!(snapshot.admission_rejections_total, None);
        assert_eq!(snapshot.cached_prefill_tokens_total, None);
        assert_eq!(snapshot.prefix_queries_total, None);
        assert_eq!(snapshot.prefix_hit_rate(), None);
        assert_eq!(snapshot.kv_cache_usage, None);
    }

    #[test]
    fn target_controlled_names_are_capped() {
        let long_model = "m".repeat(MAX_MODEL_NAME_CHARS + 50);
        let long_dtype = "d".repeat(MAX_CACHE_DTYPE_CHARS + 20);
        let snapshot = metric(&format!(
            "vllm:num_requests_running{{model_name=\"{long_model}\"}} 1\n\
             vllm:cache_config_info{{model_name=\"{long_model}\",cache_dtype=\"{long_dtype}\"}} 1\n"
        ));
        assert_eq!(snapshot.model_name.chars().count(), MAX_MODEL_NAME_CHARS);
        assert_eq!(
            snapshot.cache_dtype.as_deref().unwrap().chars().count(),
            MAX_CACHE_DTYPE_CHARS
        );
    }

    #[test]
    fn legacy_aliases_and_external_prefix_cache_are_mapped() {
        let snapshot = metric(
            "vllm:num_requests_running 1\n\
             vllm:gpu_cache_usage_perc 0.4\n\
             vllm:gpu_prefix_cache_queries_total 100\n\
             vllm:gpu_prefix_cache_hits_total 25\n\
             vllm:external_prefix_cache_queries_total 100\n\
             vllm:external_prefix_cache_hits_total 75\n\
             vllm:time_per_output_token_seconds_bucket{le=\"+Inf\"} 4\n\
             vllm:time_per_output_token_seconds_count 4\n\
             vllm:time_per_output_token_seconds_sum 0.2\n",
        );
        assert_eq!(snapshot.kv_cache_usage, Some(0.4));
        assert_eq!(snapshot.prefix_queries_total, Some(200.0));
        assert_eq!(snapshot.prefix_hits_total, Some(100.0));
        assert_eq!(snapshot.prefix_hit_rate(), Some(0.5));
        assert!(snapshot.inter_token.is_some());
    }
}

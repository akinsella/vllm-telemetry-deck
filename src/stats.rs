//! Per-interval deltas derived from consecutive snapshots, and bounded chart history.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::Serialize;

use crate::metrics::{Histogram, HistogramDelta, Percentiles, Snapshot};

/// Everything that changed between two successful scrapes.
#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct IntervalStats {
    /// Prefill tokens processed per second during the interval.
    pub(crate) prefill_tps: Option<f64>,
    /// Decode tokens produced per second during the interval.
    pub(crate) decode_tps: Option<f64>,
    /// Prefix-cache hit rate over the interval's queries (`None` when there were none).
    pub(crate) prefix_hit_rate: Option<f64>,
    /// New completed requests per finish reason during the interval.
    pub(crate) finished: BTreeMap<String, f64>,
    /// New preemptions during the interval.
    pub(crate) preemptions: Option<f64>,
    /// New admission rejections during the interval.
    pub(crate) admission_rejections: Option<f64>,
    /// Speculative acceptance rate (accepted / draft tokens) over the interval.
    pub(crate) spec_acceptance: Option<f64>,
    /// Mean accepted tokens per draft step over the interval.
    pub(crate) spec_mean_accepted: Option<f64>,
    pub(crate) ttft: Option<Percentiles>,
    pub(crate) e2e: Option<Percentiles>,
    pub(crate) inter_token: Option<Percentiles>,
    pub(crate) queue_time: Option<Percentiles>,
    pub(crate) prefill_time: Option<Percentiles>,
    pub(crate) decode_time: Option<Percentiles>,
}

/// Raw per-bucket latency differences for one scrape interval, retained for the rolling window.
#[derive(Debug, Clone, Default)]
pub(crate) struct LatencyDeltas {
    pub(crate) ttft: Option<HistogramDelta>,
    pub(crate) e2e: Option<HistogramDelta>,
    pub(crate) inter_token: Option<HistogramDelta>,
    pub(crate) queue_time: Option<HistogramDelta>,
    pub(crate) prefill_time: Option<HistogramDelta>,
    pub(crate) decode_time: Option<HistogramDelta>,
}

impl LatencyDeltas {
    fn percentiles(&self) -> LatencySnapshot {
        LatencySnapshot {
            ttft: delta_percentiles(self.ttft.as_ref()),
            e2e: delta_percentiles(self.e2e.as_ref()),
            inter_token: delta_percentiles(self.inter_token.as_ref()),
            queue_time: delta_percentiles(self.queue_time.as_ref()),
            prefill_time: delta_percentiles(self.prefill_time.as_ref()),
            decode_time: delta_percentiles(self.decode_time.as_ref()),
        }
    }
}

fn delta_percentiles(delta: Option<&HistogramDelta>) -> Option<Percentiles> {
    let percentiles = delta?.percentiles();
    (percentiles.samples > 0).then_some(percentiles)
}

/// Latency percentiles for one source, with `None` when that source has no observations.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct LatencySnapshot {
    pub(crate) ttft: Option<Percentiles>,
    pub(crate) e2e: Option<Percentiles>,
    pub(crate) inter_token: Option<Percentiles>,
    pub(crate) queue_time: Option<Percentiles>,
    pub(crate) prefill_time: Option<Percentiles>,
    pub(crate) decode_time: Option<Percentiles>,
}

/// Rolling window for the default latency spectrum source: long enough to smooth sparse
/// request bursts, short enough to reflect recent behaviour.
pub(crate) const RECENT_WINDOW_MS: i64 = 60_000;

#[derive(Debug, Default)]
struct RollingHistogram {
    entries: VecDeque<(i64, HistogramDelta)>,
}

impl RollingHistogram {
    fn record(&mut self, ts_ms: i64, delta: Option<HistogramDelta>) {
        let cutoff = ts_ms - RECENT_WINDOW_MS;
        while self
            .entries
            .front()
            .is_some_and(|(entry_ts, _)| *entry_ts <= cutoff)
        {
            self.entries.pop_front();
        }
        let Some(delta) = delta.filter(|delta| !delta.is_empty()) else {
            return;
        };
        if self
            .entries
            .back()
            .is_some_and(|(_, last)| !last.compatible(&delta))
        {
            // The server changed histogram buckets, so older deltas cannot be merged.
            self.entries.clear();
        }
        self.entries.push_back((ts_ms, delta));
    }

    fn percentiles(&self, now_ms: i64) -> Option<Percentiles> {
        let cutoff = now_ms - RECENT_WINDOW_MS;
        let mut merged: Option<HistogramDelta> = None;
        for (ts_ms, delta) in &self.entries {
            if *ts_ms <= cutoff {
                continue;
            }
            if merged
                .as_ref()
                .is_some_and(|accumulated| accumulated.compatible(delta))
            {
                if let Some(accumulated) = &mut merged {
                    accumulated.add(delta);
                }
            } else {
                merged = Some(delta.clone());
            }
        }
        delta_percentiles(merged.as_ref())
    }
}

/// Keeps the last [`RECENT_WINDOW_MS`] of histogram deltas so sparse latency signals can be
/// summed over a rolling window instead of flipping between a handful of samples and zero.
#[derive(Debug, Default)]
pub(crate) struct RecentLatency {
    ttft: RollingHistogram,
    e2e: RollingHistogram,
    inter_token: RollingHistogram,
    queue_time: RollingHistogram,
    prefill_time: RollingHistogram,
    decode_time: RollingHistogram,
}

impl RecentLatency {
    pub(crate) fn record(&mut self, ts_ms: i64, deltas: LatencyDeltas) {
        self.ttft.record(ts_ms, deltas.ttft);
        self.e2e.record(ts_ms, deltas.e2e);
        self.inter_token.record(ts_ms, deltas.inter_token);
        self.queue_time.record(ts_ms, deltas.queue_time);
        self.prefill_time.record(ts_ms, deltas.prefill_time);
        self.decode_time.record(ts_ms, deltas.decode_time);
    }

    pub(crate) fn snapshot(&self, now_ms: i64) -> LatencySnapshot {
        LatencySnapshot {
            ttft: self.ttft.percentiles(now_ms),
            e2e: self.e2e.percentiles(now_ms),
            inter_token: self.inter_token.percentiles(now_ms),
            queue_time: self.queue_time.percentiles(now_ms),
            prefill_time: self.prefill_time.percentiles(now_ms),
            decode_time: self.decode_time.percentiles(now_ms),
        }
    }
}

/// Computes what happened between `previous` and `current` over `dt_secs`.
///
/// If any monotonic counter went backwards (server restart) the interval is reported as empty
/// instead of producing negative rates; the next pair of scrapes resumes normally.
pub(crate) fn delta_with_latency(
    previous: &Snapshot,
    current: &Snapshot,
    dt_secs: f64,
) -> (IntervalStats, LatencyDeltas) {
    if dt_secs <= 0.0 || dt_secs.is_nan() || counter_reset(previous, current) {
        return (IntervalStats::default(), LatencyDeltas::default());
    }

    let increase = |before: f64, after: f64| (after - before).max(0.0);
    let prefill_delta = increase(previous.prefill_tokens_total, current.prefill_tokens_total);
    let decode_delta = increase(previous.decode_tokens_total, current.decode_tokens_total);

    let prefix_hit_rate = match (
        previous.prefix_queries_total,
        current.prefix_queries_total,
        previous.prefix_hits_total,
        current.prefix_hits_total,
    ) {
        (Some(before_q), Some(after_q), Some(before_h), Some(after_h)) => {
            let query_delta = increase(before_q, after_q);
            let hit_delta = increase(before_h, after_h);
            (query_delta > 0.0).then(|| (hit_delta / query_delta).clamp(0.0, 1.0))
        }
        _ => None,
    };

    let mut reasons: BTreeSet<&String> = previous.finished.keys().collect();
    reasons.extend(current.finished.keys());
    let mut finished = BTreeMap::new();
    for reason in reasons {
        let change = increase(
            previous.finished.get(reason).copied().unwrap_or(0.0),
            current.finished.get(reason).copied().unwrap_or(0.0),
        );
        if change > 0.0 {
            finished.insert(reason.clone(), change);
        }
    }

    let drafts_delta = increase(previous.spec_drafts_total, current.spec_drafts_total);
    let draft_tokens_delta = increase(
        previous.spec_draft_tokens_total,
        current.spec_draft_tokens_total,
    );
    let accepted_delta = increase(
        previous.spec_accepted_tokens_total,
        current.spec_accepted_tokens_total,
    );
    let spec_acceptance =
        (draft_tokens_delta > 0.0).then(|| (accepted_delta / draft_tokens_delta).clamp(0.0, 1.0));
    let spec_mean_accepted = (drafts_delta > 0.0).then(|| accepted_delta / drafts_delta);

    let latencies = LatencyDeltas {
        ttft: histogram_delta(previous.ttft.as_ref(), current.ttft.as_ref()),
        e2e: histogram_delta(previous.e2e.as_ref(), current.e2e.as_ref()),
        inter_token: histogram_delta(previous.inter_token.as_ref(), current.inter_token.as_ref()),
        queue_time: histogram_delta(previous.queue_time.as_ref(), current.queue_time.as_ref()),
        prefill_time: histogram_delta(
            previous.prefill_time.as_ref(),
            current.prefill_time.as_ref(),
        ),
        decode_time: histogram_delta(previous.decode_time.as_ref(), current.decode_time.as_ref()),
    };
    let percentiles = latencies.percentiles();
    let interval = IntervalStats {
        prefill_tps: Some(prefill_delta / dt_secs),
        decode_tps: Some(decode_delta / dt_secs),
        prefix_hit_rate,
        finished,
        preemptions: Some(increase(
            previous.preemptions_total,
            current.preemptions_total,
        )),
        admission_rejections: match (
            previous.admission_rejections_total,
            current.admission_rejections_total,
        ) {
            (Some(before), Some(after)) => Some(increase(before, after)),
            _ => None,
        },
        spec_acceptance,
        spec_mean_accepted,
        ttft: percentiles.ttft,
        e2e: percentiles.e2e,
        inter_token: percentiles.inter_token,
        queue_time: percentiles.queue_time,
        prefill_time: percentiles.prefill_time,
        decode_time: percentiles.decode_time,
    };
    (interval, latencies)
}

fn counter_reset(previous: &Snapshot, current: &Snapshot) -> bool {
    let pairs = [
        (previous.prefill_tokens_total, current.prefill_tokens_total),
        (previous.decode_tokens_total, current.decode_tokens_total),
        (previous.finished_total(), current.finished_total()),
        (previous.preemptions_total, current.preemptions_total),
        (previous.spec_drafts_total, current.spec_drafts_total),
        (
            previous.spec_draft_tokens_total,
            current.spec_draft_tokens_total,
        ),
        (
            previous.spec_accepted_tokens_total,
            current.spec_accepted_tokens_total,
        ),
    ];
    if pairs.iter().any(|(before, after)| *after + 0.5 < *before) {
        return true;
    }
    let optional_pairs = [
        (previous.prefix_queries_total, current.prefix_queries_total),
        (previous.prefix_hits_total, current.prefix_hits_total),
        (
            previous.admission_rejections_total,
            current.admission_rejections_total,
        ),
    ];
    optional_pairs
        .iter()
        .any(|(before, after)| match (before, after) {
            (Some(before), Some(after)) => *after + 0.5 < *before,
            _ => false,
        })
}

fn histogram_delta(
    previous: Option<&Histogram>,
    current: Option<&Histogram>,
) -> Option<HistogramDelta> {
    current?.delta(previous?)
}

/// Maximum time horizon retained in memory for chart history (24 hours).
pub(crate) const HISTORY_RETENTION_MS: i64 = 24 * 60 * 60 * 1_000;
/// Minimum storage bucket width. At 1 s this keeps the full 24 h in at most 86,400 frames.
const MIN_BUCKET_MS: u64 = 1_000;

pub(crate) const HISTORY_SERIES: usize = 10;
pub(crate) const PREFILL_TPS: usize = 0;
pub(crate) const DECODE_TPS: usize = 1;
pub(crate) const PREFIX_HIT: usize = 2;
pub(crate) const TTFT_P95_MS: usize = 3;
pub(crate) const E2E_P95_MS: usize = 4;
pub(crate) const SPEC_ACCEPT: usize = 5;
pub(crate) const POLL_ERROR: usize = 6;
pub(crate) const RUNNING: usize = 7;
pub(crate) const WAITING: usize = 8;
pub(crate) const KV_PERCENT: usize = 9;

/// One scrape's contribution to chart history. `None` marks a missing sample (metric absent or
/// interval not available yet), which stays a gap rather than becoming zero.
#[derive(Debug, Clone, Default)]
pub(crate) struct HistorySample {
    pub(crate) prefill_tps: Option<f64>,
    pub(crate) decode_tps: Option<f64>,
    pub(crate) prefix_hit: Option<f64>,
    pub(crate) ttft_p95_ms: Option<f64>,
    pub(crate) e2e_p95_ms: Option<f64>,
    pub(crate) spec_accept: Option<f64>,
    pub(crate) poll_error: Option<f64>,
    pub(crate) running: Option<f64>,
    pub(crate) waiting: Option<f64>,
    pub(crate) kv_percent: Option<f64>,
}

impl HistorySample {
    fn values(&self) -> [Option<f64>; HISTORY_SERIES] {
        [
            self.prefill_tps,
            self.decode_tps,
            self.prefix_hit,
            self.ttft_p95_ms,
            self.e2e_p95_ms,
            self.spec_accept,
            self.poll_error,
            self.running,
            self.waiting,
            self.kv_percent,
        ]
    }
}

fn finite_or_nan(value: Option<f64>) -> f64 {
    value.filter(|value| value.is_finite()).unwrap_or(f64::NAN)
}

#[derive(Debug, Clone)]
struct Frame {
    ts_ms: i64,
    values: [f64; HISTORY_SERIES],
    weights: [u16; HISTORY_SERIES],
}

impl Frame {
    fn empty(ts_ms: i64) -> Self {
        Self {
            ts_ms,
            values: [f64::NAN; HISTORY_SERIES],
            weights: [0; HISTORY_SERIES],
        }
    }

    fn merge(&mut self, values: [Option<f64>; HISTORY_SERIES]) {
        for (index, value) in values.into_iter().enumerate() {
            let value = finite_or_nan(value);
            if !value.is_finite() {
                continue;
            }
            let weight = f64::from(self.weights[index]);
            if self.weights[index] == 0 {
                self.values[index] = value;
                self.weights[index] = 1;
            } else {
                self.values[index] = (self.values[index] * weight + value) / (weight + 1.0);
                self.weights[index] = self.weights[index].saturating_add(1);
            }
        }
    }

    fn value(&self, index: usize) -> Option<f64> {
        (self.weights[index] > 0 && self.values[index].is_finite()).then_some(self.values[index])
    }
}

/// A uniform, oldest-first window of history arrays for the browser. All series have the same
/// number of bins so live samples scroll left together and missing bins stay gaps.
#[derive(Debug, Clone)]
pub(crate) struct HistoryWindow {
    pub(crate) window_ms: u64,
    pub(crate) step_ms: u64,
    pub(crate) series: [Vec<Option<f64>>; HISTORY_SERIES],
}

/// Bounded, time-bucketed history retained for up to 24 hours.
#[derive(Debug, Clone)]
pub(crate) struct History {
    bucket_ms: u64,
    max_points: usize,
    frames: VecDeque<Frame>,
}

impl History {
    pub(crate) fn new(refresh_ms: u64, max_points: usize) -> Self {
        Self {
            bucket_ms: refresh_ms.max(MIN_BUCKET_MS),
            max_points: max_points.max(1),
            frames: VecDeque::new(),
        }
    }

    /// Records one scrape at `ts_ms`, merging scrapes that fall in the same storage bucket.
    pub(crate) fn record(&mut self, ts_ms: i64, sample: &HistorySample) {
        let bucket_ms = self.bucket_ms as i64;
        let ts_ms = ts_ms.div_euclid(bucket_ms) * bucket_ms;
        let values = sample.values();
        let should_push = match self.frames.back() {
            Some(last) if last.ts_ms == ts_ms => {
                if let Some(last) = self.frames.back_mut() {
                    last.merge(values);
                }
                false
            }
            Some(last) if last.ts_ms > ts_ms => {
                // A backward clock adjustment: keep the sample in the latest bucket instead of
                // dropping it or breaking chronological order.
                if let Some(last) = self.frames.back_mut() {
                    last.merge(values);
                }
                false
            }
            _ => true,
        };
        if should_push {
            let mut frame = Frame::empty(ts_ms);
            frame.merge(values);
            self.frames.push_back(frame);
        }
        let latest = self.frames.back().map(|frame| frame.ts_ms).unwrap_or(ts_ms);
        while self
            .frames
            .front()
            .is_some_and(|frame| latest - frame.ts_ms >= HISTORY_RETENTION_MS)
        {
            self.frames.pop_front();
        }
    }

    /// Builds a fixed window for the selected duration.
    ///
    /// The bin width is a multiple of the storage bucket, chosen so the result never exceeds
    /// `max_points` bins; values inside each bin are averaged and missing bins stay `None`.
    ///
    /// Bins are aligned to epoch multiples of the sampling step and anchored to the newest frame
    /// at or before `now_ms`, not to `now_ms` itself. Oversized windows downsample by merging
    /// several storage buckets, so anchoring bins to the live clock would re-partition frames on
    /// every refresh (changing averages, chart shape and auto-scaled Y axis). With fixed epoch
    /// boundaries, bins only move when a new frame crosses a bin boundary, which scrolls the
    /// window by one bin at a time.
    pub(crate) fn window(&self, now_ms: i64, window_secs: u64) -> HistoryWindow {
        let requested_ms = window_secs.max(1).saturating_mul(1_000);
        let max_points = self.max_points.max(1) as u64;
        let base = self.bucket_ms;
        let desired = requested_ms.div_ceil(max_points);
        let step_ms = if desired <= base {
            base
        } else {
            desired.div_ceil(base).saturating_mul(base)
        };
        let bins = requested_ms.div_ceil(step_ms).max(1) as usize;
        let span_ms = step_ms.saturating_mul(bins as u64);
        let mut sums = vec![[0.0_f64; HISTORY_SERIES]; bins];
        let mut counts = vec![[0_u32; HISTORY_SERIES]; bins];
        let step = step_ms as i64;
        let last_ts = self
            .frames
            .iter()
            .rev()
            .find(|frame| frame.ts_ms <= now_ms)
            .map(|frame| frame.ts_ms);
        let end_bin = last_ts.unwrap_or(now_ms).div_euclid(step);
        let start_bin = end_bin - (bins as i64 - 1);
        // Frames are oldest-first, so walking backwards visits only the frames inside the window
        // and stops as soon as an older frame falls before its first bin.
        for frame in self.frames.iter().rev() {
            if frame.ts_ms > now_ms {
                continue;
            }
            let bin = frame.ts_ms.div_euclid(step) - start_bin;
            if bin < 0 {
                break;
            }
            if bin >= bins as i64 {
                continue;
            }
            let bin = bin as usize;
            for index in 0..HISTORY_SERIES {
                if let Some(value) = frame.value(index) {
                    sums[bin][index] += value;
                    counts[bin][index] += 1;
                }
            }
        }
        let series = std::array::from_fn(|index| {
            (0..bins)
                .map(|bin| {
                    (counts[bin][index] > 0)
                        .then(|| sums[bin][index] / f64::from(counts[bin][index]))
                })
                .collect()
        });
        HistoryWindow {
            window_ms: span_ms,
            step_ms,
            series,
        }
    }

    #[cfg(test)]
    fn frames(&self) -> usize {
        self.frames.len()
    }

    #[cfg(test)]
    pub(crate) fn latest(&self, index: usize) -> Option<f64> {
        self.frames.back().and_then(|frame| frame.value(index))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn delta(previous: &Snapshot, current: &Snapshot, dt_secs: f64) -> IntervalStats {
        delta_with_latency(previous, current, dt_secs).0
    }

    fn snapshot() -> Snapshot {
        let mut s = Snapshot {
            prefill_tokens_total: 1_000.0,
            decode_tokens_total: 500.0,
            prefix_queries_total: Some(100.0),
            prefix_hits_total: Some(50.0),
            preemptions_total: 1.0,
            admission_rejections_total: Some(2.0),
            spec_drafts_total: 10.0,
            spec_draft_tokens_total: 50.0,
            spec_accepted_tokens_total: 25.0,
            ..Snapshot::default()
        };
        s.finished.insert("stop".into(), 10.0);
        s.finished.insert("length".into(), 3.0);
        s
    }

    #[test]
    fn interval_rates_come_from_counter_increases() {
        let before = snapshot();
        let mut after = snapshot();
        after.prefill_tokens_total += 400.0;
        after.decode_tokens_total += 200.0;
        after.prefix_queries_total = Some(150.0);
        after.prefix_hits_total = Some(75.0);
        after.preemptions_total += 2.0;
        after.admission_rejections_total = Some(3.0);
        after.spec_drafts_total += 4.0;
        after.spec_draft_tokens_total += 20.0;
        after.spec_accepted_tokens_total += 10.0;
        after.finished.insert("stop".into(), 14.0);
        after.finished.insert("error".into(), 1.0);

        let interval = delta(&before, &after, 2.0);
        assert_eq!(interval.prefill_tps, Some(200.0));
        assert_eq!(interval.decode_tps, Some(100.0));
        assert_eq!(interval.prefix_hit_rate, Some(0.5));
        assert_eq!(interval.finished.get("stop"), Some(&4.0));
        assert_eq!(interval.finished.get("error"), Some(&1.0));
        assert_eq!(interval.finished.get("length"), None);
        assert_eq!(interval.preemptions, Some(2.0));
        assert_eq!(interval.admission_rejections, Some(1.0));
        assert_eq!(interval.spec_acceptance, Some(0.5));
        assert_eq!(interval.spec_mean_accepted, Some(2.5));
    }

    #[test]
    fn idle_interval_still_reports_zero_throughput() {
        let before = snapshot();
        let interval = delta(&before, &before, 1.0);
        assert_eq!(interval.prefill_tps, Some(0.0));
        assert_eq!(interval.decode_tps, Some(0.0));
        assert_eq!(interval.prefix_hit_rate, None);
        assert!(interval.finished.is_empty());
        assert!(interval.ttft.is_none());
    }

    #[test]
    fn counter_regression_is_treated_as_a_reset() {
        let before = snapshot();
        let mut after = snapshot();
        after.prefill_tokens_total = 5.0;
        let interval = delta(&before, &after, 1.0);
        assert_eq!(interval.prefill_tps, None);
        assert!(interval.finished.is_empty());
    }

    #[test]
    fn histogram_deltas_become_interval_percentiles() {
        let mut before = snapshot();
        before.ttft = Some(Histogram {
            bounds: vec![0.1, 0.5, 1.0, f64::INFINITY],
            cumulative: vec![2.0, 8.0, 10.0, 10.0],
            sum: 4.0,
            count: 10.0,
        });
        let mut after = before.clone();
        after.ttft = Some(Histogram {
            bounds: vec![0.1, 0.5, 1.0, f64::INFINITY],
            cumulative: vec![4.0, 18.0, 20.0, 20.0],
            sum: 8.0,
            count: 20.0,
        });

        let interval = delta(&before, &after, 1.0);
        let ttft = interval.ttft.expect("ttft percentiles for the interval");
        assert_eq!(ttft.samples, 10);
        assert!((ttft.p50.unwrap() - 0.25).abs() < 1e-9);
        assert!(interval.e2e.is_none());
    }

    #[test]
    fn recent_latency_smooths_quiet_intervals_and_expires_after_the_window() {
        let bounds = vec![0.1, 0.5, 1.0, f64::INFINITY];
        let mut before = snapshot();
        before.ttft = Some(Histogram {
            bounds: bounds.clone(),
            cumulative: vec![2.0, 8.0, 10.0, 10.0],
            sum: 4.0,
            count: 10.0,
        });
        let mut after = before.clone();
        after.ttft = Some(Histogram {
            bounds: bounds.clone(),
            cumulative: vec![4.0, 18.0, 20.0, 20.0],
            sum: 8.0,
            count: 20.0,
        });
        let (interval, latencies) = delta_with_latency(&before, &after, 1.0);
        let first = interval.ttft.expect("interval has samples");
        let mut recent = RecentLatency::default();
        recent.record(1_000, latencies);

        // A quiet scrape adds no observations, so the interval is empty but the rolling window
        // keeps the earlier observations instead of blanking the spectrum.
        let (quiet_interval, quiet_latencies) = delta_with_latency(&after, &after, 1.0);
        assert!(quiet_interval.ttft.is_none());
        recent.record(2_000, quiet_latencies);
        let snapshot = recent.snapshot(2_000);
        let rolling = snapshot.ttft.expect("rolling window keeps recent samples");
        assert_eq!(rolling, first);

        // Observations age out once their interval timestamp falls outside the 60 s window.
        assert!(recent.snapshot(60_999).ttft.is_some());
        assert!(recent.snapshot(61_001).ttft.is_none());
    }

    #[test]
    fn recent_latency_merges_consecutive_intervals_and_resets_on_bucket_change() {
        let bounds = vec![0.1, 0.5, 1.0, f64::INFINITY];
        let hist = |cumulative: Vec<f64>| {
            let count = *cumulative.last().unwrap_or(&0.0);
            Histogram {
                bounds: bounds.clone(),
                cumulative,
                sum: count * 0.25,
                count,
            }
        };
        let mut first = snapshot();
        first.ttft = Some(hist(vec![0.0, 0.0, 0.0, 0.0]));
        let mut second = first.clone();
        second.ttft = Some(hist(vec![4.0, 4.0, 4.0, 4.0]));
        let mut third = second.clone();
        third.ttft = Some(hist(vec![4.0, 10.0, 16.0, 16.0]));

        let mut recent = RecentLatency::default();
        let (_, first_deltas) = delta_with_latency(&first, &second, 1.0);
        recent.record(1_000, first_deltas);
        let (_, second_deltas) = delta_with_latency(&second, &third, 1.0);
        recent.record(2_000, second_deltas);
        let merged = recent.snapshot(2_000).ttft.expect("merged samples");
        assert_eq!(merged.samples, 16);

        let changed = Snapshot {
            ttft: Some(Histogram {
                bounds: vec![0.2, 0.6, f64::INFINITY],
                cumulative: vec![1.0, 2.0, 3.0],
                sum: 0.6,
                count: 3.0,
            }),
            ..Snapshot::default()
        };
        let next = Snapshot {
            ttft: Some(Histogram {
                bounds: vec![0.2, 0.6, f64::INFINITY],
                cumulative: vec![2.0, 4.0, 6.0],
                sum: 1.2,
                count: 6.0,
            }),
            ..Snapshot::default()
        };
        let (_, changed_deltas) = delta_with_latency(&changed, &next, 1.0);
        recent.record(3_000, changed_deltas);
        let reset = recent.snapshot(3_000).ttft.expect("new bucket layout");
        assert_eq!(reset.samples, 3, "incompatible older buckets are dropped");
    }

    #[test]
    fn history_is_bounded_to_a_daily_window() {
        // Hourly buckets keep the bound test fast while exercising the 24 h retention horizon.
        let mut history = History::new(3_600_000, 300);
        for hour in 0..26 {
            history.record(
                hour * 3_600_000,
                &HistorySample {
                    running: Some(hour as f64),
                    ..HistorySample::default()
                },
            );
        }
        assert_eq!(history.frames(), 24);
        assert_eq!(history.latest(RUNNING), Some(25.0));
    }

    #[test]
    fn missing_metrics_become_history_gaps_not_zeros() {
        let mut history = History::new(1_000, 5);
        history.record(
            0,
            &HistorySample {
                running: Some(1.0),
                waiting: Some(0.0),
                kv_percent: None,
                ..HistorySample::default()
            },
        );
        history.record(
            1_000,
            &HistorySample {
                prefix_hit: None,
                prefill_tps: None,
                ..HistorySample::default()
            },
        );
        assert_eq!(history.latest(KV_PERCENT), None);
        assert_eq!(history.latest(PREFIX_HIT), None);
        assert_eq!(history.latest(PREFILL_TPS), None);
        let window = history.window(1_000, 10);
        assert_eq!(
            window.series[KV_PERCENT][window.series[KV_PERCENT].len() - 1],
            None
        );
        assert_eq!(
            window.series[PREFILL_TPS][window.series[PREFILL_TPS].len() - 1],
            None
        );
    }

    #[test]
    fn history_window_limits_points_and_averages_bins() {
        let mut history = History::new(1_000, 4);
        for second in 0..8 {
            history.record(
                second * 1_000,
                &HistorySample {
                    running: (second != 4 && second != 5).then_some(second as f64),
                    ..HistorySample::default()
                },
            );
        }
        let window = history.window(7_000, 8);
        assert_eq!(window.step_ms, 2_000);
        assert_eq!(window.window_ms, 8_000);
        let running = &window.series[RUNNING];
        assert_eq!(running.len(), 4);
        assert_eq!(running[0], Some(0.5));
        assert_eq!(running[1], Some(2.5));
        assert_eq!(running[2], None, "a fully missing bin stays a gap");
        assert_eq!(running[3], Some(6.5));
    }

    #[test]
    fn history_downsampling_bins_stay_stable_between_refreshes() {
        let mut history = History::new(1_000, 4);
        for second in 0..8 {
            history.record(
                second * 1_000,
                &HistorySample {
                    running: Some(second as f64),
                    decode_tps: Some((second * 10) as f64),
                    ..HistorySample::default()
                },
            );
        }
        // 8 s window at 4 points -> 2 s bins. Refreshing now_ms without a new frame must not
        // move frames between bins or change the bin averages / chart auto-scale.
        let at_7s = history.window(7_000, 8);
        let at_8s = history.window(8_000, 8);
        assert_eq!(at_7s.step_ms, 2_000);
        assert_eq!(at_8s.step_ms, 2_000);
        assert_eq!(at_7s.series[RUNNING], at_8s.series[RUNNING]);
        assert_eq!(at_7s.series[DECODE_TPS], at_8s.series[DECODE_TPS]);
        assert_eq!(
            at_7s.series[RUNNING],
            vec![Some(0.5), Some(2.5), Some(4.5), Some(6.5)]
        );

        // A new frame that crosses a 2 s epoch boundary scrolls the window by exactly one bin.
        history.record(
            8_000,
            &HistorySample {
                running: Some(8.0),
                decode_tps: Some(80.0),
                ..HistorySample::default()
            },
        );
        let rolled = history.window(8_000, 8);
        assert_eq!(
            rolled.series[RUNNING],
            vec![Some(2.5), Some(4.5), Some(6.5), Some(8.0)]
        );

        // With an epoch timestamp and sub-bin refresh jitter, bin membership stays identical.
        let epoch = 1_700_000_000_000_i64;
        let mut live = History::new(1_000, 4);
        for second in 0..4 {
            live.record(
                epoch + second * 2_000,
                &HistorySample {
                    running: Some((second * 2) as f64),
                    ..HistorySample::default()
                },
            );
        }
        let first = live.window(epoch + 6_250, 8);
        let second = live.window(epoch + 6_999, 8);
        assert_eq!(first.series[RUNNING], second.series[RUNNING]);
        assert_eq!(
            first.series[RUNNING],
            vec![Some(0.0), Some(2.0), Some(4.0), Some(6.0)]
        );
    }

    #[test]
    fn history_window_ignores_frames_outside_its_span() {
        let mut history = History::new(1_000, 10);
        for second in 0..20 {
            history.record(
                second * 1_000,
                &HistorySample {
                    running: Some(second as f64),
                    ..HistorySample::default()
                },
            );
        }
        let window = history.window(19_000, 5);
        assert_eq!(window.window_ms, 5_000);
        assert_eq!(window.step_ms, 1_000);
        assert_eq!(
            window.series[RUNNING],
            vec![Some(15.0), Some(16.0), Some(17.0), Some(18.0), Some(19.0)]
        );
        assert_eq!(window.series.len(), HISTORY_SERIES);
        assert!(
            window
                .series
                .iter()
                .all(|series| series.len() == window.series[RUNNING].len())
        );
    }

    #[test]
    fn history_buckets_merge_sub_second_scrapes_and_pad_short_histories() {
        let mut history = History::new(500, 300);
        history.record(
            0,
            &HistorySample {
                running: Some(2.0),
                ..HistorySample::default()
            },
        );
        history.record(
            500,
            &HistorySample {
                running: Some(4.0),
                ..HistorySample::default()
            },
        );
        history.record(
            1_000,
            &HistorySample {
                running: Some(6.0),
                ..HistorySample::default()
            },
        );
        assert_eq!(history.frames(), 2, "sub-second scrapes share a 1 s bucket");
        assert_eq!(history.latest(RUNNING), Some(6.0));
        let window = history.window(1_000, 10);
        assert_eq!(window.series[RUNNING].len(), 10);
        assert_eq!(window.series[RUNNING][9], Some(6.0));
        assert_eq!(window.series[RUNNING][8], Some(3.0));
        assert!(window.series[RUNNING][..8].iter().all(Option::is_none));
    }
}

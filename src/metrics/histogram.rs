//! Prometheus histograms: cumulative snapshots, interval deltas, and percentile estimates.

use serde::Serialize;

/// A cumulative histogram as exposed at scrape time.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Histogram {
    /// Upper bounds of each bucket, ascending, with `f64::INFINITY` last.
    pub(crate) bounds: Vec<f64>,
    /// Cumulative count of observations `<= bounds[i]`.
    pub(crate) cumulative: Vec<f64>,
    /// Sum of all observed values (seconds for latency histograms).
    pub(crate) sum: f64,
    /// Total number of observations.
    pub(crate) count: f64,
}

/// Summary of a distribution over one interval (or cumulatively). Latency fields are in seconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub(crate) struct Percentiles {
    pub(crate) p50: Option<f64>,
    pub(crate) p95: Option<f64>,
    pub(crate) p99: Option<f64>,
    pub(crate) avg: Option<f64>,
    pub(crate) samples: u64,
}

/// Difference between two cumulative histogram snapshots, expressed as per-bucket counts.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct HistogramDelta {
    bounds: Vec<f64>,
    counts: Vec<f64>,
    total: f64,
    sum: f64,
    count: f64,
}

impl Histogram {
    /// Builds the histogram of everything observed since server start.
    pub(crate) fn cumulative_percentiles(&self) -> Percentiles {
        let len = self.bounds.len().min(self.cumulative.len());
        if len == 0 {
            return Percentiles::default();
        }
        let bounds = &self.bounds[..len];
        let cumulative = &self.cumulative[..len];
        let mut counts = Vec::with_capacity(len);
        let mut previous = 0.0;
        for &value in cumulative {
            counts.push((value - previous).max(0.0));
            previous = value;
        }
        let total = cumulative[len - 1];
        percentiles(bounds, &counts, total, self.sum, self.count)
    }

    /// Computes the observations added since `previous`.
    /// Returns `None` when the histogram shape changed or counters went backwards (server restart).
    pub(crate) fn delta(&self, previous: &Histogram) -> Option<HistogramDelta> {
        let len = self.bounds.len();
        if len == 0
            || self.cumulative.len() != len
            || previous.bounds.len() != len
            || previous.cumulative.len() != len
        {
            return None;
        }
        if self
            .bounds
            .iter()
            .zip(&previous.bounds)
            .any(|(a, b)| a != b)
        {
            return None;
        }

        let mut counts = Vec::with_capacity(len);
        let mut previous_delta = 0.0;
        for (&now, &before) in self.cumulative.iter().zip(&previous.cumulative) {
            let delta = now - before;
            if delta < -0.5 {
                return None;
            }
            let delta = delta.max(0.0);
            counts.push((delta - previous_delta).max(0.0));
            previous_delta = delta;
        }

        let sum = self.sum - previous.sum;
        let count = self.count - previous.count;
        if sum < -1e-6 || count < -0.5 {
            return None;
        }
        Some(HistogramDelta {
            bounds: self.bounds.clone(),
            counts,
            total: previous_delta,
            sum: sum.max(0.0),
            count: count.max(0.0),
        })
    }
}

impl HistogramDelta {
    /// Estimates p50/p95/p99 from the interval's per-bucket counts.
    ///
    /// Uses the same linear interpolation as Prometheus' `histogram_quantile`; the overflow
    /// (`+Inf`) bucket has no upper edge, so its estimate is its lower bound.
    pub(crate) fn percentiles(&self) -> Percentiles {
        percentiles(&self.bounds, &self.counts, self.total, self.sum, self.count)
    }

    /// True when the delta contains no new observations.
    pub(crate) fn is_empty(&self) -> bool {
        self.total <= 0.0
    }

    /// True when two deltas share the same bucket layout and can be summed.
    pub(crate) fn compatible(&self, other: &Self) -> bool {
        self.bounds == other.bounds && self.counts.len() == other.counts.len()
    }

    /// Adds another interval's per-bucket counts, returning false (and leaving `self`
    /// untouched) when the layouts differ.
    pub(crate) fn add(&mut self, other: &Self) -> bool {
        if !self.compatible(other) {
            return false;
        }
        for (left, right) in self.counts.iter_mut().zip(&other.counts) {
            *left += *right;
        }
        self.total += other.total;
        self.sum += other.sum;
        self.count += other.count;
        true
    }
}

fn percentiles(bounds: &[f64], counts: &[f64], total: f64, sum: f64, count: f64) -> Percentiles {
    if total <= 0.0 || total.is_nan() {
        return Percentiles::default();
    }
    let effective_count = if count > 0.0 { count } else { total };
    let avg = Some((sum / effective_count).max(0.0));
    Percentiles {
        p50: quantile(bounds, counts, total, 0.50),
        p95: quantile(bounds, counts, total, 0.95),
        p99: quantile(bounds, counts, total, 0.99),
        avg,
        samples: (effective_count.round().max(1.0)) as u64,
    }
}

fn quantile(bounds: &[f64], counts: &[f64], total: f64, q: f64) -> Option<f64> {
    let target = q * total;
    let mut below = 0.0;
    for (index, &bucket_count) in counts.iter().enumerate() {
        let cumulative = below + bucket_count;
        if cumulative >= target && bucket_count > 0.0 {
            let upper = *bounds.get(index)?;
            let lower = if index == 0 { 0.0 } else { bounds[index - 1] };
            if !upper.is_finite() {
                return Some(lower);
            }
            let fraction = ((target - below) / bucket_count).clamp(0.0, 1.0);
            return Some(lower + (upper - lower) * fraction);
        }
        below = cumulative;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hist(bounds: &[f64], cumulative: &[f64], sum: f64) -> Histogram {
        Histogram {
            bounds: bounds.to_vec(),
            cumulative: cumulative.to_vec(),
            sum,
            count: *cumulative.last().unwrap_or(&0.0),
        }
    }

    fn approx(actual: Option<f64>, expected: f64) {
        let value = actual.expect("expected a quantile");
        assert!(
            (value - expected).abs() < 1e-9,
            "expected {expected}, got {value}"
        );
    }

    #[test]
    fn cumulative_percentiles_interpolate_within_buckets() {
        let h = hist(
            &[0.1, 0.5, 1.0, f64::INFINITY],
            &[2.0, 8.0, 10.0, 10.0],
            4.0,
        );
        let p = h.cumulative_percentiles();
        approx(p.p50, 0.3);
        approx(p.p95, 0.875);
        approx(p.p99, 0.975);
        approx(p.avg, 0.4);
        assert_eq!(p.samples, 10);
    }

    #[test]
    fn delta_uses_only_new_observations() {
        let before = hist(
            &[0.1, 0.5, 1.0, f64::INFINITY],
            &[2.0, 8.0, 10.0, 10.0],
            4.0,
        );
        let after = hist(
            &[0.1, 0.5, 1.0, f64::INFINITY],
            &[4.0, 18.0, 20.0, 20.0],
            8.0,
        );
        let delta = after.delta(&before).expect("monotonic counters");
        let p = delta.percentiles();
        approx(p.p50, 0.25);
        approx(p.p95, 0.475);
        approx(p.p99, 0.495);
        approx(p.avg, 0.4);
        assert_eq!(p.samples, 10);
    }

    #[test]
    fn idle_interval_has_no_samples() {
        let before = hist(&[0.1, 0.5, f64::INFINITY], &[2.0, 5.0, 5.0], 1.0);
        let delta = before.delta(&before).expect("same snapshot is monotonic");
        let p = delta.percentiles();
        assert_eq!(p, Percentiles::default());
        assert!(p.p50.is_none());
    }

    #[test]
    fn overflow_bucket_falls_back_to_lower_bound() {
        let delta = hist(&[0.1, 0.5, 1.0, f64::INFINITY], &[0.0, 0.0, 0.0, 3.0], 99.0)
            .delta(&hist(
                &[0.1, 0.5, 1.0, f64::INFINITY],
                &[0.0, 0.0, 0.0, 0.0],
                0.0,
            ))
            .expect("monotonic");
        approx(delta.percentiles().p50, 1.0);
    }

    #[test]
    fn counters_going_backwards_mean_reset() {
        let before = hist(&[0.1, 0.5, f64::INFINITY], &[4.0, 9.0, 10.0], 3.0);
        let after = hist(&[0.1, 0.5, f64::INFINITY], &[1.0, 2.0, 3.0], 0.5);
        assert!(after.delta(&before).is_none());
    }

    #[test]
    fn changed_buckets_mean_no_delta() {
        let before = hist(&[0.1, 0.5, f64::INFINITY], &[4.0, 9.0, 10.0], 3.0);
        let after = hist(&[0.1, 0.4, f64::INFINITY], &[4.0, 9.0, 10.0], 3.0);
        assert!(after.delta(&before).is_none());
    }

    #[test]
    fn mismatched_current_cumulative_length_has_no_delta() {
        let before = hist(&[0.1, 0.5, f64::INFINITY], &[4.0, 9.0, 10.0], 3.0);
        let after = hist(&[0.1, 0.5, f64::INFINITY], &[4.0, 9.0], 3.0);
        assert!(after.delta(&before).is_none());
    }

    #[test]
    fn adding_deltas_merges_intervals_into_one_distribution() {
        let base = hist(&[0.1, 0.5, 1.0, f64::INFINITY], &[0.0, 0.0, 0.0, 0.0], 0.0);
        let first = hist(&[0.1, 0.5, 1.0, f64::INFINITY], &[4.0, 4.0, 4.0, 4.0], 0.4)
            .delta(&base)
            .expect("monotonic");
        let second = hist(
            &[0.1, 0.5, 1.0, f64::INFINITY],
            &[4.0, 10.0, 16.0, 16.0],
            4.4,
        )
        .delta(&hist(
            &[0.1, 0.5, 1.0, f64::INFINITY],
            &[4.0, 4.0, 4.0, 4.0],
            0.4,
        ))
        .expect("monotonic");
        let mut merged = first;
        assert!(merged.add(&second));
        let p = merged.percentiles();
        assert_eq!(p.samples, 16);
        approx(p.p50, 0.1 + 0.4 * (2.0 / 3.0));
        approx(p.avg, 4.4 / 16.0);
        let incompatible = hist(&[0.2, 0.5, f64::INFINITY], &[0.0, 0.0, 0.0], 0.0)
            .delta(&base)
            .is_none();
        assert!(incompatible);
        assert!(!merged.add(&HistogramDelta {
            bounds: vec![0.2, 0.5, f64::INFINITY],
            counts: vec![1.0, 0.0, 0.0],
            total: 1.0,
            sum: 0.1,
            count: 1.0,
        }));
    }
}

//! Generic statistical baselines (PLAN P5.3 step 4): robust z-score spikes,
//! rate-of-change spikes, stuck-sensor flatlines, cadence gaps, and record
//! extremes. Zero domain knowledge: every decision below derives from the
//! data plus universal statistical method constants (no per-metric,
//! per-industry, or configured thresholds anywhere).

use serde::Serialize;
use sovereign_types::Result;
use std::collections::{BTreeMap, BTreeSet};

// ---------------------------------------------------------------------------
// Method constants. Universal statistics, not thresholds: they name standard
// decision rules (robust z, IQR-style fences via MAD, run lengths) and never
// vary by metric, entity, or industry.
// ---------------------------------------------------------------------------

/// Flag `|0.6745 * (x - median) / scale|` at or beyond this (robust z).
const ROBUST_Z_CUT: f64 = 3.5;
/// Series shorter than this pool values across entities sharing
/// (scope, metric) so sparse rows still get a peer baseline.
const MIN_SERIES_POINTS: usize = 5;
/// Gap detection needs a measurable cadence.
const MIN_GAP_POINTS: usize = 8;
/// An interval beyond this multiple of the median interval is a gap.
const GAP_MULT: f64 = 3.0;
/// Identical consecutive values from this run length are a stuck sensor.
const MIN_FLAT_RUN: usize = 3;
/// ...but only for varied (continuous) metrics, never for enums/counters.
const MIN_FLAT_DISTINCT: usize = 8;
/// Upper bound for one baseline read (fixtures total a few thousand rows).
const SERIES_READ_LIMIT: usize = 500_000;

/// Anomaly shape (CONTRACTS 5.2 `GET /api/discovery/baselines`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AnomalyKind {
    Spike,
    Flatline,
    Gap,
    NewExtreme,
}

/// One flagged point: level, baseline, score, and scope for the reader.
#[derive(Debug, Clone, Serialize)]
pub struct Anomaly {
    pub entity: String,
    pub metric: String,
    pub ts: String,
    pub val: f64,
    pub baseline_median: f64,
    pub z_score: f64,
    pub kind: AnomalyKind,
    pub scope: String,
}

/// Baseline read filters (pushed into SQL before detection runs).
#[derive(Debug, Clone, Default)]
pub struct BaselineQuery {
    pub scope: Option<String>,
    pub entity: Option<String>,
    pub since: Option<String>,
}

/// One timestamped reading.
type Reading = (String, f64);
/// Sparse readings pooled across entities: (entity, ts, val).
type PooledReading = (String, String, f64);

/// Detect anomalies over the caller's visible series points. Access filtering
/// runs inside SQL; statistics see only visible rows.
pub fn detect_anomalies(
    db: &crate::VaultDb,
    caller: &crate::Caller,
    query: &BaselineQuery,
) -> Result<Vec<Anomaly>> {
    let rows = db.query_series_as(
        caller,
        &crate::SeriesQuery {
            entity: query.entity.clone(),
            metric: None,
            scope: query.scope.clone(),
            from_ts: query.since.clone(),
            to_ts: None,
            limit: SERIES_READ_LIMIT,
        },
    )?;
    // Group by (scope, entity, metric); BTreeMap keeps output deterministic.
    let mut groups: BTreeMap<(String, String, String), Vec<Reading>> = BTreeMap::new();
    let mut scope_latest: BTreeMap<String, String> = BTreeMap::new();
    for row in &rows {
        if !row.val.is_finite() {
            continue;
        }
        groups
            .entry((row.scope.clone(), row.entity.clone(), row.metric.clone()))
            .or_default()
            .push((row.ts.clone(), row.val));
        scope_latest
            .entry(row.scope.clone())
            .and_modify(|latest| {
                if row.ts.as_str() > latest.as_str() {
                    *latest = row.ts.clone();
                }
            })
            .or_insert_with(|| row.ts.clone());
    }
    let mut anomalies = Vec::new();
    // Sparse series pool by (scope, metric) for a peer baseline.
    let mut pools: BTreeMap<(String, String), Vec<PooledReading>> = BTreeMap::new();
    for ((scope, entity, metric), mut points) in groups {
        points.sort_by(|a, b| a.0.cmp(&b.0));
        if points.len() >= MIN_SERIES_POINTS {
            let latest = scope_latest.get(&scope).map(String::as_str).unwrap_or("");
            detect_series(&scope, &entity, &metric, &points, latest, &mut anomalies);
        } else {
            pools.entry((scope, metric)).or_default().extend(
                points
                    .into_iter()
                    .map(|(ts, val)| (entity.clone(), ts, val)),
            );
        }
    }
    for ((scope, metric), mut pooled) in pools {
        if pooled.len() < 2 {
            continue;
        }
        pooled.sort_by(|a, b| a.1.cmp(&b.1));
        detect_pooled(&scope, &metric, &pooled, &mut anomalies);
    }
    anomalies.sort_by(|a, b| {
        (
            a.scope.as_str(),
            a.entity.as_str(),
            a.metric.as_str(),
            a.ts.as_str(),
            kind_rank(a.kind),
        )
            .cmp(&(
                b.scope.as_str(),
                b.entity.as_str(),
                b.metric.as_str(),
                b.ts.as_str(),
                kind_rank(b.kind),
            ))
    });
    Ok(anomalies)
}

fn kind_rank(kind: AnomalyKind) -> u8 {
    match kind {
        AnomalyKind::Spike => 0,
        AnomalyKind::NewExtreme => 1,
        AnomalyKind::Flatline => 2,
        AnomalyKind::Gap => 3,
    }
}

/// Full detector suite for one entity x metric series (ts ascending).
fn detect_series(
    scope: &str,
    entity: &str,
    metric: &str,
    points: &[Reading],
    scope_latest_ts: &str,
    out: &mut Vec<Anomaly>,
) {
    let values: Vec<f64> = points.iter().map(|p| p.1).collect();
    let median = median_of(&values);
    let scale = robust_scale(&values, median);
    let global_min = values.iter().cloned().fold(f64::INFINITY, f64::min);
    let global_max = values.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    if scale > 0.0 {
        for (ts, val) in points {
            let z = 0.6745 * (val - median) / scale;
            if z.abs() >= ROBUST_Z_CUT {
                let kind = if *val == global_min || *val == global_max {
                    AnomalyKind::NewExtreme
                } else {
                    AnomalyKind::Spike
                };
                out.push(Anomaly {
                    entity: entity.to_owned(),
                    metric: metric.to_owned(),
                    ts: ts.clone(),
                    val: *val,
                    baseline_median: median,
                    z_score: z,
                    kind,
                    scope: scope.to_owned(),
                });
            }
        }
        detect_rate_spikes(scope, entity, metric, points, median, out);
    }
    detect_flatline(scope, entity, metric, points, median, out);
    detect_gaps(scope, entity, metric, points, median, scope_latest_ts, out);
}

/// Pooled peer baseline for sparse series: level z-score only (runs, rates,
/// and gaps are meaningless across entities).
fn detect_pooled(scope: &str, metric: &str, pooled: &[PooledReading], out: &mut Vec<Anomaly>) {
    let values: Vec<f64> = pooled.iter().map(|p| p.2).collect();
    let median = median_of(&values);
    let scale = robust_scale(&values, median);
    if scale <= 0.0 {
        return;
    }
    let global_min = values.iter().cloned().fold(f64::INFINITY, f64::min);
    let global_max = values.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    for (entity, ts, val) in pooled {
        let z = 0.6745 * (val - median) / scale;
        if z.abs() >= ROBUST_Z_CUT {
            let kind = if *val == global_min || *val == global_max {
                AnomalyKind::NewExtreme
            } else {
                AnomalyKind::Spike
            };
            out.push(Anomaly {
                entity: entity.clone(),
                metric: metric.to_owned(),
                ts: ts.clone(),
                val: *val,
                baseline_median: median,
                z_score: z,
                kind,
                scope: scope.to_owned(),
            });
        }
    }
}

/// Robust z-score on per-second rates between consecutive points.
fn detect_rate_spikes(
    scope: &str,
    entity: &str,
    metric: &str,
    points: &[Reading],
    median: f64,
    out: &mut Vec<Anomaly>,
) {
    let mut rates: Vec<(usize, f64)> = Vec::new();
    for (idx, pair) in points.windows(2).enumerate() {
        let dt = ts_diff_secs(&pair[0].0, &pair[1].0).max(1.0);
        rates.push((idx + 1, (pair[1].1 - pair[0].1) / dt));
    }
    let magnitudes: Vec<f64> = rates.iter().map(|r| r.1).collect();
    let rate_median = median_of(&magnitudes);
    let scale = robust_scale(&magnitudes, rate_median);
    if scale <= 0.0 {
        return;
    }
    for (idx, rate) in &rates {
        let z = 0.6745 * (rate - rate_median) / scale;
        if z.abs() >= ROBUST_Z_CUT {
            out.push(Anomaly {
                entity: entity.to_owned(),
                metric: metric.to_owned(),
                ts: points[*idx].0.clone(),
                val: points[*idx].1,
                baseline_median: median,
                z_score: z,
                kind: AnomalyKind::Spike,
                scope: scope.to_owned(),
            });
        }
    }
}

/// Runs of identical consecutive values in varied metrics (stuck sensors).
fn detect_flatline(
    scope: &str,
    entity: &str,
    metric: &str,
    points: &[Reading],
    median: f64,
    out: &mut Vec<Anomaly>,
) {
    let distinct: BTreeSet<u64> = points.iter().map(|p| p.1.to_bits()).collect();
    if distinct.len() < MIN_FLAT_DISTINCT {
        return;
    }
    let mut run_start = 0usize;
    while run_start < points.len() {
        let mut run_end = run_start;
        while run_end + 1 < points.len() && points[run_end + 1].1 == points[run_start].1 {
            run_end += 1;
        }
        if run_end + 1 - run_start >= MIN_FLAT_RUN {
            out.push(Anomaly {
                entity: entity.to_owned(),
                metric: metric.to_owned(),
                ts: points[run_start].0.clone(),
                val: points[run_start].1,
                baseline_median: median,
                z_score: 0.0,
                kind: AnomalyKind::Flatline,
                scope: scope.to_owned(),
            });
        }
        run_start = run_end + 1;
    }
}

/// Missing samples against the series cadence, plus entities gone silent
/// while their scope kept reporting.
fn detect_gaps(
    scope: &str,
    entity: &str,
    metric: &str,
    points: &[Reading],
    median: f64,
    scope_latest_ts: &str,
    out: &mut Vec<Anomaly>,
) {
    if points.len() < MIN_GAP_POINTS {
        return;
    }
    let mut dts: Vec<f64> = points
        .windows(2)
        .map(|pair| ts_diff_secs(&pair[0].0, &pair[1].0))
        .filter(|dt| *dt > 0.0)
        .collect();
    if dts.is_empty() {
        return;
    }
    dts.sort_by(|a, b| a.total_cmp(b));
    let cadence = median_of(&dts);
    if cadence <= 0.0 {
        return;
    }
    for pair in points.windows(2) {
        if ts_diff_secs(&pair[0].0, &pair[1].0) > GAP_MULT * cadence {
            out.push(Anomaly {
                entity: entity.to_owned(),
                metric: metric.to_owned(),
                ts: pair[1].0.clone(),
                val: median,
                baseline_median: median,
                z_score: 0.0,
                kind: AnomalyKind::Gap,
                scope: scope.to_owned(),
            });
        }
    }
    let last_ts = &points[points.len() - 1].0;
    if last_ts.as_str() < scope_latest_ts
        && ts_diff_secs(last_ts, scope_latest_ts) > GAP_MULT * cadence
    {
        out.push(Anomaly {
            entity: entity.to_owned(),
            metric: metric.to_owned(),
            ts: last_ts.clone(),
            val: median,
            baseline_median: median,
            z_score: 0.0,
            kind: AnomalyKind::Gap,
            scope: scope.to_owned(),
        });
    }
}

/// Seconds between RFC 3339 timestamps (0.0 when unparseable).
fn ts_diff_secs(earlier: &str, later: &str) -> f64 {
    match (
        chrono::DateTime::parse_from_rfc3339(earlier),
        chrono::DateTime::parse_from_rfc3339(later),
    ) {
        (Ok(a), Ok(b)) => (b - a).num_milliseconds().max(0) as f64 / 1000.0,
        _ => 0.0,
    }
}

/// Median of a non-empty slice (average of the two middles when even).
fn median_of(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        sorted[mid]
    } else {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    }
}

/// MAD, falling back to mean absolute deviation when the majority is
/// constant (MAD == 0); 0.0 only for fully constant input.
fn robust_scale(values: &[f64], median: f64) -> f64 {
    let deviations: Vec<f64> = values.iter().map(|v| (v - median).abs()).collect();
    let mad = median_of(&deviations);
    if mad > 0.0 {
        return mad;
    }
    deviations.iter().sum::<f64>() / deviations.len().max(1) as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median_handles_odd_even_and_single() {
        assert_eq!(median_of(&[3.0]), 3.0);
        assert_eq!(median_of(&[1.0, 3.0, 2.0]), 2.0);
        assert_eq!(median_of(&[1.0, 4.0, 2.0, 3.0]), 2.5);
    }

    #[test]
    fn robust_scale_prefers_mad_then_mean_deviation() {
        // MAD > 0 wins.
        assert_eq!(robust_scale(&[10.0, 11.0, 12.0, 13.0, 100.0], 12.0), 1.0);
        // Majority constant: MAD == 0, mean deviation carries the scale.
        let scale = robust_scale(&[0.0, 0.0, 0.0, 0.0, 47.0], 0.0);
        assert!((scale - 9.4).abs() < 1e-9);
        // Fully constant: no scale at all.
        assert_eq!(robust_scale(&[5.0, 5.0, 5.0], 5.0), 0.0);
    }

    #[test]
    fn rate_math_ignores_unparseable_timestamps() {
        assert_eq!(ts_diff_secs("nope", "2026-11-08T00:00:00Z"), 0.0);
        assert_eq!(
            ts_diff_secs("2026-11-08T00:00:00Z", "2026-11-08T06:00:00Z"),
            21600.0
        );
    }
}

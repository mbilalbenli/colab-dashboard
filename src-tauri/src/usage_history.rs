//! Persistent Compute Unit (CU) balance history, per account.
//!
//! Every `colab usage` refresh goes through `AppState::record_usage_sample*`, which hands the
//! sample to [`UsageHistoryStore::record`]. Samples are thinned (one every few minutes unless a
//! value changed) and appended to `<config>/usage_history/<account>.jsonl`. Spend is derived from
//! balance drops between consecutive samples; balance increases are treated as top-ups.

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use tokio::sync::Mutex;

/// Key used for the legacy single-account (no account id) mode.
pub const DEFAULT_ACCOUNT_KEY: &str = "default";
/// Samples older than this are dropped from memory and from disk on compaction.
pub const RETENTION_DAYS: i64 = 35;
/// When nothing changed, keep at most one sample per this interval.
pub const MIN_UNCHANGED_INTERVAL_SECS: i64 = 300;
/// Compact the on-disk file once it holds this many more lines than the in-memory history.
const COMPACT_SLACK_LINES: usize = 500;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageSample {
    pub ts: DateTime<Utc>,
    pub balance_cu: Option<f64>,
    pub rate_per_hour: Option<f64>,
    pub active_assignments: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UsageHistoryRange {
    #[serde(rename = "24h")]
    Day,
    #[serde(rename = "7d")]
    Week,
    #[serde(rename = "30d")]
    Month,
}

impl UsageHistoryRange {
    pub fn span(self) -> Duration {
        match self {
            Self::Day => Duration::hours(24),
            Self::Week => Duration::days(7),
            Self::Month => Duration::days(30),
        }
    }

    pub fn bucket(self) -> Duration {
        match self {
            Self::Day => Duration::hours(1),
            Self::Week => Duration::hours(6),
            Self::Month => Duration::days(1),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpendBucket {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub spent_cu: f64,
    pub topup_cu: f64,
    /// Highest hourly rate reported within the bucket.
    pub peak_rate_per_hour: Option<f64>,
    /// Highest assignment count reported within the bucket.
    pub max_assignments: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageHistoryReport {
    pub account_key: String,
    pub range: UsageHistoryRange,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    /// Balance line points (thinned to at most ~300 points).
    pub samples: Vec<UsageSample>,
    pub buckets: Vec<SpendBucket>,
    pub total_spent_cu: f64,
    pub total_topup_cu: f64,
    pub current_balance_cu: Option<f64>,
    pub current_rate_per_hour: Option<f64>,
    pub peak_rate_per_hour: Option<f64>,
    /// Average burn over the range: spent / hours covered by samples.
    pub avg_spent_per_hour: Option<f64>,
    /// Hours until the balance hits zero at the current rate.
    pub hours_until_empty: Option<f64>,
    /// First sample timestamp we have at all for this account (any range).
    pub tracking_since: Option<DateTime<Utc>>,
}

#[derive(Default)]
struct AccountHistory {
    samples: Vec<UsageSample>,
    loaded: bool,
    disk_lines: usize,
}

pub struct UsageHistoryStore {
    root: Option<PathBuf>,
    inner: Mutex<HashMap<String, AccountHistory>>,
}

pub fn account_key(account_id: Option<&str>) -> String {
    match account_id.map(str::trim) {
        Some(id) if !id.is_empty() => sanitize_key(id),
        _ => DEFAULT_ACCOUNT_KEY.to_string(),
    }
}

fn sanitize_key(raw: &str) -> String {
    raw.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect()
}

/// Decides whether a new sample is worth keeping given the previous one.
pub(crate) fn should_record(prev: Option<&UsageSample>, next: &UsageSample) -> bool {
    let Some(prev) = prev else {
        return true;
    };
    if next.ts <= prev.ts {
        return false;
    }
    let changed = !approx_eq_opt(prev.balance_cu, next.balance_cu, 0.005)
        || !approx_eq_opt(prev.rate_per_hour, next.rate_per_hour, 0.005)
        || prev.active_assignments != next.active_assignments;
    changed || (next.ts - prev.ts).num_seconds() >= MIN_UNCHANGED_INTERVAL_SECS
}

fn approx_eq_opt(a: Option<f64>, b: Option<f64>, eps: f64) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => (x - y).abs() < eps,
        (None, None) => true,
        _ => false,
    }
}

fn load_samples(path: &Path) -> (Vec<UsageSample>, usize) {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return (Vec::new(), 0);
    };
    let mut lines = 0usize;
    let mut out: Vec<UsageSample> = raw
        .lines()
        .filter(|l| !l.trim().is_empty())
        .inspect(|_| lines += 1)
        .filter_map(|l| serde_json::from_str::<UsageSample>(l).ok())
        .collect();
    out.sort_by_key(|s| s.ts);
    (out, lines)
}

fn write_all_samples(path: &Path, samples: &[UsageSample]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("jsonl.tmp");
    {
        let mut f = std::fs::File::create(&tmp)?;
        for s in samples {
            let line = serde_json::to_string(s).map_err(std::io::Error::other)?;
            writeln!(f, "{line}")?;
        }
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

fn append_sample(path: &Path, sample: &UsageSample) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    let line = serde_json::to_string(sample).map_err(std::io::Error::other)?;
    writeln!(f, "{line}")
}

impl UsageHistoryStore {
    pub fn new(root: Option<PathBuf>) -> Self {
        Self {
            root,
            inner: Mutex::new(HashMap::new()),
        }
    }

    fn path_for(&self, key: &str) -> Option<PathBuf> {
        self.root.as_ref().map(|r| r.join(format!("{key}.jsonl")))
    }

    fn ensure_loaded(&self, key: &str, entry: &mut AccountHistory) {
        if entry.loaded {
            return;
        }
        entry.loaded = true;
        if let Some(path) = self.path_for(key) {
            let (samples, lines) = load_samples(&path);
            entry.samples = samples;
            entry.disk_lines = lines;
        }
    }

    /// Records a sample (if it passes thinning) and persists it. Disk errors are swallowed:
    /// history is best-effort and must never break a usage refresh.
    pub async fn record(&self, account_id: Option<&str>, sample: UsageSample) -> bool {
        let key = account_key(account_id);
        let mut guard = self.inner.lock().await;
        let entry = guard.entry(key.clone()).or_default();
        self.ensure_loaded(&key, entry);

        if !should_record(entry.samples.last(), &sample) {
            return false;
        }
        entry.samples.push(sample.clone());

        let cutoff = sample.ts - Duration::days(RETENTION_DAYS);
        let before = entry.samples.len();
        entry.samples.retain(|s| s.ts >= cutoff);
        let pruned = entry.samples.len() != before;

        if let Some(path) = self.path_for(&key) {
            let needs_compaction =
                pruned || entry.disk_lines + 1 > entry.samples.len() + COMPACT_SLACK_LINES;
            let res = if needs_compaction {
                write_all_samples(&path, &entry.samples).map(|_| entry.samples.len())
            } else {
                append_sample(&path, &sample).map(|_| entry.disk_lines + 1)
            };
            if let Ok(lines) = res {
                entry.disk_lines = lines;
            }
        }
        true
    }

    pub async fn samples(&self, account_id: Option<&str>) -> Vec<UsageSample> {
        let key = account_key(account_id);
        let mut guard = self.inner.lock().await;
        let entry = guard.entry(key.clone()).or_default();
        self.ensure_loaded(&key, entry);
        entry.samples.clone()
    }

    pub async fn report(
        &self,
        account_id: Option<&str>,
        range: UsageHistoryRange,
        now: DateTime<Utc>,
    ) -> UsageHistoryReport {
        let samples = self.samples(account_id).await;
        build_report(account_key(account_id), &samples, range, now)
    }
}

/// Pure aggregation so it can be unit-tested without I/O.
pub fn build_report(
    account_key: String,
    all: &[UsageSample],
    range: UsageHistoryRange,
    now: DateTime<Utc>,
) -> UsageHistoryReport {
    let from = now - range.span();
    let bucket_len = range.bucket();

    // Align buckets to bucket boundaries so bars stay stable between refreshes.
    let bucket_secs = bucket_len.num_seconds().max(1);
    let aligned_end_secs = (now.timestamp().div_euclid(bucket_secs) + 1) * bucket_secs;
    let aligned_end = DateTime::<Utc>::from_timestamp(aligned_end_secs, 0).unwrap_or(now);
    let n_buckets = (range.span().num_seconds() / bucket_secs).max(1);
    let first_start = aligned_end - Duration::seconds(bucket_secs * n_buckets);

    let mut buckets: Vec<SpendBucket> = (0..n_buckets)
        .map(|i| {
            let start = first_start + Duration::seconds(bucket_secs * i);
            SpendBucket {
                start,
                end: start + bucket_len,
                spent_cu: 0.0,
                topup_cu: 0.0,
                peak_rate_per_hour: None,
                max_assignments: 0,
            }
        })
        .collect();

    // Samples between `from` and the aligned first bucket land in bucket 0.
    let bucket_index = |ts: DateTime<Utc>| -> Option<usize> {
        if ts < from || ts >= aligned_end {
            return None;
        }
        if ts < first_start {
            return Some(0);
        }
        let idx = ((ts - first_start).num_seconds() / bucket_secs).clamp(0, n_buckets - 1);
        Some(idx as usize)
    };

    // Include the last sample before the window so the first in-window drop is attributed.
    let start_idx = all.iter().position(|s| s.ts >= from).unwrap_or(all.len());
    let ctx_idx = start_idx.saturating_sub(1);
    let window: &[UsageSample] = if all.is_empty() { &[] } else { &all[ctx_idx..] };

    let mut total_spent = 0.0;
    let mut total_topup = 0.0;
    let mut peak_rate: Option<f64> = None;
    let mut prev_balance: Option<f64> = None;

    for s in window {
        let in_window = s.ts >= from;
        let bal = s.balance_cu.filter(|v| v.is_finite() && *v >= 0.0);
        let rate = s.rate_per_hour.filter(|v| v.is_finite() && *v >= 0.0);
        if let (Some(prev), Some(curr)) = (prev_balance, bal) {
            if in_window {
                let delta = prev - curr;
                if let Some(bi) = bucket_index(s.ts) {
                    if delta > 0.0 {
                        buckets[bi].spent_cu += delta;
                    } else if delta < 0.0 {
                        buckets[bi].topup_cu += -delta;
                    }
                }
                if delta > 0.0 {
                    total_spent += delta;
                } else {
                    total_topup += -delta;
                }
            }
        }
        if bal.is_some() {
            prev_balance = bal;
        }
        if in_window {
            if let Some(bi) = bucket_index(s.ts) {
                let b = &mut buckets[bi];
                if let Some(r) = rate {
                    b.peak_rate_per_hour = Some(b.peak_rate_per_hour.map_or(r, |p| p.max(r)));
                }
                b.max_assignments = b.max_assignments.max(s.active_assignments);
            }
            if let Some(r) = rate {
                peak_rate = Some(peak_rate.map_or(r, |p| p.max(r)));
            }
        }
    }

    let in_range: Vec<&UsageSample> = all.iter().filter(|s| s.ts >= from).collect();
    let covered_hours = match (in_range.first(), in_range.last()) {
        (Some(a), Some(b)) if b.ts > a.ts => Some((b.ts - a.ts).num_seconds() as f64 / 3600.0),
        _ => None,
    };
    let avg_spent_per_hour = covered_hours
        .filter(|h| *h >= 0.25)
        .map(|h| total_spent / h)
        .filter(|v| v.is_finite() && *v >= 0.0);

    let last = all.last();
    let current_balance_cu = last.and_then(|s| s.balance_cu).filter(|v| v.is_finite() && *v >= 0.0);
    let current_rate_per_hour = last.and_then(|s| s.rate_per_hour).filter(|v| v.is_finite() && *v >= 0.0);
    let hours_until_empty = match (current_balance_cu, current_rate_per_hour) {
        (Some(b), Some(r)) if r > 0.0 => Some(b / r).filter(|v| v.is_finite() && *v >= 0.0),
        _ => None,
    };

    UsageHistoryReport {
        account_key,
        range,
        from,
        to: now,
        samples: thin_samples(&in_range, 300),
        buckets,
        total_spent_cu: round3(total_spent),
        total_topup_cu: round3(total_topup),
        current_balance_cu,
        current_rate_per_hour,
        peak_rate_per_hour: peak_rate,
        avg_spent_per_hour: avg_spent_per_hour.map(round3),
        hours_until_empty: hours_until_empty.map(|h| (h * 10.0).round() / 10.0),
        tracking_since: all.first().map(|s| s.ts),
    }
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// Keeps first/last and evenly spaced points in between.
fn thin_samples(samples: &[&UsageSample], max_points: usize) -> Vec<UsageSample> {
    if samples.len() <= max_points || max_points < 2 {
        return samples.iter().map(|s| (*s).clone()).collect();
    }
    let step = (samples.len() - 1) as f64 / (max_points - 1) as f64;
    (0..max_points)
        .map(|i| samples[((i as f64) * step).round() as usize].clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(mins: i64) -> DateTime<Utc> {
        DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap() + Duration::minutes(mins)
    }

    fn s(mins: i64, bal: f64, rate: f64, active: u32) -> UsageSample {
        UsageSample {
            ts: at(mins),
            balance_cu: Some(bal),
            rate_per_hour: Some(rate),
            active_assignments: active,
        }
    }

    #[test]
    fn thinning_keeps_changes_and_periodic_heartbeats() {
        let a = s(0, 100.0, 0.0, 0);
        assert!(should_record(None, &a));
        assert!(!should_record(Some(&a), &s(1, 100.0, 0.0, 0)));
        assert!(should_record(Some(&a), &s(1, 99.5, 0.0, 0)));
        assert!(should_record(Some(&a), &s(1, 100.0, 1.96, 1)));
        assert!(should_record(Some(&a), &s(5, 100.0, 0.0, 0)));
        assert!(!should_record(Some(&a), &s(-1, 90.0, 0.0, 0)));
    }

    #[test]
    fn report_attributes_spend_and_topups_to_buckets() {
        let now = at(24 * 60);
        let samples = vec![
            s(-30, 100.0, 0.0, 0), // context sample before the 24h window
            s(10, 98.0, 1.96, 1),  // spent 2
            s(70, 96.0, 1.96, 1),  // spent 2
            s(130, 196.0, 0.0, 0), // top-up 100
            s(200, 195.0, 5.0, 2), // spent 1
        ];
        let r = build_report("acc".into(), &samples, UsageHistoryRange::Day, now);
        assert!((r.total_spent_cu - 5.0).abs() < 1e-9);
        assert!((r.total_topup_cu - 100.0).abs() < 1e-9);
        assert_eq!(r.buckets.len(), 24);
        let spent_sum: f64 = r.buckets.iter().map(|b| b.spent_cu).sum();
        assert!((spent_sum - 5.0).abs() < 1e-9);
        assert_eq!(r.peak_rate_per_hour, Some(5.0));
        assert_eq!(r.current_balance_cu, Some(195.0));
        assert_eq!(r.hours_until_empty, Some(39.0));
        assert_eq!(r.samples.len(), 4);
        assert_eq!(r.tracking_since, Some(at(-30)));
    }

    #[test]
    fn report_handles_empty_and_week_month_bucket_counts() {
        let now = at(0);
        let empty = build_report("x".into(), &[], UsageHistoryRange::Week, now);
        assert_eq!(empty.buckets.len(), 28);
        assert_eq!(empty.total_spent_cu, 0.0);
        assert!(empty.samples.is_empty());
        let month = build_report("x".into(), &[], UsageHistoryRange::Month, now);
        assert_eq!(month.buckets.len(), 30);
    }

    #[tokio::test]
    async fn store_persists_thins_and_reloads() {
        let dir = std::env::temp_dir().join(format!("cd-usage-hist-{}", uuid::Uuid::new_v4()));
        let store = UsageHistoryStore::new(Some(dir.clone()));
        assert!(store.record(Some("acc-1"), s(0, 50.0, 0.0, 0)).await);
        assert!(!store.record(Some("acc-1"), s(1, 50.0, 0.0, 0)).await);
        assert!(store.record(Some("acc-1"), s(2, 49.0, 1.0, 1)).await);
        assert!(store.record(None, s(0, 10.0, 0.0, 0)).await);

        let reloaded = UsageHistoryStore::new(Some(dir.clone()));
        assert_eq!(reloaded.samples(Some("acc-1")).await.len(), 2);
        assert_eq!(reloaded.samples(None).await.len(), 1);
        assert!(dir.join("acc-1.jsonl").is_file());
        assert!(dir.join("default.jsonl").is_file());

        // Retention prunes old samples and compacts the file.
        assert!(reloaded
            .record(Some("acc-1"), s(60 * 24 * (RETENTION_DAYS + 1), 40.0, 0.0, 0))
            .await);
        let again = UsageHistoryStore::new(Some(dir.clone()));
        assert_eq!(again.samples(Some("acc-1")).await.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn account_key_sanitizes_ids() {
        assert_eq!(account_key(None), "default");
        assert_eq!(account_key(Some("  ")), "default");
        assert_eq!(account_key(Some("../evil")), "___evil");
    }

    #[test]
    fn build_report_sanitizes_non_finite_or_negative_samples() {
        let now = DateTime::parse_from_rfc3339("2026-12-09T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let samples = vec![
            UsageSample {
                ts: now - Duration::minutes(30),
                balance_cu: Some(100.0),
                rate_per_hour: Some(2.0),
                active_assignments: 1,
            },
            UsageSample {
                ts: now - Duration::minutes(10),
                balance_cu: Some(-5.0),
                rate_per_hour: Some(f64::NAN),
                active_assignments: 1,
            },
        ];
        let rep = build_report("default".into(), &samples, UsageHistoryRange::Day, now);
        assert!(rep.total_spent_cu.is_finite());
        assert_eq!(rep.current_balance_cu, None);
        assert_eq!(rep.current_rate_per_hour, None);
        assert!(rep.hours_until_empty.is_none());
    }
}

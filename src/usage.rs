//! Bounded quota observations and anonymous, cache-only reports.
use crate::models::{AccountRecord, AppConfig, QuotaUsage, RegionScope};
use chrono::{DateTime, Duration, Local, Utc};
use serde::{Deserialize, Serialize};
use std::{io::Write, path::Path};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    at: DateTime<Utc>,
    used: f64,
    remaining: f64,
    today: Option<f64>,
    restart: bool,
}

#[derive(Default)]
pub struct Trend {
    pub graph: String,
    pub per_hour: Option<f64>,
    pub hours_left: Option<f64>,
}

impl AccountRecord {
    pub fn change_region(&mut self, region: crate::models::Region) {
        self.region = region;
        self.detected_region = None;
        self.clear_usage();
    }

    pub fn clear_usage(&mut self) {
        self.history.clear();
        self.cached_quota = None;
        self.cached_profile = None;
        self.last_checked_at = None;
    }

    pub fn record_usage(&mut self, q: QuotaUsage, now: DateTime<Utc>) {
        let used = q.total_used();
        let remaining = q.total_remaining();
        let mut today = None;
        let mut restart = true;
        if let (Some(old), Some(at)) = (&self.cached_quota, self.last_checked_at) {
            if at < now {
                if self.history.is_empty() {
                    self.history.push(Sample {
                        at,
                        used: old.total_used(),
                        remaining: old.total_remaining(),
                        today: None,
                        restart: true,
                    });
                }
                // Replacements, plan renewals and new add-ons must not be counted as spending.
                let same_bucket =
                    |a: &Option<crate::models::QuotaBucket>,
                     b: &Option<crate::models::QuotaBucket>| match (
                        a.as_ref().filter(|v| v.available),
                        b.as_ref().filter(|v| v.available),
                    ) {
                        (Some(x), Some(y)) => {
                            x.total == y.total
                                && x.expires_at == y.expires_at
                                && x.used <= y.used
                                && x.remaining >= y.remaining
                        }
                        (None, None) => true,
                        _ => false,
                    };
                restart = old.expires_at != q.expires_at
                    || !same_bucket(&old.plan, &q.plan)
                    || !same_bucket(&old.addon, &q.addon)
                    || !same_bucket(&old.org, &q.org);
                if at.with_timezone(&Local).date_naive() == now.with_timezone(&Local).date_naive() {
                    today = self.history.last().and_then(|p| p.today);
                    if !restart {
                        today =
                            Some(today.unwrap_or_default() + (used - old.total_used()).max(0.0));
                    }
                }
            } else {
                self.history.clear();
            }
        }
        self.history.push(Sample {
            at: now,
            used,
            remaining,
            today,
            restart,
        });
        self.history.drain(..self.history.len().saturating_sub(300));
        self.cached_quota = Some(q);
        self.last_checked_at = Some(now);
    }

    pub fn today_used(&self) -> Option<f64> {
        self.history
            .last()
            .filter(|p| p.at.with_timezone(&Local).date_naive() == Local::now().date_naive())?
            .today
    }

    pub fn trend(&self) -> Trend {
        let Some(last) = self.history.last() else {
            return Trend::default();
        };
        let start = self
            .history
            .iter()
            .rposition(|p| p.restart || last.at - p.at > Duration::hours(24))
            .map(|i| i + usize::from(last.at - self.history[i].at > Duration::hours(24)))
            .unwrap_or(0);
        let points = &self.history[start..];
        let first = &points[0];
        let secs = (last.at - first.at).num_seconds();
        let spent = last.used - first.used;
        let per_hour = (secs >= 300)
            .then(|| spent * 3600.0 / secs as f64)
            .filter(|n| n.is_finite() && *n >= 0.0);
        let hours_left = per_hour
            .filter(|rate| *rate > 0.0 && last.remaining > 0.0)
            .map(|rate| last.remaining / rate)
            .filter(|h| h.is_finite());
        let bars = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
        let count = points.len().min(16);
        let graph = if count < 2 {
            String::new()
        } else {
            (0..count)
                .map(|i| {
                    let p = &points[i * (points.len() - 1) / (count - 1)];
                    let fraction = (p.used - first.used) / spent.max(f64::EPSILON);
                    bars[(fraction.clamp(0., 1.) * 7.).round() as usize]
                })
                .collect()
        };
        Trend {
            graph,
            per_hour,
            hours_left,
        }
    }
}

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub enum ReportFormat {
    Csv,
    Json,
}

// Explicit allowlist. No account strings, identifiers, error messages, notes or raw API payloads.
#[derive(Serialize)]
struct Row {
    account: usize,
    region: &'static str,
    capacity: Option<f64>,
    used: Option<f64>,
    remaining: Option<f64>,
    today: Option<f64>,
    expires_at: Option<DateTime<Utc>>,
    checked_at: Option<DateTime<Utc>>,
}

fn report(cfg: &AppConfig, scope: RegionScope, format: ReportFormat) -> anyhow::Result<String> {
    let rows = cfg
        .accounts
        .iter()
        .enumerate()
        .filter(|(_, a)| scope.matches_account(a))
        .map(|(i, a)| {
            let q = a.cached_quota.as_ref();
            Row {
                account: i + 1,
                region: a.effective_region().short_tag(),
                capacity: q.map(QuotaUsage::total_capacity),
                used: q.map(QuotaUsage::total_used),
                remaining: q.map(QuotaUsage::total_remaining),
                today: a.today_used(),
                expires_at: q.and_then(|q| q.expires_at),
                checked_at: a.last_checked_at,
            }
        })
        .collect::<Vec<_>>();
    if matches!(format, ReportFormat::Json) {
        return Ok(serde_json::to_string_pretty(&rows)? + "\n");
    }
    let mut out =
        String::from("account,region,capacity,used,remaining,today,expires_at,checked_at\r\n");
    let n = |x: Option<f64>| x.map(|v| v.to_string()).unwrap_or_default();
    let date = |x: Option<DateTime<Utc>>| x.map(|v| v.to_rfc3339()).unwrap_or_default();
    for r in rows {
        out.push_str(&format!(
            "{},{},{},{},{},{},{},{}\r\n",
            r.account,
            r.region,
            n(r.capacity),
            n(r.used),
            n(r.remaining),
            n(r.today),
            date(r.expires_at),
            date(r.checked_at)
        ));
    }
    Ok(out)
}

pub fn export(
    cfg: &AppConfig,
    scope: RegionScope,
    format: ReportFormat,
    path: Option<&Path>,
) -> anyhow::Result<()> {
    let data = report(cfg, scope, format)?;
    match path {
        Some(path) => std::fs::File::create_new(path)?.write_all(data.as_bytes())?,
        None => std::io::stdout().lock().write_all(data.as_bytes())?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Region;
    use serde_json::json;

    fn account() -> AccountRecord {
        serde_json::from_value(json!({"name":"private@example.com","key":"pt-sensitive","note":"secret","region":"global","added_at":"2026-04-01T12:00:00Z"})).unwrap()
    }
    fn quota(used: f64) -> QuotaUsage {
        crate::api::parse_quota_usage(
            &json!({"userQuota":{"total":100,"used":100},"addOnQuota":{"total":50,"used":used}}),
        )
        .unwrap()
    }
    #[test]
    fn totals_and_eta_include_addons_and_skip_renewals() {
        let mut a = account();
        let now = Local::now()
            .date_naive()
            .and_hms_opt(12, 0, 0)
            .unwrap()
            .and_local_timezone(Local)
            .earliest()
            .unwrap()
            .with_timezone(&Utc);
        a.record_usage(quota(0.), now - Duration::days(1));
        a.record_usage(quota(1.), now);
        assert_eq!(a.today_used(), None);
        a.record_usage(quota(11.), now + Duration::hours(1));
        assert_eq!(a.today_used(), Some(10.));
        assert_eq!(a.trend().per_hour, Some(10.));
        assert_eq!(a.trend().hours_left, Some(3.9));
        let mut a: AccountRecord =
            serde_json::from_value(serde_json::to_value(a).unwrap()).unwrap();
        a.record_usage(quota(0.), now + Duration::hours(2));
        assert_eq!(a.today_used(), Some(10.));
        assert!(a.trend().graph.is_empty());
        assert_eq!(a.trend().hours_left, None);
        a.record_usage(quota(2.), now + Duration::hours(3));
        assert_eq!(a.today_used(), Some(12.));
        let mut changed = quota(15.);
        changed.addon.as_mut().unwrap().total = 100.;
        a.record_usage(changed, now + Duration::hours(4));
        assert_eq!(a.trend().hours_left, None);
        assert_eq!(a.today_used(), Some(12.));
    }
    #[test]
    fn history_is_bounded_and_flat_usage_has_no_eta() {
        let mut a = account();
        let now = Utc::now();
        for i in 0..310 {
            a.record_usage(quota(5.), now + Duration::minutes(i));
        }
        assert_eq!(a.history.len(), 300);
        assert_eq!(a.trend().graph.chars().count(), 16);
        assert_eq!(a.trend().hours_left, None);
        a.clear_usage();
        assert!(a.history.is_empty());
    }
    #[test]
    fn reports_include_only_allowed_fields_and_never_clobber() {
        let mut a = account();
        a.record_usage(quota(5.), Utc::now());
        let mut b = account();
        b.region = Region::China;
        let cfg = AppConfig {
            accounts: vec![a, b],
            ..Default::default()
        };
        let csv = report(&cfg, RegionScope::Global, ReportFormat::Csv).unwrap();
        assert_eq!(csv.lines().count(), 2);
        assert!(csv.contains("1,GLB,150,105,45,"));
        let json = report(&cfg, RegionScope::All, ReportFormat::Json).unwrap();
        let rows: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(rows[1]["region"], "CN");
        assert!(rows[1]["used"].is_null());
        for output in [csv, json] {
            for private in ["private", "pt-sensitive", "secret", "history", "user_id"] {
                assert!(!output.contains(private));
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.csv");
        export(&cfg, RegionScope::All, ReportFormat::Csv, Some(&path)).unwrap();
        assert!(export(&cfg, RegionScope::All, ReportFormat::Json, Some(&path)).is_err());
        assert!(std::fs::read_to_string(path)
            .unwrap()
            .starts_with("account,"));
    }
}

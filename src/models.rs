use std::cmp::Ordering;
use std::fmt;

use chrono::{DateTime, Utc};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};

use crate::i18n::Language;

/// Supported Qoder service regions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ValueEnum, Default)]
#[serde(rename_all = "lowercase")]
pub enum Region {
    /// Automatically probe Global and China endpoints.
    #[default]
    #[value(name = "auto")]
    Auto,
    /// International Qoder edition (qoder.com / openapi.qoder.sh).
    #[serde(alias = "glb", alias = "com")]
    #[value(name = "global", alias = "glb", alias = "com")]
    Global,
    /// Domestic China Qoder edition (qoder.cn / openapi.qoder.com.cn).
    #[serde(alias = "cn")]
    #[value(name = "cn", alias = "china")]
    China,
}

impl Region {
    /// Base OpenAPI URL for concrete regions (Auto defaults to Global).
    pub fn base_url(&self) -> &'static str {
        match self {
            Region::China => "https://openapi.qoder.com.cn",
            Region::Global | Region::Auto => "https://openapi.qoder.sh",
        }
    }

    /// Short uppercase tag for tables and badges.
    pub fn short_tag(&self) -> &'static str {
        match self {
            Region::Auto => "AUTO",
            Region::Global => "GLB",
            Region::China => "CN",
        }
    }

    /// Cycle through regions in interactive modals.
    pub fn next(&self) -> Self {
        match self {
            Region::Auto => Region::Global,
            Region::Global => Region::China,
            Region::China => Region::Auto,
        }
    }
}

impl fmt::Display for Region {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.short_tag())
    }
}

/// A single credit bucket (plan quota, add-on credits, or organization resource package).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotaBucket {
    pub total: f64,
    pub used: f64,
    pub remaining: f64,
    /// Usage percentage normalized to `0.0..=100.0`.
    pub percentage: f64,
    #[serde(default = "default_unit")]
    pub unit: String,
    #[serde(default = "default_available")]
    pub available: bool,
}

fn default_unit() -> String {
    "credits".to_string()
}

fn default_available() -> bool {
    true
}

/// Account credit quota and plan usage information.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotaUsage {
    pub user_id: Option<String>,
    pub user_type: Option<String>,
    pub usage_type: Option<String>,
    #[serde(default)]
    pub is_quota_exceeded: bool,
    pub expires_at: Option<DateTime<Utc>>,
    pub plan: Option<QuotaBucket>,
    pub addon: Option<QuotaBucket>,
    pub org: Option<QuotaBucket>,
}

impl QuotaUsage {
    /// Total remaining credits across all available credit buckets.
    pub fn total_remaining(&self) -> f64 {
        let mut sum = 0.0;
        if let Some(p) = &self.plan {
            if p.available {
                sum += p.remaining.max(0.0);
            }
        }
        if let Some(a) = &self.addon {
            if a.available {
                sum += a.remaining.max(0.0);
            }
        }
        if let Some(o) = &self.org {
            if o.available {
                sum += o.remaining.max(0.0);
            }
        }
        sum
    }

    /// Total credit capacity across all available credit buckets.
    pub fn total_capacity(&self) -> f64 {
        let mut sum = 0.0;
        if let Some(p) = &self.plan {
            if p.available {
                sum += p.total.max(0.0);
            }
        }
        if let Some(a) = &self.addon {
            if a.available {
                sum += a.total.max(0.0);
            }
        }
        if let Some(o) = &self.org {
            if o.available {
                sum += o.total.max(0.0);
            }
        }
        sum
    }

    /// Primary plan usage percentage (`0.0..=100.0`), falling back to aggregate usage.
    pub fn plan_usage_pct(&self) -> f64 {
        if let Some(p) = &self.plan {
            return p.percentage.clamp(0.0, 100.0);
        }
        let cap = self.total_capacity();
        if cap > 0.0 {
            let used = (cap - self.total_remaining()).max(0.0);
            ((used / cap) * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        }
    }
}

/// Account identity metadata retrieved from `/api/v1/userinfo` or quota payloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AccountProfile {
    pub username: Option<String>,
    pub email: Option<String>,
    pub user_id: Option<String>,
    pub user_type: Option<String>,
}

/// Persisted account record in local storage.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountRecord {
    pub name: String,
    pub key: String,
    #[serde(default)]
    pub region: Region,
    #[serde(default)]
    pub detected_region: Option<Region>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    pub added_at: DateTime<Utc>,
    #[serde(default)]
    pub cached_profile: Option<AccountProfile>,
    #[serde(default)]
    pub cached_quota: Option<QuotaUsage>,
    #[serde(default)]
    pub last_checked_at: Option<DateTime<Utc>>,
}

impl AccountRecord {
    /// Returns the resolved region (falling back to detected region when configured as `Auto`).
    pub fn effective_region(&self) -> Region {
        match self.region {
            Region::Auto => self.detected_region.unwrap_or(Region::Auto),
            other => other,
        }
    }

    /// Returns the effective endpoint URL for display and diagnostics.
    pub fn effective_endpoint(&self) -> String {
        if let Some(url) = &self.base_url {
            url.trim_end_matches('/').to_string()
        } else {
            self.effective_region().base_url().to_string()
        }
    }
}

/// Tool-level settings persisted alongside accounts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default = "default_cli_bin")]
    pub cli_bin: String,
    #[serde(default)]
    pub cn_cli_bin: Option<String>,
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,
    #[serde(default)]
    pub language: Language,
}

fn default_cli_bin() -> String {
    "qodercli".to_string()
}

fn default_timeout_secs() -> u64 {
    15
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            cli_bin: default_cli_bin(),
            cn_cli_bin: None,
            timeout_secs: default_timeout_secs(),
            language: Language::default(),
        }
    }
}

/// Root configuration file model.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub settings: AppSettings,
    #[serde(default)]
    pub accounts: Vec<AccountRecord>,
}

fn default_version() -> u32 {
    1
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            version: default_version(),
            settings: AppSettings::default(),
            accounts: Vec::new(),
        }
    }
}

/// Live fetch state for an account during CLI/TUI refresh.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum FetchState {
    #[default]
    Idle,
    Loading,
    Ok,
    Err(String),
}

/// Runtime account snapshot combining stored record, live status, and active flags.
#[derive(Debug, Clone)]
pub struct AccountSnapshot {
    pub account: AccountRecord,
    pub state: FetchState,
    pub is_active_process: bool,
    pub is_active_user: bool,
}

impl AccountSnapshot {
    pub fn from_record(
        account: AccountRecord,
        process_token: Option<&str>,
        user_token: Option<&str>,
    ) -> Self {
        let is_active_process = process_token.is_some_and(|t| t == account.key);
        let is_active_user = user_token.is_some_and(|t| t == account.key);
        Self {
            account,
            state: FetchState::Idle,
            is_active_process,
            is_active_user,
        }
    }

    pub fn is_active_effective(&self, has_process_override: bool) -> bool {
        if has_process_override {
            self.is_active_process
        } else {
            self.is_active_user
        }
    }

    pub fn remaining_credits(&self) -> f64 {
        self.account
            .cached_quota
            .as_ref()
            .map(QuotaUsage::total_remaining)
            .unwrap_or(0.0)
    }

    pub fn plan_remaining(&self) -> f64 {
        self.account
            .cached_quota
            .as_ref()
            .and_then(|q| q.plan.as_ref())
            .map(|p| p.remaining.max(0.0))
            .unwrap_or(0.0)
    }

    pub fn usage_pct(&self) -> f64 {
        self.account
            .cached_quota
            .as_ref()
            .map(QuotaUsage::plan_usage_pct)
            .unwrap_or(100.0)
    }
}

/// Sorting mode for account tables and TUI list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Default)]
pub enum SortBy {
    #[default]
    Remaining,
    Name,
    Usage,
    Region,
}

impl SortBy {
    pub fn next(&self) -> Self {
        match self {
            SortBy::Remaining => SortBy::Name,
            SortBy::Name => SortBy::Usage,
            SortBy::Usage => SortBy::Region,
            SortBy::Region => SortBy::Remaining,
        }
    }
}

/// Sort runtime snapshots in-place according to the requested sort key.
pub fn sort_snapshots(snapshots: &mut [AccountSnapshot], sort_by: SortBy) {
    snapshots.sort_by(|a, b| match sort_by {
        SortBy::Remaining => {
            let a_err = matches!(a.state, FetchState::Err(_));
            let b_err = matches!(b.state, FetchState::Err(_));
            a_err
                .cmp(&b_err)
                .then_with(|| {
                    b.remaining_credits()
                        .partial_cmp(&a.remaining_credits())
                        .unwrap_or(Ordering::Equal)
                })
                .then_with(|| a.account.name.to_lowercase().cmp(&b.account.name.to_lowercase()))
        }
        SortBy::Name => a
            .account
            .name
            .to_lowercase()
            .cmp(&b.account.name.to_lowercase()),
        SortBy::Usage => {
            let a_err = matches!(a.state, FetchState::Err(_));
            let b_err = matches!(b.state, FetchState::Err(_));
            a_err
                .cmp(&b_err)
                .then_with(|| {
                    a.usage_pct()
                        .partial_cmp(&b.usage_pct())
                        .unwrap_or(Ordering::Equal)
                })
                .then_with(|| {
                    b.remaining_credits()
                        .partial_cmp(&a.remaining_credits())
                        .unwrap_or(Ordering::Equal)
                })
        }
        SortBy::Region => a
            .account
            .effective_region()
            .short_tag()
            .cmp(b.account.effective_region().short_tag())
            .then_with(|| {
                b.remaining_credits()
                    .partial_cmp(&a.remaining_credits())
                    .unwrap_or(Ordering::Equal)
            })
            .then_with(|| a.account.name.to_lowercase().cmp(&b.account.name.to_lowercase())),
    });
}

/// Select the healthy, non-exceeded account with the highest total remaining credits.
pub fn pick_best_account(accounts: &[AccountSnapshot]) -> Option<&AccountSnapshot> {
    accounts
        .iter()
        .filter(|snap| !matches!(snap.state, FetchState::Err(_)))
        .filter(|snap| {
            snap.account
                .cached_quota
                .as_ref()
                .is_some_and(|q| !q.is_quota_exceeded)
        })
        .max_by(|a, b| {
            a.remaining_credits()
                .partial_cmp(&b.remaining_credits())
                .unwrap_or(Ordering::Equal)
                .then_with(|| {
                    a.plan_remaining()
                        .partial_cmp(&b.plan_remaining())
                        .unwrap_or(Ordering::Equal)
                })
                // Reverse name tie-break so max_by picks alphabetically earliest
                .then_with(|| b.account.name.to_lowercase().cmp(&a.account.name.to_lowercase()))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_snap(name: &str, plan_rem: f64, addon_rem: f64, exceeded: bool, err: bool) -> AccountSnapshot {
        let quota = QuotaUsage {
            user_id: None,
            user_type: Some("personal_standard".to_string()),
            usage_type: Some("credits".to_string()),
            is_quota_exceeded: exceeded,
            expires_at: None,
            plan: Some(QuotaBucket {
                total: 3000.0,
                used: 3000.0 - plan_rem,
                remaining: plan_rem,
                percentage: ((3000.0 - plan_rem) / 3000.0) * 100.0,
                unit: "credits".to_string(),
                available: true,
            }),
            addon: if addon_rem > 0.0 {
                Some(QuotaBucket {
                    total: addon_rem,
                    used: 0.0,
                    remaining: addon_rem,
                    percentage: 0.0,
                    unit: "credits".to_string(),
                    available: true,
                })
            } else {
                None
            },
            org: None,
        };

        AccountSnapshot {
            account: AccountRecord {
                name: name.to_string(),
                key: format!("pt-{name}-1234567890"),
                region: Region::Global,
                detected_region: None,
                base_url: None,
                note: None,
                added_at: Utc::now(),
                cached_profile: None,
                cached_quota: Some(quota),
                last_checked_at: Some(Utc::now()),
            },
            state: if err {
                FetchState::Err("401".to_string())
            } else {
                FetchState::Ok
            },
            is_active_process: false,
            is_active_user: false,
        }
    }

    #[test]
    fn pick_best_prefers_highest_remaining_and_skips_errors_and_exceeded() {
        let snaps = vec![
            make_snap("broken", 9999.0, 0.0, false, true),
            make_snap("exceeded", 5000.0, 0.0, true, false),
            make_snap("low", 200.0, 100.0, false, false),
            make_snap("high-addon", 1000.0, 800.0, false, false),
            make_snap("high-plan", 1500.0, 300.0, false, false),
        ];

        // Tie between high-addon (1800) and high-plan (1800) breaks in favor of higher plan.remaining
        let best = pick_best_account(&snaps).expect("should find best account");
        assert_eq!(best.account.name, "high-plan");
    }

    #[test]
    fn pick_best_breaks_full_tie_alphabetically() {
        let snaps = vec![
            make_snap("zeta", 1000.0, 0.0, false, false),
            make_snap("alpha", 1000.0, 0.0, false, false),
        ];
        let best = pick_best_account(&snaps).expect("should pick alpha");
        assert_eq!(best.account.name, "alpha");
    }
}

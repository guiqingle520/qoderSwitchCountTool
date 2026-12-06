//! 核心领域数据模型模块。
//!
//! 定义服务区域、积分额度桶、账号持久化记录、全局设置、运行时快照以及排序和最优账号选择逻辑。

use std::cmp::Ordering;
use std::fmt;
use std::path::Path;

use chrono::{DateTime, Utc};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};

use crate::i18n::Language;

/// 支持的 Qoder 服务区域。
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
    /// 返回具体区域对应的 OpenAPI 基础地址（`Auto` 默认回退到国际版地址）。
    pub fn base_url(&self) -> &'static str {
        match self {
            Region::China => "https://openapi.qoder.com.cn",
            Region::Global | Region::Auto => "https://openapi.qoder.sh",
        }
    }

    /// 返回用于表格与状态徽章展示的简短大写区域标签。
    pub fn short_tag(&self) -> &'static str {
        match self {
            Region::Auto => "AUTO",
            Region::Global => "GLB",
            Region::China => "CN",
        }
    }

    /// 在交互式弹窗中按顺序循环切换服务区域。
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

/// 单个积分额度桶（主套餐额度、加油包或组织资源包）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotaBucket {
    /// 总额度上限。
    pub total: f64,
    /// 已消耗额度。
    pub used: f64,
    /// 剩余可用额度。
    pub remaining: f64,
    /// 使用率百分比，已归一化到 `0.0..=100.0`。
    pub percentage: f64,
    /// 计量单位（缺省时默认为 `"credits"`）。
    #[serde(default = "default_unit")]
    pub unit: String,
    /// 该额度桶当前是否可用（为 `false` 时不计入总剩余与总容量汇总）。
    #[serde(default = "default_available")]
    pub available: bool,
}

// serde 默认额度单位（缺失时回退为 `"credits"`）。
fn default_unit() -> String {
    "credits".to_string()
}

// serde 默认可用标记（缺失时视为可用）。
fn default_available() -> bool {
    true
}

/// 账号积分额度与套餐使用汇总信息。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotaUsage {
    pub user_id: Option<String>,
    pub user_type: Option<String>,
    pub usage_type: Option<String>,
    /// 服务端标记的是否已超额状态。
    #[serde(default)]
    pub is_quota_exceeded: bool,
    /// 当前额度周期到期时间（UTC）。
    pub expires_at: Option<DateTime<Utc>>,
    /// 个人主套餐额度桶。
    pub plan: Option<QuotaBucket>,
    /// 额外加油包额度桶。
    pub addon: Option<QuotaBucket>,
    /// 所属组织资源包额度桶。
    pub org: Option<QuotaBucket>,
}

impl QuotaUsage {
    /// 计算所有可用额度桶的剩余积分总和。
    pub fn total_remaining(&self) -> f64 {
        let mut sum = 0.0;
        // 仅累加处于 available 状态的额度桶，并将异常负值截断为 0.0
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

    /// 计算所有可用额度桶的总容量之和。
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

    /// 返回主套餐使用率百分比（`0.0..=100.0`）；若无主套餐则回退为总容量使用率。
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

/// 从 `/api/v1/userinfo` 或额度响应中解析出的账号身份信息。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AccountProfile {
    pub username: Option<String>,
    pub email: Option<String>,
    pub user_id: Option<String>,
    pub user_type: Option<String>,
}

/// 持久化保存在本地配置中的单条账号记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountRecord {
    pub name: String,
    pub key: String,
    /// 用户显式配置的区域偏好（`auto` / `global` / `cn`）。
    #[serde(default)]
    pub region: Region,
    /// 最近一次接口探测识别出的实际区域（仅用于加速 `Auto` 模式请求）。
    #[serde(default)]
    pub detected_region: Option<Region>,
    /// 可选自定义 OpenAPI 基础地址，设置后优先于区域默认端点。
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
    /// 返回解析后的生效区域；当配置为 `Auto` 时优先沿用已探测到的区域。
    pub fn effective_region(&self) -> Region {
        match self.region {
            Region::Auto => self.detected_region.unwrap_or(Region::Auto),
            other => other,
        }
    }

    /// 返回用于展示和诊断的最终 OpenAPI 端点 URL（移除末尾斜杠）。
    pub fn effective_endpoint(&self) -> String {
        if let Some(url) = &self.base_url {
            url.trim_end_matches('/').to_string()
        } else {
            self.effective_region().base_url().to_string()
        }
    }
}

// 最多持久化保存的最近使用工作目录条数
const MAX_RECENT_DIRS: usize = 8;

// 清理路径字符串中的 Windows `\\?\` 扩展路径前缀，便于界面展示与持久化
pub(crate) fn clean_path_display(path: &Path) -> String {
    let raw = path.to_string_lossy();
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw.into_owned()
    }
}

// 比较两个路径字符串是否等价（Windows 下大小写不敏感）
fn paths_equal_str(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

/// 随账号列表一并持久化的工具级全局设置。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    /// 默认 `qodercli` 命令名或可执行文件路径。
    #[serde(default = "default_cli_bin")]
    pub cli_bin: String,
    /// 国内版账号可选专用的 `qodercli` 路径。
    #[serde(default)]
    pub cn_cli_bin: Option<String>,
    /// OpenAPI 请求超时时间（秒）。
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,
    /// 界面默认显示语言。
    #[serde(default)]
    pub language: Language,
    /// 最近通过 `qsw` 启动 `qodercli` 的工作目录列表（按最近使用倒序，最多 8 条）。
    #[serde(default)]
    pub recent_dirs: Vec<String>,
}

// 默认 CLI 可执行文件名称
fn default_cli_bin() -> String {
    "qodercli".to_string()
}

// 默认网络请求超时（15 秒）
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
            recent_dirs: Vec::new(),
        }
    }
}

impl AppSettings {
    /// 记录最近使用的工作目录：去重并置顶，最多保留 8 条历史记录。
    pub fn record_recent_dir(&mut self, dir: &Path) {
        let cleaned = clean_path_display(dir);
        let trimmed = cleaned.trim();
        if trimmed.is_empty() {
            return;
        }
        self.recent_dirs
            .retain(|existing| !paths_equal_str(existing, trimmed));
        self.recent_dirs.insert(0, trimmed.to_string());
        self.recent_dirs.truncate(MAX_RECENT_DIRS);
    }
}

/// 根配置文件（`accounts.json`）模型。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub settings: AppSettings,
    #[serde(default)]
    pub accounts: Vec<AccountRecord>,
}

// 配置文件 schema 版本号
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

/// CLI/TUI 刷新期间单个账号的实时拉取状态。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum FetchState {
    #[default]
    Idle,
    Loading,
    Ok,
    Err(String),
}

/// 运行时账号快照，组合本地记录、实时请求状态以及进程/User 级环境变量激活标记。
#[derive(Debug, Clone)]
pub struct AccountSnapshot {
    pub account: AccountRecord,
    pub state: FetchState,
    pub is_active_process: bool,
    pub is_active_user: bool,
}

impl AccountSnapshot {
    /// 根据账号记录与当前进程级、User 级环境变量令牌构造运行时快照。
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

    /// 判断账号当前是否实际生效：若当前终端存在进程级环境变量覆盖则以进程级为准，否则以 User 级为准。
    pub fn is_active_effective(&self, has_process_override: bool) -> bool {
        if has_process_override {
            self.is_active_process
        } else {
            self.is_active_user
        }
    }

    /// 获取缓存额度中的总剩余积分（无缓存时返回 `0.0`）。
    pub fn remaining_credits(&self) -> f64 {
        self.account
            .cached_quota
            .as_ref()
            .map(QuotaUsage::total_remaining)
            .unwrap_or(0.0)
    }

    /// 获取缓存主套餐额度桶的剩余积分（缺失时返回 `0.0`）。
    pub fn plan_remaining(&self) -> f64 {
        self.account
            .cached_quota
            .as_ref()
            .and_then(|q| q.plan.as_ref())
            .map(|p| p.remaining.max(0.0))
            .unwrap_or(0.0)
    }

    /// 获取缓存的使用率百分比；无缓存数据时默认返回 `100.0`，以便在使用率升序排序时沉底。
    pub fn usage_pct(&self) -> f64 {
        self.account
            .cached_quota
            .as_ref()
            .map(QuotaUsage::plan_usage_pct)
            .unwrap_or(100.0)
    }
}

/// 账号列表与 TUI 面板支持的排序方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Default)]
pub enum SortBy {
    #[default]
    Remaining,
    Name,
    Usage,
    Region,
}

impl SortBy {
    /// 按固定顺序切换到下一种排序模式。
    pub fn next(&self) -> Self {
        match self {
            SortBy::Remaining => SortBy::Name,
            SortBy::Name => SortBy::Usage,
            SortBy::Usage => SortBy::Region,
            SortBy::Region => SortBy::Remaining,
        }
    }
}

/// 按指定的排序键对运行时账号快照进行原地排序。
pub fn sort_snapshots(snapshots: &mut [AccountSnapshot], sort_by: SortBy) {
    snapshots.sort_by(|a, b| match sort_by {
        SortBy::Remaining => {
            // 拉取失败的账号统一排在健康账号之后
            let a_err = matches!(a.state, FetchState::Err(_));
            let b_err = matches!(b.state, FetchState::Err(_));
            a_err
                .cmp(&b_err)
                .then_with(|| {
                    // 剩余积分降序；若出现 NaN 则视为相等以保证排序安全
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
            // 拉取失败的账号统一排在后面
            let a_err = matches!(a.state, FetchState::Err(_));
            let b_err = matches!(b.state, FetchState::Err(_));
            a_err
                .cmp(&b_err)
                .then_with(|| {
                    // 主排序：使用率升序
                    a.usage_pct()
                        .partial_cmp(&b.usage_pct())
                        .unwrap_or(Ordering::Equal)
                })
                .then_with(|| {
                    // 次排序：使用率相同时按剩余积分降序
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

/// 从账号快照列表中选出健康、未超额且剩余积分最多的最优账号。
pub fn pick_best_account(accounts: &[AccountSnapshot]) -> Option<&AccountSnapshot> {
    accounts
        .iter()
        // 排除本次刷新报错的账号，以及无缓存额度或已被服务端标记为超额的账号
        .filter(|snap| !matches!(snap.state, FetchState::Err(_)))
        .filter(|snap| {
            snap.account
                .cached_quota
                .as_ref()
                .is_some_and(|q| !q.is_quota_exceeded)
        })
        // 按三级优先级选优：总剩余积分最多 -> 主套餐剩余最多 -> 账号名称字母序靠前
        .max_by(|a, b| {
            a.remaining_credits()
                .partial_cmp(&b.remaining_credits())
                .unwrap_or(Ordering::Equal)
                .then_with(|| {
                    a.plan_remaining()
                        .partial_cmp(&b.plan_remaining())
                        .unwrap_or(Ordering::Equal)
                })
                // 因为 max_by 取最大元素，所以此处反向比较名称，确保同分时选中字母序更靠前的账号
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

    #[test]
    fn recent_dirs_dedups_moves_to_front_and_truncates() {
        let mut settings = AppSettings::default();
        for i in 1..=10 {
            settings.record_recent_dir(Path::new(&format!("/tmp/proj-{i}")));
        }
        assert_eq!(settings.recent_dirs.len(), MAX_RECENT_DIRS);
        assert_eq!(settings.recent_dirs[0], "/tmp/proj-10");
        assert_eq!(settings.recent_dirs[7], "/tmp/proj-3");

        // 再次记录已有目录时应置顶且不增加总条数
        settings.record_recent_dir(Path::new("/tmp/proj-5"));
        assert_eq!(settings.recent_dirs.len(), MAX_RECENT_DIRS);
        assert_eq!(settings.recent_dirs[0], "/tmp/proj-5");
        assert_eq!(
            settings
                .recent_dirs
                .iter()
                .filter(|d| d.as_str() == "/tmp/proj-5")
                .count(),
            1
        );
    }

    #[test]
    fn settings_without_recent_dirs_deserialize_empty() {
        let legacy = r#"{"cli_bin":"qodercli","timeout_secs":15}"#;
        let parsed: AppSettings = serde_json::from_str(legacy).unwrap();
        assert!(parsed.recent_dirs.is_empty());
    }
}

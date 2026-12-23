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

    /// 返回对应区域 Qoder CLI 读取的个人访问令牌环境变量名（国内版为 `QODERCN_PERSONAL_ACCESS_TOKEN`）。
    pub fn env_token_key(&self) -> &'static str {
        match self {
            Region::China => "QODERCN_PERSONAL_ACCESS_TOKEN",
            Region::Global | Region::Auto => "QODER_PERSONAL_ACCESS_TOKEN",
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

/// 命令行范围筛选语义：用于 `clear` / `env` / `ls` / `use` / `auto` 的区域过滤。
///
/// 与 [`Region`] 的区别：`Region` 描述「单个账号所属区域或自动探测」，
/// 而 `RegionScope` 描述「一次操作覆盖哪些区域」。`All` 表示不限定区域（双区域一并处理），
/// CLI 上同时接受 `auto` 作为 `all` 的向后兼容别名。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ValueEnum, Default)]
#[serde(rename_all = "lowercase")]
pub enum RegionScope {
    /// No restriction: covers both Global and CN (`auto` is a backward-compatible alias).
    #[default]
    #[value(name = "all", alias = "auto")]
    All,
    /// Global edition only (`global` / `glb` / `com`).
    #[value(name = "global", alias = "glb", alias = "com")]
    Global,
    /// China edition only (`cn` / `china`).
    #[value(name = "cn", alias = "china")]
    China,
}

impl RegionScope {
    /// 返回该范围覆盖的具体区域列表（`All` 同时包含国际版与国内版）。
    pub fn regions(self) -> &'static [Region] {
        match self {
            RegionScope::All => &[Region::Global, Region::China],
            RegionScope::Global => &[Region::Global],
            RegionScope::China => &[Region::China],
        }
    }

    /// 判断给定区域是否落在该范围内（`Auto` 视为尚未归属，按未探测处理并仅在 `All` 下命中）。
    pub fn includes(self, region: Region) -> bool {
        match self {
            RegionScope::All => true,
            RegionScope::Global => matches!(region, Region::Global),
            RegionScope::China => matches!(region, Region::China),
        }
    }

    /// 判断账号的生效区域是否落在该范围内。
    pub fn matches_account(self, account: &AccountRecord) -> bool {
        match self {
            RegionScope::All => true,
            _ => self.includes(account.effective_region()),
        }
    }

    /// 返回用于表格与状态徽章展示的简短大写范围标签。
    pub fn short_tag(self) -> &'static str {
        match self {
            RegionScope::All => "ALL",
            RegionScope::Global => "GLB",
            RegionScope::China => "CN",
        }
    }

    /// 由单个具体区域反推等价的范围（`Auto` 归入 `All`）。
    pub fn from_region(region: Region) -> Self {
        match region {
            Region::China => RegionScope::China,
            Region::Global => RegionScope::Global,
            Region::Auto => RegionScope::All,
        }
    }

    /// 将范围收敛为单个具体区域（`All` 回退为 `Auto`，交由自动探测决定）。
    pub fn to_region(self) -> Region {
        match self {
            RegionScope::All => Region::Auto,
            RegionScope::Global => Region::Global,
            RegionScope::China => Region::China,
        }
    }
}

impl fmt::Display for RegionScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.short_tag())
    }
}

/// 单个积分额度桶（主套餐额度、加油包或组织资源包）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotaBucket {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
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

    /// 计算所有可用额度桶的已消耗积分总和。
    pub fn total_used(&self) -> f64 {
        let mut sum = 0.0;
        if let Some(p) = &self.plan {
            if p.available {
                sum += p.used.max(0.0);
            }
        }
        if let Some(a) = &self.addon {
            if a.available {
                sum += a.used.max(0.0);
            }
        }
        if let Some(o) = &self.org {
            if o.available {
                sum += o.used.max(0.0);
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

    /// 计算所有可用额度桶的整体使用率百分比（`0.0..=100.0`）。
    ///
    /// 按所有可用额度桶（主套餐、加油包、组织资源包）的「总已用 / 总容量」统一计算；
    /// 当总容量为 0 时，回退到首个可用额度桶或主套餐的百分比字段。
    pub fn total_usage_pct(&self) -> f64 {
        let cap = self.total_capacity();
        if cap.is_finite() && cap > 0.0 {
            let pct = (self.total_used() / cap) * 100.0;
            return if pct.is_finite() {
                pct.clamp(0.0, 100.0)
            } else {
                0.0
            };
        }
        [self.plan.as_ref(), self.addon.as_ref(), self.org.as_ref()]
            .into_iter()
            .flatten()
            .find(|b| b.available)
            .or(self.plan.as_ref())
            .map(|b| {
                if b.percentage.is_finite() {
                    b.percentage.clamp(0.0, 100.0)
                } else {
                    0.0
                }
            })
            .unwrap_or(0.0)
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<crate::usage::Sample>,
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
    #[serde(default = "default_auto_resize")]
    pub auto_resize: bool,
    #[serde(default = "default_min_cols")]
    pub min_cols: u16,
    #[serde(default = "default_min_rows")]
    pub min_rows: u16,
    #[serde(default = "default_refresh_secs")]
    pub refresh_secs: u32,
    #[serde(default = "default_auto_switch")]
    pub auto_switch: bool,

    /// 默认 `qodercli` 命令名或可执行文件路径。
    #[serde(default = "default_cli_bin")]
    pub cli_bin: String,
    /// 国内版账号可选专用的 `qodercli` 路径。
    #[serde(default)]
    pub cn_cli_bin: Option<String>,
    /// OpenAPI 请求超时时间（秒）。
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,
    #[serde(default)]
    pub proxy: crate::proxy::ProxySettings,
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

fn default_auto_resize() -> bool {
    true
}
fn default_min_cols() -> u16 {
    144
}
fn default_min_rows() -> u16 {
    36
}
fn default_refresh_secs() -> u32 {
    300
}
fn default_auto_switch() -> bool {
    false
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            auto_resize: default_auto_resize(),
            min_cols: default_min_cols(),
            min_rows: default_min_rows(),
            refresh_secs: default_refresh_secs(),
            auto_switch: default_auto_switch(),
            cli_bin: default_cli_bin(),
            cn_cli_bin: None,
            timeout_secs: default_timeout_secs(),
            proxy: crate::proxy::ProxySettings::default(),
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

/// 同时持有国际版（`QODER_PERSONAL_ACCESS_TOKEN`）与国内版（`QODERCN_PERSONAL_ACCESS_TOKEN`）的当前令牌值。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvTokenSet {
    pub global: Option<String>,
    pub china: Option<String>,
}

impl EnvTokenSet {
    /// 获取指定区域当前配置的令牌（`Auto` 时优先返回国际版再回退国内版）。
    pub fn for_region(&self, region: Region) -> Option<&str> {
        match region {
            Region::China => self.china.as_deref(),
            Region::Global => self.global.as_deref(),
            Region::Auto => self.global.as_deref().or(self.china.as_deref()),
        }
    }

    /// 判断指定区域是否存在非空令牌设置。
    pub fn has_override_for(&self, region: Region) -> bool {
        match region {
            Region::China => self.china.is_some(),
            Region::Global => self.global.is_some(),
            Region::Auto => self.global.is_some() || self.china.is_some(),
        }
    }

    /// 更新指定区域的令牌值（`Auto` 归入国际版默认变量）。
    pub fn set_for_region(&mut self, region: Region, token: Option<String>) {
        match region {
            Region::China => self.china = token,
            Region::Global | Region::Auto => self.global = token,
        }
    }

    /// 判断给定账号的密钥是否与对应区域的当前生效令牌一致。
    pub fn matches_region_key(&self, region: Region, key: &str) -> bool {
        match region {
            Region::China => self.china.as_deref() == Some(key),
            Region::Global => self.global.as_deref() == Some(key),
            Region::Auto => {
                self.global.as_deref() == Some(key) || self.china.as_deref() == Some(key)
            }
        }
    }
}

/// 运行时账号快照，组合本地记录、实时请求状态以及进程/User 级环境变量激活标记。
#[derive(Debug, Clone)]
pub struct AccountSnapshot {
    pub cycle_reset: bool,
    pub account: AccountRecord,
    // Alias changes produce a new snapshot. Keep Unicode lowercasing out of the comparator.
    sort_name: String,
    pub state: FetchState,
    pub is_active_process: bool,
    pub is_active_user: bool,
}

impl AccountSnapshot {
    /// 根据账号记录与双区域进程级、User 级环境变量令牌集合构造运行时快照。
    pub fn from_record(
        account: AccountRecord,
        process_tokens: &EnvTokenSet,
        user_tokens: &EnvTokenSet,
    ) -> Self {
        let eff = account.effective_region();
        let is_active_process = process_tokens.matches_region_key(eff, &account.key);
        let is_active_user = user_tokens.matches_region_key(eff, &account.key);
        Self {
            cycle_reset: false,
            sort_name: account.name.to_lowercase(),
            account,
            state: FetchState::Idle,
            is_active_process,
            is_active_user,
        }
    }

    /// 判断账号当前是否实际生效：同区域存在进程级覆盖时以进程级为准，否则以 User 级为准。
    pub fn is_active_effective(&self, process_tokens: &EnvTokenSet) -> bool {
        if process_tokens.has_override_for(self.account.effective_region()) {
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

    /// 获取缓存额度中的总已消耗积分（无缓存时返回 `0.0`）。
    pub fn used_credits(&self) -> f64 {
        self.account
            .cached_quota
            .as_ref()
            .map(QuotaUsage::total_used)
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

    /// 获取缓存的整体使用率百分比（含主套餐、加油包与组织资源包）；无缓存数据时默认返回 `100.0`，以便在使用率升序排序时沉底。
    pub fn usage_pct(&self) -> f64 {
        self.account
            .cached_quota
            .as_ref()
            .map(QuotaUsage::total_usage_pct)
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
                .then_with(|| a.sort_name.cmp(&b.sort_name))
        }
        SortBy::Name => a.sort_name.cmp(&b.sort_name),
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
                .then_with(|| a.sort_name.cmp(&b.sort_name))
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
            .then_with(|| a.sort_name.cmp(&b.sort_name)),
    });
}

/// 从账号快照列表中选出健康、未超额且剩余积分最多的最优账号。
pub fn pick_best_account<'a>(
    accounts: impl IntoIterator<Item = &'a AccountSnapshot>,
) -> Option<&'a AccountSnapshot> {
    accounts
        .into_iter()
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
                .then_with(|| b.sort_name.cmp(&a.sort_name))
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
                expires_at: None,
                total: 3000.0,
                used: 3000.0 - plan_rem,
                remaining: plan_rem,
                percentage: ((3000.0 - plan_rem) / 3000.0) * 100.0,
                unit: "credits".to_string(),
                available: true,
            }),
            addon: if addon_rem > 0.0 {
                Some(QuotaBucket {
                    expires_at: None,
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
            cycle_reset: false,
            sort_name: name.to_lowercase(),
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
                history: Vec::new(),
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
    fn sort_names_preserves_unicode_lowercasing_and_stable_ties() {
        let names = ["Zulu", "İ", "i", "ΟΣ", "οσ", "ος", "Alpha", "alpha"];
        let mut expected = names;
        expected.sort_by_cached_key(|name| name.to_lowercase());
        for sort in [SortBy::Name, SortBy::Remaining, SortBy::Region] {
            let mut snaps = names.map(|name| make_snap(name, 10.0, 0.0, false, false));
            sort_snapshots(&mut snaps, sort);
            assert_eq!(
                snaps.each_ref().map(|snap| snap.account.name.as_str()),
                expected
            );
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

    #[test]
    fn env_token_set_isolates_global_and_china_regions() {        assert_eq!(Region::Global.env_token_key(), "QODER_PERSONAL_ACCESS_TOKEN");
        assert_eq!(Region::China.env_token_key(), "QODERCN_PERSONAL_ACCESS_TOKEN");

        let proc_tokens = EnvTokenSet {
            global: None,
            china: Some("pt-cn-active".to_string()),
        };
        let user_tokens = EnvTokenSet {
            global: Some("pt-glb-active".to_string()),
            china: Some("pt-cn-old".to_string()),
        };

        let mut glb_snap = make_snap("glb", 100.0, 0.0, false, false);
        glb_snap.account.region = Region::Global;
        glb_snap.account.key = "pt-glb-active".to_string();
        let glb_built = AccountSnapshot::from_record(glb_snap.account, &proc_tokens, &user_tokens);
        assert!(!glb_built.is_active_process);
        assert!(glb_built.is_active_user);
        // 中国区存在进程覆盖不应遮盖国际区 User 级激活状态
        assert!(glb_built.is_active_effective(&proc_tokens));

        let mut cn_old = make_snap("cn-old", 100.0, 0.0, false, false);
        cn_old.account.region = Region::China;
        cn_old.account.key = "pt-cn-old".to_string();
        let cn_old_built = AccountSnapshot::from_record(cn_old.account, &proc_tokens, &user_tokens);
        assert!(!cn_old_built.is_active_process);
        assert!(cn_old_built.is_active_user);
        assert!(!cn_old_built.is_active_effective(&proc_tokens));

        let mut cn_new = make_snap("cn-new", 100.0, 0.0, false, false);
        cn_new.account.region = Region::China;
        cn_new.account.key = "pt-cn-active".to_string();
        let cn_new_built = AccountSnapshot::from_record(cn_new.account, &proc_tokens, &user_tokens);
        assert!(cn_new_built.is_active_process);
        assert!(cn_new_built.is_active_effective(&proc_tokens));
    }

    #[test]
    fn region_scope_parses_all_global_cn_and_auto_alias() {
        // Clap 是 `--region` 的唯一解析入口：all / global / cn，
        // 且 `auto` 保留为 `all` 的向后兼容别名
        use clap::ValueEnum as _;
        assert_eq!(RegionScope::from_str("all", false), Ok(RegionScope::All));
        assert_eq!(RegionScope::from_str("auto", false), Ok(RegionScope::All));
        assert_eq!(
            RegionScope::from_str("global", false),
            Ok(RegionScope::Global)
        );
        assert_eq!(RegionScope::from_str("glb", false), Ok(RegionScope::Global));
        assert_eq!(RegionScope::from_str("com", false), Ok(RegionScope::Global));
        assert_eq!(RegionScope::from_str("cn", false), Ok(RegionScope::China));
        assert_eq!(RegionScope::from_str("china", false), Ok(RegionScope::China));
        assert!(RegionScope::from_str("eu", false).is_err());

        // 默认值与展示标签
        assert_eq!(RegionScope::default(), RegionScope::All);
        assert_eq!(RegionScope::All.short_tag(), "ALL");
        assert_eq!(RegionScope::Global.short_tag(), "GLB");
        assert_eq!(RegionScope::China.short_tag(), "CN");
    }

    #[test]
    fn region_scope_covers_expected_regions_and_accounts() {
        assert_eq!(RegionScope::All.regions(), &[Region::Global, Region::China]);
        assert_eq!(RegionScope::Global.regions(), &[Region::Global]);
        assert_eq!(RegionScope::China.regions(), &[Region::China]);

        assert!(RegionScope::All.includes(Region::Global));
        assert!(RegionScope::All.includes(Region::China));
        assert!(RegionScope::All.includes(Region::Auto));
        assert!(RegionScope::Global.includes(Region::Global));
        assert!(!RegionScope::Global.includes(Region::China));
        assert!(!RegionScope::Global.includes(Region::Auto));
        assert!(RegionScope::China.includes(Region::China));
        assert!(!RegionScope::China.includes(Region::Global));

        let mut glb = make_snap("g", 1.0, 0.0, false, false).account;
        glb.region = Region::Global;
        let mut cn = make_snap("c", 1.0, 0.0, false, false).account;
        cn.region = Region::China;
        // 尚未探测完成的 Auto 账号只在 `All` 范围内命中
        let mut auto = make_snap("a", 1.0, 0.0, false, false).account;
        auto.region = Region::Auto;
        auto.detected_region = None;
        let mut auto_cn = make_snap("ac", 1.0, 0.0, false, false).account;
        auto_cn.region = Region::Auto;
        auto_cn.detected_region = Some(Region::China);

        assert!(RegionScope::All.matches_account(&glb));
        assert!(RegionScope::All.matches_account(&cn));
        assert!(RegionScope::All.matches_account(&auto));
        assert!(RegionScope::Global.matches_account(&glb));
        assert!(!RegionScope::Global.matches_account(&cn));
        assert!(!RegionScope::Global.matches_account(&auto));
        assert!(RegionScope::China.matches_account(&cn));
        assert!(RegionScope::China.matches_account(&auto_cn));
        assert!(!RegionScope::China.matches_account(&auto));
    }

    #[test]
    fn region_scope_round_trips_with_region() {
        assert_eq!(RegionScope::from_region(Region::China), RegionScope::China);
        assert_eq!(RegionScope::from_region(Region::Global), RegionScope::Global);
        assert_eq!(RegionScope::from_region(Region::Auto), RegionScope::All);

        assert_eq!(RegionScope::China.to_region(), Region::China);
        assert_eq!(RegionScope::Global.to_region(), Region::Global);
        assert_eq!(RegionScope::All.to_region(), Region::Auto);

        assert_eq!(RegionScope::default(), RegionScope::All);
        assert_eq!(RegionScope::All.short_tag(), "ALL");
    }

    #[test]
    fn total_used_sums_only_available_buckets_and_clamps_negative() {
        let mut snap = make_snap("u", 1650.0, 500.0, false, false);
        {
            let q = snap.account.cached_quota.as_mut().unwrap();
            q.addon.as_mut().unwrap().used = 120.0;
            q.org = Some(QuotaBucket {
                expires_at: None,
                total: 900.0,
                used: 400.0,
                remaining: 500.0,
                percentage: 44.4,
                unit: "credits".to_string(),
                available: false,
            });
            assert!((q.total_used() - 1470.0).abs() < 0.01);
        }
        assert!((snap.used_credits() - 1470.0).abs() < 0.01);

        {
            let q = snap.account.cached_quota.as_mut().unwrap();
            q.addon.as_mut().unwrap().used = -10.0;
            assert!((q.total_used() - 1350.0).abs() < 0.01);
        }

        snap.account.cached_quota = None;
        assert_eq!(snap.used_credits(), 0.0);
    }

    #[test]
    fn total_usage_pct_includes_available_addon_and_org_buckets() {
        let mut snap = make_snap("zhoumin2.ex", 0.0, 0.0, false, false);
        {
            let q = snap.account.cached_quota.as_mut().unwrap();
            q.org = Some(QuotaBucket {
                expires_at: None,
                total: 3000.0,
                used: 101.0,
                remaining: 2899.0,
                percentage: (101.0 / 3000.0) * 100.0,
                unit: "credits".to_string(),
                available: true,
            });
            // 主套餐 0/3000 (100%) + 组织包 2899/3000 (3%) => 合计已用 3101 / 6000 ≈ 51.68%
            let expected = (3101.0 / 6000.0) * 100.0;
            assert!((q.total_usage_pct() - expected).abs() < 0.01);
        }
        assert!((snap.usage_pct() - (3101.0 / 6000.0) * 100.0).abs() < 0.01);

        // 不可用的组织包不计入总容量与整体使用率
        snap.account
            .cached_quota
            .as_mut()
            .unwrap()
            .org
            .as_mut()
            .unwrap()
            .available = false;
        assert!((snap.usage_pct() - 100.0).abs() < 0.01);
    }

    #[test]
    fn sort_by_usage_ranks_accounts_with_extra_credits_by_total_usage() {
        let low = make_snap("low-usage", 1535.0, 0.0, false, false); // ~48.8%
        let mid = make_snap("mid-usage", 966.0, 0.0, false, false); // ~67.8%
        let high = make_snap("high-usage", 88.0, 0.0, false, false); // ~97.1%
        let mut with_org = make_snap("with-org", 0.0, 0.0, false, false);
        with_org.account.cached_quota.as_mut().unwrap().org = Some(QuotaBucket {
            expires_at: None,
            total: 3000.0,
            used: 101.0,
            remaining: 2899.0,
            percentage: (101.0 / 3000.0) * 100.0,
            unit: "credits".to_string(),
            available: true,
        }); // 3101/6000 ≈ 51.7%

        let mut snaps = vec![high, with_org, mid, low];
        sort_snapshots(&mut snaps, SortBy::Usage);
        let order: Vec<&str> = snaps.iter().map(|s| s.account.name.as_str()).collect();
        assert_eq!(order, vec!["low-usage", "with-org", "mid-usage", "high-usage"]);
    }
}

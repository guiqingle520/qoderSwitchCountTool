//! 中英文双语本地化资源与界面语言切换模块。
//!
//! 统一维护 CLI 表格输出与 TUI 交互面板的简体中文 / 英文文案。

use clap::ValueEnum;
use serde::{Deserialize, Serialize};

use crate::models::{Region, SortBy};

/// CLI 输出与 TUI 面板支持的界面语言。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ValueEnum, Default)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    /// Simplified Chinese (default).
    #[default]
    #[serde(alias = "zh-cn", alias = "cn", alias = "chinese")]
    #[value(name = "zh", alias = "cn")]
    Zh,
    /// English.
    #[serde(alias = "en-us", alias = "english")]
    #[value(name = "en")]
    En,
}

impl Language {
    /// 在简体中文与英文之间切换。
    pub fn toggle(self) -> Self {
        match self {
            Language::Zh => Language::En,
            Language::En => Language::Zh,
        }
    }

    /// 返回规范语言短码（`zh` / `en`）。
    pub fn code(self) -> &'static str {
        match self {
            Language::Zh => "zh",
            Language::En => "en",
        }
    }

    /// 返回用于 TUI 顶栏展示的短徽章文本（`中文` / `EN`）。
    pub fn badge(self) -> &'static str {
        match self {
            Language::Zh => "中文",
            Language::En => "EN",
        }
    }

    /// 从 `QSW_LANG` 环境变量解析可选的临时语言覆盖。
    pub fn from_env() -> Option<Self> {
        let raw = std::env::var("QSW_LANG").ok()?;
        match raw.trim().to_lowercase().as_str() {
            "zh" | "zh-cn" | "cn" | "chinese" => Some(Language::Zh),
            "en" | "en-us" | "english" => Some(Language::En),
            _ => None,
        }
    }

    /// 返回当前语言下的排序方式显示标签。
    pub fn sort_label(self, sort: SortBy) -> &'static str {
        match (self, sort) {
            (Language::Zh, SortBy::Remaining) => "剩余积分 ↓",
            (Language::Zh, SortBy::Name) => "别名 ↑",
            (Language::Zh, SortBy::Usage) => "使用率 ↑",
            (Language::Zh, SortBy::Region) => "区域",
            (Language::En, SortBy::Remaining) => "Remaining ↓",
            (Language::En, SortBy::Name) => "Name ↑",
            (Language::En, SortBy::Usage) => "Usage % ↑",
            (Language::En, SortBy::Region) => "Region",
        }
    }

    /// 返回当前语言下的服务区域显示标签。
    pub fn region_label(self, region: Region) -> &'static str {
        match (self, region) {
            (Language::Zh, Region::Auto) => "自动 (Auto)",
            (Language::Zh, Region::Global) => "国际版 (Global)",
            (Language::Zh, Region::China) => "国内版 (China)",
            (Language::En, Region::Auto) => "Auto",
            (Language::En, Region::Global) => "Global",
            (Language::En, Region::China) => "China",
        }
    }

    /// 返回 CLI `qsw ls` 与 TUI 账号表共用的七列表头。
    pub fn table_headers(self) -> [&'static str; 7] {
        match self {
            Language::Zh => [
                "状态",
                "别名",
                "区域",
                "账号 / 套餐",
                "套餐积分",
                "加油包 / 组织包",
                "到期时间",
            ],
            Language::En => [
                "St",
                "Name",
                "Reg",
                "Account / Plan",
                "Plan Credits",
                "Add-on / Org",
                "Expires",
            ],
        }
    }

    // === 到期时间、额度桶与通用表格状态文案 ===

    pub fn expiry_expired(self) -> &'static str {
        match self {
            Language::Zh => "已过期",
            Language::En => "expired",
        }
    }

    pub fn expiry_lt_one_day(self) -> &'static str {
        match self {
            Language::Zh => "<1天",
            Language::En => "<1d",
        }
    }

    pub fn expiry_days_suffix(self) -> &'static str {
        match self {
            Language::Zh => "天",
            Language::En => "d",
        }
    }

    pub fn addon_prefix(self) -> &'static str {
        match self {
            Language::Zh => "加油包:",
            Language::En => "Add:",
        }
    }

    pub fn org_prefix(self) -> &'static str {
        match self {
            Language::Zh => "组织包:",
            Language::En => "Org:",
        }
    }

    pub fn not_fetched(self) -> &'static str {
        match self {
            Language::Zh => "未获取",
            Language::En => "not fetched",
        }
    }

    pub fn fetching(self) -> &'static str {
        match self {
            Language::Zh => "获取中...",
            Language::En => "fetching...",
        }
    }

    pub fn rem_short(self) -> &'static str {
        match self {
            Language::Zh => "剩余",
            Language::En => "rem",
        }
    }

    pub fn credits_unit(self) -> &'static str {
        match self {
            Language::Zh => "积分",
            Language::En => "credits",
        }
    }

    // === TUI 顶栏、面板标题与激活状态标签 ===

    pub fn tui_header_title(self) -> &'static str {
        match self {
            Language::Zh => " Qoder CLI 账号与积分 ",
            Language::En => " Qoder CLI Accounts & Credits ",
        }
    }

    pub fn tui_accounts_title(self, count: usize) -> String {
        match self {
            Language::Zh => format!(" 账号列表 ({count}) "),
            Language::En => format!(" Accounts ({count}) "),
        }
    }

    pub fn tui_details_title(self) -> &'static str {
        match self {
            Language::Zh => " 选中账号详情 ",
            Language::En => " Selected Account Details ",
        }
    }

    pub fn tui_active_label(self) -> &'static str {
        match self {
            Language::Zh => "当前:",
            Language::En => "Active:",
        }
    }

    pub fn tui_total_rem_label(self) -> &'static str {
        match self {
            Language::Zh => "总剩余:",
            Language::En => "Total Rem:",
        }
    }

    pub fn tui_sort_label(self) -> &'static str {
        match self {
            Language::Zh => "排序:",
            Language::En => "Sort:",
        }
    }

    pub fn tui_syncing(self, n: usize) -> String {
        match self {
            Language::Zh => format!("刷新中 ({n})"),
            Language::En => format!("Syncing ({n})"),
        }
    }

    pub fn tui_updated(self, ts: &str) -> String {
        match self {
            Language::Zh => format!("更新于 {ts}"),
            Language::En => format!("Updated {ts}"),
        }
    }

    pub fn tui_cached(self) -> &'static str {
        match self {
            Language::Zh => "本地缓存",
            Language::En => "Cached",
        }
    }

    pub fn active_synced_tag(self) -> &'static str {
        match self {
            Language::Zh => "已同步",
            Language::En => "Synced",
        }
    }

    pub fn active_process_override_tag(self) -> &'static str {
        match self {
            Language::Zh => "当前进程覆盖",
            Language::En => "Process Override",
        }
    }

    pub fn active_user_env_tag(self) -> &'static str {
        match self {
            Language::Zh => "User 环境变量",
            Language::En => "User Env",
        }
    }

    pub fn local_browser_label(self) -> &'static str {
        match self {
            Language::Zh => "本地浏览器 (~/.qoder)",
            Language::En => "Local Browser (~/.qoder)",
        }
    }

    // === TUI 选中账号详情面板字段文案 ===

    pub fn tui_no_selected(self) -> &'static str {
        match self {
            Language::Zh => "未选中账号，按 'a' 新增 Qoder PAT 密钥。",
            Language::En => "No account selected. Press 'a' to add a Qoder PAT key.",
        }
    }

    pub fn detail_identity(self) -> &'static str {
        match self {
            Language::Zh => "身份: ",
            Language::En => "Identity: ",
        }
    }

    pub fn detail_tier(self) -> &'static str {
        match self {
            Language::Zh => "套餐类型: ",
            Language::En => "Tier: ",
        }
    }

    pub fn detail_key(self) -> &'static str {
        match self {
            Language::Zh => "密钥: ",
            Language::En => "Key: ",
        }
    }

    pub fn detail_plan(self) -> &'static str {
        match self {
            Language::Zh => "套餐用量: ",
            Language::En => "Plan: ",
        }
    }

    pub fn detail_plan_fmt(self, used: &str, rem: &str, total: &str, pct: f64) -> String {
        match self {
            Language::Zh => format!("已用 {used} / 剩余 {rem} / 总额 {total} ({pct:.1}%)"),
            Language::En => format!("used {used} / rem {rem} / total {total} ({pct:.1}%)"),
        }
    }

    pub fn detail_no_quota(self) -> &'static str {
        match self {
            Language::Zh => "套餐用量: 暂无缓存额度数据",
            Language::En => "Plan: no cached quota yet",
        }
    }

    pub fn detail_addon(self) -> &'static str {
        match self {
            Language::Zh => "加油包: ",
            Language::En => "Add-on: ",
        }
    }

    pub fn detail_org(self) -> &'static str {
        match self {
            Language::Zh => "组织包: ",
            Language::En => "Org Pkg: ",
        }
    }

    pub fn detail_total_rem(self) -> &'static str {
        match self {
            Language::Zh => "总剩余: ",
            Language::En => "Total Rem: ",
        }
    }

    pub fn detail_endpoint(self) -> &'static str {
        match self {
            Language::Zh => "端点: ",
            Language::En => "Endpoint: ",
        }
    }

    pub fn detail_checked(self) -> &'static str {
        match self {
            Language::Zh => "检查时间: ",
            Language::En => "Checked: ",
        }
    }

    pub fn detail_never(self) -> &'static str {
        match self {
            Language::Zh => "从未",
            Language::En => "never",
        }
    }

    pub fn detail_note(self) -> &'static str {
        match self {
            Language::Zh => "备注: ",
            Language::En => "Note: ",
        }
    }

    pub fn detail_error(self) -> &'static str {
        match self {
            Language::Zh => "错误: ",
            Language::En => "Error: ",
        }
    }

    // === TUI 底栏就绪提示与快捷键帮助 ===

    pub fn ready_text(self) -> &'static str {
        match self {
            Language::Zh => " 就绪",
            Language::En => " Ready",
        }
    }

    pub fn tui_hotkeys(self) -> &'static str {
        match self {
            Language::Zh => " ↑↓/jk 移动 · Enter 切换 · x 启动 qodercli · b 最多积分 · r 刷新 · a 新增 · d 删除 · s 排序 · c 清除 · u 更新 · l 中/EN · q 退出",
            Language::En => " ↑↓/jk Move · Enter Switch · x Run qodercli · b Best · r Refresh · a Add · d Del · s Sort · c Clear · u Update · l 中/EN · q Quit",
        }
    }

    // === 新增账号弹窗与确认删除弹窗文案 ===

    pub fn modal_add_title(self) -> &'static str {
        match self {
            Language::Zh => " 新增 Qoder PAT 账号 ",
            Language::En => " Add Qoder PAT Account ",
        }
    }

    pub fn modal_add_fields(self) -> [&'static str; 4] {
        match self {
            Language::Zh => ["别名", "密钥", "区域", "备注"],
            Language::En => ["Name", "Key", "Region", "Note"],
        }
    }

    pub fn modal_add_auto_name(self) -> &'static str {
        match self {
            Language::Zh => "(自动 acc-N)",
            Language::En => "(auto acc-N)",
        }
    }

    pub fn modal_add_region_hint(self) -> &'static str {
        match self {
            Language::Zh => "(auto / global / cn)",
            Language::En => "(auto / global / cn)",
        }
    }

    pub fn modal_add_hint(self) -> &'static str {
        match self {
            Language::Zh => "Tab: 切换输入框 · ←/→/空格: 切换区域 · Enter: 保存 · Esc: 取消",
            Language::En => "Tab: Next field · ←/→/Space: Change region · Enter: Save · Esc: Cancel",
        }
    }

    pub fn modal_err_empty_key(self) -> &'static str {
        match self {
            Language::Zh => "密钥 Key 不能为空",
            Language::En => "Key cannot be empty",
        }
    }

    pub fn modal_del_title(self) -> &'static str {
        match self {
            Language::Zh => " 确认删除 ",
            Language::En => " Confirm Delete ",
        }
    }

    pub fn modal_del_prompt(self) -> &'static str {
        match self {
            Language::Zh => " 确定移除已保存账号 ",
            Language::En => " Remove saved account ",
        }
    }

    pub fn modal_del_hint(self) -> &'static str {
        match self {
            Language::Zh => " [y / Enter] 确认删除   [n / Esc] 取消",
            Language::En => " [y / Enter] Confirm   [n / Esc] Cancel",
        }
    }

    // === TUI 操作反馈 Toast 提示文案 ===

    pub fn toast_no_accounts_add(self) -> &'static str {
        match self {
            Language::Zh => "暂无账号，请按 'a' 新增 Qoder PAT 密钥",
            Language::En => "No accounts yet — press 'a' to add a Qoder key",
        }
    }

    pub fn toast_refreshing(self) -> &'static str {
        match self {
            Language::Zh => "正在并发刷新积分余额...",
            Language::En => "Refreshing credit balances...",
        }
    }

    pub fn toast_switched(self, name: &str, has_process_override: bool) -> String {
        match (self, has_process_override) {
            (Language::Zh, true) => {
                format!("已切换全局密钥至 '{name}'（注意：当前终端存在进程环境变量覆盖）")
            }
            (Language::Zh, false) => {
                format!("已切换全局密钥至 '{name}'（User 环境变量已更新；新终端或 qsw init 自动同步）")
            }
            (Language::En, true) => {
                format!("Switched global Qoder key to '{name}' (note: current shell has a process override)")
            }
            (Language::En, false) => {
                format!("Switched global Qoder key to '{name}' (User env updated; new shells or qsw init auto-sync)")
            }
        }
    }

    pub fn toast_switched_best(self, name: &str, rem: &str) -> String {
        match self {
            Language::Zh => format!("已切换至剩余积分最多账号 '{name}'（剩余 {rem} 积分）"),
            Language::En => {
                format!("Switched to best account '{name}' ({rem} credits remaining)")
            }
        }
    }

    pub fn toast_no_best(self) -> &'static str {
        match self {
            Language::Zh => "未找到健康且未超额的可用账号。",
            Language::En => "No healthy non-exceeded account with quota data found.",
        }
    }

    pub fn toast_cleared(self) -> &'static str {
        match self {
            Language::Zh => "已清除 User 级 QODER_PERSONAL_ACCESS_TOKEN（恢复本地浏览器登录）",
            Language::En => "Cleared User QODER_PERSONAL_ACCESS_TOKEN (using local browser auth)",
        }
    }

    pub fn toast_sorted(self, sort: SortBy) -> String {
        let label = self.sort_label(sort);
        match self {
            Language::Zh => format!("已切换排序：{label}"),
            Language::En => format!("Sorted by {label}"),
        }
    }

    pub fn toast_added(self, name: &str) -> String {
        match self {
            Language::Zh => format!("已添加 '{name}'，正在拉取积分..."),
            Language::En => format!("Added '{name}' — fetching credits..."),
        }
    }

    pub fn toast_deleted(self, name: &str) -> String {
        match self {
            Language::Zh => format!("已移除账号 '{name}'"),
            Language::En => format!("Removed account '{name}'"),
        }
    }

    pub fn toast_delete_cancelled(self) -> &'static str {
        match self {
            Language::Zh => "已取消删除",
            Language::En => "Delete cancelled",
        }
    }

    pub fn toast_lang_toggled(self) -> &'static str {
        match self {
            Language::Zh => "界面语言已切换为中文并保存",
            Language::En => "Language switched to English and saved",
        }
    }

    // === 在线版本检测与更新提示文案 ===

    pub fn tui_update_badge(self, tag: &str) -> String {
        match self {
            Language::Zh => format!("↑ 新版 {tag}"),
            Language::En => format!("↑ {tag}"),
        }
    }

    pub fn toast_update_available(self, tag: &str) -> String {
        match self {
            Language::Zh => format!(
                "发现新版本 {tag}（当前 v{}），按 'u' 立即更新",
                env!("CARGO_PKG_VERSION")
            ),
            Language::En => format!(
                "Update {tag} available (current v{}) — press 'u' to update",
                env!("CARGO_PKG_VERSION")
            ),
        }
    }

    pub fn toast_checking_update(self) -> &'static str {
        match self {
            Language::Zh => "正在检查 GitHub 最新版本...",
            Language::En => "Checking GitHub for updates...",
        }
    }

    pub fn toast_up_to_date(self, version: &str) -> String {
        match self {
            Language::Zh => format!("当前已是最新版本 (v{version})"),
            Language::En => format!("Already up to date (v{version})"),
        }
    }

    pub fn toast_update_check_failed(self, err: &str) -> String {
        match self {
            Language::Zh => format!("检查更新失败: {err}"),
            Language::En => format!("Update check failed: {err}"),
        }
    }

    pub fn ls_update_notice(self, tag: &str, current: &str) -> String {
        match self {
            Language::Zh => {
                format!("提示: 发现新版本 {tag}（当前 v{current}），运行 `qsw update` 即可在线更新。\n")
            }
            Language::En => {
                format!("Update available: {tag} (current v{current}). Run `qsw update` to self-update.\n")
            }
        }
    }

    // === 启动 qodercli 工作目录选择弹窗文案 ===

    pub fn modal_run_dir_title(self, account_name: &str) -> String {
        match self {
            Language::Zh => format!(" 选择启动目录 - {account_name} "),
            Language::En => format!(" Select Working Directory - {account_name} "),
        }
    }

    pub fn modal_run_dir_input_label(self) -> &'static str {
        match self {
            Language::Zh => "路径:",
            Language::En => "Path:",
        }
    }

    pub fn modal_run_dir_recent_label(self) -> &'static str {
        match self {
            Language::Zh => "最近使用:",
            Language::En => "Recent:",
        }
    }

    pub fn modal_run_dir_browse_label(self, dir: &str) -> String {
        match self {
            Language::Zh => format!("浏览目录 ({dir}):"),
            Language::En => format!("Browse ({dir}):"),
        }
    }

    pub fn modal_run_dir_drives_label(self) -> &'static str {
        match self {
            Language::Zh => "浏览磁盘:",
            Language::En => "Drives:",
        }
    }

    pub fn modal_run_dir_here(self) -> &'static str {
        match self {
            Language::Zh => ". (在此目录启动 qodercli)",
            Language::En => ". (Launch qodercli here)",
        }
    }

    pub fn modal_run_dir_parent(self) -> &'static str {
        match self {
            Language::Zh => ".. (返回上级目录)",
            Language::En => ".. (Parent directory)",
        }
    }

    pub fn modal_run_dir_switch_drive(self) -> &'static str {
        match self {
            Language::Zh => ".. (切换磁盘)",
            Language::En => ".. (Switch drive)",
        }
    }

    pub fn modal_run_dir_hint(self) -> &'static str {
        match self {
            Language::Zh => "Enter 启动/进入 · Tab 切换区域 · Ctrl+O 系统选择器 · ←/Backspace 上级 · Ctrl+U 清空 · Esc 取消",
            Language::En => "Enter Launch/Open · Tab Switch pane · Ctrl+O System picker · ←/Backspace Up · Ctrl+U Clear · Esc Cancel",
        }
    }

    pub fn picker_prompt(self) -> &'static str {
        match self {
            Language::Zh => "请选择启动 qodercli 的工作目录",
            Language::En => "Select working directory to launch qodercli",
        }
    }

    pub fn modal_run_dir_picking(self) -> &'static str {
        match self {
            Language::Zh => "正在打开系统文件夹选择器...",
            Language::En => "Opening system folder picker...",
        }
    }

    pub fn modal_run_dir_pick_cancelled(self) -> &'static str {
        match self {
            Language::Zh => "已取消系统文件夹选择",
            Language::En => "Folder selection cancelled",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::AppSettings;

    #[test]
    fn language_toggle_and_defaults() {
        assert_eq!(Language::default(), Language::Zh);
        assert_eq!(Language::Zh.toggle(), Language::En);
        assert_eq!(Language::En.toggle(), Language::Zh);
        assert_ne!(Language::Zh.table_headers(), Language::En.table_headers());
    }

    #[test]
    fn settings_without_language_deserialize_to_zh() {
        let legacy = r#"{"cli_bin":"qodercli","timeout_secs":15}"#;
        let parsed: AppSettings = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.language, Language::Zh);

        let en_json = r#"{"cli_bin":"qodercli","timeout_secs":15,"language":"en"}"#;
        let parsed_en: AppSettings = serde_json::from_str(en_json).unwrap();
        assert_eq!(parsed_en.language, Language::En);
    }
}

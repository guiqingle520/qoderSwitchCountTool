//! 中英文双语本地化资源与界面语言切换模块。
//!
//! 统一维护 CLI 表格输出与 TUI 交互面板的简体中文 / 英文文案。

use std::sync::OnceLock;

use clap::ValueEnum;
use owo_colors::OwoColorize;
use serde::{Deserialize, Serialize};

use crate::env_switch::{ENV_CN_TOKEN_KEY, ENV_TOKEN_KEY};
use crate::models::{Region, RegionScope, SortBy};

// 由 CLI 入口在解析完 `--lang` 后写入的进程内语言覆盖（优先级高于 `QSW_LANG`）
static FORCED_LANG: OnceLock<Language> = OnceLock::new();

fn cli_bin_basename(cli_bin: &str) -> &str {
    std::path::Path::new(cli_bin)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(cli_bin)
}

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
    pub fn tui_key_proxy(self) -> &'static str {
        match self {
            Self::Zh => "代理",
            Self::En => "Proxy",
        }
    }

    pub fn proxy_title(self) -> &'static str {
        match self {
            Self::Zh => "网络代理",
            Self::En => "Network proxy",
        }
    }

    pub fn proxy_mode(self, mode: crate::proxy::ProxyMode) -> &'static str {
        use crate::proxy::ProxyMode::*;
        match (self, mode) {
            (Self::Zh, Environment) => "跟随环境",
            (Self::Zh, Manual) => "手动配置",
            (Self::Zh, Direct) => "直连",
            (Self::En, Environment) => "Use environment",
            (Self::En, Manual) => "Manual",
            (Self::En, Direct) => "Direct",
        }
    }

    pub fn proxy_fields(self) -> [&'static str; 5] {
        match self {
            Self::Zh => [
                "代理地址",
                "绕过代理的地址",
                "HTTP / HTTPS / SOCKS5 · 需填写端口",
                "逗号或换行分隔 · 支持域名、IP 和 *",
                "显示/隐藏",
            ],
            Self::En => [
                "Proxy URL",
                "Bypass addresses",
                "HTTP / HTTPS / SOCKS5 · Port required",
                "Comma or newline separated · Domains, IPs and *",
                "Show/hide",
            ],
        }
    }

    pub fn proxy_hint(self, mode: crate::proxy::ProxyMode) -> &'static str {
        use crate::proxy::ProxyMode::*;
        match (self, mode) {
            (Self::Zh, Environment) => "使用 HTTP_PROXY / HTTPS_PROXY / ALL_PROXY 和 NO_PROXY。",
            (Self::Zh, Manual) => "用户名和密码中的特殊字符需使用百分号编码。",
            (Self::Zh, Direct) => "qsw 直接连接 OpenAPI 和 GitHub Releases。",
            (Self::En, Environment) => "Uses HTTP_PROXY / HTTPS_PROXY / ALL_PROXY and NO_PROXY.",
            (Self::En, Manual) => "Percent-encode special characters in credentials.",
            (Self::En, Direct) => "Connects directly to OpenAPI and GitHub Releases.",
        }
    }

    pub fn proxy_keys(self, manual: bool) -> &'static str {
        match (self, manual) {
            (Self::Zh, true) => "Tab 切换字段 · Ctrl+U 清空 · Enter 保存 · Esc 取消",
            (Self::Zh, false) => "Enter 保存 · Esc 取消",
            (Self::En, true) => "Tab Fields · Ctrl+U Clear · Enter Save · Esc Cancel",
            (Self::En, false) => "Enter Save · Esc Cancel",
        }
    }

    pub fn proxy_applied(self) -> &'static str {
        match self {
            Self::Zh => "代理设置已应用",
            Self::En => "Proxy settings applied",
        }
    }

    pub fn proxy_invalid_address(self) -> &'static str {
        match self {
            Self::Zh => "请输入带端口的有效 HTTP / HTTPS / SOCKS5 代理地址。",
            Self::En => "Enter a valid HTTP / HTTPS / SOCKS5 proxy URL with a port.",
        }
    }

    pub fn proxy_read_failed(self, path: &str) -> String {
        match self {
            Self::Zh => format!("无法解密配置文件 {path} 中的代理地址"),
            Self::En => format!("Failed to decrypt the proxy URL in {path}"),
        }
    }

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

    /// 返回当前生效的界面语言，用于无法从调用链传入 `lang` 的底层模块（如 `store`）。
    ///
    /// 优先级与 CLI 入口保持一致：`--lang`（由入口写入的全局覆盖）> `QSW_LANG` > 默认值。
    /// 这样配置文件读取与账号 CRUD 的报错文案才会跟随用户实际选择的语言，
    /// 而不是被硬编码成中文或英文。
    pub fn effective() -> Self {
        if let Some(forced) = FORCED_LANG.get() {
            return *forced;
        }
        Self::from_env().unwrap_or_default()
    }

    /// 由 CLI 入口在解析完 `--lang` 后调用，把显式语言选择注入全局覆盖。
    ///
    /// 仅在本次进程内生效，不写配置文件。未指定时保持 `effective()` 回退到 `QSW_LANG`。
    pub fn set_forced(lang: Option<Language>) {
        if let Some(l) = lang {
            let _ = FORCED_LANG.set(l);
        }
    }

    /// 返回当前语言下的排序方式显示标签。
    pub fn sort_label(self, sort: SortBy) -> &'static str {
        match (self, sort) {
            (Language::Zh, SortBy::Remaining) => "剩余降序",
            (Language::Zh, SortBy::Name) => "别名升序",
            (Language::Zh, SortBy::Usage) => "使用率升序",
            (Language::Zh, SortBy::Region) => "区域",
            (Language::En, SortBy::Remaining) => "Rem desc",
            (Language::En, SortBy::Name) => "Name A-Z",
            (Language::En, SortBy::Usage) => "Usage asc",
            (Language::En, SortBy::Region) => "Region",
        }
    }

    /// 返回 CLI `qsw ls` 使用的七列表头。
    pub fn table_headers(self) -> [&'static str; 7] {
        match self {
            Language::Zh => [
                "状态",
                "别名",
                "区域",
                "账号 / 套餐",
                "可用额度",
                "加油包 / 组织包",
                "到期时间",
            ],
            Language::En => [
                "St",
                "Name",
                "Reg",
                "Account / Plan",
                "Credits",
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

    pub fn tui_tab_name(self, region: Region) -> &'static str {
        match (self, region) {
            (Language::Zh, Region::China) => "Qoder CN (国内版)",
            (Language::Zh, _) => "Qoder (国际版)",
            (Language::En, Region::China) => "Qoder CN",
            (Language::En, _) => "Qoder Global",
        }
    }

    pub fn tui_tab_short_name(self, region: Region) -> &'static str {
        match (self, region) {
            (Language::Zh, Region::China) => "国内版 CN",
            (Language::Zh, _) => "国际版 Global",
            (Language::En, Region::China) => "China",
            (Language::En, _) => "Global",
        }
    }

    pub fn tui_accounts_panel_title(self, region: Region) -> &'static str {
        match (self, region) {
            (Language::Zh, Region::China) => "Qoder CN 国内版账号",
            (Language::Zh, _) => "Qoder 国际版账号",
            (Language::En, Region::China) => "Qoder CN Accounts",
            (Language::En, _) => "Qoder Global Accounts",
        }
    }

    pub fn tui_active_short(self) -> &'static str {
        match self {
            Language::Zh => "生效",
            Language::En => "Active",
        }
    }

    pub fn tui_healthy_label(self) -> &'static str {
        match self {
            Language::Zh => "健康",
            Language::En => "OK",
        }
    }

    pub fn tui_rem_short_label(self) -> &'static str {
        match self {
            Language::Zh => "总剩余",
            Language::En => "Rem",
        }
    }

    pub fn tui_used_short_label(self) -> &'static str {
        match self {
            Language::Zh => "总已用",
            Language::En => "Used",
        }
    }

    pub fn tui_sort_short_label(self) -> &'static str {
        match self {
            Language::Zh => "排序",
            Language::En => "Sort",
        }
    }

    pub fn tui_table_headers_wide(self) -> [&'static str; 5] {
        match self {
            Language::Zh => ["", "账号", "身份", "可用额度", "附加 / 到期"],
            Language::En => ["", "Account", "Identity", "Credits", "Extra / Exp"],
        }
    }

    pub fn tui_table_headers_compact(self) -> [&'static str; 4] {
        match self {
            Language::Zh => ["", "账号", "可用额度", "附加 / 到期"],
            Language::En => ["", "Account", "Credits", "Extra / Exp"],
        }
    }

    pub fn tui_extra_included(self, credits: &str) -> String {
        match self {
            Language::Zh => format!("含{credits}"),
            Language::En => format!("incl {credits}"),
        }
    }

    pub fn tui_inspector_title(self) -> &'static str {
        match self {
            Language::Zh => "账号详情",
            Language::En => "Inspector",
        }
    }

    pub fn tui_inspector_compact_title(self, name: &str) -> String {
        match self {
            Language::Zh => format!("详情 · {name}"),
            Language::En => format!("Inspector · {name}"),
        }
    }

    pub fn tui_status_active_synced(self) -> &'static str {
        match self {
            Language::Zh => "当前生效 · 已同步",
            Language::En => "Active · Synced",
        }
    }

    pub fn tui_status_active_override(self) -> &'static str {
        match self {
            Language::Zh => "当前生效 · 进程覆盖",
            Language::En => "Active · Process Override",
        }
    }

    pub fn tui_status_user_env(self) -> &'static str {
        match self {
            Language::Zh => "User 环境变量",
            Language::En => "User Env",
        }
    }

    pub fn tui_status_inactive(self) -> &'static str {
        match self {
            Language::Zh => "未激活",
            Language::En => "Inactive",
        }
    }

    pub fn tui_status_error(self) -> &'static str {
        match self {
            Language::Zh => "接口异常",
            Language::En => "Endpoint Error",
        }
    }

    pub fn tui_credits_rem_suffix(self) -> &'static str {
        match self {
            Language::Zh => "剩余积分",
            Language::En => "credits rem",
        }
    }

    pub fn tui_bucket_plan(self) -> &'static str {
        match self {
            Language::Zh => "主套餐",
            Language::En => "Plan",
        }
    }

    pub fn tui_bucket_addon(self) -> &'static str {
        match self {
            Language::Zh => "加油包",
            Language::En => "Add-on",
        }
    }

    pub fn tui_bucket_org(self) -> &'static str {
        match self {
            Language::Zh => "组织包",
            Language::En => "Org",
        }
    }

    pub fn tui_bucket_expires(self) -> &'static str {
        match self {
            Language::Zh => "周期到期",
            Language::En => "Expires",
        }
    }

    pub fn tui_meta_token(self) -> &'static str {
        match self {
            Language::Zh => "密钥",
            Language::En => "Token",
        }
    }

    pub fn tui_meta_env(self) -> &'static str {
        match self {
            Language::Zh => "变量",
            Language::En => "Env Var",
        }
    }

    pub fn tui_meta_cli(self) -> &'static str {
        "CLI"
    }

    pub fn tui_meta_endpoint(self) -> &'static str {
        match self {
            Language::Zh => "端点",
            Language::En => "Endpoint",
        }
    }

    pub fn tui_meta_checked(self) -> &'static str {
        match self {
            Language::Zh => "刷新",
            Language::En => "Checked",
        }
    }

    pub fn tui_meta_note(self) -> &'static str {
        match self {
            Language::Zh => "备注",
            Language::En => "Note",
        }
    }

    pub fn tui_doctor_tip(self, name: &str) -> String {
        match self {
            Language::Zh => format!("排查：qsw doctor {name} --raw"),
            Language::En => format!("Tip: qsw doctor {name} --raw"),
        }
    }

    pub fn tui_idle_hint(self, cli_bin: &str) -> String {
        let bin_name = cli_bin_basename(cli_bin);
        match self {
            Language::Zh => format!("Enter 设为当前区全局 PAT · x 选择目录启动 {bin_name} · / 搜索 · f 筛选 · m 多选 · 空格 明细 · ? 查看全部快捷键"),
            Language::En => format!("Enter to switch PAT · x to launch {bin_name} in folder · / search · f filter · m mark · Space details · ? for all shortcuts"),
        }
    }

    pub fn tui_key_switch(self) -> &'static str {
        match self {
            Language::Zh => "切换",
            Language::En => "Switch",
        }
    }

    pub fn tui_key_run(self) -> &'static str {
        match self {
            Language::Zh => "启动",
            Language::En => "Run",
        }
    }

    pub fn tui_key_best(self) -> &'static str {
        match self {
            Language::Zh => "最优",
            Language::En => "Best",
        }
    }

    pub fn tui_key_refresh(self) -> &'static str {
        match self {
            Language::Zh => "刷新",
            Language::En => "Refresh",
        }
    }

    pub fn tui_key_add(self) -> &'static str {
        match self {
            Language::Zh => "新增",
            Language::En => "Add",
        }
    }

    pub fn tui_key_import(self) -> &'static str {
        match self {
            Language::Zh => "导入",
            Language::En => "Import",
        }
    }

    pub fn modal_import_title(self) -> &'static str {
        match self {
            Language::Zh => "批量导入账号",
            Language::En => "Import Accounts",
        }
    }

    pub fn modal_import_path(self) -> &'static str {
        match self {
            Language::Zh => "文件路径（UTF-8 文本 / CSV / JSON）",
            Language::En => "File path (UTF-8 text / CSV / JSON)",
        }
    }

    pub fn modal_import_default_region(self, region: Region) -> String {
        let tag = self.modal_add_region_short(region);
        match self {
            Language::Zh => format!("未注明区域的账号使用当前页签（{tag}）"),
            Language::En => format!("Entries without a region use the current tab ({tag})"),
        }
    }

    pub fn modal_import_keys(self) -> &'static str {
        match self {
            Language::Zh => "Enter 导入 · Ctrl+V 粘贴路径 · Esc 取消",
            Language::En => "Enter Import · Ctrl+V Paste path · Esc Cancel",
        }
    }

    pub fn modal_import_tools(self) -> &'static str {
        match (self, cfg!(any(windows, target_os = "macos"))) {
            (Language::Zh, true) => "Ctrl+O 选择文件 · Ctrl+S 保存模板",
            (Language::En, true) => "Ctrl+O Choose file · Ctrl+S Save template",
            (Language::Zh, false) => "Ctrl+S 保存模板到当前目录",
            (Language::En, false) => "Ctrl+S Save template to current folder",
        }
    }

    pub fn modal_import_picker_prompt(self) -> &'static str {
        match self {
            Language::Zh => "选择要导入的账号文件",
            Language::En => "Choose an account import file",
        }
    }

    pub fn modal_import_picking(self) -> &'static str {
        match self {
            Language::Zh => "请在系统窗口中选择文件…",
            Language::En => "Choose a file in the system dialog…",
        }
    }

    pub fn modal_import_pick_error(self, error: &str) -> String {
        match self {
            Language::Zh => format!("无法选择文件，可手动粘贴路径（{error}）"),
            Language::En => format!("Could not choose a file. Paste its path instead ({error})."),
        }
    }

    pub fn modal_import_template_saved(self, path: &std::path::Path) -> String {
        match self {
            Language::Zh => format!("模板已保存到 {}", path.display()),
            Language::En => format!("Template saved to {}", path.display()),
        }
    }

    pub fn modal_import_template_error(self, filename: &str, error: &std::io::Error) -> String {
        if error.kind() == std::io::ErrorKind::AlreadyExists {
            return match self {
                Language::Zh => format!("当前目录已有 {filename}，可直接编辑使用。"),
                Language::En => format!("{filename} already exists in the current folder."),
            };
        }
        match self {
            Language::Zh => format!("无法保存模板 {filename}（{error}）"),
            Language::En => format!("Could not save {filename} ({error})"),
        }
    }

    pub fn modal_import_text_examples(self) -> &'static str {
        match self {
            Language::Zh => "文本示例（每行一个账号，替换示例 PAT）",
            Language::En => "Text examples (one account per line)",
        }
    }

    pub fn modal_import_csv_fields(self) -> &'static str {
        match self {
            Language::Zh => "CSV 字段顺序为别名、PAT、区域、备注。",
            Language::En => "CSV fields are name, PAT, region, and note.",
        }
    }

    pub fn modal_import_regions(self) -> &'static str {
        match self {
            Language::Zh => "区域可填 global、cn 或 auto，备注可省略。",
            Language::En => "Use global, cn, or auto. The note is optional.",
        }
    }

    pub fn modal_import_busy(self) -> &'static str {
        match self {
            Language::Zh => "正在读取文件并验证账号…  Esc 取消",
            Language::En => "Reading file and verifying accounts…  Esc Cancel",
        }
    }

    pub fn modal_import_invalid(self) -> &'static str {
        match self {
            Language::Zh => "导入文件格式无效，请检查密钥和区域字段。",
            Language::En => "Invalid import file. Check the key and region fields.",
        }
    }

    pub fn modal_import_summary(self, imported: usize, skipped: usize, failed: usize) -> String {
        match self {
            Language::Zh => format!("导入 {imported} 个 · 重复跳过 {skipped} 个 · 验证失败 {failed} 个"),
            Language::En => format!("Imported {imported} · Skipped {skipped} duplicates · {failed} failed verification"),
        }
    }

    pub fn tui_key_del(self) -> &'static str {
        match self {
            Language::Zh => "删除",
            Language::En => "Del",
        }
    }

    pub fn tui_key_sort(self) -> &'static str {
        match self {
            Language::Zh => "排序",
            Language::En => "Sort",
        }
    }

    pub fn tui_key_tab(self) -> &'static str {
        match self {
            Language::Zh => "切区",
            Language::En => "Tab",
        }
    }

    pub fn tui_key_language(self) -> &'static str {
        match self {
            Language::Zh => "语言",
            Language::En => "Lang",
        }
    }

    pub fn tui_key_update(self) -> &'static str {
        match self {
            Language::Zh => "更新",
            Language::En => "Update",
        }
    }

    pub fn tui_key_clear(self) -> &'static str {
        match self {
            Language::Zh => "清除 PAT",
            Language::En => "Clear PAT",
        }
    }

    pub fn tui_key_move(self) -> &'static str {
        match self {
            Language::Zh => "选账号",
            Language::En => "Select",
        }
    }

    pub fn tui_key_help(self) -> &'static str {
        match self {
            Language::Zh => "帮助",
            Language::En => "Help",
        }
    }

    pub fn tui_key_quit(self) -> &'static str {
        match self {
            Language::Zh => "退出",
            Language::En => "Quit",
        }
    }

    pub fn modal_add_esc_hint(self) -> &'static str {
        match self {
            Language::Zh => "Esc 取消",
            Language::En => "Esc Cancel",
        }
    }

    pub fn modal_add_reveal_hint(self, revealed: bool) -> &'static str {
        match (self, revealed) {
            (Language::Zh, true) => "Ctrl+R 隐藏",
            (Language::Zh, false) => "Ctrl+R 显示",
            (Language::En, true) => "Ctrl+R Hide",
            (Language::En, false) => "Ctrl+R Reveal",
        }
    }

    pub fn modal_add_note_placeholder(self) -> &'static str {
        match self {
            Language::Zh => "(可选，如：项目主力池)",
            Language::En => "(optional note)",
        }
    }

    pub fn modal_add_region_short(self, region: Region) -> &'static str {
        match (self, region) {
            (Language::Zh, Region::Auto) => "自动",
            (Language::Zh, Region::Global) => "国际版",
            (Language::Zh, Region::China) => "国内版",
            (Language::En, Region::Auto) => "Auto",
            (Language::En, Region::Global) => "Global",
            (Language::En, Region::China) => "China",
        }
    }

    pub fn modal_add_key_switch(self) -> &'static str {
        match self {
            Language::Zh => "切字段",
            Language::En => "Next",
        }
    }

    pub fn modal_add_key_region(self) -> &'static str {
        match self {
            Language::Zh => "选区域",
            Language::En => "Region",
        }
    }

    pub fn modal_add_key_paste(self) -> &'static str {
        match self {
            Language::Zh => "粘贴",
            Language::En => "Paste",
        }
    }

    pub fn modal_add_key_save(self) -> &'static str {
        match self {
            Language::Zh => "保存",
            Language::En => "Save",
        }
    }

    pub fn modal_del_active_warning(self) -> &'static str {
        match self {
            Language::Zh => "该账号当前正在环境变量中生效，删除不会自动清除系统变量。",
            Language::En => "This account is currently active in env; deleting it will not clear the env var.",
        }
    }

    pub fn modal_del_confirm_label(self) -> &'static str {
        match self {
            Language::Zh => "确认删除",
            Language::En => "Delete",
        }
    }

    pub fn modal_del_cancel_label(self) -> &'static str {
        match self {
            Language::Zh => "取消",
            Language::En => "Cancel",
        }
    }

    pub fn modal_run_dir_picker_badge(self) -> &'static str {
        match self {
            Language::Zh => "Ctrl+O 系统选择器",
            Language::En => "Ctrl+O System Picker",
        }
    }

    pub fn modal_run_dir_paste_badge(self) -> &'static str {
        match self {
            Language::Zh => "Ctrl+V 替换粘贴",
            Language::En => "Ctrl+V Replace Paste",
        }
    }

    pub fn modal_run_dir_key_focus(self) -> &'static str {
        match self {
            Language::Zh => "切区",
            Language::En => "Pane",
        }
    }

    pub fn modal_run_dir_key_move(self) -> &'static str {
        match self {
            Language::Zh => "选择",
            Language::En => "Move",
        }
    }

    pub fn modal_run_dir_key_nav(self) -> &'static str {
        match self {
            Language::Zh => "进入/上级",
            Language::En => "Open/Up",
        }
    }

    pub fn modal_run_dir_key_launch(self) -> &'static str {
        match self {
            Language::Zh => "启动/进入",
            Language::En => "Launch/Open",
        }
    }

    pub fn modal_run_dir_key_cancel(self) -> &'static str {
        match self {
            Language::Zh => "取消",
            Language::En => "Cancel",
        }
    }

    pub fn modal_help_title(self) -> &'static str {
        match self {
            Language::Zh => "? 快捷键与状态图例",
            Language::En => "? Keyboard Shortcuts & Legend",
        }
    }

    pub fn modal_help_close_hint(self) -> &'static str {
        match self {
            Language::Zh => "? / Esc 关闭",
            Language::En => "? / Esc Close",
        }
    }

    pub fn modal_help_sec_nav(self) -> &'static str {
        match self {
            Language::Zh => "导航与视图",
            Language::En => "Navigation",
        }
    }

    pub fn modal_help_sec_acct(self) -> &'static str {
        match self {
            Language::Zh => "账号管理",
            Language::En => "Account Actions",
        }
    }

    pub fn modal_help_sec_switch(self) -> &'static str {
        match self {
            Language::Zh => "切换与运行",
            Language::En => "Switch & Launch",
        }
    }

    pub fn modal_help_sec_legend(self) -> &'static str {
        match self {
            Language::Zh => "状态符号图例",
            Language::En => "Status Legend",
        }
    }

    pub fn modal_help_nav_tabs(self) -> &'static str {
        match self {
            Language::Zh => "切换区域（也可用 Shift+Tab）",
            Language::En => "Switch region (also Shift+Tab)",
        }
    }

    pub fn modal_help_quit(self) -> &'static str {
        match self {
            Language::Zh => "退出主界面",
            Language::En => "Quit dashboard",
        }
    }

    pub fn modal_help_nav_move(self) -> &'static str {
        match self {
            Language::Zh => "移动选中账号",
            Language::En => "Move selection",
        }
    }

    pub fn modal_help_nav_sort(self) -> &'static str {
        match self {
            Language::Zh => "循环切换排序",
            Language::En => "Cycle sort order",
        }
    }

    pub fn modal_help_nav_lang(self) -> &'static str {
        match self {
            Language::Zh => "切换中文 / EN",
            Language::En => "Toggle ZH / EN",
        }
    }

    pub fn modal_help_acct_add(self) -> &'static str {
        match self {
            Language::Zh => "新增 PAT 账号",
            Language::En => "Add PAT account",
        }
    }

    pub fn modal_help_acct_import(self) -> &'static str {
        match self {
            Language::Zh => "从文件批量导入账号",
            Language::En => "Import accounts from a file",
        }
    }

    pub fn modal_help_acct_del(self) -> &'static str {
        match self {
            Language::Zh => "删除选中账号",
            Language::En => "Delete account",
        }
    }

    pub fn modal_help_acct_refresh(self) -> &'static str {
        match self {
            Language::Zh => "并发刷新全部积分",
            Language::En => "Refresh all credits",
        }
    }

    pub fn modal_help_sw_enter(self) -> &'static str {
        match self {
            Language::Zh => "设为本区全局 PAT",
            Language::En => "Switch region PAT",
        }
    }

    pub fn modal_help_sw_best(self) -> &'static str {
        match self {
            Language::Zh => "自动切换最多积分",
            Language::En => "Switch best account",
        }
    }

    pub fn modal_help_sw_run(self) -> &'static str {
        match self {
            Language::Zh => "选目录隔离启动 CLI",
            Language::En => "Run CLI in folder",
        }
    }

    pub fn modal_help_sw_clear(self) -> &'static str {
        match self {
            Language::Zh => "清除本区 PAT 恢复浏览器",
            Language::En => "Clear region PAT",
        }
    }

    pub fn modal_help_sw_update(self) -> &'static str {
        match self {
            Language::Zh => "检查更新或打开更新提示",
            Language::En => "Check for updates",
        }
    }

    pub fn modal_help_leg_active(self) -> &'static str {
        match self {
            Language::Zh => "生效",
            Language::En => "Active",
        }
    }

    pub fn modal_help_leg_user(self) -> &'static str {
        "User"
    }

    pub fn modal_help_leg_exceeded(self) -> &'static str {
        match self {
            Language::Zh => "超额",
            Language::En => "Exceeded",
        }
    }

    pub fn modal_help_leg_err(self) -> &'static str {
        match self {
            Language::Zh => "异常",
            Language::En => "Error",
        }
    }

    pub fn modal_help_leg_loading(self) -> &'static str {
        match self {
            Language::Zh => "刷新",
            Language::En => "Sync",
        }
    }

    pub fn modal_help_leg_idle(self) -> &'static str {
        match self {
            Language::Zh => "空闲",
            Language::En => "Idle",
        }
    }

    pub fn tui_empty_tab_table(self, region: Region) -> &'static str {
        match (self, region) {
            (Language::Zh, Region::China) => {
                "当前页签暂无 Qoder CN 账号。按 a 新增，按 i 批量导入。"
            }
            (Language::Zh, _) => {
                "当前页签暂无 Qoder 国际版账号。按 a 新增，按 i 批量导入。"
            }
            (Language::En, Region::China) => {
                "No Qoder CN accounts yet. Press a to add or i to import."
            }
            (Language::En, _) => {
                "No Qoder Global accounts yet. Press a to add or i to import."
            }
        }
    }

    pub fn tui_syncing(self, n: usize) -> String {
        match self {
            Language::Zh => format!("刷新中 ({n})"),
            Language::En => format!("Syncing ({n})"),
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

    pub fn local_browser_label(self, region: Region) -> &'static str {
        match (self, region) {
            (Language::Zh, Region::China) => "本地浏览器 (~/.qoder-cn)",
            (Language::Zh, _) => "本地浏览器 (~/.qoder)",
            (Language::En, Region::China) => "Local Browser (~/.qoder-cn)",
            (Language::En, _) => "Local Browser (~/.qoder)",
        }
    }

    // === TUI 选中账号详情面板字段文案 ===

    pub fn tui_no_selected(self, region: Region) -> &'static str {
        match (self, region) {
            (Language::Zh, Region::China) => {
                "当前页签未选中账号，按 'a' 新增 Qoder CN 密钥，或按 Tab 切换页签。"
            }
            (Language::Zh, _) => {
                "当前页签未选中账号，按 'a' 新增 Qoder 国际版密钥，或按 Tab 切换页签。"
            }
            (Language::En, Region::China) => {
                "No Qoder CN account selected. Press 'a' to add one or Tab to switch tabs."
            }
            (Language::En, _) => {
                "No Qoder Global account selected. Press 'a' to add one or Tab to switch tabs."
            }
        }
    }

    pub fn detail_no_quota(self) -> &'static str {
        match self {
            Language::Zh => "套餐用量: 暂无缓存额度数据",
            Language::En => "Plan: no cached quota yet",
        }
    }

    pub fn detail_never(self) -> &'static str {
        match self {
            Language::Zh => "从未",
            Language::En => "never",
        }
    }

    pub fn detail_error(self) -> &'static str {
        match self {
            Language::Zh => "错误: ",
            Language::En => "Error: ",
        }
    }

    // === TUI 底栏快捷键帮助 ===

    pub fn tui_hotkeys(self, cli_bin: &str) -> String {
        let bin_name = cli_bin_basename(cli_bin);
        match self {
            Language::Zh => format!(
                " Tab/←→ 切页签 · ↑↓ 移动 · Enter 切换 · x 启动 {bin_name} · b 最多积分 · r 刷新 · a 新增 · d 删除 · s 排序 · c 清除 · u 更新 · l 中/EN · q 退出"
            ),
            Language::En => format!(
                " Tab/←→ Tabs · ↑↓ Move · Enter Switch · x Run {bin_name} · b Best · r Refresh · a Add · d Del · s Sort · c Clear · u Update · l 中/EN · q Quit"
            ),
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

    #[cfg(windows)]
    pub fn toast_path_registered(self) -> &'static str {
        match self {
            Language::Zh => "qsw 已加入用户 PATH，新开终端即可运行。",
            Language::En => "qsw is on your user PATH. Open a new terminal to run it.",
        }
    }

    #[cfg(windows)]
    pub fn toast_path_registration_failed(self, error: &str) -> String {
        match self {
            Language::Zh => format!("无法把 qsw 加入用户 PATH（{error}）"),
            Language::En => format!("Could not add qsw to your user PATH ({error})."),
        }
    }

    pub fn toast_switched(self, name: &str, env_key: &str, has_process_override: bool) -> String {
        match (self, has_process_override) {
            (Language::Zh, true) => {
                format!(
                    "User 级 PAT 已切换至 '{name}'。当前终端仍持有旧 PAT，可按 x 用所选账号启动。"
                )
            }
            (Language::Zh, false) => {
                format!("已将 User 级 {env_key} 切换至 '{name}'。按 x 用所选账号启动。")
            }
            (Language::En, true) => {
                format!("User PAT switched to '{name}'. This shell still has the old PAT. Press x to launch the selected account.")
            }
            (Language::En, false) => {
                format!(
                    "User {env_key} switched to '{name}'. Press x to launch the selected account."
                )
            }
        }
    }

    pub fn toast_switched_best(self, name: &str, env_key: &str, rem: &str) -> String {
        match self {
            Language::Zh => {
                format!(
                    "已将 User 级 {env_key} 切换至本页签最多积分账号 '{name}'（剩余 {rem} 积分）"
                )
            }
            Language::En => {
                format!("Switched User {env_key} to best account '{name}' in this tab ({rem} credits remaining)")
            }
        }
    }

    pub fn toast_no_best(self, region: Region) -> &'static str {
        match (self, region) {
            (Language::Zh, Region::China) => "当前 Qoder CN 页签未找到健康且未超额的可用账号。",
            (Language::Zh, _) => "当前 Qoder 国际版页签未找到健康且未超额的可用账号。",
            (Language::En, Region::China) => {
                "No healthy non-exceeded Qoder CN account with quota data found."
            }
            (Language::En, _) => {
                "No healthy non-exceeded Qoder Global account with quota data found."
            }
        }
    }

    /// 账号区域尚未探测完成时阻止切换的提示（避免把 CN 账号误写入国际版变量）。
    pub fn toast_region_unresolved(self, name: &str) -> String {
        match self {
            Language::Zh => format!(
                "账号 '{name}' 的区域尚未探测完成，已触发刷新；请待探测结束后再切换（避免写入错误的区域变量）"
            ),
            Language::En => format!(
                "Region of account '{name}' is not resolved yet — refresh triggered; switch again once detection finishes to avoid writing the wrong region variable"
            ),
        }
    }

    pub fn toast_cleared(self, region: Region) -> &'static str {
        match (self, region) {
            (Language::Zh, Region::China) => {
                "已清除 QODERCN_PERSONAL_ACCESS_TOKEN（qoderclicn 恢复 ~/.qoder-cn 浏览器登录）"
            }
            (Language::Zh, _) => {
                "已清除 QODER_PERSONAL_ACCESS_TOKEN（qodercli 恢复 ~/.qoder 浏览器登录）"
            }
            (Language::En, Region::China) => {
                "Cleared QODERCN_PERSONAL_ACCESS_TOKEN (qoderclicn using ~/.qoder-cn browser auth)"
            }
            (Language::En, _) => {
                "Cleared QODER_PERSONAL_ACCESS_TOKEN (qodercli using ~/.qoder browser auth)"
            }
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

    pub fn toast_ime_hint(self) -> &'static str {
        match self {
            Language::Zh => "检测到中文/全角输入，请切换英文输入法后使用快捷键",
            Language::En => "Non-ASCII key received — switch to English input method for shortcuts",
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
            Language::Zh => format!("发现新版本 {tag}，按 u 查看更新提示"),
            Language::En => format!("Update {tag} available. Press u to review."),
        }
    }

    pub fn modal_update_title(self) -> &'static str {
        match self {
            Language::Zh => "发现新版本",
            Language::En => "Update Available",
        }
    }

    pub fn modal_update_versions(self, current: &str, tag: &str) -> String {
        match self {
            Language::Zh => format!("当前 v{current} → 新版 {tag}"),
            Language::En => format!("Current v{current} → Available {tag}"),
        }
    }

    pub fn modal_update_prompt(self) -> &'static str {
        match self {
            Language::Zh => "确认后退出面板并安装该版本。",
            Language::En => "Confirm to close the dashboard and install this version.",
        }
    }

    pub fn modal_update_confirm(self) -> &'static str {
        match self {
            Language::Zh => "现在更新",
            Language::En => "Update now",
        }
    }

    pub fn modal_update_later(self) -> &'static str {
        match self {
            Language::Zh => "稍后",
            Language::En => "Later",
        }
    }

    pub fn modal_update_keys(self) -> &'static str {
        match self {
            Language::Zh => "Tab/←→ 切换焦点 · Enter 确认所选",
            Language::En => "Tab/←→ switch focus · Enter confirms selection",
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

    pub fn modal_run_dir_title(self, account_name: &str, cli_bin: &str) -> String {
        let bin_name = cli_bin_basename(cli_bin);
        match self {
            Language::Zh => format!(" 选择启动目录 - {account_name} [{bin_name}] "),
            Language::En => format!(" Select Working Directory - {account_name} [{bin_name}] "),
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

    pub fn modal_run_dir_loading(self) -> &'static str {
        match self {
            Language::Zh => "正在读取目录…",
            Language::En => "Loading directory…",
        }
    }

    pub fn modal_run_dir_truncated(self) -> &'static str {
        match self {
            Language::Zh => "（仅显示部分目录，可直接输入完整路径）",
            Language::En => "(Partial list. Enter a full path to open other directories.)",
        }
    }

    pub fn modal_run_dir_here(self, cli_bin: &str) -> String {
        let bin_name = cli_bin_basename(cli_bin);
        match self {
            Language::Zh => format!(". (在此目录启动 {bin_name})"),
            Language::En => format!(". (Launch {bin_name} here)"),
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

    // === CLI 子命令输出与错误提示文案 ===

    /// TUI 退出后以指定账号在目标目录启动 CLI 的提示。
    pub fn cli_launching_account(self, cli_bin: &str, name: &str, dir: &str) -> String {
        match self {
            Language::Zh => format!("正在目录 {dir} 中以账号 '{name}' 启动 {cli_bin}..."),
            Language::En => format!("Launching {cli_bin} with account '{name}' in {dir}..."),
        }
    }

    /// `qsw run --best` 在指定目录启动最优账号的提示。
    pub fn cli_launching_best_in_dir(
        self,
        cli_bin: &str,
        name: &str,
        credits: &str,
        dir: &str,
    ) -> String {
        match self {
            Language::Zh => format!(
                "正在目录 {dir} 中以剩余积分最多账号 '{name}'（{credits} 积分）启动 {cli_bin}..."
            ),
            Language::En => format!(
                "Launching {cli_bin} with best account '{name}' ({credits} credits remaining) in {dir}..."
            ),
        }
    }

    /// `qsw run --best` 不带工作目录时启动最优账号的提示。
    pub fn cli_launching_best(self, cli_bin: &str, name: &str, credits: &str) -> String {
        match self {
            Language::Zh => format!(
                "正在以剩余积分最多账号 '{name}'（{credits} 积分）启动 {cli_bin}..."
            ),
            Language::En => format!(
                "Launching {cli_bin} with best account '{name}' ({credits} credits remaining)..."
            ),
        }
    }

    /// `qsw run --browser` 在指定目录以本地浏览器登录启动的提示。
    pub fn cli_launching_browser_in_dir(self, cli_bin: &str, dir: &str) -> String {
        match self {
            Language::Zh => format!("正在目录 {dir} 中以本地浏览器登录启动 {cli_bin}..."),
            Language::En => format!("Launching {cli_bin} with local browser auth in {dir}..."),
        }
    }

    /// 用户取消系统目录选择、未启动 CLI 的提示。
    pub fn cli_picker_cancelled(self) -> &'static str {
        match self {
            Language::Zh => "已取消目录选择，未启动 CLI。",
            Language::En => "Folder selection cancelled; CLI not launched.",
        }
    }

    /// `qsw ls` 无任何账号时的引导文案。
    pub fn cli_ls_no_accounts(self) -> &'static str {
        match self {
            Language::Zh => {
                "暂未配置任何 Qoder 账号。\n添加账号: qsw add <别名> --key <PAT>\n批量导入: qsw import keys.txt"
            }
            Language::En => {
                "No Qoder accounts configured yet.\nAdd one with: qsw add <name> --key <PAT>\nOr import a file: qsw import keys.txt"
            }
        }
    }

    /// `qsw ls --region` 过滤后无匹配账号的提示。
    pub fn cli_ls_no_accounts_in_scope(self, scope: RegionScope) -> String {
        let tag = scope.short_tag();
        match self {
            Language::Zh => format!(
                "范围 [{tag}] 内暂无 Qoder 账号。\n添加账号: qsw add <别名> --key <PAT> --region <auto|global|cn>"
            ),
            Language::En => format!(
                "No Qoder accounts in scope [{tag}].\nAdd one with: qsw add <name> --key <PAT> --region <auto|global|cn>"
            ),
        }
    }

    /// `qsw rm` 成功移除账号的提示。
    pub fn cli_removed_account(self, name: &str, masked_key: &str) -> String {
        match self {
            Language::Zh => format!("已移除账号 '{name}'（{masked_key}）。"),
            Language::En => format!("Removed account '{name}' ({masked_key})."),
        }
    }

    /// `qsw rename` 成功重命名账号的提示。
    pub fn cli_renamed_account(self, old: &str, new: &str) -> String {
        match self {
            Language::Zh => format!("已将账号 '{old}' 重命名为 '{new}'。"),
            Language::En => format!("Renamed account '{old}' -> '{new}'."),
        }
    }

    /// `qsw add` 成功保存账号的提示。
    pub fn cli_saved_account(
        self,
        name: &str,
        masked_key: &str,
        region_tag: &str,
        remaining: &str,
    ) -> String {
        match self {
            Language::Zh => format!("已保存账号 '{name}'（{masked_key}）[{region_tag}]{remaining}"),
            Language::En => format!("Saved account '{name}' ({masked_key}) [{region_tag}]{remaining}"),
        }
    }

    /// 账号剩余积分附加片段（无缓存额度时为空串）。
    pub fn cli_remaining_suffix(self, credits: &str) -> String {
        match self {
            Language::Zh => format!(" | 剩余: {credits} 积分"),
            Language::En => format!(" | Remaining: {credits} credits"),
        }
    }

    /// `qsw edit` 成功更新账号的提示。
    pub fn cli_updated_account(self, name: &str) -> String {
        match self {
            Language::Zh => format!("已更新账号 '{name}'。"),
            Language::En => format!("Updated account '{name}'."),
        }
    }

    /// `qsw import` 文件中无可解析条目的提示。
    pub fn cli_import_no_entries(self, file: &str) -> String {
        match self {
            Language::Zh => format!("{file} 中未找到任何可导入条目"),
            Language::En => format!("No entries found in {file}"),
        }
    }

    /// `qsw import` 预校验阶段跳过某条目的提示。
    pub fn cli_import_skip_entry(self, name: &str, err: &str) -> String {
        match self {
            Language::Zh => format!("跳过 '{name}'：{err}"),
            Language::En => format!("Skip '{name}': {err}"),
        }
    }

    /// `qsw import` 校验后无任何有效条目的错误。
    pub fn cli_import_nothing_valid(self) -> &'static str {
        match self {
            Language::Zh => "没有可导入的有效新条目。",
            Language::En => "No new valid entries to import.",
        }
    }

    /// `qsw import` 单条导入成功的提示。
    pub fn cli_import_ok_entry(
        self,
        name: &str,
        region_tag: &str,
        credits: &str,
    ) -> String {
        match self {
            Language::Zh => format!("  {} {name} [{region_tag}]（剩余 {credits} 积分）", "OK".green().bold()),
            Language::En => format!(
                "  {} {name} [{region_tag}] ({credits} credits remaining)",
                "OK".green().bold()
            ),
        }
    }

    /// `qsw import` 单条导入失败的提示。
    pub fn cli_import_fail_entry(self, name: &str, err: &str) -> String {
        match self {
            Language::Zh => format!("  {} {name}（{err}）", "FAIL".red().bold()),
            Language::En => format!("  {} {name} ({err})", "FAIL".red().bold()),
        }
    }

    /// `qsw import` 最终汇总提示。
    pub fn cli_import_summary(self, imported: usize, failed: usize) -> String {
        match self {
            Language::Zh => format!("已导入 {imported} 个账号，失败/跳过 {failed} 个。"),
            Language::En => format!("Imported {imported} account(s), failed/skipped {failed}."),
        }
    }

    /// `qsw use` / `qsw auto` 切换 User 级环境变量成功的提示。
    pub fn cli_switched_token(
        self,
        env_key: &str,
        region_tag: &str,
        name: &str,
        masked_key: &str,
        extra: &str,
    ) -> String {
        match self {
            Language::Zh => format!(
                "已将 User 级 {env_key} [{region_tag}] 切换至 '{name}'（{masked_key}）{extra}"
            ),
            Language::En => format!(
                "Switched global User {env_key} [{region_tag}] -> '{name}' ({masked_key}){extra}"
            ),
        }
    }

    /// 切换最优账号时附带的剩余积分片段。
    pub fn cli_best_remaining_suffix(self, credits: &str) -> String {
        match self {
            Language::Zh => format!("（剩余 {credits} 积分）"),
            Language::En => format!(" ({} credits remaining)", credits),
        }
    }

    /// 使用 User 级 PAT 启动或在当前终端同步指定区域。
    pub fn cli_apply_in_current_shell(self, region: Region) -> String {
        let scope = if region == Region::China { "cn" } else { "global" };
        let run = format!("qsw run --user --region {scope}");
        let sync = format!("qsw env --region {scope} --shell");
        let (notice, launch_label, sync_label) = match self {
            Language::Zh => (
                "当前终端和 User 级 PAT 尚未同步。",
                "用 User 级设置启动 Qoder",
                "同步当前终端以便直接运行 Qoder CLI",
            ),
            Language::En => (
                "This shell and the User PAT are out of sync.",
                "Launch Qoder with the User setting",
                "Sync this shell before running Qoder CLI directly",
            ),
        };
        format!(
            r#"  {notice}
  {launch_label}
    {run}
  {sync_label}
    CMD         for /f "delims=" %i in ('{sync} cmd') do @%i
    PowerShell  {sync} powershell | Invoke-Expression
    Bash        eval "$({sync} bash)""#
        )
    }

    /// `qsw use` 未指定账号且未传 `--best` 的错误。
    pub fn cli_err_use_needs_target(self) -> &'static str {
        match self {
            Language::Zh => "请指定账号别名或传入 `--best`（或使用 `qsw auto`）。",
            Language::En => "Specify an account name or pass `--best` (or use `qsw auto`).",
        }
    }

    /// `qsw run` 未指定启动方式的错误。
    pub fn cli_err_run_needs_target(self) -> &'static str {
        match self {
            Language::Zh => "请指定账号别名、`--best`、`--browser` 或 `--user`。",
            Language::En => "Specify an account name, `--best`, `--browser`, or `--user`.",
        }
    }

    pub fn cli_err_run_user_needs_region(self) -> &'static str {
        match self {
            Language::Zh => "`--user` 需要显式指定 `--region global` 或 `--region cn`。",
            Language::En => "`--user` requires `--region global` or `--region cn`.",
        }
    }

    pub fn cli_err_run_user_windows(self) -> &'static str {
        match self {
            Language::Zh => "`qsw run --user` 仅支持 Windows。",
            Language::En => "`qsw run --user` is only available on Windows.",
        }
    }

    /// 尚无任何账号配置的错误。
    pub fn cli_err_no_accounts_configured(self) -> &'static str {
        match self {
            Language::Zh => "尚未配置任何账号，请先执行 `qsw add`。",
            Language::En => "No accounts configured. Add one first with `qsw add`.",
        }
    }

    /// 找不到健康且未超额账号的错误。
    pub fn cli_err_no_healthy_account(self) -> &'static str {
        match self {
            Language::Zh => "未找到健康、未超额且有剩余积分的账号",
            Language::En => "No healthy non-exceeded account with remaining credits found",
        }
    }

    /// 在给定范围下找不到健康账号的错误。
    pub fn cli_err_no_healthy_account_in_scope(self, scope: RegionScope) -> String {
        let tag = scope.short_tag();
        match self {
            Language::Zh => format!("范围 [{tag}] 内未找到健康、未超额且有剩余积分的账号"),
            Language::En => format!(
                "No healthy non-exceeded account with remaining credits found in scope [{tag}]"
            ),
        }
    }

    /// 账号不存在错误。
    pub fn cli_err_account_not_found(self, name: &str) -> String {
        match self {
            Language::Zh => format!("未找到账号 '{name}'"),
            Language::En => format!("Account '{name}' not found"),
        }
    }

    /// `qsw add` 联网校验失败的上下文提示。
    pub fn cli_err_key_verification_failed(self) -> &'static str {
        match self {
            Language::Zh => "密钥校验失败（追加 --no-verify 可离线保存）",
            Language::En => "Key verification failed (pass --no-verify to save offline anyway)",
        }
    }

    /// `qsw clear` 清除指定范围 User 级令牌的提示。
    pub fn cli_cleared_tokens(self, scope: RegionScope) -> String {
        match (self, scope) {
            (Language::Zh, RegionScope::All) => format!(
                "已清除 User 级 {ENV_TOKEN_KEY} 与 {ENV_CN_TOKEN_KEY}（已回退到本地浏览器登录）。"
            ),
            (Language::Zh, RegionScope::Global) => format!(
                "已清除 User 级 {ENV_TOKEN_KEY}（国际版 CLI 已回退到本地浏览器登录）。"
            ),
            (Language::Zh, RegionScope::China) => format!(
                "已清除 User 级 {ENV_CN_TOKEN_KEY}（国内版 CLI 已回退到本地浏览器登录）。"
            ),
            (Language::En, RegionScope::All) => format!(
                "Cleared global User {ENV_TOKEN_KEY} & {ENV_CN_TOKEN_KEY} (reverted to local browser auth)."
            ),
            (Language::En, RegionScope::Global) => format!(
                "Cleared global User {ENV_TOKEN_KEY} (reverted Global CLI to local browser auth)."
            ),
            (Language::En, RegionScope::China) => format!(
                "Cleared global User {ENV_CN_TOKEN_KEY} (reverted CN CLI to local browser auth)."
            ),
        }
    }

    /// 当前 Shell 仍残留某区域进程级令牌的提示。
    pub fn cli_shell_still_has_token(self, env_key: &str) -> String {
        match self {
            Language::Zh => format!(
                "注意: 当前 Shell 仍设置了 {env_key}。请执行 `Remove-Item Env:{env_key}` 或打开新终端。"
            ),
            Language::En => format!(
                "Note: current shell still has {env_key} set. Run `Remove-Item Env:{env_key}` or open a new shell."
            ),
        }
    }

    /// `qsw init --install` 不支持 CMD 的错误。
    pub fn cli_err_install_powershell_only(self, shell: &str) -> String {
        match self {
            Language::Zh => format!(
                "`--install` 仅支持 PowerShell 与 Bash/Git Bash Profile；请执行 `qsw init {shell}` 按提示手动配置。"
            ),
            Language::En => format!(
                "`--install` is only supported for PowerShell and Bash profiles; run `qsw init {shell}` for manual instructions."
            ),
        }
    }

    /// `qsw init --install` 写入成功的提示。
    pub fn cli_init_installed(self, path: &str) -> String {
        match self {
            Language::Zh => format!("已将 qsw Shell 包装函数安装到: {path}"),
            Language::En => format!("Installed qsw shell wrapper into: {path}"),
        }
    }

    /// `qsw init powershell --install` 重新加载 Profile 的提示。
    pub fn cli_init_reload_hint(self) -> &'static str {
        match self {
            Language::Zh => "执行 `. $PROFILE` 或重启 PowerShell 即可生效。",
            Language::En => "Reload your profile with `. $PROFILE` or restart PowerShell to activate.",
        }
    }

    /// `qsw init bash --install` 重新加载 Profile 的提示。
    pub fn cli_init_reload_hint_bash(self) -> &'static str {
        match self {
            Language::Zh => "执行 `source ~/.bash_profile` 或重新打开 Bash / Git Bash 终端即可生效。",
            Language::En => "Reload with `source ~/.bash_profile` or open a new Bash / Git Bash terminal to activate.",
        }
    }

    /// `qsw lang` 成功持久化默认语言的提示。
    pub fn cli_lang_saved(self) -> &'static str {
        match self {
            Language::Zh => "已将默认界面语言切换为：中文 (zh)",
            Language::En => "Default UI language set to: English (en)",
        }
    }

    /// `qsw lang` 查询当前默认语言的提示。
    pub fn cli_lang_current(self) -> &'static str {
        match self {
            Language::Zh => "当前默认界面语言：中文 (zh)。可通过 `qsw lang en` 切换为英文。",
            Language::En => {
                "Current default UI language: English (en). Run `qsw lang zh` to switch to Chinese."
            }
        }
    }

    /// `qsw update` 开始检查更新的提示。
    pub fn cli_update_checking(self, current: &str, target: Option<&str>) -> String {
        match (self, target) {
            (Language::Zh, None) => {
                format!("正在从 GitHub Releases 检查更新（当前版本 v{current}）...")
            }
            (Language::En, None) => {
                format!("Checking GitHub Releases for updates (current v{current})...")
            }
            (Language::Zh, Some(v)) => {
                format!("正在查询指定版本 {v}（当前版本 v{current}）...")
            }
            (Language::En, Some(v)) => format!("Looking up release {v} (current v{current})..."),
        }
    }

    /// `qsw update` 版本信息三行摘要。
    pub fn cli_update_summary(
        self,
        current: &str,
        tag: &str,
        published: &str,
        html_url: &str,
    ) -> String {
        match self {
            Language::Zh => format!(
                "当前版本 : v{current}\n目标版本 : {tag}{published}\n发布页面 : {html_url}"
            ),
            Language::En => format!(
                "Current  : v{current}\nTarget   : {tag}{published}\nRelease  : {html_url}"
            ),
        }
    }

    /// `qsw update` 当前已是最新版本的提示。
    pub fn cli_update_already_latest(self) -> &'static str {
        match self {
            Language::Zh => "当前已是最新版本（如需强制重装可追加 `--force`）。",
            Language::En => "Already up to date (pass `--force` to reinstall).",
        }
    }

    /// `qsw update` 当前已处于指定目标版本的提示。
    pub fn cli_update_already_target(self, tag: &str) -> String {
        match self {
            Language::Zh => {
                format!("当前已处于目标版本 {tag}（如需强制重装可追加 `--force`）。")
            }
            Language::En => {
                format!("Already running target version {tag} (pass `--force` to reinstall).")
            }
        }
    }

    /// `qsw update --check` 发现新版本时的安装提示。
    pub fn cli_update_available_hint(self, tag: &str) -> String {
        match self {
            Language::Zh => format!("提示: 发现新版本 {tag}，执行 `qsw update` 即可在线更新。"),
            Language::En => {
                format!("Update {tag} is available. Run `qsw update` to install.")
            }
        }
    }

    /// `qsw update --check --version` 指定版本时的安装提示。
    pub fn cli_update_install_version_hint(self, version: &str) -> String {
        match self {
            Language::Zh => format!("提示: 执行 `qsw update --version {version}` 即可下载并安装。"),
            Language::En => {
                format!("Run `qsw update --version {version}` to download and install.")
            }
        }
    }

    /// `qsw update` 在线更新成功提示。
    pub fn cli_update_done(self, tag: &str, path: &str) -> String {
        match self {
            Language::Zh => format!("{} 已更新至 {tag} ({path})", "OK".green().bold()),
            Language::En => format!("{} Updated to {tag} ({path})", "OK".green().bold()),
        }
    }

    /// TUI 内更新成功后的自动重启提示。
    pub fn cli_update_restarting(self) -> &'static str {
        match self {
            Language::Zh => "正在以新版本重新启动…",
            Language::En => "Restarting with the new version…",
        }
    }

    /// `qsw status` 单区域标题行。
    pub fn cli_status_region_title(self, region: Region, env_key: &str) -> String {
        match (self, region) {
            (Language::Zh, Region::China) => format!("=== 国内版 China ({env_key}) ==="),
            (Language::Zh, _) => format!("=== 国际版 Global ({env_key}) ==="),
            (Language::En, Region::China) => format!("=== China (CN) ({env_key}) ==="),
            (Language::En, _) => format!("=== Global ({env_key}) ==="),
        }
    }

    /// `qsw status` 单区域完整文本块。
    #[allow(clippy::too_many_arguments)]
    pub fn cli_status_region_block(
        self,
        region: Region,
        env_key: &str,
        effective_source: &str,
        process_desc: &str,
        user_desc: &str,
        synced: bool,
        cli_bin: &str,
        cli_status: Option<&std::result::Result<serde_json::Value, String>>,
    ) -> String {
        let title = self.cli_status_region_title(region, env_key);
        let mut out = String::new();
        match self {
            Language::Zh => {
                out.push_str(&title);
                out.push('\n');
                out.push_str(&format!("  当前生效认证源 : {effective_source}\n"));
                out.push_str(&format!("  进程级 PAT     : {process_desc}\n"));
                out.push_str(&format!("  User 级 PAT    : {user_desc}\n"));
                out.push_str(if synced {
                    "  同步状态       : 已同步\n"
                } else {
                    "  同步状态       : 未同步\n"
                });
                if let Some(res) = cli_status {
                    match res {
                        Ok(val) => out.push_str(&format!(
                            "  {cli_bin} 状态 : {}\n",
                            serde_json::to_string_pretty(val)
                                .unwrap_or_else(|_| "<unserializable>".to_string())
                        )),
                        Err(e) => out.push_str(&format!("  {cli_bin} 状态 : 失败 ({e})\n")),
                    }
                }
            }
            Language::En => {
                out.push_str(&title);
                out.push('\n');
                out.push_str(&format!("  Effective Auth Source : {effective_source}\n"));
                out.push_str(&format!("  Process Env Token     : {process_desc}\n"));
                out.push_str(&format!("  User Persistent Token : {user_desc}\n"));
                out.push_str(if synced {
                    "  Sync Status           : Synced\n"
                } else {
                    "  Sync Status           : Out of sync\n"
                });
                if let Some(res) = cli_status {
                    match res {
                        Ok(val) => out.push_str(&format!(
                            "  {cli_bin} status      : {}\n",
                            serde_json::to_string_pretty(val)
                                .unwrap_or_else(|_| "<unserializable>".to_string())
                        )),
                        Err(e) => out.push_str(&format!("  {cli_bin} status      : ERROR ({e})\n")),
                    }
                }
            }
        }
        out
    }

    /// `qsw status` 单区域令牌描述（已知账号 / 外部密钥 / 未设置）。
    pub fn cli_status_token_desc(
        self,
        token: Option<&str>,
        account: Option<&str>,
        masked: &str,
    ) -> String {
        match (self, token.is_some(), account) {
            (Language::Zh, true, Some(n)) => format!("{n} ({masked})"),
            (Language::Zh, true, None) => format!("外部密钥 ({masked})"),
            (Language::Zh, false, _) => "<未设置>".to_string(),
            (Language::En, true, Some(n)) => format!("{n} ({masked})"),
            (Language::En, true, None) => format!("external ({masked})"),
            (Language::En, false, _) => "<not set>".to_string(),
        }
    }

    /// `qsw doctor` 配置文件路径检查行。
    pub fn cli_doctor_config_line(self, path: &str, exists: bool) -> String {
        match self {
            Language::Zh => format!("配置文件路径   : {path}（存在: {exists}）"),
            Language::En => format!("Config Path   : {path} (exists: {exists})"),
        }
    }

    /// `qsw doctor` 已保存账号数检查行。
    pub fn cli_doctor_accounts_line(self, count: usize) -> String {
        match self {
            Language::Zh => format!("已保存账号数  : {count}"),
            Language::En => format!("Saved Accounts: {count}"),
        }
    }

    /// `qsw doctor` CLI 二进制定位行。
    pub fn cli_doctor_bin_line(self, label: &str, cli_bin: &str, located: &str) -> String {
        match self {
            Language::Zh => format!("{label} 可执行文件 : {cli_bin} -> {located}"),
            Language::En => format!("{label} Bin  : {cli_bin} -> {located}"),
        }
    }

    /// `qsw doctor` CLI 状态探针行。
    pub fn cli_doctor_probe_line(
        self,
        label: &str,
        version: &str,
        auth_source: &str,
        user: &str,
    ) -> String {
        match self {
            Language::Zh => format!(
                "{label} 状态探针 : 正常 (version={version}, auth_source={auth_source}, user={user})"
            ),
            Language::En => format!(
                "{label} Probe: OK (version={version}, auth_source={auth_source}, user={user})"
            ),
        }
    }

    /// `qsw doctor` CLI 状态探针失败行。
    pub fn cli_doctor_probe_failed(self, label: &str, err: &str) -> String {
        match self {
            Language::Zh => format!("{label} 状态探针 : 失败 ({err})"),
            Language::En => format!("{label} Probe: FAILED ({err})"),
        }
    }

    /// `qsw doctor` CLI 状态探针明确返回未登录（`logged_in: false`）时的提示行。
    ///
    /// 必须与「正常」区分开：CLI 在未登录时仍会以退出码 0 返回 `status -o json`，
    /// 若只检查退出码与 JSON 可解析性，就会把未登录误报为「正常」。
    pub fn cli_doctor_probe_not_logged_in(self, label: &str, version: &str) -> String {
        match self {
            Language::Zh => format!("{label} 状态探针 : 未登录 (version={version})"),
            Language::En => format!("{label} Probe: NOT LOGGED IN (version={version})"),
        }
    }

    /// `qsw doctor` 端点连通性行。
    pub fn cli_doctor_endpoint_line(
        self,
        label: &str,
        base_url: &str,
        result: std::result::Result<u16, String>,
    ) -> String {
        let detail = match result {
            Ok(code) => match self {
                Language::Zh => format!("可达（探针 HTTP {code}）"),
                Language::En => format!("reachable (probe HTTP {code})"),
            },
            Err(e) => match self {
                Language::Zh => format!("不可达（{e}）"),
                Language::En => format!("unreachable ({e})"),
            },
        };
        match self {
            Language::Zh => format!("{label} : {base_url} -> {detail}"),
            Language::En => format!("{label} : {base_url} -> {detail}"),
        }
    }

    /// `qsw doctor` 账号诊断标题行。
    pub fn cli_doctor_account_title(self, name: &str, masked_key: &str) -> String {
        match self {
            Language::Zh => format!("\n账号诊断: '{name}' ({masked_key})"),
            Language::En => format!("\nAccount Diagnostics: '{name}' ({masked_key})"),
        }
    }

    /// `qsw doctor` 单个接口的诊断行。
    pub fn cli_doctor_api_line(
        self,
        method_path: &str,
        status: Option<u16>,
        err: Option<&str>,
    ) -> String {
        match self {
            Language::Zh => {
                format!("    {method_path} -> 状态={status:?} 错误={err:?}")
            }
            Language::En => {
                format!("    {method_path} -> status={status:?} err={err:?}")
            }
        }
    }

    /// `qsw doctor` 原始响应体行。
    pub fn cli_doctor_body_line(self, body: &str) -> String {
        match self {
            Language::Zh => format!("      响应体: {body}"),
            Language::En => format!("      body: {body}"),
        }
    }

    /// 读取 PAT 密钥时的遮罩输入提示。
    pub fn cli_prompt_enter_key(self) -> &'static str {
        match self {
            Language::Zh => "请输入 Qoder PAT 密钥: ",
            Language::En => "Enter Qoder PAT key: ",
        }
    }

    /// `qsw edit --key` 读取新密钥时的遮罩输入提示。
    pub fn cli_prompt_enter_new_key(self) -> &'static str {
        match self {
            Language::Zh => "请输入新的 Qoder PAT 密钥: ",
            Language::En => "Enter new Qoder PAT key: ",
        }
    }

    /// 密钥为空错误。
    pub fn cli_err_key_empty(self) -> &'static str {
        match self {
            Language::Zh => "密钥不能为空",
            Language::En => "Key cannot be empty",
        }
    }

    /// 从 stdin 读取密钥失败的上下文。
    pub fn cli_err_read_key_stdin(self) -> &'static str {
        match self {
            Language::Zh => "从标准输入读取密钥失败",
            Language::En => "Failed reading key from stdin",
        }
    }

    /// 从终端读取密钥失败的上下文。
    pub fn cli_err_read_key_terminal(self) -> &'static str {
        match self {
            Language::Zh => "从终端读取密钥失败",
            Language::En => "Failed reading key from terminal",
        }
    }

    /// 读取导入文件失败的上下文。
    pub fn cli_err_read_import_file(self, file: &str) -> String {
        match self {
            Language::Zh => format!("读取导入文件 {file} 失败"),
            Language::En => format!("Failed reading import file {file}"),
        }
    }

    /// 序列化配置失败的上下文。
    pub fn cli_err_serialize_config(self) -> &'static str {
        match self {
            Language::Zh => "序列化配置失败",
            Language::En => "Failed to serialize config",
        }
    }

    /// 读取配置文件失败的上下文。
    pub fn cli_err_read_config(self, path: &str) -> String {
        match self {
            Language::Zh => format!("读取配置文件 {path} 失败"),
            Language::En => format!("Failed to read config file {path}"),
        }
    }

    /// 配置文件 JSON 非法时的上下文。
    pub fn cli_err_invalid_config_json(self, path: &str) -> String {
        match self {
            Language::Zh => format!("配置文件 {path} 中的 JSON 非法"),
            Language::En => format!("Invalid JSON in config file {path}"),
        }
    }

    /// 配置文件路径本身是目录、或其父路径不是目录时的错误。
    pub fn cli_err_config_path_not_directory(self, path: &str) -> String {
        match self {
            Language::Zh => format!("配置路径 {path} 不可用：目标本身是目录，或其上级路径不是目录"),
            Language::En => format!(
                "Config path {path} is unusable: the target itself is a directory, or a parent path is not a directory"
            ),
        }
    }

    /// 单个账号密钥解密失败时的定位上下文（含配置文件路径与账号名/下标）。
    pub fn cli_err_decrypt_account_key(self, path: &str, account: &str, detail: &str) -> String {
        match self {
            Language::Zh => {
                format!("解密配置文件 {path} 中账号 {account} 的密钥失败：{detail}")
            }
            Language::En => format!(
                "Failed to decrypt the key of account {account} in config file {path}: {detail}"
            ),
        }
    }

    /// 导入内容既不是 JSON 数组也不是合法单对象时的错误。
    pub fn cli_err_import_unsupported_json(self, detail: &str) -> String {
        match self {
            Language::Zh => format!(
                "导入内容不是合法的 JSON 数组或规范对象格式（{detail}）；仅支持 JSON 数组或规范对象格式"
            ),
            Language::En => format!(
                "Import content is not a valid JSON array or well-formed object ({detail}); only a JSON array or a well-formed object is supported"
            ),
        }
    }

    /// 账号名不能为空。
    pub fn cli_err_account_name_empty(self) -> String {
        match self {
            Language::Zh => "账号名称不能为空".to_string(),
            Language::En => "Account name cannot be empty".to_string(),
        }
    }

    /// 账号密钥不能为空。
    pub fn cli_err_account_key_empty(self) -> String {
        match self {
            Language::Zh => "账号密钥不能为空".to_string(),
            Language::En => "Account key cannot be empty".to_string(),
        }
    }

    /// 同名账号已存在（需 `--force` 覆盖）。
    pub fn cli_err_account_already_exists(self, name: &str) -> String {
        match self {
            Language::Zh => format!("账号 '{name}' 已存在（使用 --force 覆盖）"),
            Language::En => format!("Account '{name}' already exists (use --force to overwrite)"),
        }
    }

    /// 密钥已被其他账号占用（需 `--force` 允许重复）。
    pub fn cli_err_key_already_saved(self, name: &str) -> String {
        match self {
            Language::Zh => format!("该密钥已保存在账号 '{name}' 下（使用 --force 允许重复）"),
            Language::En => format!(
                "This key is already saved under account '{name}' (use --force to allow duplicate)"
            ),
        }
    }

    /// 重命名时新名称为空。
    pub fn cli_err_new_account_name_empty(self) -> String {
        match self {
            Language::Zh => "新的账号名称不能为空".to_string(),
            Language::En => "New account name cannot be empty".to_string(),
        }
    }

    /// 重命名时新名称与其他账号冲突。
    pub fn cli_err_rename_conflict(self, name: &str) -> String {
        match self {
            Language::Zh => format!("账号 '{name}' 已存在"),
            Language::En => format!("Account '{name}' already exists"),
        }
    }

    /// 导入条目缺少密钥。
    pub fn cli_err_import_entry_empty_key(self, idx: usize) -> String {
        match self {
            Language::Zh => format!("JSON 条目 #{idx} 的密钥为空"),
            Language::En => format!("JSON entry #{idx} has an empty key"),
        }
    }

    /// 导入条目缺少非空 key 字段。
    pub fn cli_err_import_entry_missing_key(self, idx: usize) -> String {
        match self {
            Language::Zh => format!("JSON 条目 #{idx} 缺少非空的 'key'"),
            Language::En => format!("JSON entry #{idx} is missing a non-empty 'key'"),
        }
    }

    /// 文本行缺少逗号后的密钥。
    pub fn cli_err_import_line_missing_key(self, line: usize) -> String {
        match self {
            Language::Zh => format!("第 {line} 行在 ',' 之后缺少密钥"),
            Language::En => format!("Line {line} is missing a key after ','"),
        }
    }

    /// 文本行在 `=` 之后密钥为空。
    pub fn cli_err_import_line_empty_key(self, line: usize) -> String {
        match self {
            Language::Zh => format!("第 {line} 行在 '=' 之后的密钥为空"),
            Language::En => format!("Line {line} has an empty key after '='"),
        }
    }

    /// 文本行区域取值非法。
    pub fn cli_err_import_line_invalid_region(self, line: usize, detail: &str) -> String {
        match self {
            Language::Zh => format!("第 {line} 行的区域取值非法：{detail}"),
            Language::En => format!("Invalid region on line {line}: {detail}"),
        }
    }

    /// 区域别名无法识别。
    pub fn cli_err_unsupported_region(self, other: &str) -> String {
        match self {
            Language::Zh => format!("不支持的区域 '{other}'（可选 auto、global、cn）"),
            Language::En => format!("Unsupported region '{other}' (expected auto, global, or cn)"),
        }
    }

    /// 解析 JSON 导入数组失败。
    pub fn cli_err_import_json_array_parse(self, detail: &str) -> String {
        match self {
            Language::Zh => format!("解析 JSON 导入数组失败：{detail}"),
            Language::En => format!("Failed to parse JSON import array: {detail}"),
        }
    }

    /// 传入 Windows `.cmd`/`.bat` 批处理脚本的参数含控制字符被安全拦截时的错误提示。
    pub fn runner_err_invalid_batch_args(self, cli_bin: &str, err: &str) -> String {
        match self {
            Language::Zh => format!(
                "启动 '{cli_bin}' 失败：参数包含换行等无法安全传递给 Windows 批处理脚本的控制字符（{err}）"
            ),
            Language::En => format!(
                "Failed to launch '{cli_bin}': arguments contain characters (such as newlines) that cannot be safely passed to a Windows batch script ({err})"
            ),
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

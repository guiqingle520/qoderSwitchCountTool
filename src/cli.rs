//! 命令行参数与子命令定义模块。
//!
//! 基于 `clap` 派生宏定义 `qsw` 的全局选项与全部子命令。
//! 注意：结构体、枚举变体及字段上的 `///` 文档注释会直接被 `clap` 用作 `--help` 帮助输出，请保持原样。

use std::path::PathBuf;

use clap::{Parser, Subcommand};

use crate::env_switch::ShellKind;
use crate::i18n::Language;
use crate::models::{Region, RegionScope, SortBy};

#[derive(Debug, Parser)]
#[command(
    name = "qsw",
    version,
    about = "View Qoder CLI account credits and switch Personal Access Tokens across Global & CN regions"
)]
pub struct Cli {
    /// Override UI language (zh / en)
    #[arg(long, global = true, value_enum)]
    pub lang: Option<Language>,

    #[command(subcommand)]
    pub command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    // === 交互面板与账号列表查询 ===
    /// Launch the interactive terminal dashboard (default when no subcommand is passed)
    Tui,

    /// Export anonymized cached quota totals without making network requests
    Export {
        #[arg(long, value_enum, default_value = "csv")]
        format: crate::usage::ReportFormat,
        /// Write a new file instead of stdout (never overwrites)
        #[arg(short, long)]
        output: Option<PathBuf>,
        #[arg(long, value_enum, default_value_t = RegionScope::All)]
        region: RegionScope,
    },

    /// List configured accounts and check credit balances
    #[command(visible_alias = "list")]
    Ls {
        /// Output masked JSON instead of a table
        #[arg(long)]
        json: bool,

        /// Skip live API requests and show cached data only
        #[arg(long)]
        no_refresh: bool,

        /// Sort accounts by a specific field
        #[arg(long, value_enum, default_value_t = SortBy::Remaining)]
        sort: SortBy,

        /// Only show accounts in this region scope (all / global / cn; `auto` is an alias for all)
        #[arg(long, value_enum, default_value_t = RegionScope::All)]
        region: RegionScope,
    },

    // === 账号管理与批量导入 ===
    /// Add a new Qoder Personal Access Token (PAT) account
    Add {
        /// Alias name for this account (defaults to acc-N if omitted)
        name: Option<String>,

        /// Personal Access Token value (pass `-` to read from stdin, or omit for masked prompt)
        #[arg(long)]
        key: Option<String>,

        /// Account region: auto, global, or cn
        #[arg(long, value_enum, default_value_t = Region::Auto)]
        region: Region,

        /// Optional custom OpenAPI base URL override
        #[arg(long)]
        base_url: Option<String>,

        /// Optional free-text note
        #[arg(long)]
        note: Option<String>,

        /// Skip verifying the key against Qoder OpenAPI on add
        #[arg(long)]
        no_verify: bool,

        /// Overwrite an existing account with the same name or allow duplicate key
        #[arg(long)]
        force: bool,
    },

    /// Batch import accounts from a text or JSON file
    Import {
        /// Path to a .txt/.csv/.json file containing keys
        file: PathBuf,

        /// Default region when entries do not specify one
        #[arg(long, value_enum, default_value_t = Region::Auto)]
        region: Region,

        /// Skip verifying imported keys against Qoder OpenAPI
        #[arg(long)]
        no_verify: bool,

        /// Overwrite existing accounts on name/key collision
        #[arg(long)]
        force: bool,
    },

    /// Remove a saved account
    #[command(visible_aliases = ["remove", "del"])]
    Rm {
        /// Account alias name
        name: String,
    },

    /// Rename a saved account
    Rename {
        /// Existing account alias
        old: String,
        /// New account alias
        new: String,
    },

    /// Edit an existing account's key, region, endpoint, or note
    Edit {
        /// Account alias name
        name: String,

        /// Replace the stored key (pass `-` for stdin)
        #[arg(long)]
        key: Option<String>,

        /// Change configured region
        #[arg(long, value_enum)]
        region: Option<Region>,

        /// Set a custom OpenAPI base URL override
        #[arg(long)]
        base_url: Option<String>,

        /// Clear any custom OpenAPI base URL override
        #[arg(long)]
        clear_base_url: bool,

        /// Set or replace note (pass empty string to clear)
        #[arg(long)]
        note: Option<String>,
    },

    // === 账号切换与启动 qodercli ===
    /// Switch global User QODER_PERSONAL_ACCESS_TOKEN to an account
    #[command(visible_alias = "switch")]
    Use {
        /// Account alias name (omit when using --best)
        name: Option<String>,

        /// Automatically pick the healthy account with the highest remaining credits
        #[arg(long)]
        best: bool,

        /// Restrict --best picking to this region scope (all / global / cn; `auto` is an alias for all)
        #[arg(long, value_enum, default_value_t = RegionScope::All)]
        region: RegionScope,
    },

    /// Shortcut for `qsw use --best`
    Auto {
        /// Restrict best-account picking to this region scope (all / global / cn; `auto` is an alias for all)
        #[arg(long, value_enum, default_value_t = RegionScope::All)]
        region: RegionScope,
    },

    /// Clear global User QODER_PERSONAL_ACCESS_TOKEN (revert to browser login)
    #[command(visible_alias = "logout")]
    Clear {
        /// Which region tokens to clear (all clears both Global and CN tokens)
        #[arg(long, value_enum, default_value_t = RegionScope::All)]
        region: RegionScope,
    },

    /// Launch Qoder CLI without altering global env
    Run {
        /// Account alias name (omit when using --best, --browser, or --user)
        name: Option<String>,

        /// Automatically pick the account with the highest remaining credits
        #[arg(long)]
        best: bool,

        /// Run qodercli without QODER_PERSONAL_ACCESS_TOKEN (local browser auth)
        #[arg(long)]
        browser: bool,

        /// Use the current Windows User PAT for one region, or local browser login if it is unset
        #[arg(long, conflicts_with_all = ["name", "best", "browser"])]
        user: bool,

        /// Target region when using --user, --browser, or filtering --best
        #[arg(long, value_enum, default_value_t = Region::Auto)]
        region: Region,

        /// Working directory to launch qodercli in
        #[arg(short = 'd', long, alias = "cwd")]
        dir: Option<PathBuf>,

        /// Open the system folder picker dialog to choose the working directory
        #[arg(long)]
        pick: bool,

        /// Extra arguments passed directly to qodercli after `--`
        #[arg(last = true)]
        args: Vec<String>,
    },

    // === Shell 集成与环境状态诊断 ===
    /// Print shell statement to set/clear QODER_PERSONAL_ACCESS_TOKEN in the current shell
    Env {
        /// Account alias name (omit when using --clear)
        name: Option<String>,

        /// Print unset/clear command instead of setting a key
        #[arg(long)]
        clear: bool,

        /// Target region scope when clearing or syncing User PATs (all covers Global and CN)
        #[arg(long, value_enum, default_value_t = RegionScope::All)]
        region: RegionScope,

        /// Target shell syntax
        #[arg(long, value_enum, default_value_t = ShellKind::default())]
        shell: ShellKind,
    },

    /// Generate or install shell integration so `qsw` updates the current shell immediately
    Init {
        /// Shell type
        #[arg(value_enum)]
        shell: ShellKind,

        /// Write wrapper block into PowerShell user profile idempotently
        #[arg(long)]
        install: bool,

        /// Custom profile file path when using --install
        #[arg(long)]
        profile_path: Option<PathBuf>,
    },

    /// Show currently active QODER_PERSONAL_ACCESS_TOKEN and env sync status
    #[command(visible_alias = "current")]
    Status {
        /// Also invoke `qodercli status -o json` to verify CLI identity
        #[arg(long)]
        verify_cli: bool,

        /// Output JSON status summary
        #[arg(long)]
        json: bool,
    },

    /// Diagnose qodercli binary, OpenAPI reachability, and redacted API payloads
    Doctor {
        /// Optional account alias to run authenticated endpoint diagnostics
        name: Option<String>,

        /// Print redacted raw JSON responses from exchange, quota/usage, and userinfo
        #[arg(long)]
        raw: bool,
    },

    // === 界面语言设置 ===
    /// Get or persist default UI language (`zh` / `en`)
    Lang {
        /// Language to save (`zh` or `en`); omit to show current language
        #[arg(value_enum)]
        language: Option<Language>,
    },

    // === 在线版本检测与自更新 ===
    /// Check for updates or self-update qsw from GitHub Releases
    #[command(visible_alias = "upgrade")]
    Update {
        /// Only check whether a newer release is available without installing
        #[arg(long)]
        check: bool,

        /// Install a specific release tag (e.g., v0.2.0)
        #[arg(long)]
        version: Option<String>,

        /// Re-download and reinstall even if already on the target version
        #[arg(long)]
        force: bool,
    },
}

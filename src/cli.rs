use std::path::PathBuf;

use clap::{Parser, Subcommand};

use crate::env_switch::ShellKind;
use crate::i18n::Language;
use crate::models::{Region, SortBy};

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
    /// Launch the interactive terminal dashboard (default when no subcommand is passed)
    Tui,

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
    },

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

    /// Switch global User QODER_PERSONAL_ACCESS_TOKEN to an account
    #[command(visible_alias = "switch")]
    Use {
        /// Account alias name (omit when using --best)
        name: Option<String>,

        /// Automatically pick the healthy account with the highest remaining credits
        #[arg(long)]
        best: bool,
    },

    /// Shortcut for `qsw use --best`
    Auto,

    /// Clear global User QODER_PERSONAL_ACCESS_TOKEN (revert to browser login)
    #[command(visible_alias = "logout")]
    Clear,

    /// Launch qodercli using a specific account without altering global env
    Run {
        /// Account alias name (omit when using --best or --browser)
        name: Option<String>,

        /// Automatically pick the account with the highest remaining credits
        #[arg(long)]
        best: bool,

        /// Run qodercli without QODER_PERSONAL_ACCESS_TOKEN (local browser auth)
        #[arg(long)]
        browser: bool,

        /// Extra arguments passed directly to qodercli after `--`
        #[arg(last = true)]
        args: Vec<String>,
    },

    /// Print shell statement to set/clear QODER_PERSONAL_ACCESS_TOKEN in the current shell
    Env {
        /// Account alias name (omit when using --clear)
        name: Option<String>,

        /// Print unset/clear command instead of setting a key
        #[arg(long)]
        clear: bool,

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

    /// Get or persist default UI language (`zh` / `en`)
    Lang {
        /// Language to save (`zh` or `en`); omit to show current language
        #[arg(value_enum)]
        language: Option<Language>,
    },
}

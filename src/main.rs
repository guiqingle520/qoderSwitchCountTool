//! `qsw` 程序入口与 CLI 子命令分发模块。
//!
//! 负责初始化全局配置与双语环境、解析命令行参数并调度 TUI 面板或各个 CLI 子命令处理器。

mod api;
mod cli;
mod env_switch;
mod format;
mod i18n;
mod models;
mod runner;
mod store;
mod tui;
mod updater;

use std::io::{self, Read};
use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use chrono::Utc;
use clap::Parser;
use owo_colors::OwoColorize;
use serde_json::json;

use crate::api::{AccountFetchResult, QoderClient};
use crate::cli::{Cli, Commands};
use crate::env_switch::{
    clear_user_persistent_token, format_env_snippet, init_script, install_powershell_profile,
    read_process_token, read_user_persistent_token, set_user_persistent_token, ShellKind,
};
use crate::format::{
    format_credits, render_accounts_json, render_accounts_table,
};
use crate::i18n::Language;
use crate::models::{
    pick_best_account, sort_snapshots, AccountRecord, AccountSnapshot, AppConfig, FetchState,
    Region, SortBy,
};
use crate::runner::{
    default_launch_dir, locate_cli_binary, pick_directory_native, query_qodercli_status,
    resolve_cli_bin, run_qodercli, validate_working_dir,
};
use crate::store::{
    add_account, config_path, find_account, find_account_mut, find_by_key, load_config, mask_key,
    next_default_name, parse_import_content, remove_account, rename_account, save_config,
};
use crate::tui::{run_tui, TuiExitAction};
use crate::updater::{
    cached_available_update, check_for_update_background, check_update, cleanup_old_binary,
    download_and_install_update, CURRENT_VERSION,
};

// 程序异步入口：统一捕获运行错误并以红色前缀打印到标准错误后退出
#[tokio::main]
async fn main() {
    if let Err(err) = run().await {
        eprintln!("{} {err:#}", "Error:".red().bold());
        std::process::exit(1);
    }
}

// 解析 CLI、确定生效语言并分发至对应子命令
async fn run() -> Result<()> {
    // 清理上次 Windows 在线更新可能残留的 `.old` 备份二进制
    cleanup_old_binary();

    let cli = Cli::parse();
    let mut cfg = load_config()?;
    // 界面语言生效优先级：`--lang` 参数 > `QSW_LANG` 环境变量 > 配置文件持久化语言
    let lang = cli
        .lang
        .or_else(Language::from_env)
        .unwrap_or(cfg.settings.language);
    let client = QoderClient::new(cfg.settings.timeout_secs)?;

    // 未指定子命令时默认启动交互式 TUI 面板
    match cli.command.unwrap_or(Commands::Tui) {
        Commands::Tui => {
            let action = run_tui(cfg.clone(), client, lang).await?;
            match action {
                TuiExitAction::Quit => {}
                // 若用户在 TUI 中按下 `x` 并确认启动目录，则在完全释放终端后于目标目录下启动对应账号的 qodercli
                TuiExitAction::RunAccount {
                    account,
                    working_dir,
                } => {
                    // 重新加载一次配置，确保感知到 TUI 运行期间修改的设置与最近目录历史
                    let mut latest_cfg = load_config().unwrap_or(cfg);
                    latest_cfg.settings.record_recent_dir(&working_dir);
                    let _ = save_config(&latest_cfg);
                    let cli_bin =
                        resolve_cli_bin(&latest_cfg.settings, account.effective_region());
                    match lang {
                        Language::Zh => println!(
                            "正在目录 {} 中以账号 '{}' 启动 {}...",
                            working_dir.display(),
                            account.name,
                            cli_bin
                        ),
                        Language::En => println!(
                            "Launching {} with account '{}' in {}...",
                            cli_bin,
                            account.name,
                            working_dir.display()
                        ),
                    }
                    let code = run_qodercli(
                        &cli_bin,
                        Some(&account.key),
                        Some(&working_dir),
                        &[],
                    )?;
                    if code != 0 {
                        std::process::exit(code);
                    }
                }
                // 若用户在 TUI 中按 `u` 确认升级，退出面板后在标准终端中展示更新进度并替换自身
                TuiExitAction::Update => {
                    handle_update(&cfg, false, None, false, lang).await?;
                }
            }
        }
        Commands::Ls {
            json,
            no_refresh,
            sort,
        } => {
            handle_ls(&mut cfg, &client, json, no_refresh, sort, lang).await?;
        }
        Commands::Add {
            name,
            key,
            region,
            base_url,
            note,
            no_verify,
            force,
        } => {
            handle_add(
                &mut cfg, &client, name, key, region, base_url, note, no_verify, force,
            )
            .await?;
        }
        Commands::Import {
            file,
            region,
            no_verify,
            force,
        } => {
            handle_import(&mut cfg, &client, &file, region, no_verify, force).await?;
        }
        Commands::Rm { name } => {
            let removed = remove_account(&mut cfg, &name)?;
            save_config(&cfg)?;
            println!(
                "Removed account '{}' ({}).",
                removed.name,
                mask_key(&removed.key)
            );
        }
        Commands::Rename { old, new } => {
            rename_account(&mut cfg, &old, &new)?;
            save_config(&cfg)?;
            println!("Renamed account '{old}' -> '{new}'.");
        }
        Commands::Edit {
            name,
            key,
            region,
            base_url,
            clear_base_url,
            note,
        } => {
            handle_edit(&mut cfg, &name, key, region, base_url, clear_base_url, note)?;
        }
        Commands::Use { name, best } => {
            handle_use(&mut cfg, &client, name, best).await?;
        }
        Commands::Auto => {
            handle_use(&mut cfg, &client, None, true).await?;
        }
        Commands::Clear => {
            clear_user_persistent_token()?;
            println!("Cleared global User QODER_PERSONAL_ACCESS_TOKEN (reverted to local browser auth).");
            if read_process_token().is_some() {
                println!(
                    "Note: current shell still has QODER_PERSONAL_ACCESS_TOKEN set. Run `Remove-Item Env:QODER_PERSONAL_ACCESS_TOKEN` or open a new shell."
                );
            }
        }
        Commands::Run {
            name,
            best,
            browser,
            dir,
            pick,
            args,
        } => {
            handle_run(&mut cfg, &client, name, best, browser, dir, pick, args, lang).await?;
        }
        Commands::Env { name, clear, shell } => {
            handle_env(&cfg, name, clear, shell)?;
        }
        Commands::Init {
            shell,
            install,
            profile_path,
        } => {
            handle_init(shell, install, profile_path)?;
        }
        Commands::Status { verify_cli, json } => {
            handle_status(&cfg, verify_cli, json, lang)?;
        }
        Commands::Doctor { name, raw } => {
            handle_doctor(&cfg, &client, name, raw).await?;
        }
        Commands::Lang { language } => {
            handle_lang(&mut cfg, language)?;
        }
        Commands::Update {
            check,
            version,
            force,
        } => {
            handle_update(&cfg, check, version, force, lang).await?;
        }
    }

    Ok(())
}

// 按需并发刷新所有账号快照；仅当探测到区域变更或请求成功更新了缓存时才回写配置文件
async fn refresh_snapshots(
    cfg: &mut AppConfig,
    client: &QoderClient,
    do_refresh: bool,
) -> Result<Vec<AccountSnapshot>> {
    let process_token = read_process_token();
    let user_token = read_user_persistent_token().ok().flatten();

    // 开启 `--no-refresh` 或当前无账号时直接基于本地缓存构造快照
    if !do_refresh || cfg.accounts.is_empty() {
        return Ok(cfg
            .accounts
            .iter()
            .cloned()
            .map(|a| {
                AccountSnapshot::from_record(a, process_token.as_deref(), user_token.as_deref())
            })
            .collect());
    }

    let results = client.fetch_all_accounts(&cfg.accounts).await;
    let now = Utc::now();
    let mut snapshots = Vec::with_capacity(cfg.accounts.len());
    let mut dirty = false;

    for (acc, res) in cfg.accounts.iter_mut().zip(results) {
        if let Some(reg) = res.detected_region {
            if acc.detected_region != Some(reg) {
                acc.detected_region = Some(reg);
                dirty = true;
            }
        }
        let state = match res.outcome {
            Ok((quota, profile)) => {
                acc.cached_quota = Some(quota);
                if let Some(p) = profile {
                    acc.cached_profile = Some(p);
                }
                acc.last_checked_at = Some(now);
                dirty = true;
                FetchState::Ok
            }
            Err(err) => FetchState::Err(err),
        };
        let mut snap = AccountSnapshot::from_record(
            acc.clone(),
            process_token.as_deref(),
            user_token.as_deref(),
        );
        snap.state = state;
        snapshots.push(snap);
    }

    if dirty {
        save_config(cfg)?;
    }

    Ok(snapshots)
}

// 处理 `qsw ls`：刷新（可选）、排序并输出 JSON 或彩色表格
async fn handle_ls(
    cfg: &mut AppConfig,
    client: &QoderClient,
    json: bool,
    no_refresh: bool,
    sort: SortBy,
    lang: Language,
) -> Result<()> {
    let process_token = read_process_token();
    let user_token = read_user_persistent_token().ok().flatten();
    let has_process_override = process_token.is_some();

    let (mut snapshots, update_hint) = if json {
        (refresh_snapshots(cfg, client, !no_refresh).await?, None)
    } else if no_refresh {
        (
            refresh_snapshots(cfg, client, false).await?,
            cached_available_update(),
        )
    } else {
        // 表格展示模式下并发执行账号积分刷新与静默版本检测（受 12 小时缓存节流与 `QSW_NO_UPDATE_CHECK` 控制）
        let (snaps_res, hint) = tokio::join!(
            refresh_snapshots(cfg, client, true),
            check_for_update_background(3, false)
        );
        (snaps_res?, hint)
    };
    sort_snapshots(&mut snapshots, sort);

    if json {
        println!("{}", render_accounts_json(&snapshots, has_process_override)?);
        return Ok(());
    }

    if snapshots.is_empty() {
        match lang {
            Language::Zh => println!(
                "暂未配置任何 Qoder 账号。\n添加账号: qsw add <别名> --key <PAT>\n批量导入: qsw import keys.txt"
            ),
            Language::En => println!(
                "No Qoder accounts configured yet.\nAdd one with: qsw add <name> --key <PAT>\nOr import a file: qsw import keys.txt"
            ),
        }
        if let Some(upd) = update_hint {
            print!("{}", lang.ls_update_notice(&upd.latest_tag, CURRENT_VERSION));
        }
        return Ok(());
    }

    let cfg_path_str = config_path()?.display().to_string();
    print!(
        "{}",
        render_accounts_table(
            &snapshots,
            has_process_override,
            user_token.as_deref(),
            process_token.as_deref(),
            &cfg_path_str,
            lang
        )
    );
    if let Some(upd) = update_hint {
        print!("{}", lang.ls_update_notice(&upd.latest_tag, CURRENT_VERSION));
    }
    Ok(())
}

// 从 stdin（`--key -`）、命令行参数或无回显交互输入读取 PAT 密钥
fn read_key_from_input(key_arg: Option<String>, prompt: &str) -> Result<String> {
    let raw = match key_arg.as_deref() {
        Some("-") => {
            let mut buf = String::new();
            io::stdin()
                .read_to_string(&mut buf)
                .context("Failed reading key from stdin")?;
            buf
        }
        Some(k) => k.to_string(),
        None => rpassword::prompt_password(prompt).context("Failed reading key from terminal")?,
    };
    let trimmed = raw.trim().to_string();
    if trimmed.is_empty() {
        bail!("Key cannot be empty");
    }
    Ok(trimmed)
}

// 处理 `qsw add`：读取密钥、按需联网校验并保存到本地配置
#[allow(clippy::too_many_arguments)]
async fn handle_add(
    cfg: &mut AppConfig,
    client: &QoderClient,
    name: Option<String>,
    key: Option<String>,
    region: Region,
    base_url: Option<String>,
    note: Option<String>,
    no_verify: bool,
    force: bool,
) -> Result<()> {
    let resolved_key = read_key_from_input(key, "Enter Qoder PAT key: ")?;
    let resolved_name = name
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| next_default_name(cfg));

    let mut record = AccountRecord {
        name: resolved_name.clone(),
        key: resolved_key,
        region,
        detected_region: None,
        base_url: base_url.map(|u| u.trim().to_string()).filter(|u| !u.is_empty()),
        note: note.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()),
        added_at: Utc::now(),
        cached_profile: None,
        cached_quota: None,
        last_checked_at: None,
    };

    if !no_verify {
        let res = client.fetch_account(&record).await;
        apply_fetch_to_record(&mut record, res).context(
            "Key verification failed (pass --no-verify to save offline anyway)",
        )?;
    }

    add_account(cfg, record.clone(), force)?;
    save_config(cfg)?;

    let rem_str = record
        .cached_quota
        .as_ref()
        .map(|q| format!(" | Remaining: {} credits", format_credits(q.total_remaining())))
        .unwrap_or_default();
    println!(
        "Saved account '{}' ({}) [{}]{}",
        record.name,
        mask_key(&record.key),
        record.effective_region().short_tag(),
        rem_str
    );
    Ok(())
}

// 将单次拉取结果回填到账号记录（含探测区域、缓存额度、用户资料及检查时间）
fn apply_fetch_to_record(record: &mut AccountRecord, res: AccountFetchResult) -> Result<()> {
    if let Some(reg) = res.detected_region {
        record.detected_region = Some(reg);
    }
    match res.outcome {
        Ok((quota, profile)) => {
            record.cached_quota = Some(quota);
            if let Some(p) = profile {
                record.cached_profile = Some(p);
            }
            record.last_checked_at = Some(Utc::now());
            Ok(())
        }
        Err(err) => bail!("{err}"),
    }
}

// 处理 `qsw import`：解析文件后先在临时配置中预校验去重，再按需并发验证导入
async fn handle_import(
    cfg: &mut AppConfig,
    client: &QoderClient,
    file: &PathBuf,
    default_region: Region,
    no_verify: bool,
    force: bool,
) -> Result<()> {
    let content = std::fs::read_to_string(file)
        .with_context(|| format!("Failed reading import file {}", file.display()))?;
    let entries = parse_import_content(&content)?;
    if entries.is_empty() {
        println!("No entries found in {}", file.display());
        return Ok(());
    }

    // 使用 `temp_cfg` 副本预演重名、重复密钥检查和 `acc-N` 自动编号，避免校验阶段污染主配置
    let mut staged = Vec::with_capacity(entries.len());
    let mut temp_cfg = cfg.clone();

    for entry in entries {
        let name = entry
            .name
            .unwrap_or_else(|| next_default_name(&temp_cfg));
        let rec = AccountRecord {
            name: name.clone(),
            key: entry.key,
            region: entry.region.unwrap_or(default_region),
            detected_region: None,
            base_url: None,
            note: entry.note,
            added_at: Utc::now(),
            cached_profile: None,
            cached_quota: None,
            last_checked_at: None,
        };
        if let Err(e) = add_account(&mut temp_cfg, rec.clone(), force) {
            eprintln!("Skip '{}': {e}", rec.name);
            continue;
        }
        staged.push(rec);
    }

    if staged.is_empty() {
        bail!("No new valid entries to import.");
    }

    let mut imported = 0usize;
    let mut failed = 0usize;

    if no_verify {
        for rec in staged {
            add_account(cfg, rec, force)?;
            imported += 1;
        }
    } else {
        let results = client.fetch_all_accounts(&staged).await;
        for (mut rec, res) in staged.into_iter().zip(results) {
            match apply_fetch_to_record(&mut rec, res) {
                Ok(()) => {
                    let rem = rec
                        .cached_quota
                        .as_ref()
                        .map(|q| format_credits(q.total_remaining()))
                        .unwrap_or_else(|| "-".to_string());
                    println!(
                        "  {} {} [{}] ({} credits remaining)",
                        "OK".green().bold(),
                        rec.name,
                        rec.effective_region().short_tag(),
                        rem
                    );
                    add_account(cfg, rec, force)?;
                    imported += 1;
                }
                Err(err) => {
                    eprintln!("  {} {} ({err})", "FAIL".red().bold(), rec.name);
                    failed += 1;
                }
            }
        }
    }

    save_config(cfg)?;
    println!("Imported {imported} account(s), failed/skipped {failed}.");
    Ok(())
}

// 处理 `qsw edit`：更新指定账号字段；若变更密钥/区域/自定义地址则清空旧缓存
fn handle_edit(
    cfg: &mut AppConfig,
    name: &str,
    key: Option<String>,
    region: Option<Region>,
    base_url: Option<String>,
    clear_base_url: bool,
    note: Option<String>,
) -> Result<()> {
    let resolved_key = match key {
        Some(k) => Some(read_key_from_input(Some(k), "Enter new Qoder PAT key: ")?),
        None => None,
    };

    let acc = find_account_mut(cfg, name)
        .with_context(|| format!("Account '{name}' not found"))?;

    // 仅修改备注时保留现有额度缓存；变更认证或端点相关字段时则失效旧缓存以免展示过期信息
    let mut clear_cache = false;
    if let Some(new_key) = resolved_key {
        acc.key = new_key;
        clear_cache = true;
    }
    if let Some(reg) = region {
        acc.region = reg;
        acc.detected_region = None;
        clear_cache = true;
    }
    if clear_base_url {
        acc.base_url = None;
        clear_cache = true;
    } else if let Some(url) = base_url {
        let t = url.trim().to_string();
        acc.base_url = (!t.is_empty()).then_some(t);
        clear_cache = true;
    }
    if let Some(n) = note {
        let t = n.trim().to_string();
        acc.note = (!t.is_empty()).then_some(t);
    }

    if clear_cache {
        acc.cached_quota = None;
        acc.cached_profile = None;
        acc.last_checked_at = None;
    }

    let display_name = acc.name.clone();
    save_config(cfg)?;
    println!("Updated account '{display_name}'.");
    Ok(())
}

// 处理 `qsw use` / `qsw auto`：将指定或积分最多的健康账号写入 User 级持久化环境变量
async fn handle_use(
    cfg: &mut AppConfig,
    client: &QoderClient,
    name: Option<String>,
    best: bool,
) -> Result<()> {
    let (target_name, target_key, extra_info) = if best {
        if cfg.accounts.is_empty() {
            bail!("No accounts configured. Add one first with `qsw add`.");
        }
        let snapshots = refresh_snapshots(cfg, client, true).await?;
        let winner = pick_best_account(&snapshots)
            .context("No healthy non-exceeded account with remaining credits found")?;
        (
            winner.account.name.clone(),
            winner.account.key.clone(),
            format!(" ({} credits remaining)", format_credits(winner.remaining_credits())),
        )
    } else if let Some(n) = name {
        let acc = find_account(cfg, &n)
            .with_context(|| format!("Account '{n}' not found"))?;
        (acc.name.clone(), acc.key.clone(), String::new())
    } else {
        bail!("Specify an account name or pass `--best` (or use `qsw auto`).");
    };

    set_user_persistent_token(&target_key)?;
    println!(
        "Switched global User QODER_PERSONAL_ACCESS_TOKEN -> '{}' ({}){}",
        target_name,
        mask_key(&target_key),
        extra_info
    );

    if read_process_token().as_deref() != Some(target_key.as_str()) {
        println!(
            "Tip: to apply in the current PowerShell session right now, run:\n  {}",
            format_env_snippet(Some(&target_key), ShellKind::PowerShell)
        );
        println!("Or install auto-sync once via: qsw init powershell --install");
    }

    Ok(())
}

// 处理 `qsw run`：不改动全局环境变量，按需选定账号或浏览器模式以及工作目录单次启动 `qodercli` 并透传退出码
#[allow(clippy::too_many_arguments)]
async fn handle_run(
    cfg: &mut AppConfig,
    client: &QoderClient,
    name: Option<String>,
    best: bool,
    browser: bool,
    dir: Option<PathBuf>,
    pick: bool,
    args: Vec<String>,
    lang: Language,
) -> Result<()> {
    let working_dir = if pick {
        let initial = default_launch_dir(&cfg.settings);
        let Some(picked) = pick_directory_native(Some(&initial), lang.picker_prompt())? else {
            match lang {
                Language::Zh => println!("已取消目录选择，未启动 qodercli。"),
                Language::En => println!("Folder selection cancelled; qodercli not launched."),
            }
            return Ok(());
        };
        Some(validate_working_dir(&picked.to_string_lossy())?)
    } else if let Some(d) = dir {
        Some(validate_working_dir(&d.to_string_lossy())?)
    } else {
        None
    };

    if let Some(ref wd) = working_dir {
        cfg.settings.record_recent_dir(wd);
        let _ = save_config(cfg);
    }

    if browser {
        // `--browser` 模式下传入 `None`，在子进程中清除 PAT 以使用本地浏览器登录态
        let cli_bin = resolve_cli_bin(&cfg.settings, Region::Auto);
        if let Some(ref wd) = working_dir {
            match lang {
                Language::Zh => println!("正在目录 {} 中以本地浏览器登录启动 {}...", wd.display(), cli_bin),
                Language::En => println!("Launching {} with local browser auth in {}...", cli_bin, wd.display()),
            }
        }
        let code = run_qodercli(&cli_bin, None, working_dir.as_deref(), &args)?;
        if code != 0 {
            std::process::exit(code);
        }
        return Ok(());
    }

    let (cli_bin, key) = if best {
        if cfg.accounts.is_empty() {
            bail!("No accounts configured. Add one first with `qsw add`.");
        }
        let snapshots = refresh_snapshots(cfg, client, true).await?;
        let winner = pick_best_account(&snapshots)
            .context("No healthy non-exceeded account with remaining credits found")?;
        let bin = resolve_cli_bin(&cfg.settings, winner.account.effective_region());
        match (lang, working_dir.as_ref()) {
            (Language::Zh, Some(wd)) => println!(
                "正在目录 {} 中以剩余积分最多账号 '{}'（{} 积分）启动 {}...",
                wd.display(),
                winner.account.name,
                format_credits(winner.remaining_credits()),
                bin
            ),
            (Language::En, Some(wd)) => println!(
                "Launching {bin} with best account '{}' ({} credits remaining) in {}...",
                winner.account.name,
                format_credits(winner.remaining_credits()),
                wd.display()
            ),
            (_, None) => println!(
                "Launching {bin} with best account '{}' ({} credits remaining)...",
                winner.account.name,
                format_credits(winner.remaining_credits())
            ),
        }
        (bin, winner.account.key.clone())
    } else if let Some(n) = name {
        let acc = find_account(cfg, &n)
            .with_context(|| format!("Account '{n}' not found"))?;
        let bin = resolve_cli_bin(&cfg.settings, acc.effective_region());
        if let Some(ref wd) = working_dir {
            match lang {
                Language::Zh => println!("正在目录 {} 中以账号 '{}' 启动 {}...", wd.display(), acc.name, bin),
                Language::En => println!("Launching {bin} with account '{}' in {}...", acc.name, wd.display()),
            }
        }
        (bin, acc.key.clone())
    } else {
        bail!("Specify an account name, `--best`, or `--browser`.");
    };

    let code = run_qodercli(&cli_bin, Some(&key), working_dir.as_deref(), &args)?;
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

// 处理 `qsw env`：输出供当前 Shell 求值的环境变量设置或清除语句
fn handle_env(
    cfg: &AppConfig,
    name: Option<String>,
    clear: bool,
    shell: ShellKind,
) -> Result<()> {
    if clear {
        println!("{}", format_env_snippet(None, shell));
        return Ok(());
    }

    if let Some(n) = name {
        let acc = find_account(cfg, &n)
            .with_context(|| format!("Account '{n}' not found"))?;
        println!("{}", format_env_snippet(Some(&acc.key), shell));
        return Ok(());
    }

    // 未传别名且未传 `--clear` 时，读取当前 User 级持久令牌用于同步到本终端会话
    let user_tok = read_user_persistent_token().ok().flatten();
    println!("{}", format_env_snippet(user_tok.as_deref(), shell));
    Ok(())
}

// 处理 `qsw init`：打印 Shell 包装脚本或向 PowerShell Profile 写入同步包装函数
fn handle_init(shell: ShellKind, install: bool, profile_path: Option<PathBuf>) -> Result<()> {
    let exe_path = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("qsw"));
    if install {
        if shell != ShellKind::PowerShell {
            bail!("`--install` is only supported for PowerShell profiles; run `qsw init {shell:?}` and source the output in your shell rc.");
        }
        let updated = install_powershell_profile(&exe_path, profile_path.as_deref())?;
        for path in updated {
            println!("Installed qsw shell wrapper into: {}", path.display());
        }
        println!("Reload your profile with `. $PROFILE` or restart PowerShell to activate.");
        return Ok(());
    }

    println!("{}", init_script(shell, &exe_path));
    Ok(())
}

// 处理 `qsw lang`：查看或持久化默认界面显示语言
fn handle_lang(cfg: &mut AppConfig, language: Option<Language>) -> Result<()> {
    match language {
        Some(new_lang) => {
            cfg.settings.language = new_lang;
            save_config(cfg)?;
            match new_lang {
                Language::Zh => println!("已将默认界面语言切换为：中文 (zh)"),
                Language::En => println!("Default UI language set to: English (en)"),
            }
        }
        None => {
            let current = cfg.settings.language;
            match current {
                Language::Zh => println!("当前默认界面语言：中文 (zh)。可通过 `qsw lang en` 切换为英文。"),
                Language::En => println!("Current default UI language: English (en). Run `qsw lang zh` to switch to Chinese."),
            }
        }
    }
    Ok(())
}

// 处理 `qsw update`：检查 GitHub 最新版本（或指定 tag），并按需下载校验后原地替换可执行文件
async fn handle_update(
    cfg: &AppConfig,
    check_only: bool,
    version: Option<String>,
    force: bool,
    lang: Language,
) -> Result<()> {
    match (lang, version.as_deref()) {
        (Language::Zh, None) => println!("正在从 GitHub Releases 检查更新（当前版本 v{CURRENT_VERSION}）..."),
        (Language::En, None) => println!("Checking GitHub Releases for updates (current v{CURRENT_VERSION})..."),
        (Language::Zh, Some(v)) => println!("正在查询指定版本 {v}（当前版本 v{CURRENT_VERSION}）..."),
        (Language::En, Some(v)) => println!("Looking up release {v} (current v{CURRENT_VERSION})..."),
    }

    let res = check_update(version.as_deref(), cfg.settings.timeout_secs).await?;
    let published = res
        .release
        .published_at
        .as_deref()
        .map(|s| format!(" ({s})"))
        .unwrap_or_default();

    match lang {
        Language::Zh => {
            println!("当前版本 : v{}", res.current_version);
            println!("目标版本 : {}{}", res.release.tag_name, published);
            println!("发布页面 : {}", res.release.html_url);
        }
        Language::En => {
            println!("Current  : v{}", res.current_version);
            println!("Target   : {}{}", res.release.tag_name, published);
            println!("Release  : {}", res.release.html_url);
        }
    }

    if version.is_none() && !res.has_update && !force {
        match lang {
            Language::Zh => println!("当前已是最新版本（如需强制重装可追加 `--force`）。"),
            Language::En => println!("Already up to date (pass `--force` to reinstall)."),
        }
        return Ok(());
    }

    if version.is_some() && res.release.version == CURRENT_VERSION && !force {
        match lang {
            Language::Zh => println!(
                "当前已处于目标版本 {}（如需强制重装可追加 `--force`）。",
                res.release.tag_name
            ),
            Language::En => println!(
                "Already running target version {} (pass `--force` to reinstall).",
                res.release.tag_name
            ),
        }
        return Ok(());
    }

    // 展示精简版发布说明，避免控制台刷屏
    let note_lines: Vec<&str> = res
        .release
        .body
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .take(12)
        .collect();
    if !note_lines.is_empty() {
        println!();
        for line in note_lines {
            println!("  {line}");
        }
        println!();
    }

    if check_only {
        match lang {
            Language::Zh => {
                if let Some(v) = version.as_deref() {
                    println!("提示: 执行 `qsw update --version {v}` 即可下载并安装。");
                } else {
                    println!("提示: 发现新版本 {}，执行 `qsw update` 即可在线更新。", res.release.tag_name);
                }
            }
            Language::En => {
                if let Some(v) = version.as_deref() {
                    println!("Run `qsw update --version {v}` to download and install.");
                } else {
                    println!("Update {} is available. Run `qsw update` to install.", res.release.tag_name);
                }
            }
        }
        return Ok(());
    }

    let installed_path =
        download_and_install_update(&res.release, cfg.settings.timeout_secs, lang).await?;
    match lang {
        Language::Zh => println!(
            "{} 已更新至 {} ({})",
            "OK".green().bold(),
            res.release.tag_name,
            installed_path.display()
        ),
        Language::En => println!(
            "{} Updated to {} ({})",
            "OK".green().bold(),
            res.release.tag_name,
            installed_path.display()
        ),
    }

    Ok(())
}

// 处理 `qsw status`：汇总当前生效认证源优先级（process_env > user_env > local_browser）与环境变量同步状态
fn handle_status(cfg: &AppConfig, verify_cli: bool, json_out: bool, lang: Language) -> Result<()> {
    let process_token = read_process_token();
    let user_token = read_user_persistent_token().ok().flatten();

    let process_account = process_token
        .as_deref()
        .and_then(|t| find_by_key(cfg, t))
        .map(|a| a.name.clone());
    let user_account = user_token
        .as_deref()
        .and_then(|t| find_by_key(cfg, t))
        .map(|a| a.name.clone());

    let effective_source = if process_token.is_some() {
        "process_env"
    } else if user_token.is_some() {
        "user_env"
    } else {
        "local_browser"
    };

    let cli_status = if verify_cli {
        Some(
            query_qodercli_status(&cfg.settings.cli_bin, None)
                .map_err(|e| e.to_string()),
        )
    } else {
        None
    };

    if json_out {
        let cli_json = match &cli_status {
            Some(Ok(v)) => json!({"ok": true, "data": v}),
            Some(Err(e)) => json!({"ok": false, "error": e}),
            None => serde_json::Value::Null,
        };
        let payload = json!({
            "language": lang.code(),
            "effective_source": effective_source,
            "process_token_set": process_token.is_some(),
            "process_masked_key": process_token.as_deref().map(mask_key),
            "process_account": process_account,
            "user_token_set": user_token.is_some(),
            "user_masked_key": user_token.as_deref().map(mask_key),
            "user_account": user_account,
            "synced": process_token == user_token,
            "cli_status": cli_json,
        });
        println!("{}", serde_json::to_string_pretty(&payload)?);
        return Ok(());
    }

    match lang {
        Language::Zh => {
            println!("当前生效认证源 : {effective_source}");
            println!(
                "进程级 PAT     : {}",
                match (&process_token, &process_account) {
                    (Some(t), Some(n)) => format!("{n} ({})", mask_key(t)),
                    (Some(t), None) => format!("外部密钥 ({})", mask_key(t)),
                    (None, _) => "<未设置>".to_string(),
                }
            );
            println!(
                "User 级 PAT    : {}",
                match (&user_token, &user_account) {
                    (Some(t), Some(n)) => format!("{n} ({})", mask_key(t)),
                    (Some(t), None) => format!("外部密钥 ({})", mask_key(t)),
                    (None, _) => "<未设置>".to_string(),
                }
            );
            if process_token != user_token {
                println!("同步状态       : 未同步（请重启终端或执行 `qsw init powershell --install`）");
            } else {
                println!("同步状态       : 已同步");
            }
            if let Some(res) = cli_status {
                match res {
                    Ok(val) => {
                        println!("qodercli 状态  : {}", serde_json::to_string_pretty(&val)?);
                    }
                    Err(e) => {
                        println!("qodercli 状态  : 失败 ({e})");
                    }
                }
            }
        }
        Language::En => {
            println!("Effective Auth Source : {effective_source}");
            println!(
                "Process Env Token     : {}",
                match (&process_token, &process_account) {
                    (Some(t), Some(n)) => format!("{n} ({})", mask_key(t)),
                    (Some(t), None) => format!("external ({})", mask_key(t)),
                    (None, _) => "<not set>".to_string(),
                }
            );
            println!(
                "User Persistent Token : {}",
                match (&user_token, &user_account) {
                    (Some(t), Some(n)) => format!("{n} ({})", mask_key(t)),
                    (Some(t), None) => format!("external ({})", mask_key(t)),
                    (None, _) => "<not set>".to_string(),
                }
            );
            if process_token != user_token {
                println!("Sync Status           : OUT OF SYNC (new terminal or `qsw init` needed)");
            } else {
                println!("Sync Status           : Synced");
            }
            if let Some(res) = cli_status {
                match res {
                    Ok(val) => {
                        println!(
                            "qodercli status       : {}",
                            serde_json::to_string_pretty(&val)?
                        );
                    }
                    Err(e) => {
                        println!("qodercli status       : ERROR ({e})");
                    }
                }
            }
        }
    }

    Ok(())
}

// 处理 `qsw doctor`：依次检查配置文件、`qodercli` 可用性、双区 OpenAPI 连通性及指定账号的脱敏原始响应
async fn handle_doctor(
    cfg: &AppConfig,
    client: &QoderClient,
    name: Option<String>,
    raw: bool,
) -> Result<()> {
    let cfg_file = config_path()?;
    println!("Config Path   : {} (exists: {})", cfg_file.display(), cfg_file.exists());
    println!("Saved Accounts: {}", cfg.accounts.len());

    let cli_bin = &cfg.settings.cli_bin;
    let located = locate_cli_binary(cli_bin)
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "NOT FOUND on PATH".to_string());
    println!("qodercli Bin  : {cli_bin} -> {located}");

    match query_qodercli_status(cli_bin, None) {
        Ok(val) => {
            let ver = val.get("version").and_then(|v| v.as_str()).unwrap_or("?");
            let auth = val
                .get("auth_source")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let user = val
                .get("email")
                .or_else(|| val.get("username"))
                .and_then(|v| v.as_str())
                .unwrap_or("-");
            println!("qodercli Probe: OK (version={ver}, auth_source={auth}, user={user})");
        }
        Err(e) => {
            println!("qodercli Probe: FAILED ({e})");
        }
    }

    let (glb_probe, cn_probe) = tokio::join!(
        client.probe_endpoint(Region::Global.base_url()),
        client.probe_endpoint(Region::China.base_url())
    );
    println!(
        "Global API    : {} -> {}",
        Region::Global.base_url(),
        match glb_probe {
            Ok(code) => format!("reachable (probe HTTP {code})"),
            Err(e) => format!("unreachable ({e})"),
        }
    );
    println!(
        "China API     : {} -> {}",
        Region::China.base_url(),
        match cn_probe {
            Ok(code) => format!("reachable (probe HTTP {code})"),
            Err(e) => format!("unreachable ({e})"),
        }
    );

    let target_account = match name {
        Some(n) => Some(
            find_account(cfg, &n)
                .with_context(|| format!("Account '{n}' not found"))?
                .clone(),
        ),
        None if raw => {
            let active_key = read_process_token().or_else(|| read_user_persistent_token().ok().flatten());
            active_key
                .as_deref()
                .and_then(|k| find_by_key(cfg, k))
                .cloned()
                .or_else(|| cfg.accounts.first().cloned())
        }
        None => None,
    };

    if let Some(acc) = target_account {
        println!("\nAccount Diagnostics: '{}' ({})", acc.name, mask_key(&acc.key));
        let endpoints: Vec<String> = if let Some(custom) = &acc.base_url {
            vec![custom.clone()]
        } else {
            match acc.region {
                Region::Global => vec![Region::Global.base_url().to_string()],
                Region::China => vec![Region::China.base_url().to_string()],
                Region::Auto => vec![
                    Region::Global.base_url().to_string(),
                    Region::China.base_url().to_string(),
                ],
            }
        };

        for ep in endpoints {
            let diag = client.fetch_raw_diagnostics(&ep, &acc.key).await;
            println!("  Endpoint: {}", diag.base_url);
            println!(
                "    POST /api/v1/jobToken/exchange -> status={:?} err={:?}",
                diag.exchange_status, diag.exchange_error
            );
            if raw {
                if let Some(b) = &diag.exchange_body {
                    println!("      body: {}", serde_json::to_string_pretty(b)?);
                }
            }
            println!(
                "    GET  /api/v2/quota/usage       -> status={:?} err={:?}",
                diag.quota_status, diag.quota_error
            );
            if raw {
                if let Some(b) = &diag.quota_body {
                    println!("      body: {}", serde_json::to_string_pretty(b)?);
                }
            }
            println!(
                "    GET  /api/v1/userinfo          -> status={:?} err={:?}",
                diag.userinfo_status, diag.userinfo_error
            );
            if raw {
                if let Some(b) = &diag.userinfo_body {
                    println!("      body: {}", serde_json::to_string_pretty(b)?);
                }
            }
        }
    }

    Ok(())
}

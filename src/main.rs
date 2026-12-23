//! `qsw` 程序入口与 CLI 子命令分发模块。
//!
//! 负责初始化全局配置与双语环境、解析命令行参数并调度 TUI 面板或各个 CLI 子命令处理器。

mod api;
mod cli;
mod env_switch;
mod format;
mod i18n;
mod models;
mod proxy;
mod runner;
mod store;
mod tui;
mod updater;
mod usage;

use std::io::{self, Read, Write};
use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use chrono::Utc;
use clap::Parser;
use owo_colors::OwoColorize;
use serde_json::json;

use crate::api::QoderClient;
use crate::cli::{Cli, Commands};
use crate::env_switch::{
    clear_user_persistent_token_for, format_env_snippet_for, format_env_sync_snippets,
    init_script, install_bash_profile, install_powershell_profile, read_process_tokens,
    read_user_persistent_tokens, set_user_persistent_token_for, ShellKind, ENV_CN_TOKEN_KEY,
    ENV_TOKEN_KEY,
};
use crate::format::{
    format_credits, render_accounts_json, render_accounts_table,
};
use crate::i18n::Language;
use crate::models::{
    pick_best_account, sort_snapshots, AccountRecord, AccountSnapshot, AppConfig, FetchState,
    Region, RegionScope, SortBy,
};
use crate::runner::{
    default_launch_dir, locate_cli_binary, pick_directory_native, query_qodercli_status,
    resolve_cli_bin, run_qodercli, validate_working_dir,
};
use crate::store::{
    add_account, config_path, find_account, find_account_mut, find_by_key, load_config, mask_key,
    next_default_name, parse_import_content, remove_account, rename_account, save_config,
    stage_import_accounts,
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
    // 把 `--lang` 显式选择注入全局覆盖，使 `store` 等无法从调用链拿到 `lang` 的底层模块
    // 也能输出与用户选择一致语言的报错文案（必须在 `load_config` 之前完成）
    Language::set_forced(cli.lang);
    let mut cfg = load_config()?;
    // 界面语言生效优先级：`--lang` 参数 > `QSW_LANG` 环境变量 > 配置文件持久化语言
    let lang = cli
        .lang
        .or_else(Language::from_env)
        .unwrap_or(cfg.settings.language);
    let client = QoderClient::new(&cfg.settings, lang)?;

    // 未指定子命令时默认启动交互式 TUI 面板
    match cli.command.unwrap_or(Commands::Tui) {
        Commands::Export {
            format,
            output,
            region,
        } => usage::export(&cfg, region, format, output.as_deref())?,
        Commands::Tui => {
            let action = run_tui(cfg.clone(), client.clone(), lang).await?;
            match action {
                TuiExitAction::Quit => {}
                // 若用户在 TUI 中按下 `x` 并确认启动目录，则在完全释放终端后于目标目录下启动对应账号的 qodercli
                TuiExitAction::RunAccount {
                    account,
                    working_dir,
                } => {
                    // 重新加载一次配置，确保感知到 TUI 运行期间修改的设置与最近目录历史
                    let mut latest_cfg = load_config().unwrap_or(cfg);
                    let client = QoderClient::new(&latest_cfg.settings, lang)?;
                    // TUI 可能在探测完成前就退出（例如用户立即按 `x`），此处兜底解析 `Auto` 区域，
                    // 避免 CN 账号被误当作国际版而调用 `qodercli` 与 `QODER_PERSONAL_ACCESS_TOKEN`
                    let resolved = match ensure_resolved_region(&mut latest_cfg, &client, &account.name)
                        .await
                    {
                        Ok(acc) => acc,
                        Err(_) => *account,
                    };
                    let eff_region = resolved.effective_region();
                    let cli_bin = resolve_cli_bin(&latest_cfg.settings, eff_region);
                    println!(
                        "{}",
                        lang.cli_launching_account(
                            &cli_bin,
                            &resolved.name,
                            &working_dir.display().to_string()
                        )
                    );
                    let code = run_qodercli(
                        &cli_bin,
                        eff_region,
                        Some(&resolved.key),
                        Some(&working_dir),
                        &[],
                        || {
                            latest_cfg.settings.record_recent_dir(&working_dir);
                            let _ = save_config(&latest_cfg);
                        },
                    )?;
                    if code != 0 {
                        std::process::exit(code);
                    }
                }
                // 退出面板后，下载并安装用户确认的版本；安装成功后自动以新版本重新启动面板
                TuiExitAction::Update { tag } => {
                    let latest_cfg = load_config()?;
                    if handle_update(&latest_cfg, false, Some(tag), false, lang)
                        .await?
                        .is_some()
                    {
                        println!("{}", lang.cli_update_restarting());
                        io::stdout().flush().ok();
                        restart_after_update()?;
                    }
                }
            }
        }
        Commands::Ls {
            json,
            no_refresh,
            sort,
            region,
        } => {
            handle_ls(&mut cfg, &client, json, no_refresh, sort, region, lang).await?;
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
                &mut cfg, &client, name, key, region, base_url, note, no_verify, force, lang,
            )
            .await?;
        }
        Commands::Import {
            file,
            region,
            no_verify,
            force,
        } => {
            handle_import(&mut cfg, &client, &file, region, no_verify, force, lang).await?;
        }
        Commands::Rm { name } => {
            let removed = remove_account(&mut cfg, &name)?;
            save_config(&cfg)?;
            println!(
                "{}",
                lang.cli_removed_account(&removed.name, &mask_key(&removed.key))
            );
        }
        Commands::Rename { old, new } => {
            rename_account(&mut cfg, &old, &new)?;
            save_config(&cfg)?;
            println!("{}", lang.cli_renamed_account(&old, &new));
        }
        Commands::Edit {
            name,
            key,
            region,
            base_url,
            clear_base_url,
            note,
        } => {
            handle_edit(
                &mut cfg, &name, key, region, base_url, clear_base_url, note, lang,
            )?;
        }
        Commands::Use { name, best, region } => {
            handle_use(&mut cfg, &client, name, best, region, lang).await?;
        }
        Commands::Auto { region } => {
            handle_use(&mut cfg, &client, None, true, region, lang).await?;
        }
        Commands::Clear { region } => {
            clear_user_persistent_token_for(region)?;
            println!("{}", lang.cli_cleared_tokens(region));
            let proc_tokens = read_process_tokens();
            if region.includes(Region::Global) && proc_tokens.global.is_some() {
                println!("{}", lang.cli_shell_still_has_token(ENV_TOKEN_KEY));
            }
            if region.includes(Region::China) && proc_tokens.china.is_some() {
                println!("{}", lang.cli_shell_still_has_token(ENV_CN_TOKEN_KEY));
            }
        }
        Commands::Run {
            name,
            best,
            browser,
            user,
            region,
            dir,
            pick,
            args,
        } => {
            handle_run(
                &mut cfg, &client, name, best, browser, user, region, dir, pick, args, lang,
            )
            .await?;
        }
        Commands::Env {
            name,
            clear,
            region,
            shell,
        } => {
            handle_env(&mut cfg, &client, name, clear, region, shell).await?;
        }
        Commands::Init {
            shell,
            install,
            profile_path,
        } => {
            handle_init(shell, install, profile_path, lang)?;
        }
        Commands::Status { verify_cli, json } => {
            handle_status(&cfg, verify_cli, json, lang)?;
        }
        Commands::Doctor { name, raw } => {
            handle_doctor(&cfg, &client, name, raw, lang).await?;
        }
        Commands::Lang { language } => {
            handle_lang(&mut cfg, language)?;
        }
        Commands::Update {
            check,
            version,
            force,
        } => {
            // 纯 CLI 更新不做自动重启，仅提示安装结果
            let _ = handle_update(&cfg, check, version, force, lang).await?;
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
    let process_tokens = read_process_tokens();
    let user_tokens = read_user_persistent_tokens().unwrap_or_default();

    // 开启 `--no-refresh` 或当前无账号时直接基于本地缓存构造快照
    if !do_refresh || cfg.accounts.is_empty() {
        return Ok(cfg
            .accounts
            .iter()
            .cloned()
            .map(|a| AccountSnapshot::from_record(a, &process_tokens, &user_tokens))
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
                acc.record_usage(quota, now);
                if let Some(p) = profile {
                    acc.cached_profile = Some(p);
                }
                dirty = true;
                FetchState::Ok
            }
            Err(err) => FetchState::Err(err),
        };
        let mut snap = AccountSnapshot::from_record(acc.clone(), &process_tokens, &user_tokens);
        snap.state = state;
        snapshots.push(snap);
    }

    if dirty {
        save_config(cfg)?;
    }

    Ok(snapshots)
}

// 处理 `qsw ls`：刷新（可选）、按范围过滤、排序并输出 JSON 或彩色表格
#[allow(clippy::too_many_arguments)]
async fn handle_ls(
    cfg: &mut AppConfig,
    client: &QoderClient,
    json: bool,
    no_refresh: bool,
    sort: SortBy,
    region: RegionScope,
    lang: Language,
) -> Result<()> {
    let process_tokens = read_process_tokens();
    let user_tokens = read_user_persistent_tokens().unwrap_or_default();

    let (mut snapshots, update_hint) = if json {
        (refresh_snapshots(cfg, client, !no_refresh).await?, None)
    } else if no_refresh {
        (
            refresh_snapshots(cfg, client, false).await?,
            cached_available_update(),
        )
    } else {
        // 表格展示模式下并发执行账号积分刷新与静默版本检测（受 12 小时缓存节流与 `QSW_NO_UPDATE_CHECK` 控制）
        let proxy = cfg.settings.proxy.clone();
        let (snaps_res, hint) = tokio::join!(
            refresh_snapshots(cfg, client, true),
            check_for_update_background(3, false, &proxy)
        );
        (snaps_res?, hint)
    };
    // `--region` 为 `All` 时不过滤，否则仅保留生效区域落在范围内的账号
    if region != RegionScope::All {
        snapshots.retain(|s| region.matches_account(&s.account));
    }
    sort_snapshots(&mut snapshots, sort);

    if json {
        println!("{}", render_accounts_json(&snapshots, &process_tokens)?);
        return Ok(());
    }

    if snapshots.is_empty() {
        if region == RegionScope::All {
            println!("{}", lang.cli_ls_no_accounts());
        } else {
            println!("{}", lang.cli_ls_no_accounts_in_scope(region));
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
            &process_tokens,
            &user_tokens,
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
fn read_key_from_input(key_arg: Option<String>, prompt: &str, lang: Language) -> Result<String> {
    let raw = match key_arg.as_deref() {
        Some("-") => {
            let mut buf = String::new();
            io::stdin()
                .read_to_string(&mut buf)
                .context(lang.cli_err_read_key_stdin())?;
            buf
        }
        Some(k) => k.to_string(),
        None => {
            rpassword::prompt_password(prompt).context(lang.cli_err_read_key_terminal())?
        }
    };
    let trimmed = raw.trim().to_string();
    if trimmed.is_empty() {
        bail!(lang.cli_err_key_empty());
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
    lang: Language,
) -> Result<()> {
    let resolved_key = read_key_from_input(key, lang.cli_prompt_enter_key(), lang)?;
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
        history: Vec::new(),
        last_checked_at: None,
    };

    if !no_verify {
        let res = client.fetch_account(&record).await;
        res.apply_to_record(&mut record)
            .context(lang.cli_err_key_verification_failed())?;
    }

    add_account(cfg, record.clone(), force)?;
    save_config(cfg)?;

    let rem_str = record
        .cached_quota
        .as_ref()
        .map(|q| lang.cli_remaining_suffix(&format_credits(q.total_remaining())))
        .unwrap_or_default();
    println!(
        "{}",
        lang.cli_saved_account(
            &record.name,
            &mask_key(&record.key),
            record.effective_region().short_tag(),
            &rem_str
        )
    );
    Ok(())
}

// 处理 `qsw import`：解析文件后先在临时配置中预校验去重，再按需并发验证导入
#[allow(clippy::too_many_arguments)]
async fn handle_import(
    cfg: &mut AppConfig,
    client: &QoderClient,
    file: &PathBuf,
    default_region: Region,
    no_verify: bool,
    force: bool,
    lang: Language,
) -> Result<()> {
    let content = std::fs::read_to_string(file)
        .with_context(|| lang.cli_err_read_import_file(&file.display().to_string()))?;
    let entries = parse_import_content(&content)?;
    if entries.is_empty() {
        println!("{}", lang.cli_import_no_entries(&file.display().to_string()));
        return Ok(());
    }

    let staged = stage_import_accounts(cfg, entries, default_region, force, |name, err| {
        eprintln!("{}", lang.cli_import_skip_entry(name, &err.to_string()));
    });

    if staged.is_empty() {
        bail!(lang.cli_import_nothing_valid());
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
            match res.apply_to_record(&mut rec) {
                Ok(()) => {
                    let rem = rec
                        .cached_quota
                        .as_ref()
                        .map(|q| format_credits(q.total_remaining()))
                        .unwrap_or_else(|| "-".to_string());
                    println!(
                        "{}",
                        lang.cli_import_ok_entry(
                            &rec.name,
                            rec.effective_region().short_tag(),
                            &rem
                        )
                    );
                    add_account(cfg, rec, force)?;
                    imported += 1;
                }
                Err(err) => {
                    eprintln!("{}", lang.cli_import_fail_entry(&rec.name, &err.to_string()));
                    failed += 1;
                }
            }
        }
    }

    save_config(cfg)?;
    println!("{}", lang.cli_import_summary(imported, failed));
    Ok(())
}

// 处理 `qsw edit`：更新指定账号字段；若变更密钥/区域/自定义地址则清空旧缓存
#[allow(clippy::too_many_arguments)]
fn handle_edit(
    cfg: &mut AppConfig,
    name: &str,
    key: Option<String>,
    region: Option<Region>,
    base_url: Option<String>,
    clear_base_url: bool,
    note: Option<String>,
    lang: Language,
) -> Result<()> {
    let resolved_key = match key {
        Some(k) => Some(read_key_from_input(Some(k), lang.cli_prompt_enter_new_key(), lang)?),
        None => None,
    };

    let acc = find_account_mut(cfg, name)
        .with_context(|| lang.cli_err_account_not_found(name))?;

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
        acc.clear_usage();
    }

    let display_name = acc.name.clone();
    save_config(cfg)?;
    println!("{}", lang.cli_updated_account(&display_name));
    Ok(())
}

// 若账号区域仍为 `Auto` 且未配置自定义地址，在切换或启动前实时探测所属区域（确保 CN 账号匹配 `qoderclicn` 与 `QODERCN_PERSONAL_ACCESS_TOKEN`）
async fn ensure_resolved_region(
    cfg: &mut AppConfig,
    client: &QoderClient,
    name: &str,
) -> Result<AccountRecord> {
    let mut acc = find_account(cfg, name)
        .with_context(|| format!("Account '{name}' not found"))?
        .clone();
    if acc.effective_region() == Region::Auto && acc.base_url.is_none() {
        let res = client.fetch_account(&acc).await;
        if let Some(reg) = res.detected_region {
            acc.detected_region = Some(reg);
            if let Some(stored) = find_account_mut(cfg, name) {
                stored.detected_region = Some(reg);
                if let Ok((quota, profile)) = res.outcome {
                    stored.record_usage(quota, Utc::now());
                    if let Some(p) = profile {
                        stored.cached_profile = Some(p);
                    }
                }
            }
            let _ = save_config(cfg);
        }
    }

    Ok(acc)
}

// 处理 `qsw use` / `qsw auto`：按账号区域将指定或积分最多的健康账号写入对应 User 级持久化环境变量
async fn handle_use(
    cfg: &mut AppConfig,
    client: &QoderClient,
    name: Option<String>,
    best: bool,
    region: RegionScope,
    lang: Language,
) -> Result<()> {
    let (target_name, target_key, target_region, extra_info) = if best {
        if cfg.accounts.is_empty() {
            bail!(lang.cli_err_no_accounts_configured());
        }
        let snapshots = refresh_snapshots(cfg, client, true).await?;
        // `--region` 为 `All` 时在全部账号中择优，否则仅在指定区域范围内择优
        let filtered: Vec<AccountSnapshot> = if region == RegionScope::All {
            snapshots
        } else {
            snapshots
                .into_iter()
                .filter(|s| region.matches_account(&s.account))
                .collect()
        };
        let winner = pick_best_account(&filtered).with_context(|| {
            if region == RegionScope::All {
                lang.cli_err_no_healthy_account().to_string()
            } else {
                lang.cli_err_no_healthy_account_in_scope(region)
            }
        })?;
        (
            winner.account.name.clone(),
            winner.account.key.clone(),
            winner.account.effective_region(),
            lang.cli_best_remaining_suffix(&format_credits(winner.remaining_credits())),
        )
    } else if let Some(n) = name {
        let acc = ensure_resolved_region(cfg, client, &n).await?;
        let reg = acc.effective_region();
        (acc.name, acc.key, reg, String::new())
    } else {
        bail!(lang.cli_err_use_needs_target());
    };

    let env_key = target_region.env_token_key();
    set_user_persistent_token_for(target_region, &target_key)?;
    println!(
        "{}",
        lang.cli_switched_token(
            env_key,
            target_region.short_tag(),
            &target_name,
            &mask_key(&target_key),
            &extra_info
        )
    );

    let proc_tokens = read_process_tokens();
    if proc_tokens.for_region(target_region) != Some(target_key.as_str()) {
        println!("{}", lang.cli_apply_in_current_shell(target_region));
    }

    Ok(())
}

// 处理 `qsw run`：不改动全局环境变量，按区域自动匹配 `qodercli` / `qoderclicn` 与对应 PAT 变量单次启动
#[allow(clippy::too_many_arguments)]
async fn handle_run(
    cfg: &mut AppConfig,
    client: &QoderClient,
    name: Option<String>,
    best: bool,
    browser: bool,
    user: bool,
    region: Region,
    dir: Option<PathBuf>,
    pick: bool,
    args: Vec<String>,
    lang: Language,
) -> Result<()> {
    if user {
        if !cfg!(windows) {
            bail!(lang.cli_err_run_user_windows());
        }
        if region == Region::Auto {
            bail!(lang.cli_err_run_user_needs_region());
        }
    }

    let working_dir = if pick {
        let initial = default_launch_dir(&cfg.settings);
        let Some(picked) = pick_directory_native(Some(&initial), lang.picker_prompt())? else {
            println!("{}", lang.cli_picker_cancelled());
            return Ok(());
        };
        Some(validate_working_dir(&picked.to_string_lossy())?)
    } else if let Some(d) = dir {
        Some(validate_working_dir(&d.to_string_lossy())?)
    } else {
        None
    };

    // 注意：`record_recent_dir` 与 `save_config` 刻意延后到账号解析成功之后才落盘。
    // 若在此处提前写入，任何后续失败（无账号、无健康账号、账号不存在、区域探测失败）都会把一个
    // 从未真正启动过 CLI 的目录污染进 `recent_dirs` 历史。

    let (cli_bin, eff_region, key_opt) = if user {
        let user_tokens = read_user_persistent_tokens()?;
        (
            resolve_cli_bin(&cfg.settings, region),
            region,
            user_tokens.for_region(region).map(str::to_owned),
        )
    } else if browser {
        // `--browser` 模式下清除对应区域 PAT 以使用本地浏览器登录态（`--region cn` 走 `~/.qoder-cn`）
        let cli_bin = resolve_cli_bin(&cfg.settings, region);
        if let Some(ref wd) = working_dir {
            println!(
                "{}",
                lang.cli_launching_browser_in_dir(&cli_bin, &wd.display().to_string())
            );
        }
        (cli_bin, region, None)
    } else if best {
        if cfg.accounts.is_empty() {
            bail!(lang.cli_err_no_accounts_configured());
        }
        let snapshots = refresh_snapshots(cfg, client, true).await?;
        let filtered: Vec<AccountSnapshot> = if region == Region::Auto {
            snapshots
        } else {
            snapshots
                .into_iter()
                .filter(|s| s.account.effective_region() == region)
                .collect()
        };
        let winner = pick_best_account(&filtered)
            .context(lang.cli_err_no_healthy_account())?;
        let reg = winner.account.effective_region();
        let bin = resolve_cli_bin(&cfg.settings, reg);
        let rem = format_credits(winner.remaining_credits());
        match working_dir.as_ref() {
            Some(wd) => println!(
                "{}",
                lang.cli_launching_best_in_dir(
                    &bin,
                    &winner.account.name,
                    &rem,
                    &wd.display().to_string()
                )
            ),
            None => println!(
                "{}",
                lang.cli_launching_best(&bin, &winner.account.name, &rem)
            ),
        }
        (bin, reg, Some(winner.account.key.clone()))
    } else if let Some(n) = name {
        let acc = ensure_resolved_region(cfg, client, &n).await?;
        let reg = acc.effective_region();
        let bin = resolve_cli_bin(&cfg.settings, reg);
        if let Some(ref wd) = working_dir {
            println!(
                "{}",
                lang.cli_launching_account(&bin, &acc.name, &wd.display().to_string())
            );
        }
        (bin, reg, Some(acc.key))
    } else {
        bail!(lang.cli_err_run_needs_target());
    };

    // 仅当 `run_qodercli` 真正成功 spawn 后再写入 `recent_dirs`，避免不存在命令或非法参数污染历史
    let code = run_qodercli(
        &cli_bin,
        eff_region,
        key_opt.as_deref(),
        working_dir.as_deref(),
        &args,
        || {
            if let Some(ref wd) = working_dir {
                cfg.settings.record_recent_dir(wd);
                let _ = save_config(cfg);
            }
        },
    )?;
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

// 处理 `qsw env`：输出当前 Shell 的 PAT 设置、清除或 User 级同步语句。
async fn handle_env(
    cfg: &mut AppConfig,
    client: &QoderClient,
    name: Option<String>,
    clear: bool,
    region: RegionScope,
    shell: ShellKind,
) -> Result<()> {
    if clear {
        println!("{}", format_env_snippet_for(region, None, shell));
        return Ok(());
    }

    if let Some(n) = name {
        let acc = ensure_resolved_region(cfg, client, &n).await?;
        println!(
            "{}",
            format_env_snippet_for(
                RegionScope::from_region(acc.effective_region()),
                Some(&acc.key),
                shell
            )
        );
        return Ok(());
    }

    let user_tokens = read_user_persistent_tokens()?;
    println!("{}", format_env_sync_snippets(&user_tokens, region, shell));
    Ok(())
}

// 处理 `qsw init`：打印 Shell 包装脚本或向 PowerShell / Bash Profile 写入同步包装函数
fn handle_init(
    shell: ShellKind,
    install: bool,
    profile_path: Option<PathBuf>,
    lang: Language,
) -> Result<()> {
    let exe_path = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("qsw"));
    if install {
        let (updated, hint) = match shell {
            ShellKind::PowerShell => (
                install_powershell_profile(&exe_path, profile_path.as_deref())?,
                lang.cli_init_reload_hint(),
            ),
            ShellKind::Bash => (
                install_bash_profile(&exe_path, profile_path.as_deref())?,
                lang.cli_init_reload_hint_bash(),
            ),
            ShellKind::Cmd => {
                bail!(lang.cli_err_install_powershell_only(&format!("{shell:?}")));
            }
        };
        for path in updated {
            println!("{}", lang.cli_init_installed(&path.display().to_string()));
        }
        println!("{hint}");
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
            println!("{}", new_lang.cli_lang_saved());
        }
        None => {
            println!("{}", cfg.settings.language.cli_lang_current());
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
) -> Result<Option<PathBuf>> {
    println!(
        "{}",
        lang.cli_update_checking(CURRENT_VERSION, version.as_deref())
    );

    let res = check_update(
        version.as_deref(),
        cfg.settings.timeout_secs,
        &cfg.settings.proxy,
    )
    .await?;
    let published = res
        .release
        .published_at
        .as_deref()
        .map(|s| format!(" ({s})"))
        .unwrap_or_default();

    println!(
        "{}",
        lang.cli_update_summary(
            &res.current_version,
            &res.release.tag_name,
            &published,
            &res.release.html_url
        )
    );

    if version.is_none() && !res.has_update && !force {
        println!("{}", lang.cli_update_already_latest());
        return Ok(None);
    }

    if version.is_some() && res.release.version == CURRENT_VERSION && !force {
        println!("{}", lang.cli_update_already_target(&res.release.tag_name));
        return Ok(None);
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
        match version.as_deref() {
            Some(v) => println!("{}", lang.cli_update_install_version_hint(v)),
            None => println!("{}", lang.cli_update_available_hint(&res.release.tag_name)),
        }
        return Ok(None);
    }

    let installed_path = download_and_install_update(
        &res.release,
        cfg.settings.timeout_secs,
        lang,
        &cfg.settings.proxy,
    )
    .await?;
    println!(
        "{}",
        lang.cli_update_done(&res.release.tag_name, &installed_path.display().to_string())
    );

    Ok(Some(installed_path))
}

// 在线更新安装成功后以新版本二进制原地重启，保持用户停留在面板中无需手动再敲 qsw。
// Unix 用 exec 直接替换当前进程；Windows 无法替换运行中的映像，先拉起新进程再立即退出旧进程，
// 让出终端后由新二进制接管渲染。
fn restart_after_update() -> Result<()> {
    let exe = std::env::current_exe().context("Failed to locate the updated binary")?;
    let mut cmd = std::process::Command::new(&exe);
    cmd.args(std::env::args_os().skip(1));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let err = cmd.exec();
        bail!("Failed to restart qsw after update: {err}");
    }
    #[cfg(not(unix))]
    {
        cmd.spawn().context("Failed to restart qsw after update")?;
        std::process::exit(0);
    }
}

// 构造单区域环境变量与认证源状态摘要视图（供 `qsw status` 文本与 JSON 共用）
fn build_region_status_view(
    cfg: &AppConfig,
    env_key: &str,
    process_token: Option<&str>,
    user_token: Option<&str>,
    cli_status: Option<std::result::Result<serde_json::Value, String>>,
) -> serde_json::Value {
    let process_account = process_token.and_then(|t| find_by_key(cfg, t)).map(|a| a.name.clone());
    let user_account = user_token.and_then(|t| find_by_key(cfg, t)).map(|a| a.name.clone());
    let effective_source = if process_token.is_some() {
        "process_env"
    } else if user_token.is_some() {
        "user_env"
    } else {
        "local_browser"
    };
    let cli_json = match cli_status {
        Some(Ok(v)) => json!({"ok": true, "data": v}),
        Some(Err(e)) => json!({"ok": false, "error": e}),
        None => serde_json::Value::Null,
    };
    json!({
        "env_key": env_key,
        "effective_source": effective_source,
        "process_token_set": process_token.is_some(),
        "process_masked_key": process_token.map(mask_key),
        "process_account": process_account,
        "user_token_set": user_token.is_some(),
        "user_masked_key": user_token.map(mask_key),
        "user_account": user_account,
        "synced": process_token == user_token,
        "cli_status": cli_json,
    })
}

// 打印单区域可读状态块
fn print_region_status(
    cfg: &AppConfig,
    region: Region,
    process_token: Option<&str>,
    user_token: Option<&str>,
    cli_status: Option<&std::result::Result<serde_json::Value, String>>,
    cli_bin: &str,
    lang: Language,
) -> Result<()> {
    let env_key = region.env_token_key();
    let process_account = process_token.and_then(|t| find_by_key(cfg, t)).map(|a| a.name.as_str());
    let user_account = user_token.and_then(|t| find_by_key(cfg, t)).map(|a| a.name.as_str());
    let effective_source = if process_token.is_some() {
        "process_env"
    } else if user_token.is_some() {
        "user_env"
    } else {
        "local_browser"
    };

    let process_desc = lang.cli_status_token_desc(
        process_token,
        process_account,
        &process_token.map(mask_key).unwrap_or_default(),
    );
    let user_desc = lang.cli_status_token_desc(
        user_token,
        user_account,
        &user_token.map(mask_key).unwrap_or_default(),
    );

    print!(
        "{}",
        lang.cli_status_region_block(
            region,
            env_key,
            effective_source,
            &process_desc,
            &user_desc,
            process_token == user_token,
            cli_bin,
            cli_status,
        )
    );
    if cfg!(windows) && process_token != user_token {
        println!("{}", lang.cli_apply_in_current_shell(region));
    }
    Ok(())
}

// 处理 `qsw status`：汇总国际版与国内版双区域当前生效认证源与环境变量同步状态
fn handle_status(cfg: &AppConfig, verify_cli: bool, json_out: bool, lang: Language) -> Result<()> {
    let proc_tokens = read_process_tokens();
    let user_tokens = read_user_persistent_tokens().unwrap_or_default();

    let glb_bin = resolve_cli_bin(&cfg.settings, Region::Global);
    let cn_bin = resolve_cli_bin(&cfg.settings, Region::China);

    let glb_cli_status = if verify_cli {
        Some(query_qodercli_status(&glb_bin, Region::Global, None).map_err(|e| e.to_string()))
    } else {
        None
    };
    let cn_cli_status = if verify_cli && locate_cli_binary(&cn_bin).is_some() {
        Some(query_qodercli_status(&cn_bin, Region::China, None).map_err(|e| e.to_string()))
    } else {
        None
    };

    if json_out {
        let glb_json = build_region_status_view(
            cfg,
            ENV_TOKEN_KEY,
            proc_tokens.global.as_deref(),
            user_tokens.global.as_deref(),
            glb_cli_status,
        );
        let cn_json = build_region_status_view(
            cfg,
            ENV_CN_TOKEN_KEY,
            proc_tokens.china.as_deref(),
            user_tokens.china.as_deref(),
            cn_cli_status,
        );
        // 保留顶层传统字段以便旧脚本兼容，同时通过 `global` / `china` 提供完整双区域状态
        let payload = json!({
            "language": lang.code(),
            "effective_source": glb_json["effective_source"],
            "process_token_set": glb_json["process_token_set"],
            "process_masked_key": glb_json["process_masked_key"],
            "process_account": glb_json["process_account"],
            "user_token_set": glb_json["user_token_set"],
            "user_masked_key": glb_json["user_masked_key"],
            "user_account": glb_json["user_account"],
            "synced": glb_json["synced"],
            "cli_status": glb_json["cli_status"],
            "global": glb_json,
            "china": cn_json,
        });
        println!("{}", serde_json::to_string_pretty(&payload)?);
        return Ok(());
    }

    print_region_status(
        cfg,
        Region::Global,
        proc_tokens.global.as_deref(),
        user_tokens.global.as_deref(),
        glb_cli_status.as_ref(),
        &glb_bin,
        lang,
    )?;
    println!();
    print_region_status(
        cfg,
        Region::China,
        proc_tokens.china.as_deref(),
        user_tokens.china.as_deref(),
        cn_cli_status.as_ref(),
        &cn_bin,
        lang,
    )?;

    Ok(())
}

// 依据 `status -o json` 的返回值生成单行探针结论。
//
// 抽成纯函数以便单测覆盖「未登录必须与正常区分」这一回归点。
fn doctor_probe_line(label: &str, val: &serde_json::Value, lang: Language) -> String {
    let ver = val.get("version").and_then(|v| v.as_str()).unwrap_or("?");
    // `qoderclicn status -o json` 在未登录时仍以退出码 0 返回
    // `{"logged_in": false, "version": "..."}` 且不含 `auth_source`，
    // 因此必须显式校验 `logged_in` 布尔，不能仅凭「命令成功 + JSON 可解析」判定为正常。
    if val.get("logged_in").and_then(|v| v.as_bool()) == Some(false) {
        return lang.cli_doctor_probe_not_logged_in(label, ver);
    }
    let auth = val
        .get("auth_source")
        .and_then(|v| v.as_str())
        .unwrap_or("?");
    let user = val
        .get("email")
        .or_else(|| val.get("username"))
        .and_then(|v| v.as_str())
        .unwrap_or("-");
    lang.cli_doctor_probe_line(label, ver, auth, user)
}

// 检查并打印单个区域 CLI 二进制定位与状态探针结果
fn probe_cli_binary_doctor(label: &str, cli_bin: &str, region: Region, lang: Language) {
    let located = locate_cli_binary(cli_bin)
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "NOT FOUND".to_string());
    println!("{}", lang.cli_doctor_bin_line(label, cli_bin, &located));

    if located == "NOT FOUND" {
        return;
    }

    match query_qodercli_status(cli_bin, region, None) {
        Ok(val) => println!("{}", doctor_probe_line(label, &val, lang)),
        Err(e) => {
            println!("{}", lang.cli_doctor_probe_failed(label, &e.to_string()));
        }
    }
}

// 处理 `qsw doctor`：依次检查配置文件、国际版/国内版 CLI 可用性、双区 OpenAPI 连通性及指定账号的脱敏原始响应
async fn handle_doctor(
    cfg: &AppConfig,
    client: &QoderClient,
    name: Option<String>,
    raw: bool,
    lang: Language,
) -> Result<()> {
    let cfg_file = config_path()?;
    println!(
        "{}",
        lang.cli_doctor_config_line(&cfg_file.display().to_string(), cfg_file.exists())
    );
    println!("{}", lang.cli_doctor_accounts_line(cfg.accounts.len()));

    let glb_bin = resolve_cli_bin(&cfg.settings, Region::Global);
    let cn_bin = resolve_cli_bin(&cfg.settings, Region::China);
    probe_cli_binary_doctor("qodercli  (GLB)", &glb_bin, Region::Global, lang);
    probe_cli_binary_doctor("qoderclicn (CN)", &cn_bin, Region::China, lang);

    let (glb_probe, cn_probe) = tokio::join!(
        client.probe_endpoint(Region::Global.base_url()),
        client.probe_endpoint(Region::China.base_url())
    );
    println!(
        "{}",
        lang.cli_doctor_endpoint_line(
            match lang {
                Language::Zh => "国际版 API",
                Language::En => "Global API",
            },
            Region::Global.base_url(),
            glb_probe
        )
    );
    println!(
        "{}",
        lang.cli_doctor_endpoint_line(
            match lang {
                Language::Zh => "国内版 API",
                Language::En => "China API",
            },
            Region::China.base_url(),
            cn_probe
        )
    );

    let target_account = match name {
        Some(n) => Some(
            find_account(cfg, &n)
                .with_context(|| lang.cli_err_account_not_found(&n))?
                .clone(),
        ),
        None if raw => {
            let proc_tokens = read_process_tokens();
            let user_tokens = read_user_persistent_tokens().unwrap_or_default();
            let active_key = proc_tokens
                .global
                .or(proc_tokens.china)
                .or(user_tokens.global)
                .or(user_tokens.china);
            active_key
                .as_deref()
                .and_then(|k| find_by_key(cfg, k))
                .cloned()
                .or_else(|| cfg.accounts.first().cloned())
        }
        None => None,
    };

    if let Some(acc) = target_account {
        println!(
            "{}",
            lang.cli_doctor_account_title(&acc.name, &mask_key(&acc.key))
        );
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
                "{}",
                lang.cli_doctor_api_line(
                    "POST /api/v1/jobToken/exchange",
                    diag.exchange_status,
                    diag.exchange_error.as_deref()
                )
            );
            if raw {
                if let Some(b) = &diag.exchange_body {
                    println!(
                        "{}",
                        lang.cli_doctor_body_line(&serde_json::to_string_pretty(b)?)
                    );
                }
            }
            println!(
                "{}",
                lang.cli_doctor_api_line(
                    "GET  /api/v2/quota/usage",
                    diag.quota_status,
                    diag.quota_error.as_deref()
                )
            );
            if raw {
                if let Some(b) = &diag.quota_body {
                    println!(
                        "{}",
                        lang.cli_doctor_body_line(&serde_json::to_string_pretty(b)?)
                    );
                }
            }
            println!(
                "{}",
                lang.cli_doctor_api_line(
                    "GET  /api/v1/userinfo",
                    diag.userinfo_status,
                    diag.userinfo_error.as_deref()
                )
            );
            if raw {
                if let Some(b) = &diag.userinfo_body {
                    println!(
                        "{}",
                        lang.cli_doctor_body_line(&serde_json::to_string_pretty(b)?)
                    );
                }
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// P2-5 回归：`logged_in: false` 必须明确报告未登录，而不是显示「正常」。
    #[test]
    fn doctor_probe_reports_not_logged_in_when_cli_says_so() {
        // qoderclicn 未登录时的真实返回：退出码 0、无 auth_source、无 email
        let val = json!({"logged_in": false, "version": "1.1.106"});

        for lang in [Language::Zh, Language::En] {
            let line = doctor_probe_line("qoderclicn (CN)", &val, lang);
            assert!(
                !line.contains("正常") && !line.contains("OK"),
                "must not report OK when logged_in is false, got: {line}"
            );
            assert!(
                line.contains("未登录") || line.contains("NOT LOGGED IN"),
                "must explicitly report not-logged-in, got: {line}"
            );
            assert!(
                line.contains("1.1.106"),
                "must still surface the version, got: {line}"
            );
        }
    }

    /// P2-5：`logged_in: true` 仍应报告正常并展示认证源与用户。
    #[test]
    fn doctor_probe_reports_ok_when_logged_in() {
        let val = json!({
            "logged_in": true,
            "version": "1.1.106",
            "auth_source": "env",
            "email": "user@example.com"
        });
        let line = doctor_probe_line("qodercli  (GLB)", &val, Language::Zh);
        assert!(line.contains("正常"), "expected OK line, got: {line}");
        assert!(line.contains("auth_source=env"), "got: {line}");
        assert!(line.contains("user@example.com"), "got: {line}");
    }

    /// P2-5：缺失 `logged_in` 字段时保持既有行为（不误判为未登录）。
    #[test]
    fn doctor_probe_without_logged_in_field_keeps_ok_behavior() {
        let val = json!({"version": "1.1.106", "auth_source": "browser"});
        let line = doctor_probe_line("qodercli  (GLB)", &val, Language::En);
        assert!(line.contains("OK"), "expected OK line, got: {line}");
        assert!(line.contains("auth_source=browser"), "got: {line}");
    }
}

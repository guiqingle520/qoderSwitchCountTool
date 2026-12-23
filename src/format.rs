//! CLI 输出格式化与表格/JSON 渲染模块。
//!
//! 负责积分千位分隔格式化、进度条（纯文本与 ANSI 彩色）生成、到期时间本地化拼接、
//! `qsw ls` 彩色终端表格渲染以及脱敏 JSON 输出。

use anyhow::Result;
use chrono::{DateTime, Local, Utc};
use comfy_table::presets::UTF8_FULL;
use comfy_table::{modifiers::UTF8_ROUND_CORNERS, Cell, Color, ContentArrangement, Table};
use owo_colors::OwoColorize;
use serde::Serialize;

use crate::env_switch::{ENV_CN_TOKEN_KEY, ENV_TOKEN_KEY};
use crate::i18n::Language;
use crate::models::{AccountSnapshot, EnvTokenSet, FetchState, QuotaBucket};
use crate::store::mask_key;

/// 将浮点积分值格式化为带千位逗号的字符串（非有限或负值归零；接近整数时省略小数，否则保留 1 位小数）。
pub fn format_credits(val: f64) -> String {
    let clamped = if val.is_finite() { val.max(0.0) } else { 0.0 };
    if (clamped - clamped.round()).abs() < 0.05 {
        format_with_commas(clamped.round() as i64)
    } else {
        let rounded = (clamped * 10.0).round() / 10.0;
        let whole = rounded.trunc() as i64;
        let frac = ((rounded - (whole as f64)).abs() * 10.0).round() as i64;
        format!("{}.{}", format_with_commas(whole), frac)
    }
}

// 为整数添加千位分隔逗号
fn format_with_commas(n: i64) -> String {
    let sign = if n < 0 { "-" } else { "" };
    let digits = n.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
    for (i, ch) in digits.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    let formatted: String = out.chars().rev().collect();
    format!("{sign}{formatted}")
}

/// 渲染不带 ANSI 转义色的纯 Unicode 进度条（供 TUI 组件或纯文本日志使用）。
pub fn render_bar_plain(pct: f64, width: usize) -> String {
    let clamped = pct.clamp(0.0, 100.0);
    let filled = ((clamped / 100.0) * (width as f64)).round() as usize;
    let filled = filled.min(width);
    let empty = width - filled;
    format!("{}{}", "█".repeat(filled), "░".repeat(empty))
}

/// 渲染带 ANSI 颜色的进度条（对齐 Qoder CLI 80% 黄色预警 / 95% 红色告警阈值）。
pub fn render_bar_ansi(pct: f64, width: usize) -> String {
    let plain = render_bar_plain(pct, width);
    if pct >= 95.0 {
        plain.red().to_string()
    } else if pct >= 80.0 {
        plain.yellow().to_string()
    } else {
        plain.green().to_string()
    }
}

/// 将可选 UTC 到期时间格式化为 `YYYY-MM-DD (剩余天数/已过期)` 文本。
pub fn format_expiry(dt: Option<DateTime<Utc>>, lang: Language) -> String {
    let Some(exp) = dt else {
        return "-".to_string();
    };
    let date_str = exp.with_timezone(&Local).format("%Y-%m-%d").to_string();
    let diff = exp.signed_duration_since(Utc::now());
    let days = diff.num_days();
    if diff.num_seconds() < 0 {
        format!("{date_str} ({})", lang.expiry_expired())
    } else if days == 0 {
        format!("{date_str} ({})", lang.expiry_lt_one_day())
    } else {
        format!("{date_str} ({days}{})", lang.expiry_days_suffix())
    }
}

/// 简明汇总可选的加油包与组织资源包额度（仅展示可用且非空包）。
pub fn format_extra_buckets(
    addon: Option<&QuotaBucket>,
    org: Option<&QuotaBucket>,
    lang: Language,
) -> String {
    let mut parts = Vec::new();
    if let Some(a) = addon.filter(|b| b.available && (b.total > 0.0 || b.remaining > 0.0)) {
        parts.push(format!(
            "{} {}/{}",
            lang.addon_prefix(),
            format_credits(a.remaining),
            format_credits(a.total)
        ));
    }
    if let Some(o) = org.filter(|b| b.available && (b.total > 0.0 || b.remaining > 0.0)) {
        parts.push(format!(
            "{} {}/{}",
            lang.org_prefix(),
            format_credits(o.remaining),
            format_credits(o.total)
        ));
    }
    if parts.is_empty() {
        "-".to_string()
    } else {
        parts.join(" | ")
    }
}

/// 渲染 `qsw ls` 多账号积分表格及底部双区域环境变量同步摘要。
pub fn render_accounts_table(
    snapshots: &[AccountSnapshot],
    process_tokens: &EnvTokenSet,
    user_tokens: &EnvTokenSet,
    cfg_path: &str,
    lang: Language,
) -> String {
    let headers = lang.table_headers();
    let mut table = Table::new();
    table
        .load_preset(UTF8_FULL)
        .apply_modifier(UTF8_ROUND_CORNERS)
        .set_content_arrangement(ContentArrangement::Dynamic)
        .set_header(headers.into_iter().map(Cell::new).collect::<Vec<_>>());

    let mut total_remaining = 0.0;
    let mut total_used = 0.0;
    let mut err_count = 0usize;

    for snap in snapshots {
        let active_eff = snap.is_active_effective(process_tokens);
        // 状态列标记含义：`*` 当前生效，`U` User 级持久生效但被当前进程覆盖，`!` 接口异常，`~` 配额已超限
        let (st_text, st_color) = match &snap.state {
            FetchState::Err(_) => {
                err_count += 1;
                (if active_eff { "*!" } else { "!" }, Color::Red)
            }
            _ if snap
                .account
                .cached_quota
                .as_ref()
                .is_some_and(|q| q.is_quota_exceeded) =>
            {
                (if active_eff { "*~" } else { "~" }, Color::Yellow)
            }
            _ if active_eff => ("*", Color::Green),
            _ if snap.is_active_user => ("U", Color::Cyan),
            _ => (" ", Color::White),
        };

        let reg_tag = snap.account.effective_region().short_tag();
        let reg_cell = match snap.account.effective_region() {
            crate::models::Region::China => Cell::new(reg_tag).fg(Color::Magenta),
            crate::models::Region::Global => Cell::new(reg_tag).fg(Color::Cyan),
            crate::models::Region::Auto => Cell::new(reg_tag).fg(Color::DarkGrey),
        };

        // 账号身份展示优先级：邮箱 -> 用户名 -> 脱敏密钥
        let identity = snap
            .account
            .cached_profile
            .as_ref()
            .and_then(|p| p.email.clone().or_else(|| p.username.clone()))
            .unwrap_or_else(|| mask_key(&snap.account.key));

        let plan_type = snap
            .account
            .cached_quota
            .as_ref()
            .and_then(|q| q.user_type.as_deref())
            .or_else(|| {
                snap.account
                    .cached_profile
                    .as_ref()
                    .and_then(|p| p.user_type.as_deref())
            })
            .unwrap_or("-");

        let acct_plan_str = if plan_type != "-" {
            format!("{identity}\n({plan_type})")
        } else {
            identity
        };

        let (plan_col, extra_col, exp_col) = match &snap.state {
            FetchState::Err(err) => {
                let short_err: String = err.chars().take(48).collect();
                (
                    Cell::new(format!("ERR: {short_err}")).fg(Color::Red),
                    Cell::new("-"),
                    Cell::new("-"),
                )
            }
            _ => {
                if let Some(q) = &snap.account.cached_quota {
                    total_remaining += q.total_remaining();
                    total_used += q.total_used();
                    let plan_cell = if q.total_capacity() > 0.0 {
                        let pct = q.total_usage_pct();
                        let bar = render_bar_ansi(pct, 10);
                        let txt = format!(
                            "{bar} {}/{} ({pct:.0}%)",
                            format_credits(q.total_remaining()),
                            format_credits(q.total_capacity()),
                        );
                        let c = Cell::new(txt);
                        if pct >= 95.0 {
                            c.fg(Color::Red)
                        } else if pct >= 80.0 {
                            c.fg(Color::Yellow)
                        } else {
                            c
                        }
                    } else {
                        Cell::new(format!(
                            "{} {}",
                            format_credits(q.total_remaining()),
                            lang.rem_short()
                        ))
                    };

                    let extra = format_extra_buckets(q.addon.as_ref(), q.org.as_ref(), lang);
                    let exp = format_expiry(q.expires_at, lang);
                    (plan_cell, Cell::new(extra), Cell::new(exp))
                } else {
                    (
                        Cell::new(lang.not_fetched()).fg(Color::DarkGrey),
                        Cell::new("-"),
                        Cell::new("-"),
                    )
                }
            }
        };

        let name_cell = if active_eff {
            Cell::new(&snap.account.name).fg(Color::Green)
        } else {
            Cell::new(&snap.account.name)
        };

        table.add_row(vec![
            Cell::new(st_text).fg(st_color),
            name_cell,
            reg_cell,
            Cell::new(acct_plan_str),
            plan_col,
            extra_col,
            exp_col,
        ]);
    }

    let mut out = String::new();
    out.push_str(&table.to_string());
    out.push('\n');

    // 汇总国际版与国内版两套进程级/User 级环境变量的匹配与同步状态
    let mut active_lines = Vec::new();
    if let Some(line) = format_region_active_line(
        snapshots,
        "GLB",
        ENV_TOKEN_KEY,
        process_tokens.global.as_deref(),
        user_tokens.global.as_deref(),
        lang,
    ) {
        active_lines.push(line);
    }
    if let Some(line) = format_region_active_line(
        snapshots,
        "CN",
        ENV_CN_TOKEN_KEY,
        process_tokens.china.as_deref(),
        user_tokens.china.as_deref(),
        lang,
    ) {
        active_lines.push(line);
    }
    if active_lines.is_empty() {
        active_lines.push(match lang {
            Language::Zh => "当前生效: 本地浏览器 (~/.qoder / ~/.qoder-cn)".to_string(),
            Language::En => "Active: Local Browser (~/.qoder / ~/.qoder-cn)".to_string(),
        });
    }

    match lang {
        Language::Zh => {
            out.push_str(&format!(
                "账号数: {} | 剩余总积分: {} {} | 已消耗总积分: {} {} | 配置文件: {}\n",
                snapshots.len(),
                format_credits(total_remaining),
                lang.credits_unit(),
                format_credits(total_used),
                lang.credits_unit(),
                cfg_path
            ));
            for line in active_lines {
                out.push_str(&format!("{line}\n"));
            }
            if err_count > 0 {
                out.push_str("提示: 执行 `qsw doctor <别名> --raw` 可查看异常接口的脱敏原始响应。\n");
            }
        }
        Language::En => {
            out.push_str(&format!(
                "Accounts: {} | Total Remaining: {} {} | Total Used: {} {} | Config: {}\n",
                snapshots.len(),
                format_credits(total_remaining),
                lang.credits_unit(),
                format_credits(total_used),
                lang.credits_unit(),
                cfg_path
            ));
            for line in active_lines {
                out.push_str(&format!("{line}\n"));
            }
            if err_count > 0 {
                out.push_str("Tip: run `qsw doctor <name> --raw` to inspect failing endpoints.\n");
            }
        }
    }

    out
}

// 格式化单个区域环境变量的生效账号与同步提示
fn format_region_active_line(
    snapshots: &[AccountSnapshot],
    region_tag: &str,
    env_key: &str,
    process_token: Option<&str>,
    user_token: Option<&str>,
    lang: Language,
) -> Option<String> {
    let find_name = |tok: &str, fallback: &str| -> String {
        snapshots
            .iter()
            .find(|s| s.account.key == tok)
            .map(|s| s.account.name.clone())
            .unwrap_or_else(|| fallback.to_string())
    };

    match (process_token, user_token, lang) {
        (Some(p), Some(u), Language::Zh) if p == u => Some(format!(
            "当前生效 [{region_tag} / {env_key}]: {}（User 环境变量与当前终端已同步）",
            find_name(p, "外部密钥")
        )),
        (Some(p), Some(u), Language::En) if p == u => Some(format!(
            "Active [{region_tag} / {env_key}]: {} (User + current shell synced)",
            find_name(p, "external key")
        )),
        (Some(p), _, Language::Zh) => Some(format!(
            "当前生效 [{region_tag} / {env_key}]（进程覆盖）: {} ({})",
            find_name(p, "外部密钥"),
            mask_key(p)
        )),
        (Some(p), _, Language::En) => Some(format!(
            "Active [{region_tag} / {env_key}] (process override): {} ({})",
            find_name(p, "external key"),
            mask_key(p)
        )),
        (None, Some(u), Language::Zh) => Some(format!(
            "当前生效 [{region_tag} / {env_key}]（User 环境变量）: {} — 重开终端或执行 `qsw init powershell --install` 即可自动同步当前终端",
            find_name(u, "外部密钥")
        )),
        (None, Some(u), Language::En) => Some(format!(
            "Active [{region_tag} / {env_key}] (User env): {} — open a new shell or run `qsw init powershell --install` to sync current shell",
            find_name(u, "external key")
        )),
        (None, None, _) => None,
    }
}

// `qsw ls --json` 单条账号序列化视图（仅输出脱敏密钥）
#[derive(Serialize)]
struct JsonAccountView<'a> {
    name: &'a str,
    masked_key: String,
    region: crate::models::Region,
    effective_region: crate::models::Region,
    endpoint: String,
    note: Option<&'a str>,
    is_active_effective: bool,
    is_active_user: bool,
    is_active_process: bool,
    state: &'static str,
    error: Option<&'a str>,
    profile: Option<&'a crate::models::AccountProfile>,
    quota: Option<&'a crate::models::QuotaUsage>,
    total_remaining: f64,
    total_used: f64,
}

// `qsw ls --json` 顶层序列化结构
#[derive(Serialize)]
struct JsonListOutput<'a> {
    total_accounts: usize,
    total_remaining: f64,
    total_used: f64,
    accounts: Vec<JsonAccountView<'a>>,
}

/// 将账号快照列表序列化为带密钥脱敏的格式化 JSON 字符串。
pub fn render_accounts_json(
    snapshots: &[AccountSnapshot],
    process_tokens: &EnvTokenSet,
) -> Result<String> {
    let mut total_remaining = 0.0;
    let mut total_used = 0.0;
    let views: Vec<JsonAccountView> = snapshots
        .iter()
        .map(|s| {
            total_remaining += s.remaining_credits();
            total_used += s.used_credits();
            let (state, error) = match &s.state {
                FetchState::Idle => ("idle", None),
                FetchState::Loading => ("loading", None),
                FetchState::Ok => ("ok", None),
                FetchState::Err(e) => ("error", Some(e.as_str())),
            };
            JsonAccountView {
                name: &s.account.name,
                masked_key: mask_key(&s.account.key),
                region: s.account.region,
                effective_region: s.account.effective_region(),
                endpoint: s.account.effective_endpoint(),
                note: s.account.note.as_deref(),
                is_active_effective: s.is_active_effective(process_tokens),
                is_active_user: s.is_active_user,
                is_active_process: s.is_active_process,
                state,
                error,
                profile: s.account.cached_profile.as_ref(),
                quota: s.account.cached_quota.as_ref(),
                total_remaining: s.remaining_credits(),
                total_used: s.used_credits(),
            }
        })
        .collect();

    let payload = JsonListOutput {
        total_accounts: views.len(),
        total_remaining,
        total_used,
        accounts: views,
    };

    Ok(serde_json::to_string_pretty(&payload)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{AccountRecord, QuotaUsage, Region};

    #[test]
    fn render_table_and_json_include_total_used_and_org_percentage() {
        let rec = AccountRecord {
            name: "ent".to_string(),
            key: "pt-ent-1234567890".to_string(),
            region: Region::China,
            detected_region: Some(Region::China),
            base_url: None,
            note: None,
            added_at: Utc::now(),
            cached_profile: None,
            cached_quota: Some(QuotaUsage {
                user_id: None,
                user_type: Some("enterprise".to_string()),
                usage_type: Some("credits".to_string()),
                is_quota_exceeded: false,
                expires_at: None,
                plan: None,
                addon: None,
                org: Some(QuotaBucket {
                    expires_at: None,
                    total: 3000.0,
                    used: 1485.0,
                    remaining: 1515.0,
                    percentage: 49.5,
                    unit: "credits".to_string(),
                    available: true,
                }),
            }),
            history: Vec::new(),
            last_checked_at: None,
        };
        let snap = AccountSnapshot::from_record(rec, &EnvTokenSet::default(), &EnvTokenSet::default());

        let zh = render_accounts_table(std::slice::from_ref(&snap), &EnvTokenSet::default(), &EnvTokenSet::default(), "cfg.json", Language::Zh);
        assert!(zh.contains("已消耗总积分: 1,485 积分"), "{zh}");
        assert!(zh.contains("1,515/3,000 (50%)"), "{zh}");

        let en = render_accounts_table(std::slice::from_ref(&snap), &EnvTokenSet::default(), &EnvTokenSet::default(), "cfg.json", Language::En);
        assert!(en.contains("Total Used: 1,485 credits"), "{en}");
        assert!(en.contains("1,515/3,000 (50%)"), "{en}");

        let json: serde_json::Value = serde_json::from_str(&render_accounts_json(std::slice::from_ref(&snap), &EnvTokenSet::default()).unwrap()).unwrap();
        assert_eq!(json["total_used"].as_f64(), Some(1485.0));
        assert_eq!(json["accounts"][0]["total_used"].as_f64(), Some(1485.0));
    }

    #[test]
    fn render_table_merges_plan_and_org_into_total_credits_and_usage_pct() {
        let rec = AccountRecord {
            name: "zhoumin2.ex".to_string(),
            key: "pt-zm-1234567890".to_string(),
            region: Region::Global,
            detected_region: Some(Region::Global),
            base_url: None,
            note: None,
            added_at: Utc::now(),
            cached_profile: None,
            cached_quota: Some(QuotaUsage {
                user_id: None,
                user_type: Some("teams".to_string()),
                usage_type: Some("credits".to_string()),
                is_quota_exceeded: false,
                expires_at: None,
                plan: Some(QuotaBucket {
                    expires_at: None,
                    total: 3000.0,
                    used: 3000.0,
                    remaining: 0.0,
                    percentage: 100.0,
                    unit: "credits".to_string(),
                    available: true,
                }),
                addon: None,
                org: Some(QuotaBucket {
                    expires_at: None,
                    total: 3000.0,
                    used: 101.0,
                    remaining: 2899.0,
                    percentage: (101.0 / 3000.0) * 100.0,
                    unit: "credits".to_string(),
                    available: true,
                }),
            }),
            history: Vec::new(),
            last_checked_at: None,
        };
        let snap = AccountSnapshot::from_record(rec, &EnvTokenSet::default(), &EnvTokenSet::default());

        let zh = render_accounts_table(std::slice::from_ref(&snap), &EnvTokenSet::default(), &EnvTokenSet::default(), "cfg.json", Language::Zh);
        assert!(zh.contains("2,899/6,000 (52%)"), "{zh}");
        assert!(zh.contains("组织包: 2,899/3,000"), "{zh}");

        let en = render_accounts_table(std::slice::from_ref(&snap), &EnvTokenSet::default(), &EnvTokenSet::default(), "cfg.json", Language::En);
        assert!(en.contains("2,899/6,000 (52%)"), "{en}");
        assert!(en.contains("Org: 2,899/3,000"), "{en}");
    }
}

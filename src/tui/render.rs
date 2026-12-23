//! TUI 主界面渲染模块：极简双行顶栏、宽窄屏自适应工作区、结构化详情面板、键帽底栏与删除确认弹窗。

use std::borrow::Cow;
use std::ops::Range;
use std::path::Path;

use chrono::{DateTime, Local, Utc};
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Cell, Clear, Padding, Paragraph, Row, Scrollbar, ScrollbarOrientation, ScrollbarState, Table,
    TableState, Wrap,
};
use ratatui::Frame;

use crate::format::{format_credits, format_expiry};
use crate::i18n::Language;
use crate::models::{AccountSnapshot, FetchState, QuotaBucket, Region};
use crate::store::mask_key;
use crate::updater::CURRENT_VERSION;

use super::modal_add::render_add_modal;
use super::modal_help::render_help_modal;
use super::modal_import::render_import_modal;
use super::modal_run_dir::render_run_dir_modal;
use super::state::{Modal, RegionTab, TuiApp, UpdateFocus};
use super::theme::{centered_rect_clamped, ColorMode, Theme};
use super::SPINNER_FRAMES;

/// 宽屏左右分栏断点的最小终端列数。
pub(super) const WIDE_BREAKPOINT: u16 = 112;
const COMPACT_ID_MIN_WIDTH: u16 = 92;

// 渲染整体三段式布局（双行无框顶栏 / 宽窄屏自适应工作区 / 反馈与键帽底栏），并在最上层叠加激活中的弹窗
pub(super) fn render_ui(f: &mut Frame, app: &mut TuiApp) {
    let area = f.area();
    let shortcut_lines = footer_shortcut_lines(area.width, app);
    let header_height = 3;
    let min_workspace_height = 6;
    let feedback_height = 1;
    let available_shortcut_rows = area
        .height
        .saturating_sub(header_height + min_workspace_height + feedback_height);
    let shortcut_rows = (shortcut_lines.len() as u16).min(available_shortcut_rows.max(1));
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(header_height),
            Constraint::Min(min_workspace_height),
            Constraint::Length(feedback_height + shortcut_rows),
        ])
        .split(area);

    render_top_bar(f, chunks[0], app);
    render_workspace(f, chunks[1], app);
    render_footer(f, chunks[2], app, shortcut_lines);

    match &app.modal {
        Modal::None | Modal::Search(_) => {}
        Modal::Batch { region, offset } => render_batch(f, area, app, *region, *offset),
        Modal::Buckets => render_buckets(f, area, app),
        Modal::Add(state) => render_add_modal(f, area, state, app.lang, app.theme),
        Modal::Import(state) => render_import_modal(f, area, app, state),
        Modal::Proxy(state) => super::modal_proxy::render_proxy_modal(f, area, state, app),
        Modal::ConfirmDelete { name } => render_delete_modal(f, area, name, app),
        Modal::ConfirmUpdate { tag, focus } => render_update_modal(f, area, tag, *focus, app),
        Modal::RunDir(state) => render_run_dir_modal(f, area, state, app.lang, app.theme),
        Modal::Help => render_help_modal(f, area, app),
    }
    app.theme.apply_legacy_console_glyphs(f.buffer_mut());
}

// 解析单区域顶栏简短激活状态：返回 `(展示名称, 状态标签, 是否已启用Token, 是否进程覆盖)`
fn resolve_header_active(
    snapshots: &[AccountSnapshot],
    proc_tok: Option<&str>,
    user_tok: Option<&str>,
    region: Region,
    lang: Language,
) -> (String, Option<&'static str>, bool, bool) {
    let find_name = |tok: &str| -> String {
        snapshots
            .iter()
            .find(|s| s.account.key == tok)
            .map(|s| s.account.name.clone())
            .unwrap_or_else(|| mask_key(tok))
    };

    match (proc_tok, user_tok) {
        (Some(p), Some(u)) if p == u => (find_name(p), Some(lang.active_synced_tag()), true, false),
        (Some(p), _) => (
            find_name(p),
            Some(lang.active_process_override_tag()),
            true,
            true,
        ),
        (None, Some(u)) => (find_name(u), Some(lang.active_user_env_tag()), true, false),
        (None, None) => (
            lang.local_browser_label(region).to_string(),
            None,
            false,
            false,
        ),
    }
}

fn line_width(spans: &[Span<'_>]) -> usize {
    spans.iter().map(|s| display_width(&s.content)).sum()
}

// 渲染极简无框顶栏：第 1 行为品牌 + 区域胶囊页签 + 语言/同步态；第 2 行为生效账号与 KPI 摘要；第 3 行为极细分割线
fn render_top_bar(f: &mut Frame, area: Rect, app: &TuiApp) {
    let lang = app.lang;
    let theme = app.theme;
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(area);

    // === Row 0: Brand + Region Tabs (Left) & Update/Lang/Sync (Right) ===
    let compact_tabs = area.width < 88;
    let build_tab_spans = |idx_num: u8, tab: RegionTab| -> Vec<Span<'static>> {
        let reg = tab.as_region();
        let count = app.tab_count(tab);
        let is_selected = app.active_tab == tab;
        let has_token =
            app.process_tokens.for_region(reg).is_some() || app.user_tokens.for_region(reg).is_some();
        let tab_label = if compact_tabs {
            lang.tui_tab_short_name(reg)
        } else {
            lang.tui_tab_name(reg)
        };
        let dot = if has_token { "●" } else { "○" };
        let dot_color = if has_token { theme.ok } else { theme.text_muted };

        if is_selected {
            let pill_bg = theme.region_pill_bg(tab);
            let accent = theme.region_accent(tab);
            let mut pill_style = Style::default()
                .fg(theme.text_primary)
                .bg(pill_bg)
                .add_modifier(Modifier::BOLD);
            if theme.is_no_color() {
                pill_style = pill_style.add_modifier(Modifier::REVERSED);
            }
            let num_style = if theme.is_no_color() {
                pill_style
            } else {
                Style::default()
                    .fg(accent)
                    .bg(pill_bg)
                    .add_modifier(Modifier::BOLD)
            };
            let count_style = if theme.is_no_color() {
                pill_style
            } else {
                Style::default().fg(theme.text_secondary).bg(pill_bg)
            };
            let dot_style = if theme.is_no_color() {
                pill_style
            } else {
                Style::default().fg(dot_color).bg(pill_bg)
            };

            vec![
                Span::styled(format!(" {idx_num} "), num_style),
                Span::styled(format!("{tab_label} "), pill_style),
                Span::styled(format!("({count}) "), count_style),
                Span::styled(format!("{dot} "), dot_style),
            ]
        } else {
            vec![
                Span::styled(
                    format!("  {idx_num} {tab_label} ({count}) "),
                    Style::default().fg(theme.text_muted),
                ),
                Span::styled(format!("{dot} "), Style::default().fg(dot_color)),
            ]
        }
    };

    let mut left_spans = vec![
        Span::styled(
            " ◆ ",
            Style::default()
                .fg(theme.brand_dot)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            "qsw",
            Style::default()
                .fg(theme.text_primary)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(" v{CURRENT_VERSION}"),
            Style::default().fg(theme.text_secondary),
        ),
        Span::raw("  "),
    ];
    left_spans.extend(build_tab_spans(1, RegionTab::Global));
    left_spans.push(Span::raw(" "));
    left_spans.extend(build_tab_spans(2, RegionTab::China));

    let sync_spans: Vec<Span<'static>> = if app.in_flight > 0 {
        vec![
            Span::styled(
                format!("{} ", SPINNER_FRAMES[app.spinner_idx]),
                Style::default().fg(theme.info).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                lang.tui_syncing(app.in_flight),
                Style::default().fg(theme.info),
            ),
        ]
    } else if let Some(ts) = &app.last_refresh {
        vec![
            Span::styled("✓ ", Style::default().fg(theme.ok)),
            Span::styled(ts.clone(), Style::default().fg(theme.text_secondary)),
        ]
    } else {
        vec![
            Span::styled("● ", Style::default().fg(theme.text_muted)),
            Span::styled(
                lang.tui_cached().to_string(),
                Style::default().fg(theme.text_muted),
            ),
        ]
    };

    let lang_span = Span::styled(
        format!("[{}]", lang.badge()),
        Style::default().fg(theme.text_secondary),
    );
    let upd_span = app.available_update.as_ref().map(|upd| {
        Span::styled(
            format!(" {} ", lang.tui_update_badge(&upd.latest_tag)),
            Style::default()
                .fg(theme.accent_china)
                .bg(theme.bg_pill_china)
                .add_modifier(Modifier::BOLD),
        )
    });

    let left_w = line_width(&left_spans);
    let avail_w = usize::from(area.width);
    let mut right_spans: Vec<Span<'static>> = Vec::new();
    let sync_w = line_width(&sync_spans) + 1;
    let lang_w = display_width(&lang_span.content) + 2;
    let upd_w = upd_span
        .as_ref()
        .map_or(0, |s| display_width(&s.content) + 2);

    let show_upd = upd_span.is_some() && left_w + sync_w + lang_w + upd_w + 2 <= avail_w;
    let show_lang = left_w + sync_w + lang_w + 2 <= avail_w;
    if show_upd {
        if let Some(u) = upd_span {
            right_spans.push(u);
            right_spans.push(Span::raw("  "));
        }
    }
    if show_lang {
        right_spans.push(lang_span);
        right_spans.push(Span::raw("  "));
    }
    if left_w + sync_w + 2 <= avail_w {
        right_spans.extend(sync_spans);
        right_spans.push(Span::raw(" "));
    }

    let right_w = line_width(&right_spans).min(avail_w) as u16;
    let top_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(0), Constraint::Length(right_w)])
        .split(rows[0]);
    f.render_widget(Paragraph::new(Line::from(left_spans)), top_cols[0]);
    f.render_widget(
        Paragraph::new(Line::from(right_spans)).alignment(Alignment::Right),
        top_cols[1],
    );

    // === Row 1: Active Account + KPI Summary ===
    let active_tab = app.active_tab;
    let active_region = active_tab.as_region();
    let active_accent = theme.region_accent(active_tab);
    let cli_bin = app.active_cli_bin();
    let bin_name = Path::new(cli_bin)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(cli_bin);

    let (active_name, status_tag, is_active, is_override) = resolve_header_active(
        &app.snapshots,
        app.process_tokens.for_region(active_region),
        app.user_tokens.for_region(active_region),
        active_region,
        lang,
    );

    let mut kpi_left = vec![
        Span::styled(
            format!(" {} ", lang.tui_active_short()),
            Style::default().fg(theme.text_muted),
        ),
        Span::styled(
            format!("[{bin_name}] "),
            Style::default().fg(theme.text_secondary),
        ),
        Span::styled(
            active_name,
            Style::default()
                .fg(if is_active { theme.ok } else { theme.warn })
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if let Some(tag) = status_tag {
        let tag_color = if is_override { theme.warn } else { theme.ok };
        kpi_left.push(Span::raw(" "));
        kpi_left.push(Span::styled(
            format!("({tag})"),
            Style::default().fg(tag_color),
        ));
    }

    let indices = app.active_indices();
    let total_count = indices.len();
    let mut total_rem = 0.0;
    let mut total_used = 0.0;
    let mut today = 0.0;
    let mut observed = 0;
    let mut healthy_count = 0usize;
    for &idx in indices {
        let snap = &app.snapshots[idx];
        if let Some(delta) = snap.account.today_used() {
            today += delta;
            observed += 1;
        }
        total_rem += snap.remaining_credits();
        total_used += snap.used_credits();
        let is_err = matches!(snap.state, FetchState::Err(_));
        let is_exceeded = snap
            .account
            .cached_quota
            .as_ref()
            .is_some_and(|q| q.is_quota_exceeded);
        if !is_err && !is_exceeded {
            healthy_count += 1;
        }
    }

    let rem_str = format_credits(total_rem);
    let used_str = format_credits(total_used);
    let build_kpi_right = |with_units: bool, with_healthy: bool, with_sort: bool| {
        let mut spans = vec![
            Span::styled(
                format!("{} ", lang.tui_rem_short_label()),
                Style::default().fg(theme.text_muted),
            ),
            Span::styled(
                rem_str.clone(),
                Style::default()
                    .fg(active_accent)
                    .add_modifier(Modifier::BOLD),
            ),
        ];
        if with_units {
            spans.push(Span::styled(
                format!(" {}", lang.credits_unit()),
                Style::default().fg(theme.text_secondary),
            ));
        }
        spans.push(Span::styled(" · ", Style::default().fg(theme.text_muted)));
        spans.push(Span::styled(
            format!("{} ", lang.tui_used_short_label()),
            Style::default().fg(theme.text_muted),
        ));
        spans.push(Span::styled(
            used_str.clone(),
            Style::default()
                .fg(theme.text_primary)
                .add_modifier(Modifier::BOLD),
        ));
        if with_units {
            spans.push(Span::styled(
                format!(" {}", lang.credits_unit()),
                Style::default().fg(theme.text_secondary),
            ));
        }
        if with_healthy {
            spans.push(Span::styled(" · ", Style::default().fg(theme.text_muted)));
            spans.push(Span::styled(
                format!("{} ", lang.tui_healthy_label()),
                Style::default().fg(theme.text_muted),
            ));
            spans.push(Span::styled(
                format!("{healthy_count}/{total_count}"),
                Style::default().fg(theme.text_secondary),
            ));
        }
        if with_sort {
            spans.push(Span::styled(" · ", Style::default().fg(theme.text_muted)));
            spans.push(Span::styled(
                format!("{} ", lang.tui_sort_short_label()),
                Style::default().fg(theme.text_muted),
            ));
            spans.push(Span::styled(
                lang.sort_label(app.sort_by),
                Style::default().fg(theme.text_secondary),
            ));
        }
        spans.push(Span::raw(" "));
        spans
    };

    let kpi_left_w = line_width(&kpi_left);
    let wide_kpi = area.width >= COMPACT_ID_MIN_WIDTH;
    let candidates = [
        build_kpi_right(wide_kpi, true, wide_kpi),
        build_kpi_right(false, true, false),
        build_kpi_right(false, false, false),
        vec![
            Span::styled(
                rem_str,
                Style::default()
                    .fg(active_accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
        ],
    ];
    let kpi_right = candidates
        .into_iter()
        .find(|spans| kpi_left_w + line_width(spans) + 2 <= avail_w)
        .unwrap_or_else(|| {
            vec![
                Span::styled(
                    format_credits(total_rem),
                    Style::default()
                        .fg(active_accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(" "),
            ]
        });
    let kpi_right_w = line_width(&kpi_right);

    let kpi_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Min(0),
            Constraint::Length(kpi_right_w.min(avail_w) as u16),
        ])
        .split(rows[1]);
    f.render_widget(Paragraph::new(Line::from(kpi_left)), kpi_cols[0]);
    f.render_widget(
        Paragraph::new(Line::from(kpi_right)).alignment(Alignment::Right),
        kpi_cols[1],
    );

    let zh = lang == Language::Zh;
    let mut notices = Vec::new();
    let mut soon = 0;
    for snap in app
        .snapshots
        .iter()
        .filter(|s| app.active_tab.matches_account(&s.account))
    {
        soon += usize::from(super::state::expiring(snap));
        if snap.is_active_effective(&app.process_tokens)
            && matches!(snap.state, FetchState::Ok)
            && snap.account.cached_quota.is_some()
            && snap.usage_pct() >= 80.0
        {
            let p = snap.usage_pct();
            let label = if zh { "当前已用" } else { "Active usage" };
            notices.push(Span::styled(
                format!(" ! {label} {:.0}% ", p.floor()),
                Style::default()
                    .fg(if p >= 95.0 { theme.err } else { theme.warn })
                    .add_modifier(Modifier::BOLD),
            ));
        }
    }
    if soon > 0 {
        notices.push(Span::styled(
            if zh {
                format!(" {soon} 个账号即将到期 ")
            } else {
                format!(" {soon} expiring soon ")
            },
            Style::default().fg(theme.warn),
        ));
    }
    if total_count > 0 {
        let label = if zh { "今日" } else { "Today" };
        let value = if observed == 0 {
            "—".to_owned()
        } else {
            format!("+{}", format_credits(today))
        };
        let coverage = if observed > 0 && observed < total_count {
            format!(" ({observed}/{total_count})")
        } else {
            String::new()
        };
        notices.push(Span::styled(
            format!(" {label} {value}{coverage} "),
            Style::default().fg(theme.info),
        ));
    }
    if !app.marked.is_empty() {
        let n = app.marked.len();
        notices.insert(
            0,
            Span::styled(
                if zh {
                    format!(" 已选 {n} · r 刷新 · g 区域 · d 删除 · Esc 清空 ")
                } else {
                    format!(" {n} marked · r refresh · g region · d delete · Esc clear ")
                },
                Style::default().fg(theme.ok),
            ),
        );
    }
    if app.filtered() || matches!(app.modal, Modal::Search(_)) {
        use super::state::AccountFilter::*;
        let filter = match (app.filter, zh) {
            (All, _) => "",
            (Healthy, true) => "健康",
            (Healthy, false) => "Healthy",
            (Extra, true) => "附加包",
            (Extra, false) => "Extra",
            (Expiring, true) => "7天内到期",
            (Expiring, false) => "Due in 7d",
        };
        let hint = if matches!(app.modal, Modal::Search(_)) {
            "▏ Enter / Esc"
        } else {
            "  Esc ×"
        };
        notices.insert(
            0,
            Span::styled(
                format!(
                    " {filter} / {}{hint} ",
                    truncate_to_display_width(&app.query, avail_w.saturating_sub(30).min(32))
                ),
                Style::default().fg(active_accent),
            ),
        );
    }
    notices.push(Span::styled(
        "─".repeat(avail_w.saturating_sub(line_width(&notices))),
        Style::default().fg(theme.border_subtle),
    ));
    f.render_widget(Paragraph::new(Line::from(notices)), rows[2]);
}

fn render_batch(f: &mut Frame, area: Rect, app: &TuiApp, region: Option<Region>, offset: usize) {
    let zh = app.lang == Language::Zh;
    let t = app.theme;
    let n = app.marked.len();
    let title = match (region, zh) {
        (None, true) => format!(" 删除 {n} 个账号？ "),
        (None, false) => format!(" Delete {n} accounts? "),
        (Some(r), true) => format!(" {n} 个账号改为 < {} > ", r.short_tag()),
        (Some(r), false) => format!(" Set {n} accounts to < {} > ", r.short_tag()),
    };
    let popup = centered_rect_clamped(48, 76, 76, 8 + n.min(10) as u16, area);
    f.render_widget(Clear, popup);
    let block = t.modal_block(
        Line::from(title),
        Some(Line::from(" Esc ")),
        if region.is_some() { t.info } else { t.err },
    );
    let rows = usize::from(block.inner(popup).height.saturating_sub(4)).max(1);
    let start = offset.min(n.saturating_sub(rows));
    let mut lines = vec![Line::from(if zh {
        " ↑↓ 查看 · y 确认 · Esc 取消"
    } else {
        " ↑↓ review · y confirm · Esc cancel"
    })];
    if region.is_some() {
        lines.push(Line::from(if zh {
            " ←→ 选择区域，变更会清空旧额度和历史"
        } else {
            " ←→ region · changes clear quota history"
        }));
    }
    lines.push(Line::from(Span::styled(
        if zh {
            " 不修改环境变量或自定义地址"
        } else {
            " Environment and custom URLs stay unchanged"
        },
        Style::default().fg(t.warn),
    )));
    for (i, name) in app.marked.iter().enumerate().skip(start).take(rows) {
        let active = app
            .snapshots
            .iter()
            .any(|s| s.account.name == *name && (s.is_active_user || s.is_active_process));
        lines.push(Line::from(Span::styled(
            format!(
                " {}/{}  {}{}",
                i + 1,
                n,
                if active {
                    if zh {
                        "[生效] "
                    } else {
                        "[active] "
                    }
                } else {
                    ""
                },
                name
            ),
            Style::default().fg(if active { t.warn } else { t.text_primary }),
        )));
    }
    f.render_widget(Paragraph::new(lines).block(block), popup);
}

fn trend_line(s: &AccountSnapshot, lang: Language, t: Theme) -> Line<'static> {
    let zh = lang == Language::Zh;
    let trend = s.account.trend();
    let graph = trend.graph;
    let label = if zh { "消耗" } else { "Usage" };
    let prediction = if matches!(s.state, FetchState::Err(_)) {
        if zh {
            "缓存".into()
        } else {
            "cached".into()
        }
    } else if s
        .account
        .cached_quota
        .as_ref()
        .is_some_and(|q| q.total_capacity() > 0. && q.total_remaining() == 0.)
    {
        if zh {
            "已用尽".into()
        } else {
            "empty".into()
        }
    } else if let Some(h) = trend.hours_left {
        let eta = if h < 0.1 {
            "<0.1".into()
        } else {
            format!("{h:.1}")
        };
        if zh {
            format!("预计 {eta}h 耗尽")
        } else {
            format!("~{eta}h left")
        }
    } else if zh {
        "暂无预估".into()
    } else {
        "ETA —".into()
    };
    let rate = trend
        .per_hour
        .map(|v| format!("  {}/h", format_credits(v)))
        .unwrap_or_default();
    Line::from(vec![
        Span::styled(format!("{label} "), Style::default().fg(t.text_muted)),
        Span::styled(
            if graph.is_empty() {
                "—".into()
            } else {
                graph
            },
            Style::default().fg(t.info),
        ),
        Span::raw(format!("{rate}  {prediction}")),
    ])
}

fn render_buckets(f: &mut Frame, area: Rect, app: &TuiApp) {
    let Some(s) = app.selected_snapshot() else {
        return;
    };
    let lang = app.lang;
    let zh = lang == Language::Zh;
    let t = app.theme;
    let accent = t.region_accent(app.active_tab);
    let popup = centered_rect_clamped(52, 80, 72, 17, area);
    f.render_widget(Clear, popup);
    let title = if zh { "分包明细" } else { "Credit details" };
    let block = t.modal_block(
        Line::from(format!(" {title} · {} ", s.account.name)),
        Some(Line::from(" Esc ")),
        accent,
    );
    let mut lines = Vec::new();
    if let Some(q) = &s.account.cached_quota {
        lines.push(trend_line(s, lang, t));
        lines.push(Line::from(format!(
            " {}  {}",
            if zh { "账号周期" } else { "Account cycle" },
            format_expiry(q.expires_at, lang)
        )));
        for (label, b) in [
            (lang.tui_bucket_plan(), &q.plan),
            (lang.tui_bucket_addon(), &q.addon),
            (lang.tui_bucket_org(), &q.org),
        ] {
            let Some(b) = b else { continue };
            let status = match (b.available, zh) {
                (true, true) => "剩余",
                (true, false) => "left",
                (false, true) => "不可用",
                (false, false) => "inactive",
            };
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                Span::styled(
                    format!(" {label}  "),
                    Style::default().fg(accent).add_modifier(Modifier::BOLD),
                ),
                Span::raw(format!(
                    "{status} {} / {}",
                    format_credits(b.remaining),
                    format_credits(b.total)
                )),
            ]));
            let (_, color) = format_compact_expiry(b.expires_at, lang, t);
            let date = if b.expires_at.is_some() {
                format_expiry(b.expires_at, lang)
            } else if zh {
                "未提供".into()
            } else {
                "Unknown".into()
            };
            lines.push(Line::from(Span::styled(
                format!("   {}  {date}", lang.tui_bucket_expires()),
                Style::default().fg(color),
            )));
        }
    } else {
        lines.push(Line::from(lang.detail_no_quota()));
    }
    f.render_widget(Paragraph::new(lines).block(block), popup);
}

// 响应式工作区：宽屏 (>= 112) 左右分栏；窄屏 (< 112) 上下堆叠自适应
fn render_workspace(f: &mut Frame, area: Rect, app: &mut TuiApp) {
    if area.width >= WIDE_BREAKPOINT {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Percentage(62),
                Constraint::Length(1),
                Constraint::Fill(1),
            ])
            .split(area);
        render_table(f, cols[0], app, true);
        render_inspector_wide(f, cols[2], app);
    } else {
        let show_identity = area.width >= COMPACT_ID_MIN_WIDTH;
        let details_h = if area.height >= 16 {
            8
        } else if area.height >= 12 {
            6
        } else {
            0
        };
        if details_h > 0 {
            let rows = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(5), Constraint::Length(details_h)])
                .split(area);
            render_table(f, rows[0], app, show_identity);
            render_inspector_compact(f, rows[1], app);
        } else {
            render_table(f, area, app, show_identity);
        }
    }
}

// 渲染当前选中区域页签下的账号列表表格：支持 5 列（含身份）与 4 列（窄屏隐藏身份）自适应
fn table_window(count: usize, height: usize, state: &TableState) -> Range<usize> {
    if count == 0 || height == 0 {
        return 0..0;
    }
    let mut offset = state.offset().min(count - 1);
    if let Some(selected) = state.selected().map(|row| row.min(count - 1)) {
        offset = offset.clamp(selected.saturating_add(1).saturating_sub(height), selected);
    }
    offset..(offset + height).min(count)
}

fn format_compact_expiry(
    dt: Option<DateTime<Utc>>,
    lang: Language,
    theme: Theme,
) -> (String, Color) {
    let Some(exp) = dt else {
        return ("-".to_string(), theme.text_muted);
    };
    let diff = exp.signed_duration_since(Utc::now());
    let days = diff.num_days();
    if diff.num_seconds() < 0 {
        (lang.expiry_expired().to_string(), theme.err)
    } else if days == 0 {
        (lang.expiry_lt_one_day().to_string(), theme.err)
    } else if diff <= chrono::Duration::days(7) {
        (
            format!("{days}{}", lang.expiry_days_suffix()),
            if diff <= chrono::Duration::days(3) {
                theme.err
            } else {
                theme.warn
            },
        )
    } else {
        (
            format!("{days}{}", lang.expiry_days_suffix()),
            theme.text_secondary,
        )
    }
}

fn available_extra_credits(addon: Option<&QuotaBucket>, org: Option<&QuotaBucket>) -> f64 {
    let mut sum = 0.0;
    if let Some(a) = addon.filter(|b| b.available && (b.total > 0.0 || b.remaining > 0.0)) {
        sum += a.remaining.max(0.0);
    }
    if let Some(o) = org.filter(|b| b.available && (b.total > 0.0 || b.remaining > 0.0)) {
        sum += o.remaining.max(0.0);
    }
    sum
}

fn extra_and_expiry_line(snap: &AccountSnapshot, lang: Language, theme: Theme) -> Line<'static> {
    if matches!(snap.state, FetchState::Err(_)) {
        return Line::from(Span::styled("-", Style::default().fg(theme.text_muted)))
            .right_aligned();
    }
    let Some(q) = &snap.account.cached_quota else {
        return Line::from(Span::styled("-", Style::default().fg(theme.text_muted)))
            .right_aligned();
    };

    let extra = available_extra_credits(q.addon.as_ref(), q.org.as_ref());
    let (exp_txt, exp_color) = format_compact_expiry(q.expires_at, lang, theme);

    let mut spans = Vec::new();
    if extra > 0.0 {
        spans.push(Span::styled(
            lang.tui_extra_included(&format_credits(extra)),
            Style::default().fg(theme.info),
        ));
        spans.push(Span::styled(" · ", Style::default().fg(theme.text_muted)));
    }
    spans.push(Span::styled(exp_txt, Style::default().fg(exp_color)));
    Line::from(spans).right_aligned()
}

fn format_usage_pct(pct: f64) -> String {
    let safe = if pct.is_finite() {
        pct.clamp(0.0, 100.0)
    } else {
        0.0
    };
    format!(" ({safe:.0}%)")
}

fn render_table(f: &mut Frame, area: Rect, app: &mut TuiApp, show_identity: bool) {
    let lang = app.lang;
    let theme = app.theme;
    let active_tab = app.active_tab;
    let active_region = active_tab.as_region();
    let accent = theme.region_accent(active_tab);
    let count = app.tab_count(active_tab);

    let selected_abs = app.table_state_for(active_tab).selected();
    let title_left = Line::from(Span::styled(
        format!(" {} ", lang.tui_accounts_panel_title(active_region)),
        Style::default().fg(accent).add_modifier(Modifier::BOLD),
    ));
    let title_right = (count > 0).then(|| {
        let pos = selected_abs.map_or(0, |i| i.min(count - 1) + 1);
        Line::from(Span::styled(
            format!(" {pos} / {count} "),
            Style::default().fg(theme.text_muted),
        ))
    });
    let block = theme.panel_block(title_left, title_right, accent);

    if count == 0 {
        let msg = Paragraph::new(vec![
            Line::from(""),
            Line::from(Span::styled(
                if app.filtered() {
                    if lang == Language::Zh {
                        "  没有匹配账号 · Esc 清除筛选"
                    } else {
                        "  No matches · Esc to reset"
                    }
                    .to_owned()
                } else {
                    format!("  {}", lang.tui_empty_tab_table(active_region))
                },
                Style::default().fg(theme.text_muted),
            )),
        ])
        .block(block)
        .wrap(Wrap { trim: false });
        f.render_widget(msg, area);
        return;
    }

    let header_style = Style::default()
        .fg(theme.text_muted)
        .add_modifier(Modifier::BOLD);
    let header = if show_identity {
        let [h0, h1, h2, h3, h4] = lang.tui_table_headers_wide();
        Row::new([
            Cell::new(h0),
            Cell::new(h1),
            Cell::new(h2),
            Cell::new(h3),
            Cell::new(Line::from(h4).right_aligned()),
        ])
        .style(header_style)
    } else {
        let [h0, h1, h2, h3] = lang.tui_table_headers_compact();
        Row::new([
            Cell::new(h0),
            Cell::new(h1),
            Cell::new(h2),
            Cell::new(Line::from(h3).right_aligned()),
        ])
        .style(header_style)
    };

    let inner_area = block.inner(area);
    let height = usize::from(inner_area.height.saturating_sub(1)); // table header
    let spinner_ch = SPINNER_FRAMES[app.spinner_idx];
    let state = app.table_state_for_mut(active_tab);
    let window = table_window(count, height, state);
    let window_start = window.start;
    let selected = state
        .selected()
        .and_then(|row| window.contains(&row).then(|| row - window.start));
    if !window.is_empty() {
        *state.offset_mut() = window.start;
    }
    let mut local_state = TableState::default().with_selected(selected);

    let rows = app.tab_indices(active_tab)[window]
        .iter()
        .enumerate()
        .map(|(row, &idx)| {
            let snap = &app.snapshots[idx];
            let is_selected = selected == Some(row);
            let active_eff = snap.is_active_effective(&app.process_tokens);
            let (st, st_color) = match &snap.state {
                FetchState::Loading => (spinner_ch, theme.info),
                FetchState::Err(_) => ("✕", theme.err),
                _ if snap
                    .account
                    .cached_quota
                    .as_ref()
                    .is_some_and(|q| q.is_quota_exceeded) =>
                {
                    ("◐", theme.warn)
                }
                _ if active_eff => ("●", theme.ok),
                _ if snap.is_active_user => ("◉", theme.info),
                _ => ("·", theme.text_muted),
            };

            let mut name_spans = vec![Span::styled(
                snap.account.name.as_str(),
                if active_eff {
                    Style::default().fg(theme.ok).add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                        .fg(theme.text_primary)
                        .add_modifier(Modifier::BOLD)
                },
            )];
            if snap.cycle_reset {
                name_spans.insert(
                    0,
                    Span::styled(
                        if lang == Language::Zh { "新 " } else { "NEW " },
                        Style::default().fg(theme.ok).add_modifier(Modifier::BOLD),
                    ),
                );
            }
            if snap.account.effective_region() == Region::Auto {
                name_spans.push(Span::styled(" AUTO", Style::default().fg(theme.text_muted)));
            }
            if app.marked.contains(&snap.account.name) {
                name_spans.insert(
                    0,
                    Span::styled(
                        "[x] ",
                        Style::default().fg(theme.info).add_modifier(Modifier::BOLD),
                    ),
                );
            }
            let name_cell = Cell::from(Line::from(name_spans));

            let plan_line: Line<'static> = match &snap.state {
                FetchState::Err(err) => {
                    let short: String = err.chars().take(24).collect();
                    Line::from(Span::styled(
                        format!("ERR: {short}"),
                        Style::default().fg(theme.err),
                    ))
                }
                _ => {
                    if let Some(q) = &snap.account.cached_quota {
                        let total_cap = q.total_capacity();
                        if total_cap > 0.0 {
                            let pct = q.total_usage_pct();
                            let (remaining_style, total_style) =
                                theme.table_quota_styles(pct, is_selected);
                            let pct_style = if is_selected && theme.mode == ColorMode::Ansi16 {
                                Style::default().fg(Color::Black)
                            } else {
                                Style::default().fg(theme.quota_color(pct))
                            };
                            Line::from(vec![
                                Span::styled(
                                    format_credits(q.total_remaining()),
                                    remaining_style,
                                ),
                                Span::styled(
                                    format!("/{}", format_credits(total_cap)),
                                    total_style,
                                ),
                                Span::styled(format_usage_pct(pct), pct_style),
                            ])
                        } else {
                            let pct = q.total_usage_pct();
                            let (rem_style, _) = theme.table_quota_styles(pct, is_selected);
                            Line::from(Span::styled(
                                format!(
                                    "{} {}",
                                    format_credits(q.total_remaining()),
                                    lang.rem_short()
                                ),
                                rem_style,
                            ))
                        }
                    } else if snap.state == FetchState::Loading {
                        Line::from(Span::styled(
                            lang.fetching().to_string(),
                            Style::default().fg(theme.info),
                        ))
                    } else {
                        Line::from(Span::styled(
                            lang.not_fetched().to_string(),
                            Style::default().fg(theme.text_muted),
                        ))
                    }
                }
            };

            let extra_cell = Cell::from(extra_and_expiry_line(snap, lang, theme));
            let st_cell = Cell::new(format!(" {st}")).style(
                Style::default()
                    .fg(st_color)
                    .add_modifier(Modifier::BOLD),
            );

            let table_row = if show_identity {
                let identity = snap
                    .account
                    .cached_profile
                    .as_ref()
                    .and_then(|p| p.email.as_deref().or(p.username.as_deref()))
                    .map_or_else(|| Cow::Owned(mask_key(&snap.account.key)), Cow::Borrowed);
                let id_cell =
                    Cell::new(identity).style(Style::default().fg(theme.text_secondary));
                Row::new([
                    st_cell,
                    name_cell,
                    id_cell,
                    Cell::from(plan_line),
                    extra_cell,
                ])
            } else {
                Row::new([st_cell, name_cell, Cell::from(plan_line), extra_cell])
            };
            if is_selected {
                table_row.style(theme.selected_row_style())
            } else {
                table_row
            }
        });

    let widths: Vec<Constraint> = if show_identity {
        vec![
            Constraint::Length(3),
            Constraint::Length(15),
            Constraint::Min(14),
            Constraint::Length(20),
            Constraint::Length(17),
        ]
    } else {
        vec![
            Constraint::Length(3),
            Constraint::Min(14),
            Constraint::Length(19),
            Constraint::Length(16),
        ]
    };

    // 通过 Row::style 渲染选中行底色/反色，避免 Table::row_highlight_style 覆盖单元格自身的背景色（如 ANSI 16 色危急额度底色）。
    let table = Table::new(rows, widths)
        .header(header)
        .block(block)
        .highlight_symbol(Line::from(Span::styled(
            "▎",
            Style::default().fg(accent).add_modifier(Modifier::BOLD),
        )));

    f.render_stateful_widget(table, area, &mut local_state);

    if count > height && height > 0 {
        let mut sb_state =
            ScrollbarState::new(count.saturating_sub(height)).position(window_start);
        f.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .thumb_style(Style::default().fg(accent))
                .track_style(Style::default().fg(theme.border_subtle)),
            inner_area,
            &mut sb_state,
        );
    }
}

fn inspector_status_badge(
    snap: &AccountSnapshot,
    app: &TuiApp,
) -> (&'static str, Color, &'static str) {
    let lang = app.lang;
    let theme = app.theme;
    if matches!(snap.state, FetchState::Err(_)) {
        return (lang.tui_status_error(), theme.err, "✕");
    }
    if snap.is_active_effective(&app.process_tokens) {
        let is_override = app
            .process_tokens
            .for_region(snap.account.effective_region())
            .is_some_and(|p| {
                app.user_tokens.for_region(snap.account.effective_region()) != Some(p)
            });
        if is_override {
            return (lang.tui_status_active_override(), theme.warn, "●");
        }
        return (lang.tui_status_active_synced(), theme.ok, "●");
    }
    if snap.is_active_user {
        return (lang.tui_status_user_env(), theme.info, "◉");
    }
    (lang.tui_status_inactive(), theme.text_muted, "·")
}

fn aligned_meta_line(label: &str, value: String, label_w: usize, theme: Theme) -> Line<'static> {
    let pad = label_w.saturating_sub(display_width(label));
    Line::from(vec![
        Span::styled(
            format!("{label}{}", " ".repeat(pad)),
            Style::default().fg(theme.text_muted),
        ),
        Span::raw("  "),
        Span::styled(value, Style::default().fg(theme.text_secondary)),
    ])
}

fn bucket_progress_line(
    label: &str,
    bucket: &QuotaBucket,
    label_w: usize,
    bar_w: usize,
    theme: Theme,
) -> Line<'static> {
    let pad = label_w.saturating_sub(display_width(label));
    let mut spans = vec![
        Span::styled(
            format!("{label}{}", " ".repeat(pad)),
            Style::default().fg(theme.text_secondary),
        ),
        Span::raw(" "),
    ];
    spans.extend(theme.smooth_bar_spans(bucket.percentage, bar_w));
    spans.push(Span::raw(" "));
    spans.push(Span::styled(
        format!(
            "{}/{}",
            format_credits(bucket.remaining),
            format_credits(bucket.total)
        ),
        Style::default().fg(theme.text_primary),
    ));
    spans.push(Span::styled(
        format!(" ({:.0}%)", bucket.percentage),
        Style::default().fg(theme.quota_color(bucket.percentage)),
    ));
    Line::from(spans)
}

// 渲染宽屏右侧结构化账号详情 Inspector 面板
fn render_inspector_wide(f: &mut Frame, area: Rect, app: &TuiApp) {
    let lang = app.lang;
    let theme = app.theme;
    let accent = theme.region_accent(app.active_tab);

    let title_left = Line::from(Span::styled(
        format!(" {} ", lang.tui_inspector_title()),
        Style::default()
            .fg(theme.text_secondary)
            .add_modifier(Modifier::BOLD),
    ));
    let title_right = app.selected_snapshot().map(|s| {
        Line::from(Span::styled(
            format!(" {} ", s.account.effective_region().short_tag()),
            Style::default().fg(accent),
        ))
    });
    let block = theme
        .panel_block(title_left, title_right, theme.border_muted)
        .padding(Padding::horizontal(1));
    let inner = block.inner(area);
    f.render_widget(block, area);

    let Some(snap) = app.selected_snapshot() else {
        f.render_widget(
            Paragraph::new(vec![
                Line::from(""),
                Line::from(Span::styled(
                    lang.tui_no_selected(app.active_tab.as_region()),
                    Style::default().fg(theme.text_muted),
                )),
            ])
            .wrap(Wrap { trim: false }),
            inner,
        );
        return;
    };

    let acc = &snap.account;
    let eff_reg = acc.effective_region();
    let (status_label, status_color, status_icon) = inspector_status_badge(snap, app);
    let identity = acc
        .cached_profile
        .as_ref()
        .map(|p| match (&p.username, &p.email) {
            (Some(u), Some(e)) => format!("{u} <{e}>"),
            (None, Some(e)) => e.clone(),
            (Some(u), None) => u.clone(),
            (None, None) => mask_key(&acc.key),
        })
        .unwrap_or_else(|| mask_key(&acc.key));
    let tier = acc
        .cached_quota
        .as_ref()
        .and_then(|q| q.user_type.as_deref())
        .or_else(|| {
            acc.cached_profile
                .as_ref()
                .and_then(|p| p.user_type.as_deref())
        })
        .unwrap_or("-");

    let mut lines = vec![
        Line::from(vec![
            Span::styled(
                acc.name.clone(),
                Style::default()
                    .fg(theme.text_primary)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("  "),
            Span::styled(
                format!("{status_icon} {status_label}"),
                Style::default()
                    .fg(status_color)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(vec![
            Span::styled(identity, Style::default().fg(theme.text_secondary)),
            Span::styled(format!(" · {tier}"), Style::default().fg(theme.text_muted)),
        ]),
        Line::from(""),
    ];

    let label_w = match lang {
        Language::Zh => 8,
        Language::En => 8,
    };
    let bar_w = if inner.width >= 42 { 10 } else { 7 };

    if let Some(q) = &acc.cached_quota {
        let mut summary_spans = vec![
            Span::styled(
                format_credits(q.total_remaining()),
                Style::default().fg(accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" {}", lang.tui_credits_rem_suffix()),
                Style::default().fg(theme.text_secondary),
            ),
            Span::styled(
                format!("  / {}", format_credits(q.total_capacity())),
                Style::default().fg(theme.text_primary),
            ),
        ];
        if q.total_capacity() > 0.0 {
            let pct = q.total_usage_pct();
            summary_spans.push(Span::styled(
                format_usage_pct(pct),
                Style::default().fg(theme.quota_color(pct)),
            ));
        }
        lines.push(Line::from(summary_spans));
        lines.push(trend_line(snap, lang, theme));
        let visible_extra = |b: &&QuotaBucket| b.available && (b.total > 0.0 || b.remaining > 0.0);
        for (label, bucket) in [
            (lang.tui_bucket_plan(), q.plan.as_ref()),
            (
                lang.tui_bucket_addon(),
                q.addon.as_ref().filter(visible_extra),
            ),
            (lang.tui_bucket_org(), q.org.as_ref().filter(visible_extra)),
        ] {
            let Some(bucket) = bucket else { continue };
            lines.push(bucket_progress_line(label, bucket, label_w, bar_w, theme));
            if bucket.expires_at.is_some() {
                let (_, color) = format_compact_expiry(bucket.expires_at, lang, theme);
                lines.push(Line::from(Span::styled(
                    format!(
                        "  {}  {}",
                        lang.tui_bucket_expires(),
                        format_expiry(bucket.expires_at, lang)
                    ),
                    Style::default().fg(color),
                )));
            }
        }
        let mut expiry = aligned_meta_line(
            lang.tui_bucket_expires(),
            format_expiry(q.expires_at, lang),
            label_w,
            theme,
        );
        if let Some(value) = expiry.spans.last_mut() {
            value.style = value
                .style
                .fg(format_compact_expiry(q.expires_at, lang, theme).1);
        }
        lines.push(expiry);
    } else if !matches!(snap.state, FetchState::Err(_)) {
        lines.push(Line::from(Span::styled(
            lang.detail_no_quota(),
            Style::default().fg(theme.text_muted),
        )));
    }

    let rule_w = usize::from(inner.width).min(48);
    if rule_w > 0 {
        lines.push(Line::from(Span::styled(
            "─".repeat(rule_w),
            Style::default().fg(theme.border_subtle),
        )));
    }

    let cli_name = Path::new(app.cli_bin_for(eff_reg))
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("qodercli")
        .to_string();
    let checked_str = acc
        .last_checked_at
        .map(|d| d.with_timezone(&Local).format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| lang.detail_never().to_string());

    lines.push(aligned_meta_line(
        lang.tui_meta_token(),
        mask_key(&acc.key),
        label_w,
        theme,
    ));
    lines.push(aligned_meta_line(
        lang.tui_meta_env(),
        eff_reg.env_token_key().to_string(),
        label_w,
        theme,
    ));
    lines.push(aligned_meta_line(
        lang.tui_meta_cli(),
        cli_name,
        label_w,
        theme,
    ));
    lines.push(aligned_meta_line(
        lang.tui_meta_endpoint(),
        acc.effective_endpoint(),
        label_w,
        theme,
    ));
    lines.push(aligned_meta_line(
        lang.tui_meta_checked(),
        checked_str,
        label_w,
        theme,
    ));
    lines.push(aligned_meta_line(
        lang.tui_meta_note(),
        acc.note.as_deref().unwrap_or("-").to_string(),
        label_w,
        theme,
    ));

    if let FetchState::Err(err) = &snap.state {
        lines.push(Line::from(""));
        lines.push(Line::from(vec![
            Span::styled(
                format!("✕ {}: ", lang.tui_status_error()),
                Style::default().fg(theme.err).add_modifier(Modifier::BOLD),
            ),
            Span::styled(err.clone(), Style::default().fg(theme.err)),
        ]));
        lines.push(Line::from(Span::styled(
            lang.tui_doctor_tip(&acc.name),
            Style::default().fg(theme.text_secondary),
        )));
    }

    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
}

// 渲染窄屏底部紧凑双列详情面板
fn render_inspector_compact(f: &mut Frame, area: Rect, app: &TuiApp) {
    let lang = app.lang;
    let theme = app.theme;
    let accent = theme.region_accent(app.active_tab);

    let Some(snap) = app.selected_snapshot() else {
        let block = theme
            .panel_block(
                Line::from(Span::styled(
                    format!(" {} ", lang.tui_inspector_title()),
                    Style::default().fg(theme.text_secondary),
                )),
                None,
                theme.border_muted,
            )
            .padding(Padding::horizontal(1));
        let p = Paragraph::new(lang.tui_no_selected(app.active_tab.as_region()))
            .style(Style::default().fg(theme.text_muted))
            .block(block);
        f.render_widget(p, area);
        return;
    };

    let acc = &snap.account;
    let title_left = Line::from(Span::styled(
        format!(" {} ", lang.tui_inspector_compact_title(&acc.name)),
        Style::default()
            .fg(theme.text_secondary)
            .add_modifier(Modifier::BOLD),
    ));
    let title_right = Line::from(Span::styled(
        format!(
            " {} · {} ",
            acc.effective_region().short_tag(),
            mask_key(&acc.key)
        ),
        Style::default().fg(theme.text_muted),
    ));
    let block = theme
        .panel_block(title_left, Some(title_right), theme.border_muted)
        .padding(Padding::horizontal(1));
    let inner = block.inner(area);
    f.render_widget(block, area);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let identity = acc
        .cached_profile
        .as_ref()
        .and_then(|p| p.email.clone().or_else(|| p.username.clone()))
        .unwrap_or_else(|| mask_key(&acc.key));
    let tier = acc
        .cached_quota
        .as_ref()
        .and_then(|q| q.user_type.as_deref())
        .unwrap_or("-");

    if inner.width >= 60 {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Percentage(48),
                Constraint::Length(1),
                Constraint::Fill(1),
            ])
            .split(inner);

        let left_lines = vec![
            aligned_meta_line(lang.tui_meta_cli(), format!("{identity} ({tier})"), 5, theme),
            aligned_meta_line(lang.tui_meta_endpoint(), acc.effective_endpoint(), 5, theme),
            aligned_meta_line(
                lang.tui_meta_note(),
                acc.note.as_deref().unwrap_or("-").to_string(),
                5,
                theme,
            ),
        ];
        f.render_widget(Paragraph::new(left_lines).wrap(Wrap { trim: true }), cols[0]);

        let sep: Vec<Line> = (0..inner.height)
            .map(|_| Line::from(Span::styled("│", Style::default().fg(theme.border_subtle))))
            .collect();
        f.render_widget(Paragraph::new(sep), cols[1]);

        let mut right_lines = Vec::new();
        if let FetchState::Err(err) = &snap.state {
            right_lines.push(Line::from(Span::styled(
                format!("✕ {err}"),
                Style::default().fg(theme.err),
            )));
            right_lines.push(Line::from(Span::styled(
                lang.tui_doctor_tip(&acc.name),
                Style::default().fg(theme.text_secondary),
            )));
        } else if let Some(q) = &acc.cached_quota {
            let mut summary_spans = vec![
                Span::styled(
                    format!("{} ", lang.tui_rem_short_label()),
                    Style::default().fg(theme.text_muted),
                ),
                Span::styled(
                    format_credits(q.total_remaining()),
                    Style::default().fg(accent).add_modifier(Modifier::BOLD),
                ),
            ];
            if q.total_capacity() > 0.0 {
                let pct = q.total_usage_pct();
                summary_spans.push(Span::styled(
                    format!("/{}", format_credits(q.total_capacity())),
                    Style::default().fg(theme.text_primary),
                ));
                summary_spans.push(Span::styled(
                    format_usage_pct(pct),
                    Style::default().fg(theme.quota_color(pct)),
                ));
            } else {
                summary_spans.push(Span::styled(
                    format!(" {}", lang.credits_unit()),
                    Style::default().fg(theme.text_secondary),
                ));
            }
            summary_spans.push(Span::styled(
                format!("  {}", format_expiry(q.expires_at, lang)),
                Style::default().fg(theme.text_secondary),
            ));
            right_lines.push(Line::from(summary_spans));
            right_lines.push(trend_line(snap, lang, theme));
            if let Some(plan) = &q.plan {
                right_lines.push(bucket_progress_line(
                    lang.tui_bucket_plan(),
                    plan,
                    6,
                    8,
                    theme,
                ));
            }
            if let Some(addon) = q
                .addon
                .as_ref()
                .filter(|b| b.available && (b.total > 0.0 || b.remaining > 0.0))
            {
                right_lines.push(bucket_progress_line(
                    lang.tui_bucket_addon(),
                    addon,
                    6,
                    8,
                    theme,
                ));
            }
            if let Some(org) = q
                .org
                .as_ref()
                .filter(|b| b.available && (b.total > 0.0 || b.remaining > 0.0))
            {
                right_lines.push(bucket_progress_line(
                    lang.tui_bucket_org(),
                    org,
                    6,
                    8,
                    theme,
                ));
            }
        } else {
            right_lines.push(Line::from(Span::styled(
                lang.detail_no_quota(),
                Style::default().fg(theme.text_muted),
            )));
        }
        let right_rect = Rect::new(
            cols[2].x.saturating_add(1),
            cols[2].y,
            cols[2].width.saturating_sub(1),
            cols[2].height,
        );
        f.render_widget(Paragraph::new(right_lines).wrap(Wrap { trim: true }), right_rect);
    } else {
        let mut lines = vec![Line::from(Span::styled(
            format!("{identity} ({tier})"),
            Style::default().fg(theme.text_secondary),
        ))];
        if let Some(q) = &acc.cached_quota {
            if q.total_capacity() > 0.0 {
                let pct = q.total_usage_pct();
                lines.push(Line::from(vec![
                    Span::styled(
                        format_credits(q.total_remaining()),
                        Style::default().fg(accent).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("/{}", format_credits(q.total_capacity())),
                        Style::default().fg(theme.text_primary),
                    ),
                    Span::styled(
                        format_usage_pct(pct),
                        Style::default().fg(theme.quota_color(pct)),
                    ),
                ]));
            } else {
                lines.push(Line::from(Span::styled(
                    format!("{} {}", format_credits(q.total_remaining()), lang.credits_unit()),
                    Style::default().fg(accent).add_modifier(Modifier::BOLD),
                )));
            }
        }
        if let FetchState::Err(err) = &snap.state {
            lines.push(Line::from(Span::styled(
                format!("✕ {err}"),
                Style::default().fg(theme.err),
            )));
        }
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
    }
}

fn truncate_to_display_width(s: &str, max_w: usize) -> String {
    if display_width(s) <= max_w {
        return s.to_string();
    }
    let mut out = String::new();
    let mut used = 0usize;
    let target = max_w.saturating_sub(1);
    for ch in s.chars() {
        let cw = if ch.is_ascii() { 1 } else { 2 };
        if used + cw > target {
            break;
        }
        out.push(ch);
        used += cw;
    }
    if max_w > 0 {
        out.push('…');
    }
    out
}

// 底栏先显示操作反馈或微提示，再按可用宽度显示快捷键。
fn render_footer(f: &mut Frame, area: Rect, app: &TuiApp, shortcut_lines: Vec<Line<'static>>) {
    let lang = app.lang;
    let theme = app.theme;

    let max_toast_w = usize::from(area.width).saturating_sub(3);
    let toast_line = if let Some((msg, is_err, _)) = &app.toast {
        let (icon, color) = if *is_err {
            (" ✗ ", theme.err)
        } else {
            (" ✓ ", theme.ok)
        };
        Line::from(vec![
            Span::styled(icon, Style::default().fg(color).add_modifier(Modifier::BOLD)),
            Span::styled(
                truncate_to_display_width(msg, max_toast_w),
                Style::default().fg(color),
            ),
        ])
    } else {
        Line::from(Span::styled(
            format!(
                " {}",
                truncate_to_display_width(&lang.tui_idle_hint(app.active_cli_bin()), max_toast_w)
            ),
            Style::default().fg(theme.text_muted),
        ))
    };
    let lines = std::iter::once(toast_line)
        .chain(shortcut_lines)
        .collect::<Vec<_>>();
    f.render_widget(Paragraph::new(lines), area);
}

fn footer_shortcut_lines(width: u16, app: &TuiApp) -> Vec<Line<'static>> {
    let lang = app.lang;
    let theme = app.theme;
    let tab = app.active_tab;
    let width = usize::from(width);
    let right_spans = vec![
        theme.kbd_span("?", false, tab),
        Span::styled(
            format!(" {}  ", lang.tui_key_help()),
            Style::default().fg(theme.text_secondary),
        ),
        theme.kbd_span("q", false, tab),
        Span::styled(
            format!(" {} ", lang.tui_key_quit()),
            Style::default().fg(theme.text_secondary),
        ),
    ];
    let right_w = line_width(&right_spans);

    let items = [
        ("Enter", lang.tui_key_switch(), true),
        ("x", lang.tui_key_run(), false),
        ("s", lang.tui_key_sort(), false),
        ("l", lang.tui_key_language(), false),
        ("u", lang.tui_key_update(), false),
        ("c", lang.tui_key_clear(), false),
        ("p", lang.tui_key_proxy(), false),
        ("i", lang.tui_key_import(), false),
        ("b", lang.tui_key_best(), false),
        ("r", lang.tui_key_refresh(), false),
        ("a", lang.tui_key_add(), false),
        ("d", lang.tui_key_del(), false),
        ("Tab", lang.tui_key_tab(), false),
        ("↑↓", lang.tui_key_move(), false),
    ];

    let mut lines = Vec::new();
    let mut spans = vec![Span::raw(" ")];
    let mut used_w = 1usize;
    let mut limit = width.saturating_sub(right_w);
    for (k, label, primary) in items {
        let key = theme.kbd_span(k, primary, tab);
        let label = Span::styled(
            format!(" {label}  "),
            Style::default().fg(theme.text_secondary),
        );
        let item_w = display_width(&key.content) + display_width(&label.content);
        if used_w + item_w > limit && (lines.is_empty() || used_w > 1) {
            if lines.is_empty() {
                spans.push(Span::raw(" ".repeat(limit.saturating_sub(used_w))));
                spans.extend(right_spans.iter().cloned());
            }
            lines.push(Line::from(spans));
            spans = vec![Span::raw(" ")];
            used_w = 1;
            limit = width;
        }
        if used_w + item_w <= limit {
            spans.extend([key, label]);
            used_w += item_w;
        }
    }
    if lines.is_empty() {
        spans.push(Span::raw(" ".repeat(limit.saturating_sub(used_w))));
        spans.extend(right_spans);
    }
    if spans.len() > 1 {
        lines.push(Line::from(spans));
    }
    lines
}

// 计算水平按百分比、垂直固定高度的居中矩形区域，用于渲染模态弹窗（供现有单测验证）
#[cfg(test)]
pub(super) fn centered_rect(percent_x: u16, height: u16, r: Rect) -> Rect {
    let popup_layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Fill(1),
            Constraint::Length(height),
            Constraint::Fill(1),
        ])
        .split(r);

    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(popup_layout[1])[1]
}

// 估算终端字符显示宽度（ASCII 与符号/箭头占 1 列，CJK/全角/Emoji 占 2 列）
pub(super) fn char_display_width(c: char) -> usize {
    if c.is_ascii() {
        return 1;
    }
    match c as u32 {
        0x1100..=0x115F
        | 0x2E80..=0x303E
        | 0x3040..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE10..=0xFE19
        | 0xFE30..=0xFE6F
        | 0xFF01..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1FAFF
        | 0x20000..=0x2FFFD
        | 0x30000..=0x3FFFD => 2,
        _ => 1,
    }
}

pub(super) fn display_width(s: &str) -> usize {
    s.chars().map(char_display_width).sum()
}

fn render_update_modal(f: &mut Frame, area: Rect, tag: &str, focus: UpdateFocus, app: &TuiApp) {
    let lang = app.lang;
    let theme = app.theme;
    let tab = app.active_tab;
    let accent = theme.region_accent(tab);
    let popup = centered_rect_clamped(44, 68, 60, 11, area);
    let title = Line::styled(
        format!(" {} ", lang.modal_update_title()),
        Style::default().fg(accent).add_modifier(Modifier::BOLD),
    );
    let block = theme.modal_block(title, None, accent);
    let inner = block.inner(popup);
    f.render_widget(Clear, popup);
    f.render_widget(block, popup);
    // 整体胶囊按钮：聚焦项用强调色底+白色粗体，未聚焦项用暗底灰字，Tab 切换时底色随之变化
    let button = |label: &str, hotkey: &str, focused: bool| -> Span<'static> {
        let style = if theme.is_no_color() {
            if focused {
                Style::default().add_modifier(Modifier::BOLD | Modifier::REVERSED)
            } else {
                Style::default().fg(theme.text_secondary)
            }
        } else if focused {
            Style::default()
                .fg(theme.text_primary)
                .bg(accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(theme.text_secondary)
                .bg(theme.bg_kbd)
        };
        Span::styled(format!(" {label} {hotkey} "), style)
    };
    let lines = vec![
        Line::styled(
            lang.modal_update_versions(CURRENT_VERSION, tag),
            Style::default()
                .fg(theme.text_primary)
                .add_modifier(Modifier::BOLD),
        ),
        Line::raw(lang.modal_update_prompt()),
        Line::raw(""),
        Line::from(vec![
            button(
                lang.modal_update_confirm(),
                "y",
                focus == UpdateFocus::Confirm,
            ),
            Span::raw("  "),
            button(lang.modal_update_later(), "n", focus == UpdateFocus::Later),
        ]),
        Line::raw(""),
        Line::styled(
            lang.modal_update_keys(),
            Style::default().fg(theme.text_muted),
        ),
    ];
    f.render_widget(
        Paragraph::new(lines)
            .style(Style::default().fg(theme.text_secondary))
            .wrap(Wrap { trim: false }),
        inner,
    );
}

// 渲染“确认删除”二次确认弹窗（含账号摘要与生效状态提醒）
fn render_delete_modal(f: &mut Frame, area: Rect, name: &str, app: &TuiApp) {
    let lang = app.lang;
    let theme = app.theme;
    let snap = app.snapshots.iter().find(|s| s.account.name == name);
    let is_active = snap
        .is_some_and(|s| s.is_active_effective(&app.process_tokens) || s.is_active_user);

    let popup = centered_rect_clamped(44, 62, 58, if is_active { 11 } else { 9 }, area);
    f.render_widget(Clear, popup);

    let title_left = Line::from(Span::styled(
        format!(" ⚠ {} ", lang.modal_del_title().trim()),
        Style::default().fg(theme.err).add_modifier(Modifier::BOLD),
    ));
    let block = theme.modal_block(title_left, None, theme.err);
    let inner = block.inner(popup);
    f.render_widget(block, popup);

    let suffix = match lang {
        Language::Zh => " 吗？",
        Language::En => "?",
    };

    let mut lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::raw(lang.modal_del_prompt().trim_start()),
            Span::styled(
                format!("'{name}'"),
                Style::default()
                    .fg(theme.err)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(suffix),
        ]),
    ];

    if let Some(s) = snap {
        let reg = s.account.effective_region().short_tag();
        let masked = mask_key(&s.account.key);
        let rem = format_credits(s.remaining_credits());
        lines.push(Line::from(Span::styled(
            format!(" {reg} · {masked} · {rem} {} ", lang.credits_unit()),
            Style::default()
                .fg(theme.text_secondary)
                .bg(theme.bg_selected),
        )));
    }

    if is_active {
        lines.push(Line::from(Span::styled(
            format!("⚠ {}", lang.modal_del_active_warning()),
            Style::default().fg(theme.warn),
        )));
    }

    let rule_w = usize::from(inner.width);
    if rule_w > 0 {
        lines.push(Line::from(Span::styled(
            "─".repeat(rule_w),
            Style::default().fg(theme.border_subtle),
        )));
    }

    lines.push(Line::from(vec![
        theme.kbd_span("Esc/n", false, app.active_tab),
        Span::styled(
            format!(" {}   ", lang.modal_del_cancel_label()),
            Style::default().fg(theme.text_secondary),
        ),
        theme.kbd_span("y/Enter", false, app.active_tab),
        Span::styled(
            format!(" {}", lang.modal_del_confirm_label()),
            Style::default().fg(theme.err).add_modifier(Modifier::BOLD),
        ),
    ]));

    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_window_keeps_absolute_selection_visible_and_preserves_offset() {
        let mut state = TableState::new().with_offset(5).with_selected(Some(7));
        assert_eq!(table_window(40, 8, &state), 5..13);
        state.select(Some(15));
        assert_eq!(table_window(40, 8, &state), 8..16);
        state.select(Some(3));
        assert_eq!(table_window(40, 8, &state), 3..11);
        state.select(Some(39));
        assert_eq!(table_window(40, 8, &state), 32..40);
        assert_eq!(table_window(40, 0, &state), 0..0);
        assert_eq!(table_window(4, 8, &state), 3..4);
    }

    #[test]
    fn display_width_counts_cjk_as_double_width() {
        assert_eq!(display_width("abc"), 3);
        assert_eq!(display_width("别名"), 4);
        assert_eq!(display_width("a别"), 3);
        assert_eq!(display_width(""), 0);
    }

    #[test]
    fn centered_rect_is_centered_and_fixed_height() {
        let area = Rect::new(0, 0, 100, 40);
        let popup = centered_rect(50, 10, area);
        assert_eq!(popup.width, 50);
        assert_eq!(popup.height, 10);
        assert_eq!(popup.x, 25);
        assert_eq!(popup.y, 15);
    }

    fn build_rich_test_app(lang: Language) -> crate::tui::state::TuiApp {
        use crate::models::{AccountProfile, QuotaBucket, QuotaUsage};
        use crate::tui::theme::{ColorMode, Theme};

        let mut work = crate::tui::tests::account("work-main", Region::Global);
        work.key = "pt-work-1234567890abcdef".to_string();
        work.note = Some("Primary work pool".to_string());
        work.cached_profile = Some(AccountProfile {
            username: Some("Alice".to_string()),
            email: Some("alice@acme.dev".to_string()),
            user_id: Some("u-1".to_string()),
            user_type: Some("personal_pro".to_string()),
        });
        work.cached_quota = Some(QuotaUsage {
            user_id: Some("u-1".to_string()),
            user_type: Some("personal_pro".to_string()),
            usage_type: Some("credits".to_string()),
            is_quota_exceeded: false,
            expires_at: Some(Utc::now() + chrono::Duration::days(15)),
            plan: Some(QuotaBucket {
                expires_at: None,
                total: 3000.0,
                used: 1350.0,
                remaining: 1650.0,
                percentage: 45.0,
                unit: "credits".to_string(),
                available: true,
            }),
            addon: Some(QuotaBucket {
                expires_at: None,
                total: 500.0,
                used: 0.0,
                remaining: 500.0,
                percentage: 0.0,
                unit: "credits".to_string(),
                available: true,
            }),
            org: None,
        });

        let mut broken = crate::tui::tests::account("broken-key", Region::Global);
        broken.key = "pt-broken-1234567890".to_string();

        let (mut app, _) = crate::tui::tests::test_app(vec![work.clone(), broken]);
        app.lang = lang;
        app.theme = Theme::from_mode(ColorMode::TrueColor);
        app.process_tokens.global = Some(work.key.clone());
        app.user_tokens.global = Some(work.key);
        app.snapshots[0].is_active_process = true;
        app.snapshots[0].is_active_user = true;
        app.snapshots[0].state = FetchState::Ok;
        app.snapshots[1].state = FetchState::Err("exchange HTTP 401".to_string());
        app
    }

    fn render_to_string(app: &mut crate::tui::state::TuiApp, width: u16, height: u16) -> String {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;

        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render_ui(f, app)).unwrap();
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..height {
            let mut row = String::new();
            let mut x = 0u16;
            while x < width {
                if let Some(cell) = buf.cell((x, y)) {
                    let sym = cell.symbol();
                    row.push_str(sym);
                    let w = (display_width(sym) as u16).max(1);
                    x = x.saturating_add(w);
                } else {
                    x += 1;
                }
            }
            out.push_str(row.trim_end());
            out.push('\n');
        }
        out
    }

    #[tokio::test]
    async fn trend_and_marked_confirmations_render_in_both_languages() {
        for lang in [Language::Zh, Language::En] {
            let mut app = build_rich_test_app(lang);
            let acc = &mut app.snapshots[0].account;
            let now = Utc::now();
            for i in 0..2 {
                let q = crate::api::parse_quota_usage(
                    &serde_json::json!({"userQuota":{"total":100,"used":i*10}}),
                )
                .unwrap();
                acc.record_usage(q, now - chrono::Duration::hours(1 - i));
            }
            let screen = render_to_string(&mut app, 144, 36);
            assert!(screen.contains("9.0h") && screen.contains("10/h") && screen.contains("▁█"));
            app.toggle_mark();
            let screen = render_to_string(&mut app, 144, 36);
            assert!(screen.contains("[x]"));
            app.open_batch(false);
            let screen = render_to_string(&mut app, 88, 24);
            assert!(screen.contains(if lang == Language::Zh {
                "删除 1 个账号"
            } else {
                "Delete 1 accounts"
            }));
            app.open_batch(true);
            assert!(render_to_string(&mut app, 88, 24).contains("< CN >"));
        }
    }

    #[tokio::test]
    async fn filters_alerts_and_bucket_dates() {
        let mut app = build_rich_test_app(Language::Zh);
        app.query = "ALICE@".into();
        app.refilter();
        assert_eq!(app.active_indices().len(), 1);
        app.query.clear();
        for _ in 0..2 {
            app.cycle_filter();
            assert_eq!(app.active_indices().len(), 1);
        }
        app.cycle_filter();
        assert!(app.active_indices().is_empty());
        let q = app.snapshots[0].account.cached_quota.as_mut().unwrap();
        q.expires_at = Some(Utc::now() + chrono::Duration::days(2));
        q.plan.as_mut().unwrap().used = 3000.;
        q.addon.as_mut().unwrap().used = 400.;
        q.addon.as_mut().unwrap().expires_at = Some(Utc::now() + chrono::Duration::days(12));
        let date = q
            .addon
            .as_ref()
            .unwrap()
            .expires_at
            .unwrap()
            .with_timezone(&Local)
            .format("%Y-%m-%d")
            .to_string();
        app.refilter();
        let screen = render_to_string(&mut app, 144, 36);
        assert!(screen.contains("当前已用 97%") && screen.contains("1 个账号即将到期"));
        assert!(screen.contains(&date));
        app.modal = Modal::Buckets;
        let details = render_to_string(&mut app, 88, 24);
        assert!(details.contains(&date) && details.contains("未提供"));
        for (days, color) in [
            (3, app.theme.err),
            (7, app.theme.warn),
            (8, app.theme.text_secondary),
        ] {
            assert_eq!(
                format_compact_expiry(
                    Some(Utc::now() + chrono::Duration::days(days)),
                    app.lang,
                    app.theme
                )
                .1,
                color
            );
        }
    }

    #[tokio::test]
    async fn ansi_quota_values_remain_readable_when_selection_moves() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;

        let mut app = build_rich_test_app(Language::Zh);
        let theme = Theme::from_mode(ColorMode::Ansi16);
        app.theme = theme;
        let tab = RegionTab::Global;
        let quota_row = app
            .tab_indices(tab)
            .iter()
            .position(|&idx| app.snapshots[idx].account.name == "work-main")
            .unwrap();
        let quota_index = app.tab_indices(tab)[quota_row];
        app.snapshots[quota_index]
            .account
            .cached_quota
            .as_mut()
            .unwrap()
            .addon = None;

        for (
            remaining,
            pct,
            expected,
            rem_len,
            expected_sel_fg,
            expected_sel_bg,
            expected_unsel_fg,
        ) in [
            (
                1_277.0,
                57.0,
                "1,277/3,000",
                5usize,
                Color::LightGreen,
                theme.bg_selected,
                theme.ok,
            ),
            (
                307.0,
                90.0,
                "307/3,000",
                3usize,
                Color::LightYellow,
                theme.bg_selected,
                theme.warn,
            ),
            (
                0.0,
                100.0,
                "0/3,000",
                1usize,
                Color::White,
                Color::Red,
                theme.err,
            ),
        ] {
            {
                let plan = app.snapshots[quota_index]
                    .account
                    .cached_quota
                    .as_mut()
                    .and_then(|quota| quota.plan.as_mut())
                    .unwrap();
                plan.remaining = remaining;
                plan.used = plan.total - remaining;
                plan.percentage = pct;
            }

            for (width, show_identity) in [(82, true), (64, false)] {
                let mut terminal = Terminal::new(TestBackend::new(width, 8)).unwrap();
                app.table_state_for_mut(tab).select(Some(quota_row));
                for is_selected in [true, false, true] {
                    terminal
                        .draw(|frame| {
                            let area = frame.area();
                            render_table(frame, area, &mut app, show_identity);
                        })
                        .unwrap();
                    let buffer = terminal.backend().buffer();
                    let row = buffer
                        .content
                        .chunks_exact(usize::from(width))
                        .find(|cells| {
                            cells
                                .iter()
                                .map(|cell| cell.symbol())
                                .collect::<String>()
                                .contains("work-main")
                        })
                        .unwrap();
                    let quota = row
                        .windows(expected.len())
                        .find(|cells| {
                            cells.iter().map(|cell| cell.symbol()).collect::<String>() == expected
                        })
                        .expect("the same remaining and total must fit regardless of selection");
                    let rem_cells = &quota[..rem_len];
                    let total_cells = &quota[rem_len..];
                    if is_selected {
                        assert!(rem_cells.iter().all(|cell| {
                            cell.fg == expected_sel_fg
                                && cell.bg == expected_sel_bg
                                && cell.modifier.contains(Modifier::BOLD)
                        }));
                        assert!(total_cells
                            .iter()
                            .all(|cell| cell.fg == Color::Black && cell.bg == theme.bg_selected));
                        assert_ne!(
                            (rem_cells[0].fg, rem_cells[0].bg),
                            (total_cells[0].fg, total_cells[0].bg)
                        );
                        let name_cells = row
                            .windows(9)
                            .find(|cells| {
                                cells.iter().map(|cell| cell.symbol()).collect::<String>()
                                    == "work-main"
                            })
                            .unwrap();
                        assert!(name_cells
                            .iter()
                            .all(|cell| cell.bg == theme.bg_selected));
                    } else {
                        assert!(rem_cells
                            .iter()
                            .all(|cell| cell.fg == expected_unsel_fg && cell.bg == theme.bg_canvas));
                        assert!(total_cells
                            .iter()
                            .all(|cell| cell.fg == theme.text_primary && cell.bg == theme.bg_canvas));
                    }
                    app.move_selection(-1);
                }
            }
        }

        app.theme = Theme::from_mode(ColorMode::NoColor);
        let mut terminal = Terminal::new(TestBackend::new(82, 8)).unwrap();
        app.table_state_for_mut(tab).select(Some(quota_row));
        terminal
            .draw(|frame| {
                let area = frame.area();
                render_table(frame, area, &mut app, true);
            })
            .unwrap();
        let row = terminal
            .backend()
            .buffer()
            .content
            .chunks_exact(82)
            .find(|cells| {
                cells
                    .iter()
                    .map(|cell| cell.symbol())
                    .collect::<String>()
                    .contains("work-main")
            })
            .unwrap();
        let name_cells = row
            .windows(9)
            .find(|cells| {
                cells.iter().map(|cell| cell.symbol()).collect::<String>() == "work-main"
            })
            .unwrap();
        assert!(name_cells
            .iter()
            .all(|cell| cell.modifier.contains(Modifier::REVERSED)));
        let quota_cells = row
            .windows(7)
            .find(|cells| {
                cells.iter().map(|cell| cell.symbol()).collect::<String>() == "0/3,000"
            })
            .unwrap();
        assert!(quota_cells
            .iter()
            .all(|cell| cell.modifier.contains(Modifier::REVERSED)));
    }

    #[tokio::test]
    async fn ansi_updates_keep_quota_and_inspector_text_aligned() {
        use ratatui::backend::TestBackend;
        use ratatui::buffer::Buffer;
        use ratatui::Terminal;

        let mut app = build_rich_test_app(Language::Zh);
        app.theme = Theme::from_mode(ColorMode::Ansi16);

        const WIDTH: u16 = 132;
        const HEIGHT: u16 = 30;
        let mut terminal = Terminal::new(TestBackend::new(WIDTH, HEIGHT)).unwrap();
        let mut previous = Buffer::empty(Rect::new(0, 0, WIDTH, HEIGHT));
        let mut screen = [[' '; WIDTH as usize]; HEIGHT as usize];

        for (remaining, expected, active, status_end) in [
            (2_103.0, "2,103/3,000", true, "已同步"),
            (1_571.0, "1,571/3,000", false, "未激活"),
            (51.0, "51/3,000", true, "已同步"),
        ] {
            let snapshot = app
                .snapshots
                .iter_mut()
                .find(|snap| snap.account.name == "work-main")
                .unwrap();
            snapshot.is_active_user = active;
            snapshot.is_active_process = active;
            app.process_tokens.global = active.then(|| snapshot.account.key.clone());
            let plan = snapshot
                .account
                .cached_quota
                .as_mut()
                .and_then(|quota| quota.plan.as_mut())
                .unwrap();
            plan.remaining = remaining;
            plan.used = plan.total - remaining;
            plan.percentage = plan.used / plan.total * 100.0;

            terminal.draw(|frame| render_ui(frame, &mut app)).unwrap();
            let current = terminal.backend().buffer();
            let mut last = None;
            let mut column = 0;
            for (x, y, cell) in previous.diff(current) {
                // Crossterm skips MoveTo for adjacent cells. Simulate a console font
                // that renders decorative glyphs such as ● as two columns.
                if last != x.checked_sub(1).map(|left| (left, y)) || x == 0 {
                    column = usize::from(x);
                }
                last = Some((x, y));
                let symbol = cell.symbol();
                let rendered_width = match symbol {
                    "●" | "·" | "▎" | "━" | "─" => 2,
                    _ => display_width(symbol).max(1),
                };
                let row = &mut screen[usize::from(y)];
                if let Some(target) = row.get_mut(column) {
                    *target = symbol.chars().next().unwrap_or(' ');
                    row[column + 1..(column + rendered_width).min(usize::from(WIDTH))]
                        .fill(' ');
                }
                column += rendered_width;
            }
            let intended_rows: Vec<String> = current.content
                .chunks_exact(usize::from(WIDTH))
                .map(|cells| cells.iter().map(|cell| cell.symbol()).collect())
                .collect();
            let status_cells: String = status_end.chars().flat_map(|ch| [ch, ' ']).collect();
            for text in [expected, status_cells.as_str()] {
                let (row, intended) = intended_rows
                    .iter()
                    .enumerate()
                    .find(|(_, line)| line.contains(text))
                    .unwrap_or_else(|| panic!("{text:?} missing from rendered frame"));
                let start = intended[..intended.find(text).unwrap()].chars().count();
                // Compare the adjacent cells too, as the console can leave stale characters.
                let range = start - 1..start + text.chars().count() + 1;
                let actual: String = screen[row][range.clone()].iter().collect();
                let expected: String = intended.chars().skip(range.start).take(range.len()).collect();
                assert_eq!(actual, expected, "overlapping text in row {row}");
            }
            previous.clone_from(current);
            app.cycle_sort();
            app.finish_data_batch();
        }
    }

    #[tokio::test]
    async fn headless_wide_and_compact_render_in_zh_and_en() {
        for lang in [Language::Zh, Language::En] {
            let mut app = build_rich_test_app(lang);

            let wide = render_to_string(&mut app, 132, 32);
            assert!(wide.contains("work-main"), "wide should show account name:\n{wide}");
            assert!(wide.contains("alice@acme.dev"), "wide should show identity:\n{wide}");
            assert!(
                wide.contains(&format!("{} 1,350", lang.tui_used_short_label())),
                "wide top bar should show total used credits:\n{wide}"
            );
            assert!(
                wide.contains("2,150/3,500 (39%)"),
                "wide table should show total credits and overall usage percentage:\n{wide}"
            );
            assert!(
                wide.contains(&lang.tui_extra_included("500")),
                "wide table should indicate included extra credits:\n{wide}"
            );
            assert!(
                wide.contains("/ 3,500 (39%)"),
                "wide inspector should show overall usage percentage:\n{wide}"
            );
            assert!(
                wide.contains("1,650/3,000 (45%)"),
                "wide inspector should still show plan breakdown:\n{wide}"
            );
            assert!(
                wide.contains(lang.tui_inspector_title()),
                "wide should show inspector title:\n{wide}"
            );
            assert!(
                wide.contains(lang.tui_key_help()),
                "wide footer should show help keycap:\n{wide}"
            );

            let compact = render_to_string(&mut app, 88, 26);
            assert!(compact.contains("work-main"), "compact should show account:\n{compact}");
            assert!(
                compact.contains(&format!("{} 1,350", lang.tui_used_short_label())),
                "compact top bar should show total used credits:\n{compact}"
            );
            assert!(
                compact.contains("2,150/3,500 (39%)"),
                "compact table should show total credits and overall usage percentage:\n{compact}"
            );
            assert!(
                compact.contains(&lang.tui_inspector_compact_title("work-main")),
                "compact should show compact details title:\n{compact}"
            );
            assert!(
                compact.contains(lang.tui_key_help()),
                "compact footer should preserve help keycap:\n{compact}"
            );

            let tiny = render_to_string(&mut app, 56, 16);
            assert!(tiny.contains("work-main"), "tiny should still render table:\n{tiny}");
            assert!(
                tiny.contains("2,150/3,500 (39%)"),
                "tiny table should still show total credits and usage percentage:\n{tiny}"
            );

            // 验证无主套餐（仅组织包）的账号在列表中也会展示总额度与消耗百分比，并计入总已用
            let mut org_only = crate::tui::tests::account("org-only", Region::Global);
            org_only.cached_quota = Some(crate::models::QuotaUsage {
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
            });
            let (mut org_app, _) = crate::tui::tests::test_app(vec![org_only]);
            org_app.lang = lang;
            org_app.theme = Theme::from_mode(ColorMode::TrueColor);
            org_app.snapshots[0].state = FetchState::Ok;
            let org_screen = render_to_string(&mut org_app, 132, 32);
            assert!(
                org_screen.contains(&format!("{} 1,485", lang.tui_used_short_label())),
                "wide top bar should include org-only used credits:\n{org_screen}"
            );
            assert!(
                org_screen.contains("1,515/3,000 (50%)"),
                "org-only row should show total credits and usage percentage:\n{org_screen}"
            );

            // 验证主套餐耗尽但组织包有余量时，列表展示总可用额度与总使用率，且附加列提示「含…」
            let mut exhausted_plan_with_org =
                crate::tui::tests::account("zhoumin2.ex", Region::Global);
            exhausted_plan_with_org.cached_quota = Some(crate::models::QuotaUsage {
                user_id: None,
                user_type: Some("teams".to_string()),
                usage_type: Some("credits".to_string()),
                is_quota_exceeded: false,
                expires_at: Some(Utc::now() + chrono::Duration::days(8)),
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
            });
            let (mut mixed_app, _) = crate::tui::tests::test_app(vec![exhausted_plan_with_org]);
            mixed_app.lang = lang;
            mixed_app.theme = Theme::from_mode(ColorMode::TrueColor);
            mixed_app.snapshots[0].state = FetchState::Ok;
            let mixed_screen = render_to_string(&mut mixed_app, 132, 32);
            assert!(
                mixed_screen.contains("2,899/6,000 (52%)"),
                "mixed account row should merge plan and org credits:\n{mixed_screen}"
            );
            assert!(
                mixed_screen.contains(&lang.tui_extra_included("2,899")),
                "mixed account row should show included extra credits:\n{mixed_screen}"
            );
            assert!(
                mixed_screen.contains("/ 6,000 (52%)"),
                "mixed account inspector should show overall usage percentage:\n{mixed_screen}"
            );
            // 验证选中态下 ANSI 16 色按整体使用率（52%）显示绿色，而非按主套餐（100%）标红
            mixed_app.theme = Theme::from_mode(ColorMode::Ansi16);
            let mut ansi_term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(132, 16)).unwrap();
            ansi_term.draw(|frame| render_ui(frame, &mut mixed_app)).unwrap();
            let mixed_row = ansi_term
                .backend()
                .buffer()
                .content
                .chunks_exact(132)
                .find(|cells| {
                    cells
                        .iter()
                        .map(|cell| cell.symbol())
                        .collect::<String>()
                        .contains("2,899/6,000")
                })
                .expect("mixed account row should render 2,899/6,000");
            let rem_cells = mixed_row
                .windows(5)
                .find(|cells| cells.iter().map(|c| c.symbol()).collect::<String>() == "2,899")
                .unwrap();
            assert!(
                rem_cells.iter().all(|c| c.fg == Color::LightGreen && c.bg == mixed_app.theme.bg_selected),
                "exhausted plan with healthy org pack should use green healthy style, not red"
            );

            let standard = render_to_string(&mut app, 120, 30);
            for (screen, width) in [(&wide, 132), (&standard, 120), (&compact, 88), (&tiny, 56)] {
                let title = screen.lines().next().unwrap();
                assert!(title.contains(&format!("qsw v{CURRENT_VERSION}")));

                let shortcut_rows = footer_shortcut_lines(width, &app).len();
                let footer = screen
                    .lines()
                    .rev()
                    .take(shortcut_rows)
                    .collect::<Vec<_>>()
                    .join("\n");
                for (key, label) in [
                    ("Enter", lang.tui_key_switch()),
                    ("x", lang.tui_key_run()),
                    ("s", lang.tui_key_sort()),
                    ("l", lang.tui_key_language()),
                    ("u", lang.tui_key_update()),
                    ("c", lang.tui_key_clear()),
                    ("p", lang.tui_key_proxy()),
                    ("i", lang.tui_key_import()),
                    ("b", lang.tui_key_best()),
                    ("r", lang.tui_key_refresh()),
                    ("a", lang.tui_key_add()),
                    ("d", lang.tui_key_del()),
                    ("Tab", lang.tui_key_tab()),
                    ("↑↓", lang.tui_key_move()),
                    ("?", lang.tui_key_help()),
                    ("q", lang.tui_key_quit()),
                ] {
                    assert!(
                        footer.contains(&format!(" {key}  {label}")),
                        "missing {key} shortcut at width {width}:\n{screen}"
                    );
                }
            }

            let proxy_address = "http://user:secret@localhost:7890";
            app.config.settings.proxy = crate::proxy::ProxySettings {
                mode: crate::proxy::ProxyMode::Manual,
                address: proxy_address.to_owned(),
                bypass: "*.example.com".to_owned(),
            };
            app.open_proxy_modal();
            let proxy = render_to_string(&mut app, 56, 16);
            assert!(proxy.contains(lang.proxy_title()));
            assert!(proxy.contains("*.example.com"));
            assert!(!proxy.contains("secret"));
            app.handle_proxy_key(crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::F(2),
                crossterm::event::KeyModifiers::NONE,
            ));
            assert!(render_to_string(&mut app, 56, 16).contains(proxy_address));

            app.modal = Modal::Import(Default::default());
            for (width, height) in [(88, 26), (56, 16)] {
                let import = render_to_string(&mut app, width, height);
                assert!(import.contains(lang.modal_import_title()));
                assert!(import.contains("Ctrl+V"));
                assert!(import.contains(lang.modal_import_tools()));
                assert!(import.contains(lang.modal_import_text_examples()));
                assert!(import.contains("pt-example-1"));
                assert!(import.contains("work=pt-example-2"));
                assert!(import.contains("cn-dev,pt-example-3,cn,demo"));
                assert!(import.contains(lang.modal_import_regions()));
            }

            app.modal = Modal::ConfirmUpdate {
                tag: "v9.9.9".to_owned(),
                focus: UpdateFocus::Confirm,
            };
            let update = render_to_string(&mut app, 56, 16);
            assert!(update.contains(lang.modal_update_title()));
            assert!(update.contains(&lang.modal_update_versions(CURRENT_VERSION, "v9.9.9")));
            assert!(update.contains(lang.modal_update_confirm()));
            assert!(update.contains(lang.modal_update_later()));
        }
    }

    #[tokio::test]
    async fn headless_modals_render_all_states_without_panic() {
        use crate::tui::modal_add::{AddField, AddModalState};

        let mut app = build_rich_test_app(Language::Zh);

        // 1. Add modal: masked & revealed
        app.modal = Modal::Add(AddModalState {
            name: "demo".to_string(),
            key: "pt-reveal-secret-999".to_string(),
            region: Region::Global,
            note: String::new(),
            focus: AddField::Key,
            reveal_key: false,
            error: None,
        });
        let masked_screen = render_to_string(&mut app, 120, 30);
        assert!(!masked_screen.contains("pt-reveal-secret-999"));
        assert!(masked_screen.contains("••••"));

        if let Modal::Add(ref mut st) = app.modal {
            st.reveal_key = true;
        }
        let revealed_screen = render_to_string(&mut app, 120, 30);
        assert!(revealed_screen.contains("pt-reveal-secret-999"));

        // 2. RunDir modal
        app.open_run_dir_modal(app.snapshots[0].account.clone());
        let rundir_screen = render_to_string(&mut app, 120, 30);
        assert!(rundir_screen.contains("work-main"));
        assert!(rundir_screen.contains("Ctrl+O"));

        // 3. Delete modal on active account shows warning
        app.modal = Modal::ConfirmDelete {
            name: "work-main".to_string(),
        };
        let del_screen = render_to_string(&mut app, 120, 30);
        let del_flat = del_screen.replace('\n', " ");
        assert!(del_screen.contains("work-main"), "delete modal:\n{del_screen}");
        assert!(
            del_flat.contains(Language::Zh.modal_del_active_warning()),
            "delete modal should warn on active account:\n{del_screen}"
        );

        // 4. Help modal
        app.modal = Modal::Help;
        let help_screen = render_to_string(&mut app, 120, 30);
        assert!(help_screen.contains(Language::Zh.modal_help_title()));
        assert!(help_screen.contains(Language::Zh.modal_help_sec_legend()));
    }
}

//! TUI 主界面渲染模块：五段式纵向布局、区域页签、账号表格、详情面板、底栏与确认删除弹窗。

use std::borrow::Cow;
use std::ops::Range;
use std::path::Path;

use chrono::Local;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Clear, Paragraph, Row, Table, TableState, Wrap};
use ratatui::Frame;

use crate::format::{format_credits, format_expiry, format_extra_buckets, render_bar_plain};
use crate::i18n::Language;
use crate::models::{AccountSnapshot, FetchState, Region};
use crate::store::mask_key;

use super::modal_add::render_add_modal;
use super::modal_run_dir::render_run_dir_modal;
use super::state::{Modal, RegionTab, TuiApp};
use super::SPINNER_FRAMES;

// 渲染整体五段式纵向布局（顶栏状态、区域页签、账号表格、选中详情、底栏热键），并在最上层叠加激活中的弹窗
pub(super) fn render_ui(f: &mut Frame, app: &mut TuiApp) {
    let area = f.area();
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Min(6),
            Constraint::Length(7),
            Constraint::Length(2),
        ])
        .split(area);

    render_header(f, chunks[0], app);
    render_tabs(f, chunks[1], app);
    render_table(f, chunks[2], app);
    render_details(f, chunks[3], app);
    render_footer(f, chunks[4], app);

    match &app.modal {
        Modal::None => {}
        Modal::Add(state) => render_add_modal(f, area, state, app.lang),
        Modal::ConfirmDelete { name } => render_delete_modal(f, area, name, app.lang),
        Modal::RunDir(state) => render_run_dir_modal(f, area, state, app.lang),
    }
}

// 格式化单区域顶栏简短激活标识
fn format_header_region_badge(
    snapshots: &[AccountSnapshot],
    proc_tok: Option<&str>,
    user_tok: Option<&str>,
    lang: Language,
) -> Option<String> {
    let find_name = |tok: &str| -> String {
        snapshots
            .iter()
            .find(|s| s.account.key == tok)
            .map(|s| s.account.name.clone())
            .unwrap_or_else(|| mask_key(tok))
    };

    match (proc_tok, user_tok) {
        (Some(p), Some(u)) if p == u => Some(format!(
            "{} ({})",
            find_name(p),
            lang.active_synced_tag()
        )),
        (Some(p), _) => Some(format!(
            "{} ({})",
            find_name(p),
            lang.active_process_override_tag()
        )),
        (None, Some(u)) => Some(format!("{} ({})", find_name(u), lang.active_user_env_tag())),
        (None, None) => None,
    }
}

// 渲染顶栏：展示工具徽标、当前语言、当前页签对应区域与 CLI 生效状态、本页签总剩余积分、排序及同步状态
fn render_header(f: &mut Frame, area: Rect, app: &TuiApp) {
    let lang = app.lang;
    let active_region = app.active_tab.as_region();
    let has_active = app.process_tokens.for_region(active_region).is_some()
        || app.user_tokens.for_region(active_region).is_some();
    let region_badge = format_header_region_badge(
        &app.snapshots,
        app.process_tokens.for_region(active_region),
        app.user_tokens.for_region(active_region),
        lang,
    );
    let active_label =
        region_badge.unwrap_or_else(|| lang.local_browser_label(active_region).to_string());

    let cli_bin = app.active_cli_bin();
    let bin_name = Path::new(cli_bin)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(cli_bin);
    let active_prefix = lang.tui_active_label().trim_end_matches(':');

    let total_rem: f64 = app
        .active_indices()
        .iter()
        .map(|&idx| &app.snapshots[idx])
        .map(AccountSnapshot::remaining_credits)
        .sum();

    let status_right = if app.in_flight > 0 {
        format!(
            "{} {}",
            SPINNER_FRAMES[app.spinner_idx],
            lang.tui_syncing(app.in_flight)
        )
    } else if let Some(ts) = &app.last_refresh {
        lang.tui_updated(ts)
    } else {
        lang.tui_cached().to_string()
    };

    let mut header_spans = vec![
        Span::styled(
            " qsw ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(
            format!("[{}]", lang.badge()),
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if let Some(upd) = &app.available_update {
        header_spans.push(Span::raw(" "));
        header_spans.push(Span::styled(
            format!("[{}]", lang.tui_update_badge(&upd.latest_tag)),
            Style::default()
                .fg(Color::LightMagenta)
                .add_modifier(Modifier::BOLD),
        ));
    }
    header_spans.extend([
        Span::raw(format!("  {active_prefix} [{bin_name}]: ")),
        Span::styled(
            active_label,
            Style::default()
                .fg(if has_active {
                    Color::Green
                } else {
                    Color::Yellow
                })
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!("  |  {} ", lang.tui_total_rem_label())),
        Span::styled(
            format!("{} {}", format_credits(total_rem), lang.credits_unit()),
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!(
            "  |  {} {}  |  {}",
            lang.tui_sort_label(),
            lang.sort_label(app.sort_by),
            status_right
        )),
    ]);
    let line = Line::from(header_spans);

    let block = Block::default()
        .borders(Borders::ALL)
        .title(lang.tui_header_title());
    let p = Paragraph::new(line).block(block);
    f.render_widget(p, area);
}

// 渲染国际版（Qoder）与国内版（Qoder CN）双页签切换条及各自激活圆点指示
fn render_tabs(f: &mut Frame, area: Rect, app: &TuiApp) {
    let lang = app.lang;
    let make_tab_spans = |idx_num: u8, tab: RegionTab| -> Vec<Span<'static>> {
        let reg = tab.as_region();
        let count = app.tab_count(tab);
        let is_selected = app.active_tab == tab;
        let has_token =
            app.process_tokens.for_region(reg).is_some() || app.user_tokens.for_region(reg).is_some();
        let label = format!(" [{idx_num}] {} ({count}) ", lang.tui_tab_name(reg));
        let label_style = if is_selected {
            let fg = if tab == RegionTab::Global {
                Color::Black
            } else {
                Color::White
            };
            Style::default()
                .fg(fg)
                .bg(tab.accent_color())
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray)
        };
        let dot_span = if has_token {
            Span::styled(" ●", Style::default().fg(Color::Green).add_modifier(Modifier::BOLD))
        } else {
            Span::styled(" ○", Style::default().fg(Color::DarkGray))
        };
        vec![Span::styled(label, label_style), dot_span]
    };

    let mut spans = vec![Span::raw(" ")];
    spans.extend(make_tab_spans(1, RegionTab::Global));
    spans.push(Span::styled("   │   ", Style::default().fg(Color::DarkGray)));
    spans.extend(make_tab_spans(2, RegionTab::China));

    let block = Block::default()
        .borders(Borders::ALL)
        .title(lang.tui_tabs_title())
        .border_style(Style::default().fg(app.active_tab.accent_color()));
    let p = Paragraph::new(Line::from(spans)).block(block);
    f.render_widget(p, area);
}

// 渲染当前选中区域页签下的账号列表表格：按状态图标、进度条色彩阈值和七列宽度约束排版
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

fn render_table(f: &mut Frame, area: Rect, app: &mut TuiApp) {
    let lang = app.lang;
    let active_tab = app.active_tab;
    let active_region = active_tab.as_region();
    let cli_bin = app.active_cli_bin();
    let count = app.tab_count(active_tab);

    let block = Block::default()
        .borders(Borders::ALL)
        .title(lang.tui_accounts_title(active_region, count, cli_bin))
        .border_style(Style::default().fg(active_tab.accent_color()));

    if count == 0 {
        let msg = Paragraph::new(vec![
            Line::from(""),
            Line::from(Span::styled(
                format!("  {}", lang.tui_empty_tab_table(active_region)),
                Style::default().fg(Color::DarkGray),
            )),
        ])
        .block(block)
        .wrap(Wrap { trim: false });
        f.render_widget(msg, area);
        return;
    }

    let header = Row::new(lang.table_headers().map(Cell::new)).style(
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD),
    );

    let height = usize::from(block.inner(area).height.saturating_sub(1)); // table header
    let state = app.table_state_for_mut(active_tab);
    let window = table_window(count, height, state);
    let selected = state
        .selected()
        .and_then(|row| window.contains(&row).then(|| row - window.start));
    if !window.is_empty() {
        *state.offset_mut() = window.start;
    }
    let mut local_state = TableState::default().with_selected(selected);
    let rows = app.tab_indices(active_tab)[window]
        .iter()
        .map(|&idx| &app.snapshots[idx])
        .map(|snap| {
            let active_eff = snap.is_active_effective(&app.process_tokens);
            let (st, st_color) = match &snap.state {
                FetchState::Loading => ("⟳", Color::Cyan),
                FetchState::Err(_) => (if active_eff { "*!" } else { "!" }, Color::Red),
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

            let reg = snap.account.effective_region().short_tag();
            let reg_color = match snap.account.effective_region() {
                Region::China => Color::Magenta,
                Region::Global => Color::Cyan,
                Region::Auto => Color::DarkGray,
            };

            let identity = snap
                .account
                .cached_profile
                .as_ref()
                .and_then(|p| p.email.as_deref().or(p.username.as_deref()))
                .map_or_else(|| Cow::Owned(mask_key(&snap.account.key)), Cow::Borrowed);

            let (plan_text, plan_color, extra_text, exp_text) = match &snap.state {
                FetchState::Err(err) => {
                    let short: String = err.chars().take(34).collect();
                    (
                        format!("ERR: {short}"),
                        Color::Red,
                        Cow::Borrowed("-"),
                        Cow::Borrowed("-"),
                    )
                }
                _ => {
                    if let Some(q) = &snap.account.cached_quota {
                        let (pt, pc) = if let Some(plan) = &q.plan {
                            let bar = render_bar_plain(plan.percentage, 8);
                            let txt = format!(
                                "{bar} {}/{} ({:.0}%)",
                                format_credits(plan.remaining),
                                format_credits(plan.total),
                                plan.percentage
                            );
                            let col = if plan.percentage >= 95.0 {
                                Color::Red
                            } else if plan.percentage >= 80.0 {
                                Color::Yellow
                            } else {
                                Color::Green
                            };
                            (txt, col)
                        } else {
                            (
                                format!(
                                    "{} {}",
                                    format_credits(q.total_remaining()),
                                    lang.rem_short()
                                ),
                                Color::Green,
                            )
                        };
                        (
                            pt,
                            pc,
                            Cow::Owned(format_extra_buckets(
                                q.addon.as_ref(),
                                q.org.as_ref(),
                                lang,
                            )),
                            Cow::Owned(format_expiry(q.expires_at, lang)),
                        )
                    } else if snap.state == FetchState::Loading {
                        (
                            lang.fetching().to_string(),
                            Color::Cyan,
                            Cow::Borrowed("-"),
                            Cow::Borrowed("-"),
                        )
                    } else {
                        (
                            lang.not_fetched().to_string(),
                            Color::DarkGray,
                            Cow::Borrowed("-"),
                            Cow::Borrowed("-"),
                        )
                    }
                }
            };

            Row::new([
                Cell::new(st).style(Style::default().fg(st_color).add_modifier(Modifier::BOLD)),
                Cell::new(snap.account.name.as_str()).style(if active_eff {
                    Style::default()
                        .fg(Color::Green)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                }),
                Cell::new(reg).style(Style::default().fg(reg_color)),
                Cell::new(identity),
                Cell::new(plan_text).style(Style::default().fg(plan_color)),
                Cell::new(extra_text),
                Cell::new(exp_text),
            ])
        });

    let widths = [
        Constraint::Length(4),
        Constraint::Length(14),
        Constraint::Length(5),
        Constraint::Min(22),
        Constraint::Length(28),
        Constraint::Length(22),
        Constraint::Length(17),
    ];

    let table = Table::new(rows, widths)
        .header(header)
        .block(block)
        .row_highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("▶ ");

    f.render_stateful_widget(table, area, &mut local_state);
}

// 渲染底部选中账号详情面板（身份、套餐明细、附加额度桶、端点及错误详情）
fn render_details(f: &mut Frame, area: Rect, app: &TuiApp) {
    let lang = app.lang;
    let block = Block::default()
        .borders(Borders::ALL)
        .title(lang.tui_details_title());

    let Some(snap) = app.selected_snapshot() else {
        let p = Paragraph::new(lang.tui_no_selected(app.active_tab.as_region())).block(block);
        f.render_widget(p, area);
        return;
    };

    let acc = &snap.account;
    let profile_str = acc
        .cached_profile
        .as_ref()
        .map(|p| {
            let user = p.username.as_deref().unwrap_or("-");
            let mail = p.email.as_deref().unwrap_or("-");
            format!("{user} <{mail}>")
        })
        .unwrap_or_else(|| "-".to_string());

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

    let mut lines = Vec::new();
    lines.push(Line::from(vec![
        Span::styled(lang.detail_identity(), Style::default().fg(Color::DarkGray)),
        Span::raw(profile_str),
        Span::raw("   "),
        Span::styled(lang.detail_tier(), Style::default().fg(Color::DarkGray)),
        Span::raw(tier.to_string()),
        Span::raw("   "),
        Span::styled(lang.detail_key(), Style::default().fg(Color::DarkGray)),
        Span::raw(mask_key(&acc.key)),
    ]));

    if let Some(q) = &acc.cached_quota {
        let plan_detail = q
            .plan
            .as_ref()
            .map(|b| {
                lang.detail_plan_fmt(
                    &format_credits(b.used),
                    &format_credits(b.remaining),
                    &format_credits(b.total),
                    b.percentage,
                )
            })
            .unwrap_or_else(|| "-".to_string());

        let addon_detail = q
            .addon
            .as_ref()
            .filter(|b| b.available)
            .map(|b| format!("{}/{}", format_credits(b.remaining), format_credits(b.total)))
            .unwrap_or_else(|| "-".to_string());

        let org_detail = q
            .org
            .as_ref()
            .filter(|b| b.available)
            .map(|b| format!("{}/{}", format_credits(b.remaining), format_credits(b.total)))
            .unwrap_or_else(|| "-".to_string());

        lines.push(Line::from(vec![
            Span::styled(lang.detail_plan(), Style::default().fg(Color::DarkGray)),
            Span::raw(plan_detail),
        ]));
        lines.push(Line::from(vec![
            Span::styled(lang.detail_addon(), Style::default().fg(Color::DarkGray)),
            Span::raw(addon_detail),
            Span::raw("   "),
            Span::styled(lang.detail_org(), Style::default().fg(Color::DarkGray)),
            Span::raw(org_detail),
            Span::raw("   "),
            Span::styled(lang.detail_total_rem(), Style::default().fg(Color::DarkGray)),
            Span::styled(
                format_credits(q.total_remaining()),
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
        ]));
    } else {
        lines.push(Line::from(lang.detail_no_quota()));
    }

    let note_str = acc.note.as_deref().unwrap_or("-");
    let checked_str = acc
        .last_checked_at
        .map(|d| d.with_timezone(&Local).format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| lang.detail_never().to_string());

    lines.push(Line::from(vec![
        Span::styled(lang.detail_endpoint(), Style::default().fg(Color::DarkGray)),
        Span::raw(acc.effective_endpoint()),
        Span::raw("   "),
        Span::styled(lang.detail_checked(), Style::default().fg(Color::DarkGray)),
        Span::raw(checked_str),
        Span::raw("   "),
        Span::styled(lang.detail_note(), Style::default().fg(Color::DarkGray)),
        Span::raw(note_str.to_string()),
    ]));

    if let FetchState::Err(err) = &snap.state {
        lines.push(Line::from(vec![
            Span::styled(
                lang.detail_error(),
                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
            ),
            Span::styled(err.clone(), Style::default().fg(Color::Red)),
        ]));
    }

    let p = Paragraph::new(lines).block(block).wrap(Wrap { trim: true });
    f.render_widget(p, area);
}

// 渲染底栏两行内容：第一行为操作反馈 Toast（或就绪占位），第二行为快捷键提示
fn render_footer(f: &mut Frame, area: Rect, app: &TuiApp) {
    let lang = app.lang;
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(1)])
        .split(area);

    let toast_line = if let Some((msg, is_err, _)) = &app.toast {
        Line::from(Span::styled(
            format!(" {msg}"),
            Style::default().fg(if *is_err { Color::Red } else { Color::Green }),
        ))
    } else {
        Line::from(Span::styled(
            lang.ready_text(),
            Style::default().fg(Color::DarkGray),
        ))
    };
    f.render_widget(Paragraph::new(toast_line), chunks[0]);

    let keys_line = Line::from(Span::styled(
        app.hotkeys.as_str(),
        Style::default().fg(Color::Cyan),
    ));
    f.render_widget(Paragraph::new(keys_line), chunks[1]);
}

// 计算水平按百分比、垂直固定高度的居中矩形区域，用于渲染模态弹窗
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

// 粗略估算终端字符显示宽度（ASCII 占 1 列，非 ASCII 字符如中文按 2 列计算），用于对齐弹窗表单标签
pub(super) fn display_width(s: &str) -> usize {
    s.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum()
}

// 渲染“确认删除”二次确认弹窗
fn render_delete_modal(f: &mut Frame, area: Rect, name: &str, lang: Language) {
    let popup = centered_rect(54, 7, area);
    f.render_widget(Clear, popup);

    let suffix = match lang {
        Language::Zh => " 吗？",
        Language::En => "?",
    };

    let lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::raw(lang.modal_del_prompt()),
            Span::styled(
                format!("'{name}'"),
                Style::default()
                    .fg(Color::Red)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(suffix),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            lang.modal_del_hint(),
            Style::default().fg(Color::Yellow),
        )),
    ];

    let block = Block::default()
        .borders(Borders::ALL)
        .title(lang.modal_del_title())
        .border_style(Style::default().fg(Color::Red));

    f.render_widget(Paragraph::new(lines).block(block), popup);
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
}

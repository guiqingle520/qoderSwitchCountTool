//! `?` 快捷键帮助与状态符号图例浮层模块。

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Wrap};
use ratatui::Frame;

use super::render::display_width;
use super::state::TuiApp;
use super::theme::{centered_rect_clamped, Theme};

// 构造左键右说明的对齐行
fn shortcut_row(key_str: &str, desc: &str, key_col_w: usize, theme: Theme) -> Line<'static> {
    let pad = key_col_w.saturating_sub(display_width(key_str));
    Line::from(vec![
        Span::raw(" "),
        Span::styled(
            key_str.to_string(),
            Style::default()
                .fg(theme.text_primary)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" ".repeat(pad + 1)),
        Span::styled(desc.to_string(), Style::default().fg(theme.text_secondary)),
    ])
}

/// 渲染 `?` 快捷键帮助与状态图例居中浮层。
pub(super) fn render_help_modal(f: &mut Frame, area: Rect, app: &TuiApp) {
    let lang = app.lang;
    let theme = app.theme;
    let accent = theme.region_accent(app.active_tab);

    let popup = centered_rect_clamped(56, 74, 78, 20, area);
    f.render_widget(Clear, popup);

    let title_left = Line::from(Span::styled(
        format!(" {} ", lang.modal_help_title()),
        Style::default().fg(accent).add_modifier(Modifier::BOLD),
    ));
    let title_right = Line::from(Span::styled(
        format!(" {} ", lang.modal_help_close_hint()),
        Style::default().fg(theme.text_muted),
    ));
    let block = theme.modal_block(title_left, Some(title_right), accent);
    let inner = block.inner(popup);
    f.render_widget(block, popup);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let sec_style = Style::default().fg(accent).add_modifier(Modifier::BOLD);

    let left_lines = vec![
        Line::from(Span::styled(lang.modal_help_sec_nav(), sec_style)),
        shortcut_row("Tab / ←→ / 1-2", lang.modal_help_nav_tabs(), 14, theme),
        shortcut_row("↑↓ / j k", lang.modal_help_nav_move(), 14, theme),
        shortcut_row(
            "/",
            if lang == crate::i18n::Language::Zh {
                "搜索别名或邮箱"
            } else {
                "Alias / email"
            },
            14,
            theme,
        ),
        shortcut_row(
            "f",
            if lang == crate::i18n::Language::Zh {
                "筛选 · Esc 清除"
            } else {
                "Filter · Esc reset"
            },
            14,
            theme,
        ),
        shortcut_row(
            "Space",
            if lang == crate::i18n::Language::Zh {
                "分包明细"
            } else {
                "Credit details"
            },
            14,
            theme,
        ),
        shortcut_row("s", lang.modal_help_nav_sort(), 14, theme),
        shortcut_row("l", lang.modal_help_nav_lang(), 14, theme),
        shortcut_row("p", lang.proxy_title(), 14, theme),
        Line::from(""),
        Line::from(Span::styled(lang.modal_help_sec_acct(), sec_style)),
        shortcut_row("a", lang.modal_help_acct_add(), 14, theme),
        shortcut_row("i", lang.modal_help_acct_import(), 14, theme),
        shortcut_row("d / Del", lang.modal_help_acct_del(), 14, theme),
        shortcut_row("r", lang.modal_help_acct_refresh(), 14, theme),
        Line::from(""),
        shortcut_row("q / Esc", lang.modal_help_quit(), 14, theme),
        shortcut_row("Ctrl+C / Ctrl+Q", lang.modal_help_quit(), 14, theme),
    ];

    let right_lines = vec![
        Line::from(Span::styled(lang.modal_help_sec_switch(), sec_style)),
        shortcut_row("Enter", lang.modal_help_sw_enter(), 8, theme),
        shortcut_row("b", lang.modal_help_sw_best(), 8, theme),
        shortcut_row("x", lang.modal_help_sw_run(), 8, theme),
        shortcut_row("c", lang.modal_help_sw_clear(), 8, theme),
        shortcut_row("u", lang.modal_help_sw_update(), 8, theme),
        shortcut_row(
            "m / Esc",
            if lang == crate::i18n::Language::Zh {
                "勾选 / 清空"
            } else {
                "Mark / clear"
            },
            8,
            theme,
        ),
        shortcut_row(
            "r / d",
            if lang == crate::i18n::Language::Zh {
                "刷新 / 删除勾选项"
            } else {
                "Refresh / delete marked"
            },
            8,
            theme,
        ),
        shortcut_row(
            "g",
            if lang == crate::i18n::Language::Zh {
                "批量改区域"
            } else {
                "Set region"
            },
            8,
            theme,
        ),
        Line::from(""),
        Line::from(Span::styled(lang.modal_help_sec_legend(), sec_style)),
        Line::from(vec![
            Span::raw(" "),
            Span::styled("●", Style::default().fg(theme.ok).add_modifier(Modifier::BOLD)),
            Span::styled(
                format!(" {}  ", lang.modal_help_leg_active()),
                Style::default().fg(theme.text_secondary),
            ),
            Span::styled("◉", Style::default().fg(theme.info).add_modifier(Modifier::BOLD)),
            Span::styled(
                format!(" {}  ", lang.modal_help_leg_user()),
                Style::default().fg(theme.text_secondary),
            ),
            Span::styled("◐", Style::default().fg(theme.warn).add_modifier(Modifier::BOLD)),
            Span::styled(
                format!(" {}", lang.modal_help_leg_exceeded()),
                Style::default().fg(theme.text_secondary),
            ),
        ]),
        Line::from(vec![
            Span::raw(" "),
            Span::styled("✕", Style::default().fg(theme.err).add_modifier(Modifier::BOLD)),
            Span::styled(
                format!(" {}  ", lang.modal_help_leg_err()),
                Style::default().fg(theme.text_secondary),
            ),
            Span::styled("⠋", Style::default().fg(theme.info).add_modifier(Modifier::BOLD)),
            Span::styled(
                format!(" {}  ", lang.modal_help_leg_loading()),
                Style::default().fg(theme.text_secondary),
            ),
            Span::styled("·", Style::default().fg(theme.text_muted)),
            Span::styled(
                format!(" {}", lang.modal_help_leg_idle()),
                Style::default().fg(theme.text_secondary),
            ),
        ]),
    ];

    if inner.width >= 50 {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Percentage(49),
                Constraint::Length(1),
                Constraint::Fill(1),
            ])
            .split(inner);

        f.render_widget(Paragraph::new(left_lines).wrap(Wrap { trim: false }), cols[0]);

        let sep_lines: Vec<Line> = (0..inner.height)
            .map(|_| Line::from(Span::styled("│", Style::default().fg(theme.border_subtle))))
            .collect();
        f.render_widget(Paragraph::new(sep_lines), cols[1]);

        f.render_widget(
            Paragraph::new(right_lines).wrap(Wrap { trim: false }),
            Rect::new(
                cols[2].x.saturating_add(1),
                cols[2].y,
                cols[2].width.saturating_sub(1),
                cols[2].height,
            ),
        );
    } else {
        let mut combined = left_lines;
        combined.push(Line::from(""));
        combined.extend(right_lines);
        f.render_widget(Paragraph::new(combined).wrap(Wrap { trim: false }), inner);
    }
}

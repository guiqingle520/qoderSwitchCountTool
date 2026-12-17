//! TUI 主题与终端色彩自适应模块。
//!
//! 统一定义「现代克制仪表盘」语义色板、终端 TrueColor / 256 色 / ANSI 16 色 / NO_COLOR 降级策略，
//! 以及通用圆角面板、模态弹窗、精细进度条、键帽和宽窄屏居中布局计算。

use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Padding};

use super::state::RegionTab;

/// 终端色彩支持能力等级。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ColorMode {
    TrueColor,
    Indexed256,
    Ansi16,
    NoColor,
}

/// TUI 全局语义主题配置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Theme {
    pub(super) mode: ColorMode,
    pub(super) bg_canvas: Color,
    pub(super) bg_elevated: Color,
    pub(super) bg_selected: Color,
    pub(super) bg_pill_global: Color,
    pub(super) bg_pill_china: Color,
    pub(super) bg_kbd: Color,
    pub(super) border_muted: Color,
    pub(super) border_subtle: Color,
    pub(super) text_primary: Color,
    pub(super) text_secondary: Color,
    pub(super) text_muted: Color,
    pub(super) accent_global: Color,
    pub(super) accent_china: Color,
    pub(super) brand_dot: Color,
    pub(super) ok: Color,
    pub(super) warn: Color,
    pub(super) err: Color,
    pub(super) info: Color,
    pub(super) bar_track: Color,
}

impl Theme {
    /// 从当前进程环境变量探测最合适的终端色彩主题。
    pub(super) fn detect() -> Self {
        Self::detect_from_env(
            std::env::var("NO_COLOR").ok().as_deref(),
            std::env::var("COLORTERM").ok().as_deref(),
            std::env::var("WT_SESSION").ok().as_deref(),
            std::env::var("TERM_PROGRAM").ok().as_deref(),
            std::env::var("TERM").ok().as_deref(),
        )
    }

    /// 基于环境变量值构造主题（纯函数，便于单元测试各种终端组合）。
    pub(super) fn detect_from_env(
        no_color: Option<&str>,
        colorterm: Option<&str>,
        wt_session: Option<&str>,
        term_program: Option<&str>,
        term: Option<&str>,
    ) -> Self {
        if no_color.is_some_and(|v| !v.trim().is_empty()) {
            return Self::from_mode(ColorMode::NoColor);
        }

        let is_truecolor_env = colorterm.is_some_and(|v| {
            let lower = v.to_ascii_lowercase();
            lower.contains("truecolor") || lower.contains("24bit")
        });
        let is_modern_terminal = wt_session.is_some_and(|v| !v.trim().is_empty())
            || term_program.is_some_and(|v| {
                matches!(
                    v.trim(),
                    "iTerm.app" | "WezTerm" | "vscode" | "Hyper" | "ghostty" | "Alacritty" | "Tabby"
                )
            });

        if is_truecolor_env || is_modern_terminal {
            return Self::from_mode(ColorMode::TrueColor);
        }

        if term.is_some_and(|v| v.to_ascii_lowercase().contains("256color")) {
            return Self::from_mode(ColorMode::Indexed256);
        }

        Self::from_mode(ColorMode::Ansi16)
    }

    /// 根据色彩模式构建调色板。
    pub(super) fn from_mode(mode: ColorMode) -> Self {
        match mode {
            ColorMode::TrueColor => Self {
                mode,
                bg_canvas: Color::Reset,
                bg_elevated: Color::Rgb(24, 29, 40),
                bg_selected: Color::Rgb(33, 42, 62),
                bg_pill_global: Color::Rgb(26, 42, 68),
                bg_pill_china: Color::Rgb(46, 30, 68),
                bg_kbd: Color::Rgb(36, 43, 58),
                border_muted: Color::Rgb(63, 70, 86),
                border_subtle: Color::Rgb(42, 49, 64),
                text_primary: Color::Reset,
                text_secondary: Color::Rgb(160, 170, 188),
                text_muted: Color::Rgb(102, 112, 132),
                accent_global: Color::Rgb(96, 165, 250),
                accent_china: Color::Rgb(192, 132, 252),
                brand_dot: Color::Rgb(59, 130, 246),
                ok: Color::Rgb(52, 211, 153),
                warn: Color::Rgb(251, 191, 36),
                err: Color::Rgb(248, 113, 113),
                info: Color::Rgb(56, 189, 248),
                bar_track: Color::Rgb(52, 60, 78),
            },
            ColorMode::Indexed256 => Self {
                mode,
                bg_canvas: Color::Reset,
                bg_elevated: Color::Indexed(235),
                bg_selected: Color::Indexed(237),
                bg_pill_global: Color::Indexed(24),
                bg_pill_china: Color::Indexed(54),
                bg_kbd: Color::Indexed(238),
                border_muted: Color::Indexed(241),
                border_subtle: Color::Indexed(237),
                text_primary: Color::Reset,
                text_secondary: Color::Indexed(249),
                text_muted: Color::Indexed(244),
                accent_global: Color::Indexed(75),
                accent_china: Color::Indexed(177),
                brand_dot: Color::Indexed(33),
                ok: Color::Indexed(78),
                warn: Color::Indexed(220),
                err: Color::Indexed(203),
                info: Color::Indexed(39),
                bar_track: Color::Indexed(238),
            },
            ColorMode::Ansi16 => Self {
                mode,
                bg_canvas: Color::Reset,
                bg_elevated: Color::Black,
                bg_selected: Color::DarkGray,
                bg_pill_global: Color::Blue,
                bg_pill_china: Color::Magenta,
                bg_kbd: Color::DarkGray,
                border_muted: Color::DarkGray,
                border_subtle: Color::DarkGray,
                text_primary: Color::Reset,
                text_secondary: Color::Gray,
                text_muted: Color::DarkGray,
                accent_global: Color::Cyan,
                accent_china: Color::Magenta,
                brand_dot: Color::Blue,
                ok: Color::Green,
                warn: Color::Yellow,
                err: Color::Red,
                info: Color::Cyan,
                bar_track: Color::DarkGray,
            },
            ColorMode::NoColor => Self {
                mode,
                bg_canvas: Color::Reset,
                bg_elevated: Color::Reset,
                bg_selected: Color::Reset,
                bg_pill_global: Color::Reset,
                bg_pill_china: Color::Reset,
                bg_kbd: Color::Reset,
                border_muted: Color::Reset,
                border_subtle: Color::Reset,
                text_primary: Color::Reset,
                text_secondary: Color::Reset,
                text_muted: Color::Reset,
                accent_global: Color::Reset,
                accent_china: Color::Reset,
                brand_dot: Color::Reset,
                ok: Color::Reset,
                warn: Color::Reset,
                err: Color::Reset,
                info: Color::Reset,
                bar_track: Color::Reset,
            },
        }
    }

    pub(super) fn is_no_color(self) -> bool {
        self.mode == ColorMode::NoColor
    }

    /// 在计算帧差异之前替换装饰符号，避免旧控制台按字体改变字符宽度。
    pub(super) fn apply_legacy_console_glyphs(self, buffer: &mut Buffer) {
        if self.mode != ColorMode::Ansi16 {
            return;
        }
        for cell in &mut buffer.content {
            let ascii = match cell.symbol() {
                "●" | "◆" | "•" => "*",
                "○" | "◇" => "o",
                "◉" | "✓" | "✔" => "+",
                "◐" | "⚠" => "!",
                "✕" | "✗" => "x",
                "·" | "…" => ".",
                "↑" | "▲" => "^",
                "↓" | "▼" => "v",
                "←" | "‹" => "<",
                "→" | "›" | "▎" => ">",
                "─" | "⠸" | "⠴" => "-",
                "━" => "=",
                "│" | "⠋" | "⠙" | "⠏" => "|",
                "⠹" | "⠦" => "/",
                "⠼" | "⠧" | "⠇" => "\\",
                "╭" | "╮" | "╰" | "╯" | "┌" | "┐" | "└" | "┘" => "+",
                "█" | "▐" | "▌" => "#",
                _ => continue,
            };
            cell.set_symbol(ascii);
        }
    }

    pub(super) fn region_accent(self, tab: RegionTab) -> Color {
        match tab {
            RegionTab::Global => self.accent_global,
            RegionTab::China => self.accent_china,
        }
    }

    pub(super) fn region_pill_bg(self, tab: RegionTab) -> Color {
        match tab {
            RegionTab::Global => self.bg_pill_global,
            RegionTab::China => self.bg_pill_china,
        }
    }

    pub(super) fn quota_color(self, pct: f64) -> Color {
        if pct >= 95.0 {
            self.err
        } else if pct >= 80.0 {
            self.warn
        } else {
            self.ok
        }
    }

    /// 返回表格套餐额度「剩余 / 总额」样式；ANSI 16 色选中行在深灰底上保留状态语义并区分两者颜色。
    pub(super) fn table_quota_styles(self, pct: f64, is_selected: bool) -> (Style, Style) {
        if is_selected && self.mode == ColorMode::Ansi16 {
            let remaining = if pct >= 95.0 {
                Style::default()
                    .fg(Color::White)
                    .bg(Color::Red)
                    .add_modifier(Modifier::BOLD)
            } else if pct >= 80.0 {
                Style::default()
                    .fg(Color::LightYellow)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(Color::LightGreen)
                    .add_modifier(Modifier::BOLD)
            };
            let total = Style::default().fg(Color::Black);
            (remaining, total)
        } else {
            (
                Style::default()
                    .fg(self.quota_color(pct))
                    .add_modifier(Modifier::BOLD),
                Style::default().fg(self.text_primary),
            )
        }
    }

    /// 表格及列表选中行样式：保留单元格自身语义前景色，仅设置背景或反色标记。
    pub(super) fn selected_row_style(self) -> Style {
        if self.is_no_color() {
            Style::default().add_modifier(Modifier::REVERSED)
        } else {
            Style::default().bg(self.bg_selected)
        }
    }

    /// 构造标准圆角工作区面板。
    pub(super) fn panel_block<'a>(
        self,
        title_left: Line<'a>,
        title_right: Option<Line<'a>>,
        border_color: Color,
    ) -> Block<'a> {
        let mut block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(border_color))
            .style(Style::default().bg(self.bg_canvas))
            .title_top(title_left);
        if let Some(right) = title_right {
            block = block.title_top(right.right_aligned());
        }
        block
    }

    /// 构造带深色浮层底色与水平内边距的居中模态框。
    pub(super) fn modal_block<'a>(
        self,
        title_left: Line<'a>,
        title_right: Option<Line<'a>>,
        border_color: Color,
    ) -> Block<'a> {
        let mut block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(border_color))
            .style(Style::default().bg(self.bg_elevated))
            .padding(Padding::horizontal(1))
            .title_top(title_left);
        if let Some(right) = title_right {
            block = block.title_top(right.right_aligned());
        }
        block
    }

    /// 生成微对比度按键胶囊标签。
    pub(super) fn kbd_span<'a>(self, key: &'a str, primary: bool, tab: RegionTab) -> Span<'a> {
        let style = if self.is_no_color() {
            Style::default().add_modifier(Modifier::BOLD | Modifier::REVERSED)
        } else if primary {
            // 实心强调键帽：白色文字配区域强调色底，避免同色系文字压同色底（如国内版紫字压深紫胶囊）导致的低对比
            Style::default()
                .fg(self.text_primary)
                .bg(self.region_accent(tab))
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(self.text_primary)
                .bg(self.bg_kbd)
                .add_modifier(Modifier::BOLD)
        };
        Span::styled(format!(" {key} "), style)
    }

    /// 生成平滑线性进度条 `━━━───`（非有限或超界百分比自动安全钳制至 `0.0..=100.0`）。
    pub(super) fn smooth_bar_spans(self, pct: f64, width: usize) -> Vec<Span<'static>> {
        if width == 0 {
            return Vec::new();
        }
        let safe_pct = if pct.is_finite() {
            pct.clamp(0.0, 100.0)
        } else {
            0.0
        };
        let filled = (((safe_pct / 100.0) * (width as f64)).round() as usize).min(width);
        let empty = width - filled;
        let fill_color = self.quota_color(safe_pct);

        let mut spans = Vec::with_capacity(2);
        if filled > 0 {
            spans.push(Span::styled(
                "━".repeat(filled),
                Style::default().fg(fill_color),
            ));
        }
        if empty > 0 {
            spans.push(Span::styled(
                "─".repeat(empty),
                Style::default().fg(self.bar_track),
            ));
        }
        spans
    }
}

/// 按黄金宽高区间计算居中弹窗矩形：避免宽屏过度拉伸，并在窄终端下安全缩回可视范围。
pub(super) fn centered_rect_clamped(
    min_w: u16,
    max_w: u16,
    percent_x: u16,
    height: u16,
    area: Rect,
) -> Rect {
    let max_avail_w = if area.width <= 2 {
        area.width.max(1)
    } else {
        area.width - 2
    };
    let proportional_w = ((u32::from(area.width) * u32::from(percent_x)) / 100) as u16;
    let clamped_w = proportional_w.clamp(min_w, max_w).min(max_avail_w);

    let max_avail_h = if area.height <= 1 {
        area.height.max(1)
    } else {
        area.height - 1
    };
    let clamped_h = height.min(max_avail_h).max(1);

    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Fill(1),
            Constraint::Length(clamped_h),
            Constraint::Fill(1),
        ])
        .split(area);

    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Fill(1),
            Constraint::Length(clamped_w),
            Constraint::Fill(1),
        ])
        .split(vertical[1])[1]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_from_env_selects_expected_color_modes() {
        assert_eq!(
            Theme::detect_from_env(Some("1"), Some("truecolor"), None, None, None).mode,
            ColorMode::NoColor
        );
        assert_eq!(
            Theme::detect_from_env(Some(""), Some("truecolor"), None, None, None).mode,
            ColorMode::TrueColor
        );
        assert_eq!(
            Theme::detect_from_env(None, Some("24bit"), None, None, None).mode,
            ColorMode::TrueColor
        );
        assert_eq!(
            Theme::detect_from_env(None, None, Some("1"), None, None).mode,
            ColorMode::TrueColor
        );
        assert_eq!(
            Theme::detect_from_env(None, None, None, Some("WezTerm"), None).mode,
            ColorMode::TrueColor
        );
        assert_eq!(
            Theme::detect_from_env(None, None, None, Some("Apple_Terminal"), Some("xterm-256color"))
                .mode,
            ColorMode::Indexed256
        );
        assert_eq!(
            Theme::detect_from_env(None, None, None, None, Some("xterm")).mode,
            ColorMode::Ansi16
        );
    }

    #[test]
    fn centered_rect_clamped_respects_bounds_and_tiny_screens() {
        let wide = Rect::new(0, 0, 200, 50);
        let popup_wide = centered_rect_clamped(54, 72, 68, 13, wide);
        assert_eq!(popup_wide.width, 72);
        assert_eq!(popup_wide.height, 13);

        let mid = Rect::new(0, 0, 90, 30);
        let popup_mid = centered_rect_clamped(54, 72, 68, 13, mid);
        assert_eq!(popup_mid.width, 61);
        assert_eq!(popup_mid.height, 13);

        let tiny = Rect::new(0, 0, 40, 10);
        let popup_tiny = centered_rect_clamped(54, 72, 68, 13, tiny);
        assert_eq!(popup_tiny.width, 38);
        assert_eq!(popup_tiny.height, 9);
    }

    #[test]
    fn primary_kbd_uses_contrast_fill_not_hue_on_hue() {
        for mode in [ColorMode::TrueColor, ColorMode::Indexed256, ColorMode::Ansi16] {
            let theme = Theme::from_mode(mode);
            for tab in [RegionTab::Global, RegionTab::China] {
                let span = theme.kbd_span("y", true, tab);
                // 实心强调键帽：白色文字配区域强调色底
                assert_eq!(span.style.fg, Some(theme.text_primary));
                assert_eq!(span.style.bg, Some(theme.region_accent(tab)));
                // 前景与背景不能相同，否则字母不可见
                assert_ne!(span.style.fg, span.style.bg);
            }
        }
    }

    #[test]
    fn smooth_bar_spans_handles_boundaries_and_non_finite() {
        let theme = Theme::from_mode(ColorMode::TrueColor);
        let empty = theme.smooth_bar_spans(0.0, 8);
        assert_eq!(empty.len(), 1);
        assert_eq!(empty[0].content, "────────");

        let mid = theme.smooth_bar_spans(50.0, 8);
        assert_eq!(mid.len(), 2);
        assert_eq!(mid[0].content, "━━━━");
        assert_eq!(mid[0].style.fg, Some(theme.ok));
        assert_eq!(mid[1].content, "────");

        let warn = theme.smooth_bar_spans(85.0, 10);
        assert_eq!(warn[0].style.fg, Some(theme.warn));

        let full = theme.smooth_bar_spans(100.0, 8);
        assert_eq!(full.len(), 1);
        assert_eq!(full[0].content, "━━━━━━━━");
        assert_eq!(full[0].style.fg, Some(theme.err));

        let nan = theme.smooth_bar_spans(f64::NAN, 6);
        assert_eq!(nan.len(), 1);
        assert_eq!(nan[0].content, "──────");

        let neg = theme.smooth_bar_spans(-25.0, 6);
        assert_eq!(neg[0].content, "──────");
    }

    #[test]
    fn table_quota_styles_distinguishes_remaining_and_total_on_ansi_selection() {
        let ansi = Theme::from_mode(ColorMode::Ansi16);

        let (ok_rem, ok_tot) = ansi.table_quota_styles(45.0, true);
        assert_eq!(ok_rem.fg, Some(Color::LightGreen));
        assert!(ok_rem.add_modifier.contains(Modifier::BOLD));
        assert_eq!(ok_tot.fg, Some(Color::Black));
        assert_ne!(ok_rem, ok_tot);

        let (warn_rem, warn_tot) = ansi.table_quota_styles(85.0, true);
        assert_eq!(warn_rem.fg, Some(Color::LightYellow));
        assert!(warn_rem.add_modifier.contains(Modifier::BOLD));
        assert_eq!(warn_tot.fg, Some(Color::Black));
        assert_ne!(warn_rem, warn_tot);

        let (err_rem, err_tot) = ansi.table_quota_styles(100.0, true);
        assert_eq!(err_rem.fg, Some(Color::White));
        assert_eq!(err_rem.bg, Some(Color::Red));
        assert!(err_rem.add_modifier.contains(Modifier::BOLD));
        assert_eq!(err_tot.fg, Some(Color::Black));
        assert_eq!(err_tot.bg, None);
        assert_ne!(err_rem, err_tot);

        for (mode, is_selected) in [
            (ColorMode::Ansi16, false),
            (ColorMode::TrueColor, true),
            (ColorMode::TrueColor, false),
            (ColorMode::Indexed256, true),
            (ColorMode::Indexed256, false),
        ] {
            let theme = Theme::from_mode(mode);
            for pct in [45.0, 85.0, 100.0] {
                let (rem, tot) = theme.table_quota_styles(pct, is_selected);
                assert_eq!(
                    rem,
                    Style::default()
                        .fg(theme.quota_color(pct))
                        .add_modifier(Modifier::BOLD)
                );
                assert_eq!(tot, Style::default().fg(theme.text_primary));
            }
        }
    }
}

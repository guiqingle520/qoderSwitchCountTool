//! 新增账号弹窗模块：表单状态、按键与粘贴处理以及渲染。

use chrono::Utc;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Wrap};
use ratatui::Frame;

use crate::i18n::Language;
use crate::models::{AccountRecord, Region};
use crate::store::next_default_name;

use super::paste::{read_clipboard_text, sanitize_pasted_single_line};
use super::render::display_width;
use super::state::{Modal, RegionTab, TuiApp};
use super::theme::{centered_rect_clamped, Theme};

// 新增账号弹窗的焦点输入字段
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AddField {
    Name,
    Key,
    Region,
    Note,
}

impl AddField {
    fn next(self) -> Self {
        match self {
            AddField::Name => AddField::Key,
            AddField::Key => AddField::Region,
            AddField::Region => AddField::Note,
            AddField::Note => AddField::Name,
        }
    }

    fn prev(self) -> Self {
        match self {
            AddField::Name => AddField::Note,
            AddField::Key => AddField::Name,
            AddField::Region => AddField::Key,
            AddField::Note => AddField::Region,
        }
    }
}

// 新增账号弹窗表单状态
#[derive(Debug, Clone)]
pub(super) struct AddModalState {
    pub(super) name: String,
    pub(super) key: String,
    pub(super) region: Region,
    pub(super) note: String,
    pub(super) focus: AddField,
    pub(super) reveal_key: bool,
    pub(super) error: Option<String>,
}

impl Default for AddModalState {
    fn default() -> Self {
        Self {
            name: String::new(),
            key: String::new(),
            region: Region::Auto,
            note: String::new(),
            focus: AddField::Name,
            reveal_key: false,
            error: None,
        }
    }
}

impl AddModalState {
    pub(super) fn for_region(region: Region) -> Self {
        Self {
            region,
            ..Self::default()
        }
    }

    // 将已清洗的单行文本追加到当前聚焦的文本字段（区域字段忽略粘贴内容）
    pub(super) fn apply_pasted_text(&mut self, cleaned: &str) {
        if cleaned.is_empty() {
            return;
        }
        self.error = None;
        match self.focus {
            AddField::Name => self.name.push_str(cleaned),
            AddField::Key => self.key.push_str(cleaned),
            AddField::Note => self.note.push_str(cleaned),
            AddField::Region => {}
        }
    }
}

impl TuiApp {
    // 处理“新增账号”弹窗内的按键输入与保存逻辑
    pub(super) fn handle_add_modal_key(&mut self, key: KeyEvent) {
        // Ctrl+V：读取系统剪贴板并按安全粘贴规则写入当前聚焦字段
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('v') | KeyCode::Char('V'))
        {
            if let Some(text) = read_clipboard_text() {
                self.handle_add_modal_paste(&text);
            }
            return;
        }

        let Modal::Add(ref mut state) = self.modal else {
            return;
        };

        // Ctrl+R：切换密钥明文显示/掩码，方便核对粘贴内容
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('r') | KeyCode::Char('R'))
        {
            state.reveal_key = !state.reveal_key;
            return;
        }

        match key.code {
            KeyCode::Esc => {
                self.modal = Modal::None;
            }
            KeyCode::Tab | KeyCode::Down => {
                state.focus = state.focus.next();
            }
            KeyCode::BackTab | KeyCode::Up => {
                state.focus = state.focus.prev();
            }
            KeyCode::Enter => {
                let raw_key = state.key.trim().to_string();
                if raw_key.is_empty() {
                    state.error = Some(self.lang.modal_err_empty_key().to_string());
                    return;
                }
                let chosen_name = {
                    let t = state.name.trim();
                    if t.is_empty() {
                        next_default_name(&self.config)
                    } else {
                        t.to_string()
                    }
                };
                let note = {
                    let n = state.note.trim();
                    (!n.is_empty()).then(|| n.to_string())
                };
                let record = AccountRecord {
                    name: chosen_name,
                    key: raw_key,
                    region: state.region,
                    detected_region: None,
                    base_url: None,
                    note,
                    added_at: Utc::now(),
                    cached_profile: None,
                    cached_quota: None,
                    last_checked_at: None,
                };

                if let Err(err) = self.try_save_new_account(record.clone()) {
                    if let Modal::Add(ref mut state) = self.modal {
                        state.error = Some(err);
                    }
                    return;
                }

                self.commit_added_account(record);
            }
            KeyCode::Left if state.focus == AddField::Region => {
                state.region = match state.region {
                    Region::Auto => Region::China,
                    Region::Global => Region::Auto,
                    Region::China => Region::Global,
                };
            }
            KeyCode::Right | KeyCode::Char(' ') if state.focus == AddField::Region => {
                state.region = state.region.next();
            }
            KeyCode::Backspace => match state.focus {
                AddField::Name => {
                    state.name.pop();
                }
                AddField::Key => {
                    state.key.pop();
                }
                AddField::Note => {
                    state.note.pop();
                }
                AddField::Region => {}
            },
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                state.error = None;
                match state.focus {
                    AddField::Name => state.name.push(c),
                    AddField::Key => state.key.push(c),
                    AddField::Note => state.note.push(c),
                    AddField::Region => match c.to_ascii_lowercase() {
                        'a' => state.region = Region::Auto,
                        'g' => state.region = Region::Global,
                        'c' => state.region = Region::China,
                        _ => {}
                    },
                }
            }
            _ => {}
        }
    }

    // 处理 bracketed paste 或 Ctrl+V 送达的整段文本：过滤换行并去除首尾空白后追加到当前字段
    pub(super) fn handle_add_modal_paste(&mut self, text: &str) {
        let cleaned = sanitize_pasted_single_line(text);
        if let Modal::Add(ref mut state) = self.modal {
            state.apply_pasted_text(&cleaned);
        }
    }
}

// 渲染“新增账号”弹窗：支持分段区域选择器、`Ctrl+R` 密钥显隐切换及现代键帽底栏
pub(super) fn render_add_modal(
    f: &mut Frame,
    area: Rect,
    state: &AddModalState,
    lang: Language,
    theme: Theme,
) {
    let tab = RegionTab::from_region(state.region);
    let accent = theme.region_accent(tab);
    let height = if state.error.is_some() { 14 } else { 13 };
    let popup = centered_rect_clamped(54, 72, 68, height, area);
    f.render_widget(Clear, popup);

    let title_left = Line::from(Span::styled(
        format!(" ＋ {} ", lang.modal_add_title().trim()),
        Style::default().fg(accent).add_modifier(Modifier::BOLD),
    ));
    let title_right = Line::from(Span::styled(
        format!(" {} ", lang.modal_add_esc_hint()),
        Style::default().fg(theme.text_muted),
    ));
    let block = theme.modal_block(title_left, Some(title_right), accent);
    let inner = block.inner(popup);
    f.render_widget(block, popup);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let [lbl_name, lbl_key, lbl_region, lbl_note] = lang.modal_add_fields();
    let label_pad = |label: &str| " ".repeat(6usize.saturating_sub(display_width(label)));
    let make_prefix = |focused: bool| -> Span<'static> {
        if focused {
            Span::styled("▸ ", Style::default().fg(accent).add_modifier(Modifier::BOLD))
        } else {
            Span::raw("  ")
        }
    };
    let make_label = |label: &str, focused: bool| -> Span<'static> {
        let style = if focused {
            Style::default().fg(accent).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.text_muted)
        };
        Span::styled(format!("{}{label}: ", label_pad(label)), style)
    };

    // Name row
    let name_focused = state.focus == AddField::Name;
    let name_val = if state.name.is_empty() && !name_focused {
        Span::styled(
            lang.modal_add_auto_name(),
            Style::default().fg(theme.text_muted),
        )
    } else {
        Span::styled(state.name.clone(), Style::default().fg(theme.text_primary))
    };
    let mut name_spans = vec![make_prefix(name_focused), make_label(lbl_name, name_focused), name_val];
    if name_focused {
        name_spans.push(Span::styled("▏", Style::default().fg(accent)));
    }

    // Key row
    let key_focused = state.focus == AddField::Key;
    let key_display = if state.reveal_key {
        state.key.clone()
    } else {
        "•".repeat(state.key.chars().count())
    };
    let mut key_spans = vec![
        make_prefix(key_focused),
        make_label(lbl_key, key_focused),
        Span::styled(key_display, Style::default().fg(theme.text_primary)),
    ];
    if key_focused {
        key_spans.push(Span::styled("▏", Style::default().fg(accent)));
    }
    key_spans.push(Span::raw("  "));
    key_spans.push(Span::styled(
        format!("[{}]", lang.modal_add_reveal_hint(state.reveal_key)),
        Style::default().fg(theme.text_muted),
    ));

    // Region segmented control row
    let reg_focused = state.focus == AddField::Region;
    let mut reg_spans = vec![make_prefix(reg_focused), make_label(lbl_region, reg_focused)];
    for opt in [Region::Auto, Region::Global, Region::China] {
        let selected = state.region == opt;
        let short = lang.modal_add_region_short(opt);
        if selected {
            let opt_tab = RegionTab::from_region(opt);
            let mut pill_style = Style::default()
                .fg(theme.text_primary)
                .bg(theme.region_pill_bg(opt_tab))
                .add_modifier(Modifier::BOLD);
            if theme.is_no_color() {
                pill_style = pill_style.add_modifier(Modifier::REVERSED);
            }
            reg_spans.push(Span::styled(format!(" ● {short} "), pill_style));
        } else {
            reg_spans.push(Span::styled(
                format!("   {short}  "),
                Style::default().fg(theme.text_muted),
            ));
        }
        reg_spans.push(Span::raw(" "));
    }

    // Note row
    let note_focused = state.focus == AddField::Note;
    let note_val = if state.note.is_empty() && !note_focused {
        Span::styled(
            lang.modal_add_note_placeholder(),
            Style::default().fg(theme.text_muted),
        )
    } else {
        Span::styled(state.note.clone(), Style::default().fg(theme.text_primary))
    };
    let mut note_spans = vec![make_prefix(note_focused), make_label(lbl_note, note_focused), note_val];
    if note_focused {
        note_spans.push(Span::styled("▏", Style::default().fg(accent)));
    }

    let mut lines = vec![
        Line::from(""),
        Line::from(name_spans),
        Line::from(""),
        Line::from(key_spans),
        Line::from(""),
        Line::from(reg_spans),
        Line::from(""),
        Line::from(note_spans),
        Line::from(""),
        Line::from(Span::styled(
            "─".repeat(usize::from(inner.width)),
            Style::default().fg(theme.border_subtle),
        )),
    ];

    if let Some(err) = &state.error {
        lines.push(Line::from(Span::styled(
            format!("✕ {}{err}", lang.detail_error()),
            Style::default().fg(theme.err),
        )));
    }

    // 分割表单体与底栏，以便底栏右对齐显示保存键帽
    let foot_h = 1u16;
    let body_h = inner.height.saturating_sub(foot_h);
    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(body_h), Constraint::Length(foot_h)])
        .split(inner);

    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), sections[0]);

    let left_foot = Line::from(vec![
        theme.kbd_span("Tab", false, tab),
        Span::styled(
            format!(" {} · ", lang.modal_add_key_switch()),
            Style::default().fg(theme.text_secondary),
        ),
        theme.kbd_span("←→", false, tab),
        Span::styled(
            format!(" {} · ", lang.modal_add_key_region()),
            Style::default().fg(theme.text_secondary),
        ),
        theme.kbd_span("Ctrl+V", false, tab),
        Span::styled(
            format!(" {}", lang.modal_add_key_paste()),
            Style::default().fg(theme.text_secondary),
        ),
    ]);
    let right_foot = Line::from(vec![
        theme.kbd_span("Enter", true, tab),
        Span::styled(
            format!(" {}", lang.modal_add_key_save()),
            Style::default().fg(theme.text_primary).add_modifier(Modifier::BOLD),
        ),
    ]);
    let right_w = (display_width("Enter") + 3 + display_width(lang.modal_add_key_save()))
        .min(usize::from(sections[1].width)) as u16;
    let foot_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(0), Constraint::Length(right_w)])
        .split(sections[1]);
    f.render_widget(Paragraph::new(left_foot), foot_cols[0]);
    f.render_widget(
        Paragraph::new(right_foot).alignment(Alignment::Right),
        foot_cols[1],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_modal_for_region_prefills_active_tab_region() {
        let glb_modal = AddModalState::for_region(Region::Global);
        let cn_modal = AddModalState::for_region(Region::China);
        assert_eq!(glb_modal.region, Region::Global);
        assert_eq!(cn_modal.region, Region::China);
    }

    #[test]
    fn add_modal_paste_appends_cleaned_text_to_focused_field() {
        let mut state = AddModalState {
            focus: AddField::Key,
            ..AddModalState::default()
        };
        state.apply_pasted_text(&sanitize_pasted_single_line("  pt-abc-123\r\n"));
        assert_eq!(state.key, "pt-abc-123");
        assert!(state.error.is_none());

        // 换行被过滤而非截断，多行内容拼接为单行
        state.apply_pasted_text(&sanitize_pasted_single_line("more\nlines"));
        assert_eq!(state.key, "pt-abc-123morelines");

        // 空粘贴不产生任何副作用
        state.apply_pasted_text("");
        assert_eq!(state.key, "pt-abc-123morelines");

        state.focus = AddField::Name;
        state.apply_pasted_text("team");
        assert_eq!(state.name, "team");

        state.focus = AddField::Note;
        state.apply_pasted_text("shared");
        assert_eq!(state.note, "shared");

        // 区域字段不接受粘贴文本
        let before = state.region;
        state.focus = AddField::Region;
        state.apply_pasted_text("cn");
        assert_eq!(state.region, before);
    }

    #[tokio::test]
    async fn ctrl_r_toggles_key_reveal_without_mutating_key_text() {
        let (mut app, _) = crate::tui::tests::test_app(vec![]);
        app.modal = Modal::Add(AddModalState {
            key: "pt-secret-123".to_string(),
            focus: AddField::Key,
            ..AddModalState::default()
        });

        let ctrl_r = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL);
        app.handle_add_modal_key(ctrl_r);
        let Modal::Add(ref st) = app.modal else {
            panic!("expected add modal");
        };
        assert!(st.reveal_key);
        assert_eq!(st.key, "pt-secret-123");

        app.handle_add_modal_key(ctrl_r);
        let Modal::Add(ref st) = app.modal else {
            panic!("expected add modal");
        };
        assert!(!st.reveal_key);
        assert_eq!(st.key, "pt-secret-123");
    }
}

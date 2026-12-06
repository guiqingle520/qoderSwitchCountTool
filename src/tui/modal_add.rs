//! 新增账号弹窗模块：表单状态、按键与粘贴处理以及渲染。

use chrono::Utc;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use ratatui::Frame;

use crate::i18n::Language;
use crate::models::{AccountRecord, Region};
use crate::store::next_default_name;

use super::paste::{read_clipboard_text, sanitize_pasted_single_line};
use super::render::{centered_rect, display_width};
use super::state::{Modal, TuiApp};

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

// 渲染“新增账号”弹窗：先用 Clear 清空底层区域，密钥字段以星号遮罩并在焦点字段末尾显示光标
pub(super) fn render_add_modal(
    f: &mut Frame,
    area: Rect,
    state: &AddModalState,
    lang: Language,
) {
    let popup = centered_rect(72, 13, area);
    f.render_widget(Clear, popup);

    let field_line = |label: &str, value: String, focused: bool| {
        let prefix = if focused { "▶ " } else { "  " };
        let style = if focused {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        let pad = 7usize.saturating_sub(display_width(label));
        Line::from(vec![
            Span::styled(format!("{prefix}{label}{}: ", " ".repeat(pad)), style),
            Span::raw(value),
            Span::raw(if focused { "_" } else { "" }),
        ])
    };

    let [lbl_name, lbl_key, lbl_region, lbl_note] = lang.modal_add_fields();
    let masked_input = "*".repeat(state.key.chars().count());
    let mut lines = vec![
        field_line(
            lbl_name,
            if state.name.is_empty() && state.focus != AddField::Name {
                lang.modal_add_auto_name().to_string()
            } else {
                state.name.clone()
            },
            state.focus == AddField::Name,
        ),
        field_line(lbl_key, masked_input, state.focus == AddField::Key),
        field_line(
            lbl_region,
            format!(
                "< {} > {}",
                lang.region_label(state.region),
                lang.modal_add_region_hint()
            ),
            state.focus == AddField::Region,
        ),
        field_line(lbl_note, state.note.clone(), state.focus == AddField::Note),
        Line::from(""),
        Line::from(Span::styled(
            lang.modal_add_hint(),
            Style::default().fg(Color::DarkGray),
        )),
    ];

    if let Some(err) = &state.error {
        lines.push(Line::from(Span::styled(
            format!("{}{err}", lang.detail_error()),
            Style::default().fg(Color::Red),
        )));
    }

    let block = Block::default()
        .borders(Borders::ALL)
        .title(lang.modal_add_title())
        .border_style(Style::default().fg(Color::Cyan));

    f.render_widget(Paragraph::new(lines).block(block).wrap(Wrap { trim: false }), popup);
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
}

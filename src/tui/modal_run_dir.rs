//! 启动工作目录选择弹窗模块：状态、按键与粘贴处理以及渲染。

use std::path::{Path, PathBuf};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use ratatui::Frame;

use crate::i18n::Language;
use crate::models::{clean_path_display, AccountRecord, AppSettings};
use crate::runner::{
    default_launch_dir, list_subdirectories, list_windows_drives, pick_directory_native,
    resolve_cli_bin, validate_working_dir,
};

use super::paste::{read_clipboard_text, sanitize_pasted_path};
use super::render::centered_rect;
use super::state::{Modal, TuiApp, TuiMessage};
use super::TuiExitAction;

// 启动工作目录选择弹窗的焦点区域
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RunDirFocus {
    Input,
    Recent,
    Browse,
}

// 启动 `qodercli` 工作目录选择弹窗状态
#[derive(Debug, Clone)]
pub(super) struct RunDirModalState {
    pub(super) account: AccountRecord,
    pub(super) cli_bin: String,
    pub(super) input: String,
    pub(super) focus: RunDirFocus,
    pub(super) recent_dirs: Vec<String>,
    pub(super) recent_idx: usize,
    pub(super) browse_dir: PathBuf,
    pub(super) showing_drives: bool,
    pub(super) browse_entries: Vec<PathBuf>,
    pub(super) browse_idx: usize,
    pub(super) picking_native: bool,
    pub(super) error: Option<String>,
}

impl RunDirModalState {
    // 根据当前上下文智能确定初始推荐目录，加载有效的最近历史与子目录列表
    pub(super) fn new(account: AccountRecord, settings: &AppSettings) -> Self {
        let cli_bin = resolve_cli_bin(settings, account.effective_region());
        let initial_dir = default_launch_dir(settings);
        let input = clean_path_display(&initial_dir);
        let recent_dirs: Vec<String> = settings
            .recent_dirs
            .iter()
            .filter(|d| Path::new(d).is_dir())
            .cloned()
            .collect();
        let browse_entries = list_subdirectories(&initial_dir);

        Self {
            account,
            cli_bin,
            input,
            focus: RunDirFocus::Input,
            recent_dirs,
            recent_idx: 0,
            browse_dir: initial_dir,
            showing_drives: false,
            browse_entries,
            browse_idx: 0,
            picking_native: false,
            error: None,
        }
    }

    // 切换当前浏览目录并刷新子目录清单，可选同步更新上方路径输入框
    pub(super) fn set_browse_dir(&mut self, dir: PathBuf, sync_input: bool) {
        self.showing_drives = false;
        self.browse_entries = list_subdirectories(&dir);
        self.browse_idx = 0;
        if sync_input {
            self.input = clean_path_display(&dir);
        }
        self.browse_dir = dir;
    }

    pub(super) fn total_browse_rows(&self) -> usize {
        if self.showing_drives {
            self.browse_entries.len()
        } else {
            // 索引 0 为 `.`（在此启动），索引 1 为 `..`（上级/磁盘列表）
            2 + self.browse_entries.len()
        }
    }

    pub(super) fn next_focus(&self) -> RunDirFocus {
        match self.focus {
            RunDirFocus::Input => {
                if self.recent_dirs.is_empty() {
                    RunDirFocus::Browse
                } else {
                    RunDirFocus::Recent
                }
            }
            RunDirFocus::Recent => RunDirFocus::Browse,
            RunDirFocus::Browse => RunDirFocus::Input,
        }
    }

    pub(super) fn prev_focus(&self) -> RunDirFocus {
        match self.focus {
            RunDirFocus::Input => RunDirFocus::Browse,
            RunDirFocus::Recent => RunDirFocus::Input,
            RunDirFocus::Browse => {
                if self.recent_dirs.is_empty() {
                    RunDirFocus::Input
                } else {
                    RunDirFocus::Recent
                }
            }
        }
    }

    // 返回上级目录；若已在 Windows 盘符根目录则切换至磁盘列表
    pub(super) fn go_parent_or_drives(&mut self) {
        if self.showing_drives {
            return;
        }
        if let Some(parent) = self.browse_dir.parent().map(Path::to_path_buf) {
            self.set_browse_dir(parent, true);
        } else if cfg!(windows) {
            self.showing_drives = true;
            self.browse_entries = list_windows_drives();
            self.browse_idx = 0;
        }
    }

    /// 应用粘贴进来的路径文本：整体替换输入框（无需先 `Ctrl+U` 清空），
    /// 并在结果为有效目录时同步刷新下方目录浏览区。
    ///
    /// 返回是否同步刷新了浏览区，便于调用方与测试断言。
    pub(super) fn apply_pasted_path(&mut self, raw: &str) -> bool {
        let cleaned = sanitize_pasted_path(raw);
        self.error = None;
        self.focus = RunDirFocus::Input;
        self.input = cleaned;
        if self.input.is_empty() {
            return false;
        }
        match validate_working_dir(&self.input) {
            Ok(dir) => {
                // 仅刷新浏览区，不再回写输入框，保留用户粘贴的原始（已清洗）文本
                self.set_browse_dir(dir, false);
                true
            }
            Err(_) => false,
        }
    }
}

impl TuiApp {
    // 打开启动工作目录选择弹窗
    pub(super) fn open_run_dir_modal(&mut self, account: AccountRecord) {
        let state = RunDirModalState::new(account, &self.config.settings);
        self.modal = Modal::RunDir(Box::new(state));
    }

    // 在阻塞线程池中异步调用系统原生文件夹选择对话框，避免阻塞 TUI 事件循环
    fn spawn_native_dir_picker(&mut self, initial_dir: Option<PathBuf>) {
        let tx = self.tx.clone();
        let prompt = self.lang.picker_prompt().to_string();
        tokio::task::spawn_blocking(move || {
            let res = pick_directory_native(initial_dir.as_deref(), &prompt)
                .map_err(|e| e.to_string());
            let _ = tx.send(TuiMessage::DirPicked(res));
        });
    }

    // 接收原生文件夹选择结果并回填输入框与目录浏览器
    pub(super) fn apply_picked_dir(&mut self, res: std::result::Result<Option<PathBuf>, String>) {
        let Modal::RunDir(ref mut state) = self.modal else {
            return;
        };
        state.picking_native = false;
        match res {
            Ok(Some(path)) => {
                state.error = None;
                let resolved = validate_working_dir(&path.to_string_lossy()).unwrap_or(path);
                state.set_browse_dir(resolved, true);
                state.focus = RunDirFocus::Input;
            }
            Ok(None) => {
                self.set_toast(self.lang.modal_run_dir_pick_cancelled(), false);
            }
            Err(err) => {
                state.error = Some(err);
            }
        }
    }

    // 处理 bracketed paste 或 Ctrl+V 送达的整段路径文本
    pub(super) fn handle_run_dir_modal_paste(&mut self, text: &str) {
        if let Modal::RunDir(ref mut state) = self.modal {
            if state.picking_native {
                return;
            }
            state.apply_pasted_path(text);
        }
    }

    // 处理“选择工作目录”弹窗内的按键事件
    pub(super) fn handle_run_dir_modal_key(&mut self, key: KeyEvent) -> Option<TuiExitAction> {
        // Ctrl+V：读取系统剪贴板并按「整体替换输入框」规则粘贴
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('v') | KeyCode::Char('V'))
        {
            if let Some(text) = read_clipboard_text() {
                self.handle_run_dir_modal_paste(&text);
            }
            return None;
        }

        let Modal::RunDir(ref mut state) = self.modal else {
            return None;
        };

        if key.code == KeyCode::Esc {
            self.modal = Modal::None;
            return None;
        }

        // Ctrl+O 调起系统原生文件夹选择器
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('o') | KeyCode::Char('O'))
        {
            if !state.picking_native {
                state.picking_native = true;
                state.error = None;
                let init = validate_working_dir(&state.input)
                    .ok()
                    .or_else(|| state.browse_dir.is_dir().then(|| state.browse_dir.clone()));
                self.set_toast(self.lang.modal_run_dir_picking(), false);
                self.spawn_native_dir_picker(init);
            }
            return None;
        }

        if state.picking_native {
            return None;
        }

        match key.code {
            KeyCode::Tab => {
                state.focus = state.next_focus();
                return None;
            }
            KeyCode::BackTab => {
                state.focus = state.prev_focus();
                return None;
            }
            _ => {}
        }

        match state.focus {
            RunDirFocus::Input => match key.code {
                KeyCode::Char('u') | KeyCode::Char('U')
                    if key.modifiers.contains(KeyModifiers::CONTROL) =>
                {
                    state.input.clear();
                    state.error = None;
                }
                KeyCode::Backspace => {
                    state.input.pop();
                    state.error = None;
                }
                KeyCode::Down => {
                    state.focus = if state.recent_dirs.is_empty() {
                        RunDirFocus::Browse
                    } else {
                        RunDirFocus::Recent
                    };
                }
                KeyCode::Enter => {
                    let raw = state.input.clone();
                    return self.confirm_run_dir(&raw);
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    state.input.push(c);
                    state.error = None;
                }
                _ => {}
            },
            RunDirFocus::Recent => match key.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    if state.recent_idx == 0 {
                        state.focus = RunDirFocus::Input;
                    } else {
                        state.recent_idx -= 1;
                    }
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if state.recent_idx + 1 >= state.recent_dirs.len() {
                        state.focus = RunDirFocus::Browse;
                    } else {
                        state.recent_idx += 1;
                    }
                }
                KeyCode::Right | KeyCode::Char('l') => {
                    if let Some(dir_str) = state.recent_dirs.get(state.recent_idx).cloned() {
                        if let Ok(valid) = validate_working_dir(&dir_str) {
                            state.error = None;
                            state.set_browse_dir(valid, true);
                            state.focus = RunDirFocus::Browse;
                        }
                    }
                }
                KeyCode::Enter => {
                    if let Some(dir_str) = state.recent_dirs.get(state.recent_idx).cloned() {
                        return self.confirm_run_dir(&dir_str);
                    }
                }
                _ => {}
            },
            RunDirFocus::Browse => {
                let total = state.total_browse_rows();
                match key.code {
                    KeyCode::Up | KeyCode::Char('k') => {
                        if state.browse_idx == 0 {
                            state.focus = if state.recent_dirs.is_empty() {
                                RunDirFocus::Input
                            } else {
                                RunDirFocus::Recent
                            };
                        } else {
                            state.browse_idx -= 1;
                        }
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        if state.browse_idx + 1 < total {
                            state.browse_idx += 1;
                        }
                    }
                    KeyCode::Left | KeyCode::Backspace | KeyCode::Char('h') => {
                        state.error = None;
                        state.go_parent_or_drives();
                    }
                    KeyCode::Right | KeyCode::Char('l') => {
                        if state.showing_drives {
                            if let Some(drv) = state.browse_entries.get(state.browse_idx).cloned() {
                                state.error = None;
                                state.set_browse_dir(drv, true);
                            }
                        } else if state.browse_idx == 1 {
                            state.error = None;
                            state.go_parent_or_drives();
                        } else if state.browse_idx >= 2 {
                            if let Some(sub) =
                                state.browse_entries.get(state.browse_idx - 2).cloned()
                            {
                                state.error = None;
                                state.set_browse_dir(sub, true);
                            }
                        }
                    }
                    KeyCode::Enter => {
                        if state.showing_drives {
                            if let Some(drv) = state.browse_entries.get(state.browse_idx).cloned() {
                                state.error = None;
                                state.set_browse_dir(drv, true);
                            }
                        } else if state.browse_idx == 0 {
                            let dir_str = clean_path_display(&state.browse_dir);
                            return self.confirm_run_dir(&dir_str);
                        } else if state.browse_idx == 1 {
                            state.error = None;
                            state.go_parent_or_drives();
                        } else if let Some(sub) =
                            state.browse_entries.get(state.browse_idx - 2).cloned()
                        {
                            state.error = None;
                            state.set_browse_dir(sub, true);
                        }
                    }
                    _ => {}
                }
            }
        }
        None
    }
}

// 渲染“选择启动工作目录”弹窗：包含路径输入行、最近使用目录（最多 4 行）与可滚动子目录浏览器
pub(super) fn render_run_dir_modal(
    f: &mut Frame,
    area: Rect,
    state: &RunDirModalState,
    lang: Language,
) {
    let modal_height = area.height.saturating_sub(2).clamp(12, 22);
    let popup = centered_rect(82, modal_height, area);
    f.render_widget(Clear, popup);

    let block = Block::default()
        .borders(Borders::ALL)
        .title(lang.modal_run_dir_title(&state.account.name, &state.cli_bin))
        .border_style(Style::default().fg(Color::Cyan));
    let inner = block.inner(popup);
    f.render_widget(block, popup);

    let mut lines: Vec<Line> = Vec::new();
    let input_focused = state.focus == RunDirFocus::Input;
    let input_prefix = if input_focused { "▶ " } else { "  " };
    let input_label_style = if input_focused {
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    lines.push(Line::from(vec![
        Span::styled(
            format!("{input_prefix}{} ", lang.modal_run_dir_input_label()),
            input_label_style,
        ),
        Span::raw(state.input.clone()),
        Span::raw(if input_focused && !state.picking_native {
            "_"
        } else {
            ""
        }),
    ]));

    // 最近使用列表（若有，展示最多 4 行并带窗口滚动）
    if !state.recent_dirs.is_empty() {
        let recent_focused = state.focus == RunDirFocus::Recent;
        let hdr_style = if recent_focused {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        lines.push(Line::from(Span::styled(
            format!("  {}", lang.modal_run_dir_recent_label()),
            hdr_style,
        )));

        let max_recent = 4usize.min(state.recent_dirs.len());
        let start = state
            .recent_idx
            .saturating_sub(max_recent.saturating_sub(1))
            .min(state.recent_dirs.len().saturating_sub(max_recent));
        for (offset, item) in state.recent_dirs[start..start + max_recent].iter().enumerate() {
            let idx = start + offset;
            let selected = recent_focused && idx == state.recent_idx;
            let prefix = if selected { "  ▶ " } else { "    " };
            let style = if selected {
                Style::default()
                    .bg(Color::DarkGray)
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Cyan)
            };
            lines.push(Line::from(Span::styled(format!("{prefix}{item}"), style)));
        }
    }

    // 浏览区域标题
    let browse_focused = state.focus == RunDirFocus::Browse;
    let browse_hdr_style = if browse_focused {
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let browse_title = if state.showing_drives {
        lang.modal_run_dir_drives_label().to_string()
    } else {
        lang.modal_run_dir_browse_label(&clean_path_display(&state.browse_dir))
    };
    lines.push(Line::from(Span::styled(
        format!("  {browse_title}"),
        browse_hdr_style,
    )));

    // 预留底部的提示行（以及可选错误行），其余高度全部用于目录浏览器滚动窗口
    let reserved_bottom = if state.error.is_some() { 2usize } else { 1usize };
    let browse_slots = (inner.height as usize)
        .saturating_sub(lines.len() + reserved_bottom)
        .max(2);

    let total_browse = state.total_browse_rows();
    if total_browse > 0 {
        let visible = browse_slots.min(total_browse);
        let start = state
            .browse_idx
            .saturating_sub(visible / 2)
            .min(total_browse.saturating_sub(visible));

        for idx in start..start + visible {
            let selected = browse_focused && idx == state.browse_idx;
            let prefix = if selected { "  ▶ " } else { "    " };

            let (label, base_color) = if state.showing_drives {
                let drv = state
                    .browse_entries
                    .get(idx)
                    .map(|p| clean_path_display(p))
                    .unwrap_or_default();
                (drv, Color::Yellow)
            } else if idx == 0 {
                (lang.modal_run_dir_here(&state.cli_bin), Color::Green)
            } else if idx == 1 {
                let is_root = state.browse_dir.parent().is_none();
                let txt = if is_root && cfg!(windows) {
                    lang.modal_run_dir_switch_drive()
                } else {
                    lang.modal_run_dir_parent()
                };
                (txt.to_string(), Color::Yellow)
            } else {
                let name = state
                    .browse_entries
                    .get(idx - 2)
                    .and_then(|p| p.file_name())
                    .map(|n| format!("{}/", n.to_string_lossy()))
                    .unwrap_or_default();
                (name, Color::White)
            };

            let style = if selected {
                Style::default()
                    .bg(Color::DarkGray)
                    .fg(if idx == 0 && !state.showing_drives {
                        Color::LightGreen
                    } else {
                        Color::White
                    })
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(base_color)
            };
            lines.push(Line::from(Span::styled(format!("{prefix}{label}"), style)));
        }
    }

    lines.push(Line::from(Span::styled(
        format!("  {}", lang.modal_run_dir_hint()),
        Style::default().fg(Color::DarkGray),
    )));
    if let Some(err) = &state.error {
        lines.push(Line::from(Span::styled(
            format!("  {}{err}", lang.detail_error()),
            Style::default().fg(Color::Red),
        )));
    }

    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use tempfile::tempdir;

    use super::*;

    fn dummy_account() -> AccountRecord {
        AccountRecord {
            name: "acc".to_string(),
            key: "pt-key-000000000000".to_string(),
            region: crate::models::Region::Global,
            detected_region: None,
            base_url: None,
            note: None,
            added_at: Utc::now(),
            cached_profile: None,
            cached_quota: None,
            last_checked_at: None,
        }
    }

    fn state_with_input(input: &str) -> RunDirModalState {
        RunDirModalState {
            account: dummy_account(),
            cli_bin: "qodercli".to_string(),
            input: input.to_string(),
            focus: RunDirFocus::Input,
            recent_dirs: Vec::new(),
            recent_idx: 0,
            browse_dir: PathBuf::from("."),
            showing_drives: false,
            browse_entries: Vec::new(),
            browse_idx: 0,
            picking_native: false,
            error: Some("stale error".to_string()),
        }
    }

    #[test]
    fn paste_replaces_existing_input_without_clearing_first() {
        let mut state = state_with_input("C:\\old\\path");
        // 无效目录：仅替换输入框内容并清除旧错误，不刷新浏览区
        let refreshed = state.apply_pasted_path("D:\\does\\not\\exist");
        assert_eq!(state.input, r"D:\does\not\exist");
        assert!(state.error.is_none());
        assert_eq!(state.focus, RunDirFocus::Input);
        assert!(!refreshed);
    }

    #[test]
    fn paste_cleans_newlines_and_quotes_then_refreshes_browse_area() {
        let dir = tempdir().unwrap();
        let nested = dir.path().join("child");
        std::fs::create_dir(&nested).unwrap();

        let mut state = state_with_input("C:\\old\\path");
        // 模拟 Windows 资源管理器「复制文件地址」：带外层双引号与尾随换行
        let pasted = format!("\"{}\"\r\n", nested.display());
        let refreshed = state.apply_pasted_path(&pasted);

        assert!(refreshed, "valid pasted dir should refresh browse area");
        assert_eq!(state.input, nested.display().to_string());
        assert!(!state.showing_drives);
        assert_eq!(state.browse_idx, 0);
        // 浏览目录已切换到规范化后的粘贴目录（兼容 macOS `/var -> /private/var` 与 Windows 8.3 短路径）
        let expected_browse = validate_working_dir(&nested.display().to_string()).unwrap();
        assert_eq!(
            clean_path_display(&state.browse_dir),
            clean_path_display(&expected_browse)
        );
    }

    #[test]
    fn paste_of_empty_text_only_clears_input() {
        let mut state = state_with_input("C:\\old");
        assert!(!state.apply_pasted_path("\r\n"));
        assert!(state.input.is_empty());
        assert!(state.error.is_none());
    }
}

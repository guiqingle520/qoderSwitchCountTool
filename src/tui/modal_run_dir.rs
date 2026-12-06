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
    default_launch_dir, list_subdirectories, pick_directory_native, validate_working_dir,
};

use super::paste::{read_clipboard_text, sanitize_pasted_path};
use super::render::centered_rect;
use super::state::{Modal, TuiApp, TuiMessage};
use super::TuiExitAction;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RunDirFocus {
    Input,
    Recent,
    Browse,
}

enum DirRequest {
    Initial(AppSettings),
    Path(PathBuf),
    Input(String),
    Paste(String),
    Drives,
    Confirm(String),
}

#[derive(Debug)]
pub(super) enum DirLoad {
    Browse {
        path: Option<PathBuf>,
        entries: Result<(Vec<PathBuf>, bool), String>,
    },
    Confirm(PathBuf),
    KeepBrowse,
}

impl DirRequest {
    fn load(self) -> anyhow::Result<DirLoad> {
        let path = match self {
            Self::Initial(settings) => default_launch_dir(&settings),
            Self::Path(path) => path,
            Self::Input(raw) => validate_working_dir(&raw)?,
            Self::Paste(raw) => match validate_working_dir(&raw) {
                Ok(path) => path,
                Err(_) => return Ok(DirLoad::KeepBrowse),
            },
            Self::Confirm(raw) => return Ok(DirLoad::Confirm(validate_working_dir(&raw)?)),
            Self::Drives => {
                #[cfg(windows)]
                return Ok(DirLoad::Browse {
                    path: None,
                    entries: crate::runner::list_windows_drives()
                        .map(|drives| (drives, false))
                        .map_err(|err| format!("{err:#}")),
                });
                #[cfg(not(windows))]
                return Ok(DirLoad::Browse {
                    path: None,
                    entries: Ok((vec!["/".into()], false)),
                });
            }
        };
        let entries = list_subdirectories(&path).map_err(|err| format!("{err:#}"));
        Ok(DirLoad::Browse {
            path: Some(path),
            entries,
        })
    }
}

#[derive(Debug, Clone)]
pub(super) struct RunDirModalState {
    pub(super) account: AccountRecord,
    pub(super) cli_bin: String,
    pub(super) input: String,
    pub(super) focus: RunDirFocus,
    recent_dirs: Option<Vec<String>>,
    recent_idx: usize,
    browse_dir: PathBuf,
    showing_drives: bool,
    browse_entries: Vec<PathBuf>,
    browse_idx: usize,
    request_id: u64,
    loading: bool,
    confirming: bool,
    sync_input: bool,
    truncated: bool,
    picking_native: bool,
    error: Option<String>,
}

impl RunDirModalState {
    fn new(account: AccountRecord, cli_bin: String) -> Self {
        Self {
            account,
            cli_bin,
            input: String::new(),
            focus: RunDirFocus::Input,
            recent_dirs: None,
            recent_idx: 0,
            browse_dir: PathBuf::new(),
            showing_drives: false,
            browse_entries: Vec::new(),
            browse_idx: 0,
            request_id: 0,
            loading: false,
            confirming: false,
            sync_input: false,
            truncated: false,
            picking_native: false,
            error: None,
        }
    }

    fn total_browse_rows(&self) -> usize {
        if self.loading || self.browse_dir.as_os_str().is_empty() && !self.showing_drives {
            0
        } else if self.showing_drives {
            self.browse_entries.len()
        } else {
            2 + self.browse_entries.len() // "." and ".."
        }
    }

    fn recent_dirs(&self) -> &[String] {
        self.recent_dirs.as_deref().unwrap_or_default()
    }

    fn tab_focus(&self, backwards: bool) -> RunDirFocus {
        match (self.focus, backwards, self.recent_dirs().is_empty()) {
            (RunDirFocus::Input, false, false) | (RunDirFocus::Browse, true, false) => {
                RunDirFocus::Recent
            }
            (RunDirFocus::Input, _, _) | (RunDirFocus::Recent, false, _) => RunDirFocus::Browse,
            _ => RunDirFocus::Input,
        }
    }

    fn edit_input(&mut self) {
        self.error = None;
        self.sync_input = false;
        if self.confirming {
            // A pending confirmation must never launch after the user changes the input.
            self.loading = false;
            self.confirming = false;
        }
    }

    fn parent_request(&self) -> Option<DirRequest> {
        if self.showing_drives || self.browse_dir.as_os_str().is_empty() {
            return None;
        }
        self.browse_dir
            .parent()
            .map(|path| DirRequest::Path(path.to_path_buf()))
            .or_else(|| cfg!(windows).then_some(DirRequest::Drives))
    }
}

impl TuiApp {
    pub(super) fn open_run_dir_modal(&mut self, account: AccountRecord) {
        let cli_bin = self.cli_bin_for(account.effective_region()).to_owned();
        self.modal = Modal::RunDir(Box::new(RunDirModalState::new(account, cli_bin)));
        self.spawn_dir_load(DirRequest::Initial(self.config.settings.clone()), true);
    }

    fn spawn_dir_load(&mut self, request: DirRequest, sync_input: bool) {
        let Modal::RunDir(state) = &mut self.modal else {
            return;
        };
        self.dir_request_id += 1;
        let request_id = self.dir_request_id;
        state.request_id = request_id;
        state.loading = true;
        state.confirming = matches!(&request, DirRequest::Confirm(_));
        state.sync_input = sync_input;
        state.error = None;
        if sync_input {
            match &request {
                DirRequest::Path(path) => state.input = clean_path_display(path),
                DirRequest::Input(raw) => state.input.clone_from(raw),
                _ => {}
            }
        }
        let recent = state
            .recent_dirs
            .is_none()
            .then(|| self.config.settings.recent_dirs.clone());
        let tx = self.tx.clone();
        tokio::task::spawn_blocking(move || {
            let result = request.load().map_err(|err| format!("{err:#}"));
            let recent = recent.map(|dirs| {
                dirs.into_iter()
                    .filter(|path| Path::new(path).is_dir())
                    .collect()
            });
            let _ = tx.send(TuiMessage::DirLoaded {
                request_id,
                recent,
                result,
            });
        });
    }

    pub(super) fn apply_dir_load(
        &mut self,
        request_id: u64,
        recent: Option<Vec<String>>,
        result: Result<DirLoad, String>,
    ) -> Option<TuiExitAction> {
        let Modal::RunDir(state) = &mut self.modal else {
            return None;
        };
        if !state.loading || state.request_id != request_id {
            return None;
        }
        state.loading = false;
        state.confirming = false;
        if let Some(recent) = recent {
            state.recent_dirs = Some(recent);
        }
        match result {
            Ok(DirLoad::Browse { path, entries }) => {
                if let Some(path) = path {
                    state.showing_drives = false;
                    if state.sync_input {
                        state.input = clean_path_display(&path);
                    }
                    state.browse_dir = path;
                } else if entries.is_ok() {
                    state.showing_drives = true;
                }
                state.browse_idx = 0;
                match entries {
                    Ok((entries, truncated)) => {
                        state.browse_entries = entries;
                        state.truncated = truncated;
                    }
                    Err(error) => {
                        state.browse_entries.clear();
                        state.truncated = false;
                        state.error = Some(error);
                    }
                }
            }
            Ok(DirLoad::Confirm(working_dir)) => {
                let account = Box::new(state.account.clone());
                self.modal = Modal::None;
                return Some(TuiExitAction::RunAccount {
                    account,
                    working_dir,
                });
            }
            Ok(DirLoad::KeepBrowse) => {}
            Err(error) => state.error = Some(error),
        }
        None
    }

    pub(super) fn accepts_dir_load(&self, request_id: u64) -> bool {
        matches!(&self.modal, Modal::RunDir(state) if state.loading && state.request_id == request_id)
    }

    fn spawn_native_dir_picker(&mut self) {
        let Modal::RunDir(state) = &mut self.modal else {
            return;
        };
        self.dir_request_id += 1;
        let request_id = self.dir_request_id;
        state.request_id = request_id;
        state.picking_native = true;
        state.error = None;
        let input = state.input.clone();
        let browse_dir = state.browse_dir.clone();
        let tx = self.tx.clone();
        let prompt = self.lang.picker_prompt();
        self.set_toast(self.lang.modal_run_dir_picking(), false);
        tokio::task::spawn_blocking(move || {
            let initial_dir = validate_working_dir(&input)
                .ok()
                .or_else(|| browse_dir.is_dir().then_some(browse_dir));
            let result = pick_directory_native(initial_dir.as_deref(), prompt)
                .map_err(|err| err.to_string());
            let _ = tx.send(TuiMessage::DirPicked { request_id, result });
        });
    }

    pub(super) fn apply_picked_dir(
        &mut self,
        request_id: u64,
        result: Result<Option<PathBuf>, String>,
    ) -> bool {
        let Modal::RunDir(state) = &mut self.modal else {
            return false;
        };
        if !state.picking_native || state.request_id != request_id {
            return false;
        }
        state.picking_native = false;
        match result {
            Ok(Some(path)) => {
                state.focus = RunDirFocus::Input;
                self.spawn_dir_load(DirRequest::Input(clean_path_display(&path)), true);
            }
            Ok(None) => self.set_toast(self.lang.modal_run_dir_pick_cancelled(), false),
            Err(error) => state.error = Some(error),
        }
        true
    }

    pub(super) fn handle_run_dir_modal_paste(&mut self, text: &str) {
        let Modal::RunDir(state) = &mut self.modal else {
            return;
        };
        if state.picking_native {
            return;
        }
        state.input = sanitize_pasted_path(text);
        state.focus = RunDirFocus::Input;
        state.edit_input();
        if !state.input.is_empty() {
            let input = state.input.clone();
            self.spawn_dir_load(DirRequest::Paste(input), false);
        }
    }

    pub(super) fn handle_run_dir_modal_key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Esc {
            self.close_active_modal();
            return;
        }
        let Modal::RunDir(state) = &mut self.modal else {
            return;
        };
        if state.picking_native {
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('v' | 'V') => {
                    if let Some(text) = read_clipboard_text() {
                        self.handle_run_dir_modal_paste(&text);
                    }
                }
                KeyCode::Char('o' | 'O') if !state.loading => self.spawn_native_dir_picker(),
                KeyCode::Char('u' | 'U') if state.focus == RunDirFocus::Input => {
                    state.input.clear();
                    state.edit_input();
                }
                _ => {}
            }
            return;
        }
        match key.code {
            KeyCode::Tab | KeyCode::BackTab => {
                state.focus = state.tab_focus(key.code == KeyCode::BackTab);
                return;
            }
            KeyCode::Enter if state.loading => return,
            _ => {}
        }
        let focus_above_browse = if state.recent_dirs().is_empty() {
            RunDirFocus::Input
        } else {
            RunDirFocus::Recent
        };
        let request = match state.focus {
            RunDirFocus::Input => match key.code {
                KeyCode::Backspace => {
                    state.input.pop();
                    state.edit_input();
                    None
                }
                KeyCode::Down => {
                    state.focus = if state.recent_dirs().is_empty() {
                        RunDirFocus::Browse
                    } else {
                        RunDirFocus::Recent
                    };
                    None
                }
                KeyCode::Enter => Some(DirRequest::Confirm(state.input.clone())),
                KeyCode::Char(ch) => {
                    state.input.push(ch);
                    state.edit_input();
                    None
                }
                _ => None,
            },
            RunDirFocus::Recent => match key.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    if state.recent_idx == 0 {
                        state.focus = RunDirFocus::Input;
                    } else {
                        state.recent_idx -= 1;
                    }
                    None
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if state.recent_idx + 1 >= state.recent_dirs().len() {
                        state.focus = RunDirFocus::Browse;
                    } else {
                        state.recent_idx += 1;
                    }
                    None
                }
                KeyCode::Right | KeyCode::Char('l') | KeyCode::Enter => {
                    let Some(raw) = state.recent_dirs().get(state.recent_idx).cloned() else {
                        return;
                    };
                    if key.code == KeyCode::Enter {
                        Some(DirRequest::Confirm(raw))
                    } else {
                        state.focus = RunDirFocus::Browse;
                        Some(DirRequest::Input(raw))
                    }
                }
                _ => None,
            },
            RunDirFocus::Browse => match key.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    if state.browse_idx == 0 {
                        state.focus = focus_above_browse;
                    } else {
                        state.browse_idx -= 1;
                    }
                    None
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if state.browse_idx + 1 < state.total_browse_rows() {
                        state.browse_idx += 1;
                    }
                    None
                }
                KeyCode::Left | KeyCode::Backspace | KeyCode::Char('h') if !state.loading => {
                    state.parent_request()
                }
                KeyCode::Right | KeyCode::Char('l') | KeyCode::Enter if !state.loading => {
                    let row = state.browse_idx;
                    if state.showing_drives {
                        state.browse_entries.get(row).cloned().map(DirRequest::Path)
                    } else if row == 0
                        && key.code == KeyCode::Enter
                        && state.total_browse_rows() > 0
                    {
                        Some(DirRequest::Confirm(clean_path_display(&state.browse_dir)))
                    } else if row == 1 {
                        state.parent_request()
                    } else {
                        row.checked_sub(2)
                            .and_then(|index| state.browse_entries.get(index))
                            .cloned()
                            .map(DirRequest::Path)
                    }
                }
                _ => None,
            },
        };
        if let Some(request) = request {
            let sync_input = matches!(request, DirRequest::Path(_) | DirRequest::Input(_));
            self.spawn_dir_load(request, sync_input);
        }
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
    let recent_dirs = state.recent_dirs();
    if !recent_dirs.is_empty() {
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

        let max_recent = 4usize.min(recent_dirs.len());
        let start = state
            .recent_idx
            .saturating_sub(max_recent.saturating_sub(1))
            .min(recent_dirs.len().saturating_sub(max_recent));
        for (offset, item) in recent_dirs[start..start + max_recent].iter().enumerate() {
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
    let browse_title = if state.loading {
        lang.modal_run_dir_loading().to_owned()
    } else if state.showing_drives {
        lang.modal_run_dir_drives_label().to_string()
    } else {
        lang.modal_run_dir_browse_label(&clean_path_display(&state.browse_dir))
    };
    let browse_title = if state.truncated && !state.loading {
        format!("{browse_title} {}", lang.modal_run_dir_truncated())
    } else {
        browse_title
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
    use super::*;
    use crate::models::Region;
    use crate::tui::tests::{account, test_app};

    fn modal(app: &TuiApp) -> &RunDirModalState {
        let Modal::RunDir(state) = &app.modal else {
            panic!("expected directory modal")
        };
        state
    }

    async fn apply_until(
        app: &mut TuiApp,
        rx: &mut tokio::sync::mpsc::UnboundedReceiver<TuiMessage>,
        id: u64,
    ) {
        loop {
            let message = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
                .await
                .unwrap()
                .unwrap();
            let TuiMessage::DirLoaded {
                request_id,
                recent,
                result,
            } = message
            else {
                panic!("expected directory load");
            };
            assert!(app.apply_dir_load(request_id, recent, result).is_none());
            if request_id == id {
                break;
            }
        }
    }

    #[tokio::test]
    async fn reopened_modal_rejects_old_loads_and_browses_with_immediate_input() {
        let (mut app, mut rx) = test_app(vec![]);
        let dir = tempfile::tempdir().unwrap();
        let child = dir.path().join("目录");
        std::fs::create_dir(&child).unwrap();
        app.config.settings.recent_dirs = vec![
            clean_path_display(dir.path()),
            clean_path_display(&dir.path().join("missing")),
        ];

        app.open_run_dir_modal(account("old", Region::Global));
        let old_id = app.dir_request_id;
        assert!(modal(&app).loading);
        assert!(app.close_active_modal());
        app.open_run_dir_modal(account("new", Region::Global));
        let new_id = app.dir_request_id;
        assert!(new_id > old_id);
        assert!(app
            .apply_dir_load(old_id, None, Ok(DirLoad::Confirm(child.clone())))
            .is_none());
        assert!(!app.apply_picked_dir(old_id, Ok(Some(child.clone()))));

        app.handle_run_dir_modal_paste(&format!("\"{}\"\r\n", dir.path().display()));
        let pasted_id = app.dir_request_id;
        assert_eq!(modal(&app).input, dir.path().to_string_lossy());
        assert_eq!(modal(&app).total_browse_rows(), 0);
        assert!(app
            .apply_dir_load(new_id, None, Err("out of order".into()))
            .is_none());
        apply_until(&mut app, &mut rx, pasted_id).await;
        assert_eq!(modal(&app).account.name, "new");
        assert_eq!(modal(&app).recent_dirs().len(), 1);
        assert_eq!(modal(&app).browse_entries.len(), 1);
        assert!(modal(&app).error.is_none());

        for code in [
            KeyCode::Tab,
            KeyCode::Tab,
            KeyCode::Down,
            KeyCode::Down,
            KeyCode::Right,
        ] {
            app.handle_run_dir_modal_key(KeyEvent::new(code, KeyModifiers::NONE));
        }
        let child_id = app.dir_request_id;
        assert!(child_id > pasted_id);
        assert_eq!(
            modal(&app).input,
            clean_path_display(&modal(&app).browse_dir.join("目录"))
        );
        assert!(modal(&app).loading);
        apply_until(&mut app, &mut rx, child_id).await;
        assert_eq!(modal(&app).browse_dir.file_name().unwrap(), "目录");
        app.handle_run_dir_modal_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        let parent_id = app.dir_request_id;
        assert!(parent_id > child_id);
        apply_until(&mut app, &mut rx, parent_id).await;
        assert_eq!(modal(&app).browse_entries.len(), 1);
    }

    #[tokio::test]
    async fn typing_over_pending_confirmation_disarms_the_result() {
        let (mut app, mut rx) = test_app(vec![]);
        let dir = tempfile::tempdir().unwrap();
        app.open_run_dir_modal(account("mock", Region::China));
        app.handle_run_dir_modal_paste(&clean_path_display(dir.path()));
        let browse_id = app.dir_request_id;
        apply_until(&mut app, &mut rx, browse_id).await;
        app.handle_run_dir_modal_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let confirm_id = app.dir_request_id;
        assert!(app.accepts_dir_load(confirm_id));
        app.handle_run_dir_modal_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
        assert!(!app.accepts_dir_load(confirm_id));
        assert!(app
            .apply_dir_load(
                confirm_id,
                None,
                Ok(DirLoad::Confirm(dir.path().to_owned()))
            )
            .is_none());
        assert!(modal(&app).input.ends_with('x'));
    }

    #[tokio::test]
    async fn invalid_paste_keeps_the_previous_browser_until_explicit_validation() {
        let (mut app, mut rx) = test_app(vec![]);
        let dir = tempfile::tempdir().unwrap();
        app.open_run_dir_modal(account("mock", Region::Global));
        app.handle_run_dir_modal_paste(&clean_path_display(dir.path()));
        let browse_id = app.dir_request_id;
        apply_until(&mut app, &mut rx, browse_id).await;
        let previous = modal(&app).browse_dir.clone();
        let missing = clean_path_display(&dir.path().join("missing"));
        app.handle_run_dir_modal_paste(&missing);
        let paste_id = app.dir_request_id;
        assert_eq!(modal(&app).input, missing);
        apply_until(&mut app, &mut rx, paste_id).await;
        assert_eq!(modal(&app).browse_dir, previous);
        assert!(modal(&app).error.is_none());
        app.handle_run_dir_modal_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let confirm_id = app.dir_request_id;
        apply_until(&mut app, &mut rx, confirm_id).await;
        assert!(modal(&app).error.is_some());
    }
}

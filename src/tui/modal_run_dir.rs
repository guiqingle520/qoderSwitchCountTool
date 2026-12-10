//! 启动工作目录选择弹窗模块：状态、按键与粘贴处理以及渲染。

use std::path::{Path, PathBuf};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, Padding, Paragraph, Scrollbar, ScrollbarOrientation,
    ScrollbarState, Wrap,
};
use ratatui::Frame;

use crate::i18n::Language;
use crate::models::{clean_path_display, AccountRecord, AppSettings};
use crate::runner::{
    default_launch_dir, list_subdirectories, pick_directory_native, validate_working_dir,
};

use super::paste::{read_clipboard_text, sanitize_pasted_path};
use super::render::display_width;
use super::state::{Modal, RegionTab, TuiApp, TuiMessage};
use super::theme::{centered_rect_clamped, Theme};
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

    pub(super) fn is_picking_native(&self) -> bool {
        self.picking_native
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
                KeyCode::Up | KeyCode::Char('k' | 'K') => {
                    if state.recent_idx == 0 {
                        state.focus = RunDirFocus::Input;
                    } else {
                        state.recent_idx -= 1;
                    }
                    None
                }
                KeyCode::Down | KeyCode::Char('j' | 'J') => {
                    if state.recent_idx + 1 >= state.recent_dirs().len() {
                        state.focus = RunDirFocus::Browse;
                    } else {
                        state.recent_idx += 1;
                    }
                    None
                }
                KeyCode::Right | KeyCode::Char('l' | 'L') | KeyCode::Enter => {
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
                KeyCode::Up | KeyCode::Char('k' | 'K') => {
                    if state.browse_idx == 0 {
                        state.focus = focus_above_browse;
                    } else {
                        state.browse_idx -= 1;
                    }
                    None
                }
                KeyCode::Down | KeyCode::Char('j' | 'J') => {
                    if state.browse_idx + 1 < state.total_browse_rows() {
                        state.browse_idx += 1;
                    }
                    None
                }
                KeyCode::Left | KeyCode::Backspace | KeyCode::Char('h' | 'H')
                    if !state.loading =>
                {
                    state.parent_request()
                }
                KeyCode::Right | KeyCode::Char('l' | 'L') | KeyCode::Enter if !state.loading => {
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

// 渲染“选择启动工作目录”弹窗：三子区独立圆角框（输入区 / 最近使用 / 目录浏览 + 滚动条）与现代键帽底栏
pub(super) fn render_run_dir_modal(
    f: &mut Frame,
    area: Rect,
    state: &RunDirModalState,
    lang: Language,
    theme: Theme,
) {
    let tab = RegionTab::from_region(state.account.effective_region());
    let accent = theme.region_accent(tab);
    let modal_height = area.height.saturating_sub(2).clamp(13, 24);
    let popup = centered_rect_clamped(58, 86, 82, modal_height, area);
    f.render_widget(Clear, popup);

    let title_left = Line::from(Span::styled(
        format!(
            " ▸ {} ",
            lang.modal_run_dir_title(&state.account.name, &state.cli_bin).trim()
        ),
        Style::default().fg(accent).add_modifier(Modifier::BOLD),
    ));
    let title_right = Line::from(Span::styled(
        format!(" {} ", lang.modal_run_dir_picker_badge()),
        Style::default().fg(theme.text_muted),
    ));
    let outer_block = theme.modal_block(title_left, Some(title_right), accent);
    let inner = outer_block.inner(popup);
    f.render_widget(outer_block, popup);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let recent_dirs = state.recent_dirs();
    let has_recent = !recent_dirs.is_empty();
    let has_error = state.error.is_some();

    let max_recent_rows = if inner.height >= 18 {
        4
    } else if inner.height >= 14 {
        2
    } else {
        1
    };
    let recent_rows = recent_dirs.len().min(max_recent_rows);
    let recent_box_h = if has_recent { (recent_rows + 2) as u16 } else { 0 };

    let mut constraints = vec![Constraint::Length(3)]; // Input box
    if has_recent {
        constraints.push(Constraint::Length(recent_box_h));
    }
    constraints.push(Constraint::Min(4)); // Browse box
    if has_error {
        constraints.push(Constraint::Length(1));
    }
    constraints.push(Constraint::Length(1)); // Footer keycaps

    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(inner);

    let mut sec_idx = 0usize;
    let input_rect = sections[sec_idx];
    sec_idx += 1;
    let recent_rect = if has_recent {
        let r = sections[sec_idx];
        sec_idx += 1;
        Some(r)
    } else {
        None
    };
    let browse_rect = sections[sec_idx];
    sec_idx += 1;
    let error_rect = if has_error {
        let r = sections[sec_idx];
        sec_idx += 1;
        Some(r)
    } else {
        None
    };
    let footer_rect = sections[sec_idx];

    // === 1. 路径输入框 ===
    let input_focused = state.focus == RunDirFocus::Input;
    let input_border = if input_focused { accent } else { theme.border_muted };
    let input_block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(input_border))
        .padding(Padding::horizontal(1))
        .title_top(Line::from(Span::styled(
            format!(" {} ", lang.modal_run_dir_input_label().trim_end_matches(':')),
            Style::default()
                .fg(if input_focused { accent } else { theme.text_secondary })
                .add_modifier(Modifier::BOLD),
        )))
        .title_top(
            Line::from(Span::styled(
                format!(" {} ", lang.modal_run_dir_paste_badge()),
                Style::default().fg(theme.text_muted),
            ))
            .right_aligned(),
        );
    let mut input_spans = vec![Span::styled(
        state.input.clone(),
        Style::default().fg(theme.text_primary),
    )];
    if input_focused && !state.picking_native {
        input_spans.push(Span::styled("▏", Style::default().fg(accent)));
    }
    f.render_widget(Paragraph::new(Line::from(input_spans)).block(input_block), input_rect);

    // === 2. 最近使用目录 ===
    if let Some(rect) = recent_rect {
        let recent_focused = state.focus == RunDirFocus::Recent;
        let recent_border = if recent_focused { accent } else { theme.border_muted };
        let recent_block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(recent_border))
            .padding(Padding::horizontal(1))
            .title_top(Line::from(Span::styled(
                format!(" {} ", lang.modal_run_dir_recent_label().trim_end_matches(':')),
                Style::default()
                    .fg(if recent_focused { accent } else { theme.text_secondary })
                    .add_modifier(Modifier::BOLD),
            )))
            .title_top(
                Line::from(Span::styled(
                    format!(" {} / {} ", state.recent_idx + 1, recent_dirs.len()),
                    Style::default().fg(theme.text_muted),
                ))
                .right_aligned(),
            );
        let recent_inner = recent_block.inner(rect);
        f.render_widget(recent_block, rect);

        let visible_recent = recent_rows.min(usize::from(recent_inner.height));
        if visible_recent > 0 {
            let start = state
                .recent_idx
                .saturating_sub(visible_recent.saturating_sub(1))
                .min(recent_dirs.len().saturating_sub(visible_recent));
            let mut recent_lines = Vec::with_capacity(visible_recent);
            for (offset, item) in recent_dirs[start..start + visible_recent].iter().enumerate() {
                let idx = start + offset;
                let selected = recent_focused && idx == state.recent_idx;
                let row_style = if selected {
                    theme.selected_row_style().add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                };
                let marker = if selected {
                    Span::styled("▎ ", Style::default().fg(accent).add_modifier(Modifier::BOLD))
                } else {
                    Span::raw("  ")
                };
                let text_color = if selected {
                    theme.text_primary
                } else {
                    theme.text_secondary
                };
                recent_lines.push(
                    Line::from(vec![
                        marker,
                        Span::styled(item.as_str(), Style::default().fg(text_color)),
                    ])
                    .style(row_style),
                );
            }
            f.render_widget(Paragraph::new(recent_lines), recent_inner);
        }
    }

    // === 3. 目录浏览器 ===
    let browse_focused = state.focus == RunDirFocus::Browse;
    let browse_border = if browse_focused { accent } else { theme.border_muted };
    let browse_title = if state.loading {
        lang.modal_run_dir_loading().to_owned()
    } else if state.showing_drives {
        lang.modal_run_dir_drives_label().trim_end_matches(':').to_string()
    } else {
        lang.modal_run_dir_browse_label(&clean_path_display(&state.browse_dir))
            .trim_end_matches(':')
            .to_string()
    };
    let browse_title = if state.truncated && !state.loading {
        format!("{browse_title} {}", lang.modal_run_dir_truncated())
    } else {
        browse_title
    };

    let total_browse = state.total_browse_rows();
    let mut browse_block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(browse_border))
        .padding(Padding::horizontal(1))
        .title_top(Line::from(Span::styled(
            format!(" {browse_title} "),
            Style::default()
                .fg(if browse_focused { accent } else { theme.text_secondary })
                .add_modifier(Modifier::BOLD),
        )));
    if total_browse > 0 {
        let pos = state.browse_idx.min(total_browse - 1) + 1;
        browse_block = browse_block.title_top(
            Line::from(Span::styled(
                format!(" {pos} / {total_browse} "),
                Style::default().fg(theme.text_muted),
            ))
            .right_aligned(),
        );
    }

    let browse_inner = browse_block.inner(browse_rect);
    f.render_widget(browse_block, browse_rect);

    let browse_slots = usize::from(browse_inner.height);
    if total_browse > 0 && browse_slots > 0 {
        let visible = browse_slots.min(total_browse);
        let start = state
            .browse_idx
            .saturating_sub(visible / 2)
            .min(total_browse.saturating_sub(visible));

        let mut browse_lines = Vec::with_capacity(visible);
        for idx in start..start + visible {
            let selected = browse_focused && idx == state.browse_idx;
            let (label, base_color) = if state.showing_drives {
                let drv = state
                    .browse_entries
                    .get(idx)
                    .map(|p| clean_path_display(p))
                    .unwrap_or_default();
                (drv, theme.warn)
            } else if idx == 0 {
                (lang.modal_run_dir_here(&state.cli_bin), theme.ok)
            } else if idx == 1 {
                let is_root = state.browse_dir.parent().is_none();
                let txt = if is_root && cfg!(windows) {
                    lang.modal_run_dir_switch_drive()
                } else {
                    lang.modal_run_dir_parent()
                };
                (txt.to_string(), theme.warn)
            } else {
                let name = state
                    .browse_entries
                    .get(idx - 2)
                    .and_then(|p| p.file_name())
                    .map(|n| format!("{}/", n.to_string_lossy()))
                    .unwrap_or_default();
                (name, theme.text_primary)
            };

            let row_style = if selected {
                theme.selected_row_style().add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            let marker = if selected {
                Span::styled("▎ ", Style::default().fg(accent).add_modifier(Modifier::BOLD))
            } else {
                Span::raw("  ")
            };
            browse_lines.push(
                Line::from(vec![
                    marker,
                    Span::styled(label, Style::default().fg(base_color)),
                ])
                .style(row_style),
            );
        }
        f.render_widget(Paragraph::new(browse_lines), browse_inner);

        if total_browse > browse_slots {
            let mut sb_state =
                ScrollbarState::new(total_browse.saturating_sub(browse_slots)).position(start);
            f.render_stateful_widget(
                Scrollbar::new(ScrollbarOrientation::VerticalRight)
                    .thumb_style(Style::default().fg(accent))
                    .track_style(Style::default().fg(theme.border_subtle)),
                browse_inner,
                &mut sb_state,
            );
        }
    }

    // === 4. 可选错误提示 ===
    if let (Some(rect), Some(err)) = (error_rect, &state.error) {
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!(" ✕ {}{err}", lang.detail_error()),
                Style::default().fg(theme.err),
            )))
            .wrap(Wrap { trim: false }),
            rect,
        );
    }

    // === 5. 键帽操作提示 ===
    let left_foot = Line::from(vec![
        theme.kbd_span("Tab", false, tab),
        Span::styled(
            format!(" {} · ", lang.modal_run_dir_key_focus()),
            Style::default().fg(theme.text_secondary),
        ),
        theme.kbd_span("↑↓", false, tab),
        Span::styled(
            format!(" {} · ", lang.modal_run_dir_key_move()),
            Style::default().fg(theme.text_secondary),
        ),
        theme.kbd_span("→/←", false, tab),
        Span::styled(
            format!(" {}", lang.modal_run_dir_key_nav()),
            Style::default().fg(theme.text_secondary),
        ),
    ]);
    let right_foot = Line::from(vec![
        theme.kbd_span("Enter", true, tab),
        Span::styled(
            format!(" {} · ", lang.modal_run_dir_key_launch()),
            Style::default().fg(theme.text_primary).add_modifier(Modifier::BOLD),
        ),
        theme.kbd_span("Esc", false, tab),
        Span::styled(
            format!(" {}", lang.modal_run_dir_key_cancel()),
            Style::default().fg(theme.text_secondary),
        ),
    ]);
    let right_w = (display_width("Enter")
        + 3
        + display_width(lang.modal_run_dir_key_launch())
        + 3
        + display_width("Esc")
        + 3
        + display_width(lang.modal_run_dir_key_cancel()))
    .min(usize::from(footer_rect.width)) as u16;
    let foot_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(0), Constraint::Length(right_w)])
        .split(footer_rect);
    f.render_widget(Paragraph::new(left_foot), foot_cols[0]);
    f.render_widget(
        Paragraph::new(right_foot).alignment(Alignment::Right),
        foot_cols[1],
    );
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

//! 基于 `ratatui` 与 `crossterm` 的交互式终端仪表盘模块。
//!
//! 采用事件循环 + 异步通道架构：后台并发刷新任务通过 `tokio::sync::mpsc` 回传结果，
//! 主循环每 80ms 轮询一次以推进加载动画、自动清理过期 Toast 并响应键盘操作和弹窗输入。

use std::io::{self, Stdout};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Result;
use chrono::Utc;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Clear, Paragraph, Row, Table, TableState, Wrap};
use ratatui::{Frame, Terminal};
use tokio::sync::mpsc;

use crate::api::{AccountFetchResult, QoderClient};
use crate::env_switch::{
    clear_user_persistent_token, read_process_token, read_user_persistent_token,
    set_user_persistent_token,
};
use crate::format::{format_credits, format_expiry, format_extra_buckets, render_bar_plain};
use crate::i18n::Language;
use crate::models::{
    clean_path_display, pick_best_account, sort_snapshots, AccountRecord, AccountSnapshot,
    AppConfig, AppSettings, FetchState, Region, SortBy,
};
use crate::runner::{
    default_launch_dir, list_subdirectories, list_windows_drives, pick_directory_native,
    validate_working_dir,
};
use crate::store::{add_account, mask_key, next_default_name, remove_account, save_config};
use crate::updater::{
    cached_available_update, check_for_update_background, check_update, UpdateCheckCache,
    CURRENT_VERSION,
};

// 顶栏状态同步中的 Braille 点阵旋转动画帧
const SPINNER_FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// 用户退出 TUI 后需要由主程序衔接执行的动作。
///
/// 通过退出 TUI 并释放终端控制权后再启动 `qodercli` 或执行自更新，可避免终端控制权冲突。
#[derive(Debug, Clone)]
pub enum TuiExitAction {
    Quit,
    RunAccount {
        account: Box<AccountRecord>,
        working_dir: PathBuf,
    },
    Update,
}

// 后台异步任务向 TUI 主事件循环发送的更新消息
#[derive(Debug)]
enum TuiMessage {
    AccountUpdated {
        name: String,
        key: String,
        result: Box<AccountFetchResult>,
    },
    UpdateChecked {
        result: std::result::Result<Option<UpdateCheckCache>, String>,
        manual: bool,
    },
    DirPicked(std::result::Result<Option<PathBuf>, String>),
}

// 新增账号弹窗的焦点输入字段
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AddField {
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
struct AddModalState {
    name: String,
    key: String,
    region: Region,
    note: String,
    focus: AddField,
    error: Option<String>,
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

// 启动工作目录选择弹窗的焦点区域
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunDirFocus {
    Input,
    Recent,
    Browse,
}

// 启动 `qodercli` 工作目录选择弹窗状态
#[derive(Debug, Clone)]
struct RunDirModalState {
    account: AccountRecord,
    input: String,
    focus: RunDirFocus,
    recent_dirs: Vec<String>,
    recent_idx: usize,
    browse_dir: PathBuf,
    showing_drives: bool,
    browse_entries: Vec<PathBuf>,
    browse_idx: usize,
    picking_native: bool,
    error: Option<String>,
}

impl RunDirModalState {
    // 根据当前上下文智能确定初始推荐目录，加载有效的最近历史与子目录列表
    fn new(account: AccountRecord, settings: &AppSettings) -> Self {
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
    fn set_browse_dir(&mut self, dir: PathBuf, sync_input: bool) {
        self.showing_drives = false;
        self.browse_entries = list_subdirectories(&dir);
        self.browse_idx = 0;
        if sync_input {
            self.input = clean_path_display(&dir);
        }
        self.browse_dir = dir;
    }

    fn total_browse_rows(&self) -> usize {
        if self.showing_drives {
            self.browse_entries.len()
        } else {
            // 索引 0 为 `.`（在此启动），索引 1 为 `..`（上级/磁盘列表）
            2 + self.browse_entries.len()
        }
    }

    fn next_focus(&self) -> RunDirFocus {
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

    fn prev_focus(&self) -> RunDirFocus {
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
    fn go_parent_or_drives(&mut self) {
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
}

// 当前激活的居中弹窗类型
#[derive(Debug, Clone)]
enum Modal {
    None,
    Add(AddModalState),
    ConfirmDelete { name: String },
    RunDir(Box<RunDirModalState>),
}

// RAII 终端守卫：进入原始模式与备用屏幕，并在 Drop 时自动还原正常终端与光标
struct TerminalGuard {
    terminal: Terminal<CrosstermBackend<Stdout>>,
}

impl TerminalGuard {
    fn enter() -> Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        execute!(stdout, EnterAlternateScreen)?;
        let backend = CrosstermBackend::new(stdout);
        let terminal = Terminal::new(backend)?;
        Ok(Self { terminal })
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(self.terminal.backend_mut(), LeaveAlternateScreen);
        let _ = self.terminal.show_cursor();
    }
}

// TUI 应用核心运行时状态容器
struct TuiApp {
    config: AppConfig,
    lang: Language,
    snapshots: Vec<AccountSnapshot>,
    table_state: TableState,
    sort_by: SortBy,
    process_token: Option<String>,
    user_token: Option<String>,
    in_flight: usize,
    spinner_idx: usize,
    last_refresh: Option<String>,
    toast: Option<(String, bool, Instant)>,
    modal: Modal,
    available_update: Option<UpdateCheckCache>,
    checking_update: bool,
    client: QoderClient,
    tx: mpsc::UnboundedSender<TuiMessage>,
}

impl TuiApp {
    // 根据本地配置初始化快照列表，按默认剩余积分降序排列并选中第一行
    fn new(
        config: AppConfig,
        lang: Language,
        client: QoderClient,
        tx: mpsc::UnboundedSender<TuiMessage>,
    ) -> Self {
        let process_token = read_process_token();
        let user_token = read_user_persistent_token().ok().flatten();
        let mut snapshots: Vec<AccountSnapshot> = config
            .accounts
            .iter()
            .cloned()
            .map(|acc| {
                AccountSnapshot::from_record(acc, process_token.as_deref(), user_token.as_deref())
            })
            .collect();

        sort_snapshots(&mut snapshots, SortBy::Remaining);

        let mut table_state = TableState::default();
        if !snapshots.is_empty() {
            table_state.select(Some(0));
        }

        let available_update = cached_available_update();

        Self {
            config,
            lang,
            snapshots,
            table_state,
            sort_by: SortBy::Remaining,
            process_token,
            user_token,
            in_flight: 0,
            spinner_idx: 0,
            last_refresh: None,
            toast: None,
            modal: Modal::None,
            available_update,
            checking_update: false,
            client,
            tx,
        }
    }

    // 设置底栏临时提示消息（`is_error` 控制文本颜色）
    fn set_toast(&mut self, msg: impl Into<String>, is_error: bool) {
        self.toast = Some((msg.into(), is_error, Instant::now()));
    }

    fn selected_snapshot(&self) -> Option<&AccountSnapshot> {
        self.table_state
            .selected()
            .and_then(|idx| self.snapshots.get(idx))
    }

    fn selected_name(&self) -> Option<String> {
        self.selected_snapshot().map(|s| s.account.name.clone())
    }

    // 重排序或增删账号后，优先按原账号别名恢复光标位置，否则钳制到合法下标
    fn restore_selection(&mut self, preferred_name: Option<&str>) {
        if self.snapshots.is_empty() {
            self.table_state.select(None);
            return;
        }
        if let Some(name) = preferred_name {
            if let Some(idx) = self.snapshots.iter().position(|s| s.account.name == name) {
                self.table_state.select(Some(idx));
                return;
            }
        }
        let current = self.table_state.selected().unwrap_or(0);
        self.table_state
            .select(Some(current.min(self.snapshots.len() - 1)));
    }

    // 上下移动选中行，`rem_euclid` 保证列表首尾无缝循环跳转
    fn move_selection(&mut self, delta: isize) {
        if self.snapshots.is_empty() {
            self.table_state.select(None);
            return;
        }
        let len = self.snapshots.len() as isize;
        let current = self.table_state.selected().unwrap_or(0) as isize;
        let next = (current + delta).rem_euclid(len) as usize;
        self.table_state.select(Some(next));
    }

    // 触发所有已配置账号的并发刷新
    fn refresh_all(&mut self) {
        if self.snapshots.is_empty() {
            self.set_toast(self.lang.toast_no_accounts_add(), false);
            return;
        }
        let accounts: Vec<AccountRecord> = self
            .snapshots
            .iter_mut()
            .map(|snap| {
                snap.state = FetchState::Loading;
                snap.account.clone()
            })
            .collect();
        for acc in &accounts {
            self.spawn_refresh_for(acc);
        }
        self.set_toast(self.lang.toast_refreshing(), false);
    }

    // 为单个账号派生后台异步请求任务，完成后通过 channel 回传结果
    fn spawn_refresh_for(&mut self, account: &AccountRecord) {
        let client = self.client.clone();
        let tx = self.tx.clone();
        let acc = account.clone();
        let name = acc.name.clone();
        let key = acc.key.clone();
        self.in_flight += 1;

        tokio::spawn(async move {
            let result = Box::new(client.fetch_account(&acc).await);
            let _ = tx.send(TuiMessage::AccountUpdated { name, key, result });
        });
    }

    // 消费后台拉取结果：同时使用 `name && key` 匹配以防刷新的同时账号被删除或替换，全部请求结束后统一落盘
    fn apply_update(&mut self, name: &str, key: &str, res: AccountFetchResult) {
        self.in_flight = self.in_flight.saturating_sub(1);
        let selected_before = self.selected_name();
        let now = Utc::now();

        if let Some(cfg_acc) = self
            .config
            .accounts
            .iter_mut()
            .find(|a| a.name == name && a.key == key)
        {
            if let Some(reg) = res.detected_region {
                cfg_acc.detected_region = Some(reg);
            }
            if let Ok((ref quota, ref profile)) = res.outcome {
                cfg_acc.cached_quota = Some(quota.clone());
                if let Some(p) = profile {
                    cfg_acc.cached_profile = Some(p.clone());
                }
                cfg_acc.last_checked_at = Some(now);
            }
        }

        if let Some(snap) = self
            .snapshots
            .iter_mut()
            .find(|s| s.account.name == name && s.account.key == key)
        {
            if let Some(reg) = res.detected_region {
                snap.account.detected_region = Some(reg);
            }
            match res.outcome {
                Ok((quota, profile)) => {
                    snap.account.cached_quota = Some(quota);
                    if let Some(p) = profile {
                        snap.account.cached_profile = Some(p);
                    }
                    snap.account.last_checked_at = Some(now);
                    snap.state = FetchState::Ok;
                }
                Err(err) => {
                    snap.state = FetchState::Err(err);
                }
            }
        }

        // 所有并发请求均已返回时记录刷新时间并保存最新缓存到配置文件
        if self.in_flight == 0 {
            self.last_refresh = Some(now.format("%H:%M:%S").to_string());
            let _ = save_config(&self.config);
        }

        sort_snapshots(&mut self.snapshots, self.sort_by);
        self.restore_selection(selected_before.as_deref());
    }

    // 同步刷新所有快照上的进程级与 User 级激活标记
    fn update_active_flags(&mut self) {
        for snap in &mut self.snapshots {
            snap.is_active_process = self
                .process_token
                .as_deref()
                .is_some_and(|t| t == snap.account.key);
            snap.is_active_user = self
                .user_token
                .as_deref()
                .is_some_and(|t| t == snap.account.key);
        }
    }

    // 切换全局 User 级 PAT 到指定账号并刷新列表激活指示
    fn switch_to_account(&mut self, name: &str, key: &str) {
        match set_user_persistent_token(key) {
            Ok(()) => {
                self.user_token = Some(key.to_string());
                self.update_active_flags();
                let has_override = self
                    .process_token
                    .as_deref()
                    .is_some_and(|p| p != key);
                self.set_toast(self.lang.toast_switched(name, has_override), false);
            }
            Err(e) => {
                self.set_toast(format!("Failed to switch key: {e}"), true);
            }
        }
    }

    // 选出当前健康且剩余积分最多的账号并切换
    fn switch_best(&mut self) {
        let best = pick_best_account(&self.snapshots).map(|s| {
            (
                s.account.name.clone(),
                s.account.key.clone(),
                s.remaining_credits(),
            )
        });
        match best {
            Some((name, key, rem)) => {
                self.switch_to_account(&name, &key);
                self.set_toast(
                    self.lang.toast_switched_best(&name, &format_credits(rem)),
                    false,
                );
            }
            None => {
                self.set_toast(self.lang.toast_no_best(), true);
            }
        }
    }

    // 清除 User 级 PAT，恢复回退到本地浏览器登录认证
    fn clear_global(&mut self) {
        match clear_user_persistent_token() {
            Ok(()) => {
                self.user_token = None;
                self.update_active_flags();
                self.set_toast(self.lang.toast_cleared(), false);
            }
            Err(e) => {
                self.set_toast(format!("Failed to clear env token: {e}"), true);
            }
        }
    }

    // 循环切换排序方式并保持当前高亮账号不变
    fn cycle_sort(&mut self) {
        let sel = self.selected_name();
        self.sort_by = self.sort_by.next();
        sort_snapshots(&mut self.snapshots, self.sort_by);
        self.restore_selection(sel.as_deref());
        self.set_toast(self.lang.toast_sorted(self.sort_by), false);
    }

    // 实时切换中英文界面并立即持久化到配置文件
    fn toggle_language(&mut self) {
        self.lang = self.lang.toggle();
        self.config.settings.language = self.lang;
        let _ = save_config(&self.config);
        self.set_toast(self.lang.toast_lang_toggled(), false);
    }

    // 派发非阻塞后台版本检查任务（自动启动检测静默降级，手动按 `u` 检查则实时反馈结果）
    fn spawn_update_check(&mut self, manual: bool) {
        if self.checking_update {
            return;
        }
        self.checking_update = true;
        if manual {
            self.set_toast(self.lang.toast_checking_update(), false);
        }

        let tx = self.tx.clone();
        let timeout_secs = self.config.settings.timeout_secs;
        tokio::spawn(async move {
            let result = if manual {
                match check_update(None, timeout_secs).await {
                    Ok(res) => Ok(res.has_update.then(|| UpdateCheckCache {
                        checked_at: Utc::now(),
                        latest_tag: res.release.tag_name,
                        latest_version: res.release.version,
                        html_url: res.release.html_url,
                    })),
                    Err(e) => Err(e.to_string()),
                }
            } else {
                Ok(check_for_update_background(timeout_secs, false).await)
            };
            let _ = tx.send(TuiMessage::UpdateChecked { result, manual });
        });
    }

    // 消费后台版本检查结果，更新顶栏提示徽章并在需要时弹出 Toast
    fn apply_update_check(
        &mut self,
        result: std::result::Result<Option<UpdateCheckCache>, String>,
        manual: bool,
    ) {
        self.checking_update = false;
        match result {
            Ok(Some(cache)) => {
                let tag = cache.latest_tag.clone();
                self.available_update = Some(cache);
                self.set_toast(self.lang.toast_update_available(&tag), false);
            }
            Ok(None) => {
                self.available_update = None;
                if manual {
                    self.set_toast(self.lang.toast_up_to_date(CURRENT_VERSION), false);
                }
            }
            Err(err) => {
                if manual {
                    self.set_toast(self.lang.toast_update_check_failed(&err), true);
                }
            }
        }
    }

    // 处理“新增账号”弹窗内的按键输入与保存逻辑
    fn handle_add_modal_key(&mut self, key: KeyEvent) {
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
                    name: chosen_name.clone(),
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

                if let Err(err) = add_account(&mut self.config, record.clone(), false) {
                    state.error = Some(err.to_string());
                    return;
                }
                if let Err(err) = save_config(&self.config) {
                    state.error = Some(format!("Failed saving config: {err}"));
                    return;
                }

                let mut snap = AccountSnapshot::from_record(
                    record.clone(),
                    self.process_token.as_deref(),
                    self.user_token.as_deref(),
                );
                snap.state = FetchState::Loading;
                self.snapshots.push(snap);
                sort_snapshots(&mut self.snapshots, self.sort_by);
                self.restore_selection(Some(&chosen_name));
                self.modal = Modal::None;
                self.spawn_refresh_for(&record);
                self.set_toast(self.lang.toast_added(&chosen_name), false);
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

    // 处理“确认删除”弹窗内的按键输入
    fn handle_delete_modal_key(&mut self, key: KeyEvent) {
        let Modal::ConfirmDelete { ref name } = self.modal else {
            return;
        };
        let target_name = name.clone();
        match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                self.modal = Modal::None;
                if let Err(err) = remove_account(&mut self.config, &target_name) {
                    self.set_toast(format!("Delete failed: {err}"), true);
                    return;
                }
                let _ = save_config(&self.config);
                self.snapshots.retain(|s| s.account.name != target_name);
                self.restore_selection(None);
                self.set_toast(self.lang.toast_deleted(&target_name), false);
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                self.modal = Modal::None;
                self.set_toast(self.lang.toast_delete_cancelled(), false);
            }
            _ => {}
        }
    }

    // 打开启动工作目录选择弹窗
    fn open_run_dir_modal(&mut self, account: AccountRecord) {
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
    fn apply_picked_dir(&mut self, res: std::result::Result<Option<PathBuf>, String>) {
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

    // 校验目标目录、记入 `recent_dirs` 历史并返回退出 TUI 启动动作
    fn confirm_run_dir(&mut self, raw: &str) -> Option<TuiExitAction> {
        let validated = match validate_working_dir(raw) {
            Ok(dir) => dir,
            Err(err) => {
                if let Modal::RunDir(ref mut state) = self.modal {
                    state.error = Some(err.to_string());
                }
                return None;
            }
        };

        self.config.settings.record_recent_dir(&validated);
        let _ = save_config(&self.config);

        let account = match &self.modal {
            Modal::RunDir(state) => state.account.clone(),
            _ => return None,
        };
        self.modal = Modal::None;
        Some(TuiExitAction::RunAccount {
            account: Box::new(account),
            working_dir: validated,
        })
    }

    // 处理“选择工作目录”弹窗内的按键事件
    fn handle_run_dir_modal_key(&mut self, key: KeyEvent) -> Option<TuiExitAction> {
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

/// 启动交互式 TUI 面板主循环，并返回退出后需衔接执行的动作（`Quit` 或 `RunAccount`）。
pub async fn run_tui(
    config: AppConfig,
    client: QoderClient,
    lang: Language,
) -> Result<TuiExitAction> {
    // 挂接 panic hook：确保发生未捕获异常时先还原终端 raw mode 和备用屏幕再输出错误堆栈
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen);
        default_hook(info);
    }));

    let mut guard = TerminalGuard::enter()?;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut app = TuiApp::new(config, lang, client, tx);

    if !app.snapshots.is_empty() {
        app.refresh_all();
    } else {
        app.set_toast(app.lang.toast_no_accounts_add(), false);
    }
    // 非阻塞触发后台版本检测（遵守 12 小时缓存节流与 `QSW_NO_UPDATE_CHECK`）
    app.spawn_update_check(false);

    let exit_action = loop {
        // 先排空所有已到达的异步账号刷新、版本检测与文件夹选择结果
        while let Ok(msg) = rx.try_recv() {
            match msg {
                TuiMessage::AccountUpdated { name, key, result } => {
                    app.apply_update(&name, &key, *result);
                }
                TuiMessage::UpdateChecked { result, manual } => {
                    app.apply_update_check(result, manual);
                }
                TuiMessage::DirPicked(res) => {
                    app.apply_picked_dir(res);
                }
            }
        }

        if app.in_flight > 0 {
            app.spinner_idx = (app.spinner_idx + 1) % SPINNER_FRAMES.len();
        }

        // Toast 消息展示超过 6 秒后自动隐藏
        if let Some((_, _, at)) = &app.toast {
            if at.elapsed() > Duration::from_secs(6) {
                app.toast = None;
            }
        }

        guard.terminal.draw(|f| render_ui(f, &mut app))?;

        // 80ms 事件轮询既能保持键盘响应流畅，又能驱动加载动画平稳刷新
        if event::poll(Duration::from_millis(80))? {
            if let Event::Key(key) = event::read()? {
                // Windows 控制台会同时上报 Press / Release / Repeat 事件，必须仅响应 Press 以防止单次按键触发两次操作
                if key.kind != KeyEventKind::Press {
                    continue;
                }

                if key.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('q'))
                {
                    break TuiExitAction::Quit;
                }

                // 若当前打开了模态弹窗，优先把按键分发给对应弹窗处理
                match app.modal {
                    Modal::Add(_) => {
                        app.handle_add_modal_key(key);
                        continue;
                    }
                    Modal::ConfirmDelete { .. } => {
                        app.handle_delete_modal_key(key);
                        continue;
                    }
                    Modal::RunDir(_) => {
                        if let Some(action) = app.handle_run_dir_modal_key(key) {
                            break action;
                        }
                        continue;
                    }
                    Modal::None => {}
                }

                // 主面板全局快捷键分发
                match key.code {
                    KeyCode::Char('q') | KeyCode::Esc => break TuiExitAction::Quit,
                    KeyCode::Up | KeyCode::Char('k') => app.move_selection(-1),
                    KeyCode::Down | KeyCode::Char('j') => app.move_selection(1),
                    KeyCode::Enter => {
                        if let Some(snap) = app.selected_snapshot().cloned() {
                            app.switch_to_account(&snap.account.name, &snap.account.key);
                        }
                    }
                    KeyCode::Char('x') => {
                        if let Some(snap) = app.selected_snapshot().cloned() {
                            app.open_run_dir_modal(snap.account);
                        }
                    }
                    KeyCode::Char('b') => app.switch_best(),
                    KeyCode::Char('r') => app.refresh_all(),
                    KeyCode::Char('s') => app.cycle_sort(),
                    KeyCode::Char('c') => app.clear_global(),
                    KeyCode::Char('u') | KeyCode::Char('U') => {
                        if app.available_update.is_some() {
                            break TuiExitAction::Update;
                        }
                        app.spawn_update_check(true);
                    }
                    KeyCode::Char('l') | KeyCode::Char('L') => app.toggle_language(),
                    KeyCode::Char('a') => {
                        app.modal = Modal::Add(AddModalState::default());
                    }
                    KeyCode::Char('d') | KeyCode::Delete => {
                        if let Some(name) = app.selected_name() {
                            app.modal = Modal::ConfirmDelete { name };
                        }
                    }
                    _ => {}
                }
            }
        }
    };

    // 显式释放 TerminalGuard 以恢复标准终端，确保后续若需启动 `qodercli` 时终端状态干净
    drop(guard);
    Ok(exit_action)
}

// 渲染整体四段式纵向布局（顶栏状态、账号表格、选中详情、底栏热键），并在最上层叠加激活中的弹窗
fn render_ui(f: &mut Frame, app: &mut TuiApp) {
    let area = f.area();
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(8),
            Constraint::Length(7),
            Constraint::Length(2),
        ])
        .split(area);

    render_header(f, chunks[0], app);
    render_table(f, chunks[1], app);
    render_details(f, chunks[2], app);
    render_footer(f, chunks[3], app);

    match &app.modal {
        Modal::None => {}
        Modal::Add(state) => render_add_modal(f, area, state, app.lang),
        Modal::ConfirmDelete { name } => render_delete_modal(f, area, name, app.lang),
        Modal::RunDir(state) => render_run_dir_modal(f, area, state, app.lang),
    }
}

// 渲染顶栏：展示工具徽标、当前语言、当前生效认证源、总剩余积分、排序模式及同步状态
fn render_header(f: &mut Frame, area: Rect, app: &TuiApp) {
    let lang = app.lang;
    let has_proc = app.process_token.is_some();
    let active_label = if let Some(tok) = app.process_token.as_deref() {
        let name = app
            .snapshots
            .iter()
            .find(|s| s.account.key == tok)
            .map(|s| s.account.name.clone())
            .unwrap_or_else(|| mask_key(tok));
        if app.user_token.as_deref() == Some(tok) {
            format!("{name} ({})", lang.active_synced_tag())
        } else {
            format!("{name} ({})", lang.active_process_override_tag())
        }
    } else if let Some(tok) = app.user_token.as_deref() {
        let name = app
            .snapshots
            .iter()
            .find(|s| s.account.key == tok)
            .map(|s| s.account.name.clone())
            .unwrap_or_else(|| mask_key(tok));
        format!("{name} ({})", lang.active_user_env_tag())
    } else {
        lang.local_browser_label().to_string()
    };

    let total_rem: f64 = app
        .snapshots
        .iter()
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
        Span::raw(format!("  {} ", lang.tui_active_label())),
        Span::styled(
            active_label,
            Style::default()
                .fg(if has_proc || app.user_token.is_some() {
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

// 渲染主账号列表表格：按状态图标、进度条色彩阈值和七列宽度约束排版
fn render_table(f: &mut Frame, area: Rect, app: &mut TuiApp) {
    let lang = app.lang;
    let has_proc = app.process_token.is_some();

    let header = Row::new(lang.table_headers().into_iter().map(Cell::new).collect::<Vec<_>>())
        .style(
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        );

    let rows: Vec<Row> = app
        .snapshots
        .iter()
        .map(|snap| {
            let active_eff = snap.is_active_effective(has_proc);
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
                .and_then(|p| p.email.clone().or_else(|| p.username.clone()))
                .unwrap_or_else(|| mask_key(&snap.account.key));

            let (plan_text, plan_color, extra_text, exp_text) = match &snap.state {
                FetchState::Err(err) => {
                    let short: String = err.chars().take(34).collect();
                    (
                        format!("ERR: {short}"),
                        Color::Red,
                        "-".to_string(),
                        "-".to_string(),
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
                                format!("{} {}", format_credits(q.total_remaining()), lang.rem_short()),
                                Color::Green,
                            )
                        };
                        (
                            pt,
                            pc,
                            format_extra_buckets(q.addon.as_ref(), q.org.as_ref(), lang),
                            format_expiry(q.expires_at, lang),
                        )
                    } else if snap.state == FetchState::Loading {
                        (
                            lang.fetching().to_string(),
                            Color::Cyan,
                            "-".to_string(),
                            "-".to_string(),
                        )
                    } else {
                        (
                            lang.not_fetched().to_string(),
                            Color::DarkGray,
                            "-".to_string(),
                            "-".to_string(),
                        )
                    }
                }
            };

            Row::new(vec![
                Cell::new(st).style(Style::default().fg(st_color).add_modifier(Modifier::BOLD)),
                Cell::new(snap.account.name.clone()).style(if active_eff {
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
        })
        .collect();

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
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(lang.tui_accounts_title(app.snapshots.len())),
        )
        .row_highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("▶ ");

    f.render_stateful_widget(table, area, &mut app.table_state);
}

// 渲染底部选中账号详情面板（身份、套餐明细、附加额度桶、端点及错误详情）
fn render_details(f: &mut Frame, area: Rect, app: &TuiApp) {
    let lang = app.lang;
    let block = Block::default()
        .borders(Borders::ALL)
        .title(lang.tui_details_title());

    let Some(snap) = app.selected_snapshot() else {
        let p = Paragraph::new(lang.tui_no_selected()).block(block);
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
        .map(|d| d.format("%Y-%m-%d %H:%M:%S UTC").to_string())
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
        lang.tui_hotkeys(),
        Style::default().fg(Color::Cyan),
    ));
    f.render_widget(Paragraph::new(keys_line), chunks[1]);
}

// 计算水平按百分比、垂直固定高度的居中矩形区域，用于渲染模态弹窗
fn centered_rect(percent_x: u16, height: u16, r: Rect) -> Rect {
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
fn display_width(s: &str) -> usize {
    s.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum()
}

// 渲染“新增账号”弹窗：先用 Clear 清空底层区域，密钥字段以星号遮罩并在焦点字段末尾显示光标
fn render_add_modal(f: &mut Frame, area: Rect, state: &AddModalState, lang: Language) {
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

// 渲染“选择启动工作目录”弹窗：包含路径输入行、最近使用目录（最多 4 行）与可滚动子目录浏览器
fn render_run_dir_modal(f: &mut Frame, area: Rect, state: &RunDirModalState, lang: Language) {
    let modal_height = area.height.saturating_sub(2).clamp(12, 22);
    let popup = centered_rect(82, modal_height, area);
    f.render_widget(Clear, popup);

    let block = Block::default()
        .borders(Borders::ALL)
        .title(lang.modal_run_dir_title(&state.account.name))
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
                (lang.modal_run_dir_here().to_string(), Color::Green)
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

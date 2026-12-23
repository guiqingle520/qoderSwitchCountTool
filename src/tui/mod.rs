//! 基于 `ratatui` 与 `crossterm` 的交互式终端仪表盘模块。
//!
//! 采用事件循环 + 异步通道架构：后台并发刷新任务通过 `tokio::sync::mpsc` 回传结果，
//! 主循环合并就绪的输入和后台消息，并在状态或动画变化时重绘。
//!
//! 模块划分：
//! - [`state`]：应用运行时状态容器、区域页签与消息定义；
//! - [`modal_add`]：新增账号弹窗的状态、按键与粘贴处理及渲染；
//! - [`modal_import`]：批量导入账号弹窗和后台文件验证；
//! - [`modal_run_dir`]：启动工作目录弹窗的状态、按键与粘贴处理及渲染；
//! - [`render`]：主界面五段式布局与各面板渲染；
//! - [`paste`]：粘贴文本清洗与系统剪贴板读取。

mod frame_trace;
mod modal_add;
mod modal_help;
mod modal_import;
mod modal_proxy;
mod modal_run_dir;
mod paste;
mod render;
mod save;
mod state;
mod theme;

use std::io::{self, Stdout, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers,
};
use crossterm::execute;
use crossterm::terminal::{
    self, disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use tokio::sync::mpsc;

use crate::api::QoderClient;
use crate::i18n::Language;
use crate::models::{AccountRecord, AppConfig};
use state::{Modal, TuiApp, TuiMessage};

// 顶栏状态同步中的 Braille 点阵旋转动画帧
pub(crate) const SPINNER_FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

fn should_skip_window_resize_from_env(
    tmux: Option<&str>,
    sty: Option<&str>,
    term_program: Option<&str>,
    terminal_emulator: Option<&str>,
) -> bool {
    if tmux.is_some_and(|v| !v.trim().is_empty()) || sty.is_some_and(|v| !v.trim().is_empty()) {
        return true;
    }
    if term_program.is_some_and(|v| v.trim().eq_ignore_ascii_case("vscode")) {
        return true;
    }
    if terminal_emulator.is_some_and(|v| v.to_ascii_lowercase().contains("jetbrains")) {
        return true;
    }
    false
}

fn compute_startup_window_size(
    cur_cols: u16,
    cur_rows: u16,
    settings: &crate::models::AppSettings,
    max_bounds: Option<(u16, u16)>,
) -> Option<(u16, u16)> {
    if !settings.auto_resize || cur_cols == 0 || cur_rows == 0 {
        return None;
    }
    let mut target_cols = cur_cols.max(settings.min_cols);
    let mut target_rows = cur_rows.max(settings.min_rows);
    if let Some((max_cols, max_rows)) = max_bounds {
        if max_cols > 0 {
            target_cols = target_cols.min(max_cols).max(cur_cols);
        }
        if max_rows > 0 {
            target_rows = target_rows.min(max_rows).max(cur_rows);
        }
    }
    (target_cols > cur_cols || target_rows > cur_rows).then_some((target_cols, target_rows))
}

#[cfg(windows)]
fn try_resize_windows_conhost(settings: &crate::models::AppSettings) -> bool {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Console::{
        GetConsoleScreenBufferInfo, GetConsoleWindow, GetLargestConsoleWindowSize, GetStdHandle,
        SetConsoleScreenBufferSize, SetConsoleWindowInfo, CONSOLE_SCREEN_BUFFER_INFO, COORD,
        SMALL_RECT, STD_OUTPUT_HANDLE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible;

    // Windows Terminal（含 Win11 默认终端托管的 ConPTY）下控制台窗口为隐藏伪终端窗口，
    // 应跳过 ConHost API 并交由 XTWINOPS (`CSI 8 ; rows ; cols t`) 请求外层窗口放大。
    if std::env::var_os("WT_SESSION").is_some_and(|v| !v.is_empty()) {
        return false;
    }
    unsafe {
        let hwnd = GetConsoleWindow();
        if hwnd.is_null() || IsWindowVisible(hwnd) == 0 {
            return false;
        }
        let handle = GetStdHandle(STD_OUTPUT_HANDLE);
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut info: CONSOLE_SCREEN_BUFFER_INFO = std::mem::zeroed();
        if GetConsoleScreenBufferInfo(handle, &mut info) == 0 {
            return false;
        }
        let cur_cols = (info.srWindow.Right - info.srWindow.Left + 1).max(0) as u16;
        let cur_rows = (info.srWindow.Bottom - info.srWindow.Top + 1).max(0) as u16;
        let largest = GetLargestConsoleWindowSize(handle);
        let max_bounds = (largest.X > 0 && largest.Y > 0).then_some((
            (largest.X as u16).saturating_sub(2).max(cur_cols),
            (largest.Y as u16).saturating_sub(2).max(cur_rows),
        ));
        let Some((target_cols, target_rows)) =
            compute_startup_window_size(cur_cols, cur_rows, settings, max_bounds)
        else {
            return true;
        };
        let target_x = target_cols.min(i16::MAX as u16) as i16;
        let target_y = target_rows.min(i16::MAX as u16) as i16;
        let grow_buf = COORD {
            X: info.dwSize.X.max(target_x),
            Y: info.dwSize.Y.max(target_y),
        };
        if SetConsoleScreenBufferSize(handle, grow_buf) == 0 {
            return false;
        }
        let rect = SMALL_RECT {
            Left: 0,
            Top: 0,
            Right: target_x - 1,
            Bottom: target_y - 1,
        };
        if SetConsoleWindowInfo(handle, 1, &rect) == 0 {
            return false;
        }
        let _ = SetConsoleScreenBufferSize(
            handle,
            COORD {
                X: target_x,
                Y: target_y,
            },
        );
        true
    }
}

fn ensure_min_terminal_size(stdout: &mut Stdout, settings: &crate::models::AppSettings) {
    if should_skip_window_resize_from_env(
        std::env::var("TMUX").ok().as_deref(),
        std::env::var("STY").ok().as_deref(),
        std::env::var("TERM_PROGRAM").ok().as_deref(),
        std::env::var("TERMINAL_EMULATOR").ok().as_deref(),
    ) {
        return;
    }

    #[cfg(windows)]
    if try_resize_windows_conhost(settings) {
        return;
    }

    if let Ok((cur_cols, cur_rows)) = terminal::size() {
        if let Some((target_cols, target_rows)) =
            compute_startup_window_size(cur_cols, cur_rows, settings, None)
        {
            let _ = write!(stdout, "\x1b[8;{target_rows};{target_cols}t");
            let _ = stdout.flush();
        }
    }
}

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
    Update {
        tag: String,
    },
}

// RAII 终端守卫：进入原始模式、备用屏幕与 bracketed paste 模式，并在 Drop 时全部还原
struct TerminalGuard {
    terminal: Terminal<CrosstermBackend<Stdout>>,
}

impl TerminalGuard {
    fn enter(settings: &crate::models::AppSettings) -> Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        // 启用 bracketed paste 后终端会把整段粘贴内容作为单个 `Event::Paste` 上报，
        // 避免逐字符注入输入框导致路径被换行截断或误触发快捷键
        //
        // 从此处起任何一步失败都必须回滚已启用的终端状态，否则调用方会拿到一个
        // 仍处于 raw mode / 备用屏幕 / bracketed paste 的终端（命令提示符被吞、回显错乱）。
        if let Err(err) = execute!(stdout, EnterAlternateScreen, EnableBracketedPaste) {
            let _ = disable_raw_mode();
            return Err(err.into());
        }
        if settings.auto_resize {
            ensure_min_terminal_size(&mut stdout, settings);
        }
        let backend = CrosstermBackend::new(stdout);
        match Terminal::new(backend) {
            Ok(terminal) => Ok(Self { terminal }),
            Err(err) => {
                // `Terminal::new` 失败时 `stdout` 已被移动进 backend，这里用新的句柄尽力还原
                let _ = disable_raw_mode();
                let _ = execute!(
                    io::stdout(),
                    DisableBracketedPaste,
                    LeaveAlternateScreen
                );
                Err(err.into())
            }
        }
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(
            self.terminal.backend_mut(),
            DisableBracketedPaste,
            LeaveAlternateScreen
        );
        let _ = self.terminal.show_cursor();
    }
}

/// 启动交互式 TUI 面板主循环，并返回退出后需衔接执行的动作（`Quit` 或 `RunAccount`）。
pub async fn run_tui(
    config: AppConfig,
    client: QoderClient,
    lang: Language,
) -> Result<TuiExitAction> {
    // 挂接 panic hook：确保发生未捕获异常时先还原终端 raw mode、bracketed paste 和备用屏幕再输出错误堆栈。
    //
    // 用 `Arc` 共享原 hook：既要在新 hook 的闭包里调用它，又要在 TUI 退出后把它还原回全局，
    // 因此不能直接 move 进闭包。
    let default_hook = std::sync::Arc::new(std::panic::take_hook());
    let hook_for_closure = std::sync::Arc::clone(&default_hook);
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let _ = execute!(
            io::stdout(),
            DisableBracketedPaste,
            LeaveAlternateScreen
        );
        hook_for_closure(info);
    }));

    // TUI 退出后必须把 panic hook 还原为进入前的版本，否则后续 `qsw run` 启动的
    // `qodercli` 子进程发生 panic 时会继承这个「先还原终端」的 hook，
    // 在非 TUI 场景下产生多余的终端控制序列。
    let result = run_tui_loop(config, client, lang).await;
    // `Arc::try_unwrap` 在无并发 panic 引用时成功；若仍有引用则退回一个空 hook，
    // 至少保证不再执行「还原终端」这段与 TUI 无关的逻辑。
    let restored = std::sync::Arc::try_unwrap(default_hook)
        .unwrap_or_else(|_| Box::new(|_| {}));
    std::panic::set_hook(restored);
    result
}

// The input thread is the only crossterm event reader. Each wake has its own zero-gap batch.
fn read_input(tx: mpsc::UnboundedSender<io::Result<Vec<Event>>>) {
    let read = || {
        while !tx.is_closed() {
            if !event::poll(Duration::from_millis(50))? {
                continue;
            }
            if tx.is_closed() {
                break;
            }
            let mut batch = vec![event::read()?];
            while event::poll(Duration::ZERO)? {
                batch.push(event::read()?);
            }
            if tx.send(Ok(batch)).is_err() {
                break;
            }
        }
        Ok::<_, io::Error>(())
    };
    if let Err(err) = read() {
        let _ = tx.send(Err(err));
    }
}

async fn run_tui_loop(
    config: AppConfig,
    client: QoderClient,
    lang: Language,
) -> Result<TuiExitAction> {
    let mut guard = TerminalGuard::enter(&config.settings)?;
    let (tx, mut messages) = mpsc::unbounded_channel();
    #[cfg(windows)]
    {
        let tx = tx.clone();
        tokio::task::spawn_blocking(move || {
            let result = match crate::env_switch::register_qsw_user_path() {
                Ok(false) => return,
                Ok(true) => Ok(()),
                Err(error) => Err(format!("{error:#}")),
            };
            let _ = tx.send(TuiMessage::PathRegistered(result));
        });
    }
    let mut app = TuiApp::new(config, lang, client, tx);
    let mut trace = frame_trace::FrameTrace::from_env();
    let (input_tx, mut input) = mpsc::unbounded_channel();
    let reader = tokio::task::spawn_blocking(move || read_input(input_tx));

    let result = run_frames(
        &mut guard.terminal,
        &mut app,
        &mut input,
        &mut messages,
        trace.as_ref(),
    )
    .await;

    input.close();
    let _ = reader.await;
    drop(guard);
    if let Some(trace) = trace.take() {
        trace.close().await;
    }
    let saved = app.saver.flush().await.context("Failed saving TUI config");
    let action = result?;
    saved?;
    Ok(action)
}

const SPINNER_INTERVAL: Duration = Duration::from_millis(100);
const TOAST_DURATION: Duration = Duration::from_secs(6);

async fn wait_for_deadline(deadline: Option<Instant>) {
    match deadline {
        Some(instant) => tokio::time::sleep_until(instant.into()).await,
        None => std::future::pending::<()>().await,
    }
}

fn draw_frame(
    terminal: &mut Terminal<impl ratatui::backend::Backend>,
    app: &mut TuiApp,
    trace: Option<&frame_trace::FrameTrace>,
    event_count: usize,
) -> io::Result<()> {
    let started = trace.map(|_| Instant::now());
    terminal.draw(|f| render::render_ui(f, app))?;
    if let Some((trace, started)) = trace.zip(started) {
        trace.record(started.elapsed().as_micros(), event_count);
    }
    Ok(())
}

async fn run_frames(
    terminal: &mut Terminal<impl ratatui::backend::Backend>,
    app: &mut TuiApp,
    input: &mut mpsc::UnboundedReceiver<io::Result<Vec<Event>>>,
    messages: &mut mpsc::UnboundedReceiver<TuiMessage>,
    trace: Option<&frame_trace::FrameTrace>,
) -> Result<TuiExitAction> {
    draw_frame(terminal, app, trace, 0)?;
    app.refresh_cli_bins();
    app.load_user_tokens();
    app.refresh_all();
    app.spawn_update_check(false);

    let mut dirty = true;
    let mut spinner_at = None;
    loop {
        let mut first_input = None;
        let mut first_message = None;
        if !dirty {
            let toast_at = app.toast.as_ref().map(|(_, _, at)| *at + TOAST_DURATION);
            let deadline = spinner_at
                .into_iter()
                .chain(toast_at)
                .chain(app.next_refresh)
                .min();
            tokio::select! {
                batch = input.recv() => first_input = batch,
                message = messages.recv() => first_message = message,
                _ = wait_for_deadline(deadline) => {},
            }
            if input.is_closed() && first_input.is_none() && input.is_empty() {
                anyhow::bail!("Terminal input reader stopped");
            }
        }

        let mut event_count = 0;
        let mut exit = None;
        while let Some(batch) = first_input.take().or_else(|| input.try_recv().ok()) {
            let batch = batch?;
            event_count += batch.len();
            if exit.is_none() {
                exit = dispatch_input_batch(app, &batch, cfg!(windows), &mut dirty);
            }
        }
        // In particular, a close or edit received in the same round takes effect before a
        // directory validation can return an exit action.
        let mut save_failure = None;
        while let Some(message) = first_message.take().or_else(|| messages.try_recv().ok()) {
            event_count += 1;
            match message {
                TuiMessage::AccountUpdated {
                    proxy_revision,
                    name,
                    key,
                    result,
                } => {
                    if proxy_revision == app.proxy_revision {
                        app.apply_update(&name, &key, *result);
                        dirty = true;
                    }
                }
                TuiMessage::UpdateChecked {
                    proxy_revision,
                    result,
                    manual,
                } => {
                    if proxy_revision == app.proxy_revision {
                        dirty |= app.apply_update_check(result, manual);
                    }
                }
                TuiMessage::CliBinResolved { tab, revision, bin } => {
                    dirty |= app.apply_cli_bin(tab, revision, bin);
                }
                TuiMessage::SaveFailed { revision, error } => {
                    save_failure = Some((revision, error));
                }
                TuiMessage::UserTokensLoaded(tokens) => dirty |= app.apply_user_tokens(tokens),
                #[cfg(windows)]
                TuiMessage::PathRegistered(result) => {
                    match result {
                        Ok(()) => app.set_toast(app.lang.toast_path_registered(), false),
                        Err(error) => app.set_toast(app.lang.toast_path_registration_failed(&error), true),
                    }
                    dirty = true;
                }
                TuiMessage::ImportFilePicked { request_id, result } => {
                    dirty |= app.apply_import_file_pick(request_id, result);
                }
                TuiMessage::ImportVerified { request_id, result } => {
                    dirty |= app.apply_import(request_id, result);
                }
                TuiMessage::DirLoaded {
                    request_id,
                    recent,
                    result,
                } => {
                    dirty |= app.accepts_dir_load(request_id);
                    if exit.is_none() {
                        exit = app.apply_dir_load(request_id, recent, result);
                    }
                }
                TuiMessage::DirPicked { request_id, result } => {
                    dirty |= app.apply_picked_dir(request_id, result);
                }
                TuiMessage::ClipboardLoaded { target, text } => {
                    dirty |= app.apply_clipboard_paste(target, text);
                }
                TuiMessage::ImportTemplateSaved { result } => {
                    dirty |= app.apply_import_template_saved(result);
                }
                TuiMessage::TokenSwitched { request_id, result } => {
                    dirty |= app.apply_token_switched(request_id, result);
                }
                TuiMessage::TokenCleared { request_id, result } => {
                    dirty |= app.apply_token_cleared(request_id, result);
                }
            }
        }
        dirty |= app.finish_data_batch();
        if let Some((revision, error)) = save_failure {
            dirty |= app.apply_save_failure(revision, &error);
        }
        if let Some(action) = exit {
            return Ok(action);
        }
        app.check_auto_switch();
        if app.next_refresh.is_some_and(|at| Instant::now() >= at) {
            if app.in_flight == 0 && !app.snapshots.is_empty() && matches!(app.modal, Modal::None) {
                app.refresh_all();
                dirty = true;
            } else if app.snapshots.is_empty() {
                app.schedule_refresh();
            } else {
                app.next_refresh = Some(Instant::now() + Duration::from_secs(1));
            }
        }
        dirty |= app.show_pending_update_prompt();

        if app.in_flight == 0 && app.toast.is_none() {
            spinner_at = None;
        } else {
            let now = Instant::now();
            if app.in_flight > 0 {
                let at = spinner_at.get_or_insert(now + SPINNER_INTERVAL);
                if now >= *at {
                    app.spinner_idx = (app.spinner_idx + 1) % SPINNER_FRAMES.len();
                    *at = now + SPINNER_INTERVAL;
                    dirty = true;
                }
            } else {
                spinner_at = None;
            }
            if app
                .toast
                .as_ref()
                .is_some_and(|(_, _, at)| now >= *at + TOAST_DURATION)
            {
                app.toast = None;
                dirty = true;
            }
        }

        if dirty {
            draw_frame(terminal, app, trace, event_count)?;
            dirty = false;
        }
    }
}

fn dispatch_paste(app: &mut TuiApp, text: &str) -> bool {
    match app.modal {
        Modal::Search(_) => {
            app.query
                .push_str(&paste::sanitize_pasted_single_line(text));
            app.refilter();
        }
        Modal::Buckets => return false,
        Modal::Add(_) => app.handle_add_modal_paste(text),
        Modal::Import(_) => app.handle_import_paste(text),
        Modal::Proxy(_) => app.handle_proxy_paste(text),
        Modal::RunDir(_) => app.handle_run_dir_modal_paste(text),
        Modal::None | Modal::ConfirmDelete { .. } | Modal::ConfirmUpdate { .. } | Modal::Help => {
            return false;
        }
    }
    true
}

fn normalize_shortcut_char(c: char) -> char {
    let mapped = match c {
        '？' => '?',
        '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
        other => other,
    };
    mapped.to_ascii_lowercase()
}

fn paste_burst(events: &[Event], keep_newlines: bool) -> Option<(usize, String)> {
    let candidate = |key: &KeyEvent| match key.code {
        KeyCode::Char(ch) if key.modifiers.difference(KeyModifiers::SHIFT).is_empty() => Some(ch),
        KeyCode::Tab if key.modifiers.is_empty() => Some('\t'),
        KeyCode::Enter if key.modifiers.is_empty() => Some('\n'),
        _ => None,
    };
    let mut characters = 0;
    let mut len = 0;
    for event in events {
        let Event::Key(key) = event else { break };
        if key.kind != KeyEventKind::Release {
            match candidate(key) {
                Some('\n' | '\t') => {}
                Some(_) => characters += 1,
                None => break,
            }
        }
        len += 1;
    }
    if characters < 3 {
        return None;
    }
    let text = events[..len]
        .iter()
        .filter_map(|event| match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => candidate(key),
            _ => None,
        })
        .filter(|&ch| keep_newlines || ch != '\n')
        .collect();
    Some((len, text))
}

fn dispatch_input_batch(
    app: &mut TuiApp,
    mut events: &[Event],
    merge_paste: bool,
    dirty: &mut bool,
) -> Option<TuiExitAction> {
    while let Some((event, rest)) = events.split_first() {
        if merge_paste && app.modal_accepts_text_paste() {
            let keep_newlines =
                matches!(&app.modal, Modal::Proxy(state) if state.accepts_bypass_input());
            if let Some((len, text)) = paste_burst(events, keep_newlines) {
                *dirty |= dispatch_paste(app, &text);
                events = &events[len..];
                continue;
            }
        }
        match event {
            Event::Paste(text) => *dirty |= dispatch_paste(app, text),
            Event::Resize(..) => *dirty = true,
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                if let Some(exit) = dispatch_key(app, *key, dirty) {
                    return Some(exit);
                }
            }
            _ => {}
        }
        events = rest;
    }
    None
}

fn dispatch_key(app: &mut TuiApp, key: KeyEvent, dirty: &mut bool) -> Option<TuiExitAction> {
    if key.kind == KeyEventKind::Repeat {
        let safe = !key.modifiers.contains(KeyModifiers::CONTROL)
            && match app.modal {
                Modal::None => {
                    matches!(
                        key.code,
                        KeyCode::Up | KeyCode::Down | KeyCode::Left | KeyCode::Right
                    ) || matches!(
                        key.code,
                        KeyCode::Char(c) if matches!(normalize_shortcut_char(c), 'j' | 'k')
                    )
                }
                Modal::Search(_)
                | Modal::Add(_)
                | Modal::Import(_)
                | Modal::RunDir(_)
                | Modal::Proxy(_) => matches!(
                    key.code,
                    KeyCode::Char(_)
                        | KeyCode::Backspace
                        | KeyCode::Up
                        | KeyCode::Down
                        | KeyCode::Left
                        | KeyCode::Right
                ),
                Modal::ConfirmDelete { .. }
                | Modal::ConfirmUpdate { .. }
                | Modal::Help
                | Modal::Buckets => false,
            };
        if !safe {
            return None;
        }
    }

    if key.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(
            key.code,
            KeyCode::Char(c) if matches!(normalize_shortcut_char(c), 'c' | 'q')
        )
    {
        if app.close_active_modal() {
            *dirty = true;
            return None;
        }
        return Some(TuiExitAction::Quit);
    }

    let has_ctrl_or_alt = key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);

    match app.modal {
        Modal::Search(_) => {
            match key.code {
                KeyCode::Esc => {
                    app.close_active_modal();
                }
                KeyCode::Enter => app.modal = Modal::None,
                KeyCode::Backspace => {
                    app.query.pop();
                }
                KeyCode::Char(c) if !has_ctrl_or_alt && !c.is_control() => app.query.push(c),
                _ => {}
            }
            app.refilter();
        }
        Modal::Buckets => match key.code {
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char(' ') => app.modal = Modal::None,
            KeyCode::Up => app.move_selection(-1),
            KeyCode::Down => app.move_selection(1),
            _ => {}
        },
        Modal::Add(_) => app.handle_add_modal_key(key),
        Modal::Import(_) => app.handle_import_key(key),
        Modal::Proxy(_) => app.handle_proxy_key(key),
        Modal::ConfirmDelete { .. } => app.handle_delete_modal_key(key),
        Modal::ConfirmUpdate { ref tag, ref mut focus } => match key.code {
            KeyCode::Char(c) if !has_ctrl_or_alt && normalize_shortcut_char(c) == 'y' => {
                return Some(TuiExitAction::Update { tag: tag.clone() });
            }
            KeyCode::Char(c) if !has_ctrl_or_alt && normalize_shortcut_char(c) == 'n' => {
                app.close_active_modal();
            }
            KeyCode::Tab | KeyCode::Right => {
                *focus = state::UpdateFocus::Later;
            }
            KeyCode::BackTab | KeyCode::Left => {
                *focus = state::UpdateFocus::Confirm;
            }
            KeyCode::Enter => match *focus {
                state::UpdateFocus::Confirm => {
                    return Some(TuiExitAction::Update { tag: tag.clone() });
                }
                state::UpdateFocus::Later => {
                    app.close_active_modal();
                }
            },
            KeyCode::Esc => {
                app.close_active_modal();
            }
            _ => {}
        },
        Modal::RunDir(_) => app.handle_run_dir_modal_key(key),
        Modal::Help => app.handle_help_modal_key(key),
        Modal::None => match key.code {
            KeyCode::Esc if app.filtered() => {
                app.query.clear();
                app.filter = state::AccountFilter::All;
                app.refilter();
            }
            KeyCode::Esc => return Some(TuiExitAction::Quit),
            KeyCode::Tab | KeyCode::BackTab => app.set_active_tab(app.active_tab.toggle()),
            KeyCode::Left => app.set_active_tab(state::RegionTab::Global),
            KeyCode::Right => app.set_active_tab(state::RegionTab::China),
            KeyCode::Up => app.move_selection(-1),
            KeyCode::Down => app.move_selection(1),
            KeyCode::Enter => {
                if let Some(snap) = app.selected_snapshot().cloned() {
                    app.try_switch_selected(&snap.account);
                } else {
                    app.set_toast(app.lang.toast_no_accounts_add(), false);
                }
            }
            KeyCode::Delete => {
                if let Some(name) = app.selected_name() {
                    app.modal = Modal::ConfirmDelete { name };
                } else {
                    app.set_toast(app.lang.toast_no_accounts_add(), false);
                }
            }
            KeyCode::Char(c) if !has_ctrl_or_alt => match normalize_shortcut_char(c) {
                'q' => return Some(TuiExitAction::Quit),
                '/' => app.modal = Modal::Search(app.query.clone()),
                'f' => app.cycle_filter(),
                ' ' if app.selected_snapshot().is_some() => app.modal = Modal::Buckets,
                '?' => app.modal = Modal::Help,
                'p' => app.open_proxy_modal(),
                '1' => app.set_active_tab(state::RegionTab::Global),
                '2' => app.set_active_tab(state::RegionTab::China),
                'k' => app.move_selection(-1),
                'j' => app.move_selection(1),
                'x' => {
                    if let Some(snap) = app.selected_snapshot().cloned() {
                        app.open_run_dir_modal(snap.account);
                    } else {
                        app.set_toast(app.lang.toast_no_accounts_add(), false);
                    }
                }
                'b' => app.switch_best(),
                'r' => app.refresh_all(),
                's' => app.cycle_sort(),
                'c' => app.clear_current_region(),
                'u' => {
                    if !app.open_update_prompt() {
                        app.spawn_update_check(true);
                    }
                }
                'l' => app.toggle_language(),
                'i' => app.modal = Modal::Import(modal_import::ImportModalState::default()),
                'a' => {
                    app.modal = Modal::Add(modal_add::AddModalState::for_region(
                        app.active_tab.as_region(),
                    ));
                }
                'd' => {
                    if let Some(name) = app.selected_name() {
                        app.modal = Modal::ConfirmDelete { name };
                    } else {
                        app.set_toast(app.lang.toast_no_accounts_add(), false);
                    }
                }
                _ if !c.is_ascii() => app.set_toast(app.lang.toast_ime_hint(), false),
                _ => return None,
            },
            _ => return None,
        },
    }
    *dirty = true;
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Region;

    pub(super) fn account(name: &str, region: Region) -> AccountRecord {
        AccountRecord {
            name: name.to_owned(),
            key: format!("synthetic-{name}"),
            region,
            detected_region: None,
            base_url: Some("http://127.0.0.1:0".to_owned()),
            note: None,
            added_at: chrono::Utc::now(),
            cached_profile: None,
            cached_quota: None,
            last_checked_at: None,
        }
    }

    pub(super) fn test_app(
        accounts: Vec<AccountRecord>,
    ) -> (TuiApp, mpsc::UnboundedReceiver<TuiMessage>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let config = AppConfig {
            accounts,
            ..AppConfig::default()
        };
        let client = QoderClient::new(&config.settings, Language::En).unwrap();
        let app = TuiApp::new(config, Language::En, client, tx);
        (app, rx)
    }

    pub(super) fn key(code: KeyCode) -> Event {
        Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    #[tokio::test]
    async fn search_isolates_shortcuts_and_escape_restores_list() {
        let (mut app, _) = test_app(vec![
            account("qa", Region::Global),
            account("work", Region::Global),
        ]);
        let mut dirty = false;
        let mut send = |app: &mut TuiApp, code| {
            assert!(dispatch_input_batch(app, &[key(code)], true, &mut dirty).is_none())
        };
        for c in "/q".chars() {
            send(&mut app, KeyCode::Char(c));
        }
        send(&mut app, KeyCode::Enter);
        assert_eq!(app.active_indices().len(), 1);
        assert_eq!(app.selected_name().as_deref(), Some("qa"));
        send(&mut app, KeyCode::Char('/'));
        send(&mut app, KeyCode::Char('x'));
        assert!(app.selected_snapshot().is_none());
        send(&mut app, KeyCode::Esc);
        assert_eq!(app.query, "q");
        send(&mut app, KeyCode::Esc);
        assert_eq!(app.active_indices().len(), 2);
        send(&mut app, KeyCode::Char(' '));
        assert!(matches!(app.modal, Modal::Buckets));
        send(&mut app, KeyCode::Esc);
        send(&mut app, KeyCode::Char('f'));
        assert!(app.filtered());
    }

    #[tokio::test]
    async fn proxy_modal_validates_saves_and_cancels() {
        use crate::proxy::ProxyMode;

        let (mut app, _) = test_app(vec![]);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accounts.json");
        let save_path = path.clone();
        app.saver = save::ConfigSaver::with_writer(app.tx.clone(), move |config| {
            crate::store::save_config_to(&save_path, config)
        });
        let mut dirty = false;
        let open_manual = [
            key(KeyCode::Char('p')),
            key(KeyCode::Right),
            key(KeyCode::Enter),
        ];
        dispatch_input_batch(&mut app, &open_manual, false, &mut dirty);
        assert!(matches!(app.modal, Modal::Proxy(_)));
        assert_eq!(app.config.settings.proxy.mode, ProxyMode::Environment);

        let address = "http://user:p%40ss@localhost:7890";
        dispatch_input_batch(
            &mut app,
            &[
                Event::Paste(address.into()),
                key(KeyCode::Tab),
                Event::Paste("localhost\n*.example.com".into()),
                key(KeyCode::Enter),
            ],
            false,
            &mut dirty,
        );
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(app.config.settings.proxy.mode, ProxyMode::Manual);
        assert_eq!(app.config.settings.proxy.bypass, "localhost,*.example.com");
        assert_eq!(app.proxy_revision, 1);

        let cancel_direct = [
            key(KeyCode::Char('p')),
            key(KeyCode::Right),
            key(KeyCode::Esc),
        ];
        dispatch_input_batch(&mut app, &cancel_direct, false, &mut dirty);
        assert_eq!(app.config.settings.proxy.mode, ProxyMode::Manual);
        assert_eq!(app.proxy_revision, 1);
        app.saver.flush().await.unwrap();
        let saved = crate::store::load_config_from(&path).unwrap();
        assert_eq!(saved.settings.proxy, app.config.settings.proxy);
        #[cfg(windows)]
        assert!(!std::fs::read_to_string(&path).unwrap().contains(address));
    }

    #[tokio::test]
    async fn file_import_skips_duplicates_and_ignores_a_cancelled_result() {
        let (mut app, mut messages) = test_app(vec![account("existing", Region::Global)]);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bulk accounts.txt");
        std::fs::write(&path, "Existing=another-key\nother=synthetic-existing\n").unwrap();
        let submit = [
            key(KeyCode::Char('i')),
            Event::Paste(format!("\"{}\"\r\n", path.display())),
            key(KeyCode::Enter),
        ];
        let mut dirty = false;
        dispatch_input_batch(&mut app, &submit, false, &mut dirty);
        let Some(TuiMessage::ImportVerified { request_id, result }) =
            tokio::time::timeout(Duration::from_secs(2), messages.recv()).await.unwrap()
        else {
            panic!("expected a file import result");
        };

        dispatch_input_batch(&mut app, &[key(KeyCode::Esc)], false, &mut dirty);
        dispatch_input_batch(&mut app, &submit, false, &mut dirty);
        assert!(!app.apply_import(request_id, result));

        let Some(TuiMessage::ImportVerified { request_id, result }) =
            tokio::time::timeout(Duration::from_secs(2), messages.recv()).await.unwrap()
        else {
            panic!("expected a second file import result");
        };
        let batch = result.unwrap();
        assert_eq!(batch.skipped, 2);
        assert_eq!(batch.failed, 0);
        assert!(batch.verified.is_empty());
        assert!(app.apply_import(request_id, Ok(batch)));
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(app.config.accounts.len(), 1);
        assert_eq!(app.config.accounts[0].key, "synthetic-existing");
    }

    #[tokio::test]
    async fn add_paste_burst_after_opening_modal_keeps_enter_and_tab_out_of_actions() {
        let (mut app, _) = test_app(vec![]);
        let mut dirty = false;
        let input = [
            key(KeyCode::Char('a')),
            key(KeyCode::Char('m')),
            Event::Key(KeyEvent::new_with_kind(
                KeyCode::Char('o'),
                KeyModifiers::NONE,
                KeyEventKind::Repeat,
            )),
            Event::Key(KeyEvent::new_with_kind(
                KeyCode::Char('o'),
                KeyModifiers::NONE,
                KeyEventKind::Release,
            )),
            key(KeyCode::Enter),
            key(KeyCode::Char('c')),
            key(KeyCode::Tab),
            key(KeyCode::Char('k')),
            key(KeyCode::Enter),
        ];
        assert!(dispatch_input_batch(&mut app, &input, true, &mut dirty).is_none());
        let Modal::Add(state) = &app.modal else {
            panic!("expected add modal")
        };
        assert!(dirty);
        assert_eq!(state.name, "mock");
        assert!(state.error.is_none());
        assert!(state.key.is_empty());
        assert!(app.config.accounts.is_empty());

        dispatch_input_batch(&mut app, &[key(KeyCode::Tab)], true, &mut dirty);
        dispatch_input_batch(&mut app, &[key(KeyCode::Enter)], true, &mut dirty);
        let Modal::Add(state) = &app.modal else {
            panic!("expected add modal")
        };
        assert!(
            state.error.is_some(),
            "standalone Enter still submits the form"
        );
        dispatch_input_batch(
            &mut app,
            &[Event::Paste("  🚀demo\r\n".to_string())],
            true,
            &mut dirty,
        );
        let Modal::Add(state) = &app.modal else {
            panic!("expected add modal")
        };
        assert_eq!(state.key, "🚀demo");
        assert!(state.error.is_none());
    }

    #[tokio::test]
    async fn separated_typing_and_modified_keys_keep_their_actions() {
        let (mut app, _) = test_app(vec![]);
        let mut dirty = false;
        for ch in ['a', 'r', 'a', 'w'] {
            dispatch_input_batch(&mut app, &[key(KeyCode::Char(ch))], true, &mut dirty);
        }
        let Modal::Add(state) = &app.modal else {
            panic!("expected add modal")
        };
        assert_eq!(state.name, "raw");
        let control_c = Event::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        let exit = dispatch_input_batch(
            &mut app,
            &[key(KeyCode::Char('x')), control_c, key(KeyCode::Char('q'))],
            true,
            &mut dirty,
        );
        assert!(matches!(exit, Some(TuiExitAction::Quit)));
        assert!(matches!(app.modal, Modal::None));
    }

    #[tokio::test]
    async fn run_directory_paste_burst_never_turns_a_trailing_enter_into_confirmation() {
        let (mut app, mut rx) = test_app(vec![account("mock", Region::Global)]);
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().to_string_lossy();
        let midpoint = raw.char_indices().nth(3).unwrap().0;
        let mut input = vec![key(KeyCode::Char('x'))];
        input.extend(raw[..midpoint].chars().map(|ch| key(KeyCode::Char(ch))));
        input.push(key(KeyCode::Enter));
        input.extend(raw[midpoint..].chars().map(|ch| key(KeyCode::Char(ch))));
        input.push(key(KeyCode::Tab));
        input.push(key(KeyCode::Enter));
        let mut dirty = false;
        assert!(dispatch_input_batch(&mut app, &input, true, &mut dirty).is_none());
        let paste_id = app.dir_request_id;
        let Modal::RunDir(state) = &app.modal else {
            panic!("expected run directory modal")
        };
        assert_eq!(state.input, raw);
        assert!(app.accepts_dir_load(paste_id));
        dispatch_input_batch(&mut app, &[key(KeyCode::Enter)], true, &mut dirty);
        assert_eq!(
            app.dir_request_id, paste_id,
            "Enter while loading must be ignored"
        );
        loop {
            let message = tokio::time::timeout(Duration::from_secs(4), rx.recv())
                .await
                .unwrap();
            let Some(TuiMessage::DirLoaded {
                request_id,
                recent,
                result,
            }) = message
            else {
                panic!("expected result from directory loader");
            };
            assert!(app.apply_dir_load(request_id, recent, result).is_none());
            if request_id == paste_id {
                break;
            }
        }
        assert!(matches!(app.modal, Modal::RunDir(_)));
        assert!(dispatch_input_batch(&mut app, &[key(KeyCode::Enter)], true, &mut dirty).is_none());
        let confirmation_id = app.dir_request_id;
        assert!(confirmation_id > paste_id);
        loop {
            let message = tokio::time::timeout(Duration::from_secs(4), rx.recv())
                .await
                .unwrap();
            let Some(TuiMessage::DirLoaded {
                request_id,
                recent,
                result,
            }) = message
            else {
                panic!("expected confirmation result");
            };
            if request_id == confirmation_id {
                let action = app.apply_dir_load(request_id, recent, result);
                assert!(
                    matches!(action, Some(TuiExitAction::RunAccount { working_dir, .. }) if working_dir.is_dir())
                );
                break;
            }
            assert!(app.apply_dir_load(request_id, recent, result).is_none());
        }
    }

    #[tokio::test]
    async fn caps_lock_uppercase_shortcuts_and_ctrl_combos_still_work() {
        use crate::models::SortBy;
        use crate::tui::save::ConfigSaver;
        use crate::updater::UpdateCheckCache;

        let (mut app, _) = test_app(vec![
            account("alpha", Region::Global),
            account("beta", Region::Global),
        ]);
        let (saver_tx, _) = mpsc::unbounded_channel();
        app.saver = ConfigSaver::with_writer(saver_tx, |_| Ok(()));
        let mut dirty = false;

        // J / K move selection
        assert_eq!(app.selected_name().as_deref(), Some("alpha"));
        assert!(dispatch_input_batch(&mut app, &[key(KeyCode::Char('J'))], true, &mut dirty).is_none());
        assert_eq!(app.selected_name().as_deref(), Some("beta"));
        assert!(dispatch_input_batch(&mut app, &[key(KeyCode::Char('K'))], true, &mut dirty).is_none());
        assert_eq!(app.selected_name().as_deref(), Some("alpha"));

        // S cycles sort
        assert!(dispatch_input_batch(&mut app, &[key(KeyCode::Char('S'))], true, &mut dirty).is_none());
        assert_eq!(app.sort_by, SortBy::Name);

        // L toggles language
        assert_eq!(app.lang, Language::En);
        assert!(dispatch_input_batch(&mut app, &[key(KeyCode::Char('L'))], true, &mut dirty).is_none());
        assert_eq!(app.lang, Language::Zh);

        // R triggers refresh
        assert!(dispatch_input_batch(&mut app, &[key(KeyCode::Char('R'))], true, &mut dirty).is_none());
        assert_eq!(app.in_flight, 2);

        // B without cached healthy quota gives toast without touching registry
        assert!(dispatch_input_batch(&mut app, &[key(KeyCode::Char('B'))], true, &mut dirty).is_none());
        assert!(app.toast.as_ref().is_some_and(|(_, is_err, _)| *is_err));

        // A opens Add modal; Ctrl+C (uppercase 'C' from CapsLock) closes it
        assert!(dispatch_input_batch(&mut app, &[key(KeyCode::Char('A'))], true, &mut dirty).is_none());
        assert!(matches!(app.modal, Modal::Add(_)));
        let ctrl_upper_c = Event::Key(KeyEvent::new(KeyCode::Char('C'), KeyModifiers::CONTROL));
        assert!(dispatch_input_batch(&mut app, &[ctrl_upper_c], true, &mut dirty).is_none());
        assert!(matches!(app.modal, Modal::None));

        // D opens ConfirmDelete modal; Esc closes
        assert!(dispatch_input_batch(&mut app, &[key(KeyCode::Char('D'))], true, &mut dirty).is_none());
        assert!(matches!(app.modal, Modal::ConfirmDelete { .. }));
        assert!(dispatch_input_batch(&mut app, &[key(KeyCode::Esc)], true, &mut dirty).is_none());
        assert!(matches!(app.modal, Modal::None));

        // X opens RunDir modal; Ctrl+Q (uppercase 'Q' from CapsLock) closes it
        assert!(dispatch_input_batch(&mut app, &[key(KeyCode::Char('X'))], true, &mut dirty).is_none());
        assert!(matches!(app.modal, Modal::RunDir(_)));
        let ctrl_upper_q = Event::Key(KeyEvent::new(KeyCode::Char('Q'), KeyModifiers::CONTROL));
        assert!(dispatch_input_batch(
            &mut app,
            std::slice::from_ref(&ctrl_upper_q),
            true,
            &mut dirty
        )
        .is_none());
        assert!(matches!(app.modal, Modal::None));

        // U opens the update prompt and Y confirms the displayed tag.
        app.available_update = Some(UpdateCheckCache {
            checked_at: chrono::Utc::now(),
            latest_tag: "v9.9.9".to_string(),
            latest_version: "9.9.9".to_string(),
            html_url: "https://example.com".to_string(),
        });
        assert!(dispatch_input_batch(&mut app, &[key(KeyCode::Char('U'))], true, &mut dirty).is_none());
        assert!(matches!(app.modal, Modal::ConfirmUpdate { .. }));
        assert!(matches!(
            dispatch_input_batch(&mut app, &[key(KeyCode::Char('Y'))], true, &mut dirty),
            Some(TuiExitAction::Update { tag }) if tag == "v9.9.9"
        ));
        app.close_active_modal();

        // Q and Ctrl+Q (uppercase) quit when no modal is active
        assert!(matches!(
            dispatch_input_batch(&mut app, &[key(KeyCode::Char('Q'))], true, &mut dirty),
            Some(TuiExitAction::Quit)
        ));
        assert!(matches!(
            dispatch_input_batch(&mut app, &[ctrl_upper_q], true, &mut dirty),
            Some(TuiExitAction::Quit)
        ));

        app.saver.flush().await.unwrap();
    }

    #[tokio::test]
    async fn background_update_prompt_waits_for_active_modal_and_can_be_deferred() {
        use crate::updater::UpdateCheckCache;

        let (mut app, _) = test_app(vec![]);
        let mut dirty = false;
        let update = UpdateCheckCache {
            checked_at: chrono::Utc::now(),
            latest_tag: "v9.9.9".to_owned(),
            latest_version: "9.9.9".to_owned(),
            html_url: "https://example.com".to_owned(),
        };
        app.modal = Modal::Help;
        assert!(app.apply_update_check(Ok(Some(update.clone())), false));
        assert!(!app.show_pending_update_prompt());
        assert!(matches!(app.modal, Modal::Help));

        app.close_active_modal();
        assert!(app.show_pending_update_prompt());
        assert!(matches!(
            app.modal,
            Modal::ConfirmUpdate {
                focus: state::UpdateFocus::Confirm,
                ..
            }
        ));
        // Tab 把焦点移到「稍后」，此时 Enter 取消而不是更新
        assert!(dispatch_input_batch(&mut app, &[key(KeyCode::Tab)], true, &mut dirty).is_none());
        assert!(matches!(
            app.modal,
            Modal::ConfirmUpdate {
                focus: state::UpdateFocus::Later,
                ..
            }
        ));
        assert!(dispatch_input_batch(&mut app, &[key(KeyCode::Enter)], true, &mut dirty).is_none());
        assert!(matches!(app.modal, Modal::None));
        // 重新打开默认聚焦「现在更新」，Enter 直接确认更新；← 可切回
        assert!(app.open_update_prompt());
        assert!(dispatch_input_batch(
            &mut app,
            &[key(KeyCode::Right), key(KeyCode::Left)],
            true,
            &mut dirty
        )
        .is_none());
        assert!(matches!(
            app.modal,
            Modal::ConfirmUpdate {
                focus: state::UpdateFocus::Confirm,
                ..
            }
        ));
        assert!(matches!(
            dispatch_input_batch(&mut app, &[key(KeyCode::Enter)], true, &mut dirty),
            Some(TuiExitAction::Update { tag }) if tag == "v9.9.9"
        ));
        assert!(dispatch_input_batch(&mut app, &[key(KeyCode::Esc)], true, &mut dirty).is_none());
        assert!(app.available_update.is_some());
        app.apply_update_check(Ok(Some(update)), false);
        assert!(!app.show_pending_update_prompt());
        assert!(matches!(app.modal, Modal::None));

        assert!(dispatch_input_batch(&mut app, &[key(KeyCode::Char('u'))], true, &mut dirty).is_none());
        assert!(matches!(app.modal, Modal::ConfirmUpdate { .. }));
        assert!(dispatch_input_batch(&mut app, &[key(KeyCode::Char('n'))], true, &mut dirty).is_none());
        assert!(matches!(app.modal, Modal::None));
    }

    #[tokio::test]
    async fn chinese_ime_fullwidth_shortcuts_and_hint_work() {
        let (mut app, _) = test_app(vec![account("alpha", Region::Global)]);
        let mut dirty = false;

        // Fullwidth question mark opens and closes Help modal
        assert!(dispatch_input_batch(&mut app, &[key(KeyCode::Char('？'))], true, &mut dirty).is_none());
        assert!(matches!(app.modal, Modal::Help));
        assert!(dispatch_input_batch(&mut app, &[key(KeyCode::Char('？'))], true, &mut dirty).is_none());
        assert!(matches!(app.modal, Modal::None));

        // Fullwidth digits switch tabs
        assert!(dispatch_input_batch(&mut app, &[key(KeyCode::Char('２'))], true, &mut dirty).is_none());
        assert_eq!(app.active_tab, state::RegionTab::China);
        assert!(dispatch_input_batch(&mut app, &[key(KeyCode::Char('１'))], true, &mut dirty).is_none());
        assert_eq!(app.active_tab, state::RegionTab::Global);

        // Fullwidth letter opens Add modal
        assert!(dispatch_input_batch(&mut app, &[key(KeyCode::Char('Ａ'))], true, &mut dirty).is_none());
        assert!(matches!(app.modal, Modal::Add(_)));
        assert!(dispatch_input_batch(&mut app, &[key(KeyCode::Esc)], true, &mut dirty).is_none());

        // Ordinary CJK character surfaces IME hint toast
        assert!(dispatch_input_batch(&mut app, &[key(KeyCode::Char('啊'))], true, &mut dirty).is_none());
        assert_eq!(
            app.toast.as_ref().map(|(msg, is_err, _)| (msg.as_str(), *is_err)),
            Some((app.lang.toast_ime_hint(), false))
        );
    }

    #[tokio::test]
    async fn paste_burst_does_not_swallow_navigation_or_short_typing_plus_enter() {
        let (mut app, mut rx) = test_app(vec![account("alpha", Region::Global)]);
        let mut dirty = false;

        // 1. Short typing + Tab in Add modal must NOT trigger paste burst
        assert!(dispatch_input_batch(
            &mut app,
            &[key(KeyCode::Char('a')), key(KeyCode::Char('x')), key(KeyCode::Tab)],
            true,
            &mut dirty
        )
        .is_none());
        let Modal::Add(state) = &app.modal else {
            panic!("expected add modal");
        };
        assert_eq!(state.name, "x");
        assert_eq!(state.focus, modal_add::AddField::Key);

        // 2. Rapid navigation in RunDir Browse mode must NOT be merged as paste
        app.open_run_dir_modal(account("alpha", Region::Global));
        let Some(TuiMessage::DirLoaded {
            request_id,
            recent,
            result,
        }) = tokio::time::timeout(Duration::from_secs(4), rx.recv())
            .await
            .unwrap()
        else {
            panic!("expected initial directory load");
        };
        assert!(app.apply_dir_load(request_id, recent, result).is_none());

        if let Modal::RunDir(ref mut state) = app.modal {
            state.input = "keep-this".to_string();
            state.focus = modal_run_dir::RunDirFocus::Browse;
        }
        assert!(dispatch_input_batch(
            &mut app,
            &[
                key(KeyCode::Char('j')),
                key(KeyCode::Char('j')),
                key(KeyCode::Char('j')),
                key(KeyCode::Char('k')),
            ],
            true,
            &mut dirty
        )
        .is_none());
        let Modal::RunDir(state) = &app.modal else {
            panic!("expected run dir modal");
        };
        assert_eq!(state.input, "keep-this");
        assert_eq!(state.focus, modal_run_dir::RunDirFocus::Browse);
    }

    #[test]
    fn startup_window_size_grows_small_windows_and_never_shrinks() {
        let settings = crate::models::AppSettings::default();
        let mut custom = settings.clone();
        custom.min_cols = 156;
        custom.min_rows = 40;
        assert_eq!(
            compute_startup_window_size(120, 30, &custom, None),
            Some((156, 40))
        );
        custom.auto_resize = false;
        assert_eq!(compute_startup_window_size(120, 30, &custom, None), None);
        assert_eq!(
            compute_startup_window_size(120, 30, &settings, None),
            Some((settings.min_cols, settings.min_rows))
        );
        assert_eq!(compute_startup_window_size(160, 44, &settings, None), None);
        assert_eq!(
            compute_startup_window_size(180, 28, &settings, None),
            Some((180, settings.min_rows))
        );
        assert_eq!(
            compute_startup_window_size(120, 30, &settings, Some((136, 34))),
            Some((136, 34))
        );
        // 即使屏幕上限小于当前尺寸，也不主动缩小用户窗口
        assert_eq!(
            compute_startup_window_size(150, 40, &settings, Some((136, 34))),
            None
        );
        assert_eq!(compute_startup_window_size(0, 30, &settings, None), None);
    }

    #[test]
    fn startup_window_resize_skips_multiplexers_and_ide_terminals() {
        assert!(!should_skip_window_resize_from_env(None, None, None, None));
        assert!(!should_skip_window_resize_from_env(
            None,
            None,
            Some("Apple_Terminal"),
            None
        ));
        assert!(should_skip_window_resize_from_env(
            Some("/tmp/tmux-1000/default,123,0"),
            None,
            None,
            None
        ));
        assert!(should_skip_window_resize_from_env(
            None,
            Some("1234.pts-0"),
            None,
            None
        ));
        assert!(should_skip_window_resize_from_env(
            None,
            None,
            Some("vscode"),
            None
        ));
        assert!(should_skip_window_resize_from_env(
            None,
            None,
            None,
            Some("JetBrains-JediTerm")
        ));
    }
}

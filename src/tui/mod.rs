//! 基于 `ratatui` 与 `crossterm` 的交互式终端仪表盘模块。
//!
//! 采用事件循环 + 异步通道架构：后台并发刷新任务通过 `tokio::sync::mpsc` 回传结果，
//! 主循环每 80ms 轮询一次以推进加载动画、自动清理过期 Toast 并响应键盘操作、粘贴事件和弹窗输入。
//!
//! 模块划分：
//! - [`state`]：应用运行时状态容器、区域页签与消息定义；
//! - [`modal_add`]：新增账号弹窗的状态、按键与粘贴处理及渲染；
//! - [`modal_run_dir`]：启动工作目录弹窗的状态、按键与粘贴处理及渲染；
//! - [`render`]：主界面五段式布局与各面板渲染；
//! - [`paste`]：粘贴文本清洗与系统剪贴板读取。

mod modal_add;
mod modal_run_dir;
mod paste;
mod render;
mod state;

use std::io::{self, Stdout};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEventKind, KeyModifiers,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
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

// RAII 终端守卫：进入原始模式、备用屏幕与 bracketed paste 模式，并在 Drop 时全部还原
struct TerminalGuard {
    terminal: Terminal<CrosstermBackend<Stdout>>,
}

impl TerminalGuard {
    fn enter() -> Result<Self> {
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

// TUI 主事件循环（由 `run_tui` 包裹以管理 panic hook 的安装与还原）
async fn run_tui_loop(
    config: AppConfig,
    client: QoderClient,
    lang: Language,
) -> Result<TuiExitAction> {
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

        guard.terminal.draw(|f| render::render_ui(f, &mut app))?;

        // 80ms 事件轮询既能保持键盘响应流畅，又能驱动加载动画平稳刷新
        if event::poll(Duration::from_millis(80))? {
            match event::read()? {
                // bracketed paste：整段文本一次性送达对应弹窗输入框
                Event::Paste(text) => {
                    match app.modal {
                        Modal::Add(_) => app.handle_add_modal_paste(&text),
                        Modal::RunDir(_) => app.handle_run_dir_modal_paste(&text),
                        Modal::None | Modal::ConfirmDelete { .. } => {}
                    }
                    continue;
                }
                Event::Key(key) => {
                    // Windows 控制台会同时上报 Press / Release / Repeat 事件，必须仅响应 Press 以防止单次按键触发两次操作
                    if key.kind != KeyEventKind::Press {
                        continue;
                    }

                    if key.modifiers.contains(KeyModifiers::CONTROL)
                        && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('q'))
                    {
                        // 弹窗编辑中按 Ctrl+C 优先关闭当前弹窗，避免误退出整个程序丢失输入；
                        // 主面板（无弹窗）下 Ctrl+C 仍然直接退出。
                        if app.close_active_modal() {
                            continue;
                        }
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
                        KeyCode::Tab | KeyCode::BackTab => {
                            app.set_active_tab(app.active_tab.toggle())
                        }
                        KeyCode::Left => app.set_active_tab(state::RegionTab::Global),
                        KeyCode::Right => app.set_active_tab(state::RegionTab::China),
                        KeyCode::Char('1') => app.set_active_tab(state::RegionTab::Global),
                        KeyCode::Char('2') => app.set_active_tab(state::RegionTab::China),
                        KeyCode::Up | KeyCode::Char('k') => app.move_selection(-1),
                        KeyCode::Down | KeyCode::Char('j') => app.move_selection(1),
                        KeyCode::Enter => {
                            if let Some(snap) = app.selected_snapshot().cloned() {
                                // 区域未探测完成时阻止盲写（否则 CN 账号会被写进国际版变量）
                                app.try_switch_selected(&snap.account);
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
                        KeyCode::Char('c') => app.clear_current_region(),
                        KeyCode::Char('u') | KeyCode::Char('U') => {
                            if app.available_update.is_some() {
                                break TuiExitAction::Update;
                            }
                            app.spawn_update_check(true);
                        }
                        KeyCode::Char('l') | KeyCode::Char('L') => app.toggle_language(),
                        KeyCode::Char('a') => {
                            app.modal = Modal::Add(modal_add::AddModalState::for_region(
                                app.active_tab.as_region(),
                            ));
                        }
                        KeyCode::Char('d') | KeyCode::Delete => {
                            if let Some(name) = app.selected_name() {
                                app.modal = Modal::ConfirmDelete { name };
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    };

    // 显式释放 TerminalGuard 以恢复标准终端，确保后续若需启动 `qodercli` 时终端状态干净
    drop(guard);
    Ok(exit_action)
}

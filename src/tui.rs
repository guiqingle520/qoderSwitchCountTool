use std::io::{self, Stdout};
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
    pick_best_account, sort_snapshots, AccountRecord, AccountSnapshot, AppConfig, FetchState,
    Region, SortBy,
};
use crate::store::{add_account, mask_key, next_default_name, remove_account, save_config};

const SPINNER_FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Action requested by the user when exiting the TUI.
#[derive(Debug, Clone)]
pub enum TuiExitAction {
    Quit,
    RunAccount(Box<AccountRecord>),
}

#[derive(Debug)]
enum TuiMessage {
    AccountUpdated {
        name: String,
        key: String,
        result: AccountFetchResult,
    },
}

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

#[derive(Debug, Clone)]
enum Modal {
    None,
    Add(AddModalState),
    ConfirmDelete { name: String },
}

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
    client: QoderClient,
    tx: mpsc::UnboundedSender<TuiMessage>,
}

impl TuiApp {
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
            client,
            tx,
        }
    }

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

    fn spawn_refresh_for(&mut self, account: &AccountRecord) {
        let client = self.client.clone();
        let tx = self.tx.clone();
        let acc = account.clone();
        let name = acc.name.clone();
        let key = acc.key.clone();
        self.in_flight += 1;

        tokio::spawn(async move {
            let result = client.fetch_account(&acc).await;
            let _ = tx.send(TuiMessage::AccountUpdated { name, key, result });
        });
    }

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

        if self.in_flight == 0 {
            self.last_refresh = Some(now.format("%H:%M:%S").to_string());
            let _ = save_config(&self.config);
        }

        sort_snapshots(&mut self.snapshots, self.sort_by);
        self.restore_selection(selected_before.as_deref());
    }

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

    fn cycle_sort(&mut self) {
        let sel = self.selected_name();
        self.sort_by = self.sort_by.next();
        sort_snapshots(&mut self.snapshots, self.sort_by);
        self.restore_selection(sel.as_deref());
        self.set_toast(self.lang.toast_sorted(self.sort_by), false);
    }

    fn toggle_language(&mut self) {
        self.lang = self.lang.toggle();
        self.config.settings.language = self.lang;
        let _ = save_config(&self.config);
        self.set_toast(self.lang.toast_lang_toggled(), false);
    }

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
}

/// Run the interactive TUI dashboard and return any follow-up action (`RunAccount` or `Quit`).
pub async fn run_tui(
    config: AppConfig,
    client: QoderClient,
    lang: Language,
) -> Result<TuiExitAction> {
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

    let exit_action = loop {
        while let Ok(msg) = rx.try_recv() {
            match msg {
                TuiMessage::AccountUpdated { name, key, result } => {
                    app.apply_update(&name, &key, result);
                }
            }
        }

        if app.in_flight > 0 {
            app.spinner_idx = (app.spinner_idx + 1) % SPINNER_FRAMES.len();
        }

        if let Some((_, _, at)) = &app.toast {
            if at.elapsed() > Duration::from_secs(6) {
                app.toast = None;
            }
        }

        guard.terminal.draw(|f| render_ui(f, &mut app))?;

        if event::poll(Duration::from_millis(80))? {
            if let Event::Key(key) = event::read()? {
                // Critical Windows fix: ignore Release/Repeat key events to avoid double triggers.
                if key.kind != KeyEventKind::Press {
                    continue;
                }

                if key.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('q'))
                {
                    break TuiExitAction::Quit;
                }

                match app.modal {
                    Modal::Add(_) => {
                        app.handle_add_modal_key(key);
                        continue;
                    }
                    Modal::ConfirmDelete { .. } => {
                        app.handle_delete_modal_key(key);
                        continue;
                    }
                    Modal::None => {}
                }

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
                        if let Some(snap) = app.selected_snapshot() {
                            break TuiExitAction::RunAccount(Box::new(snap.account.clone()));
                        }
                    }
                    KeyCode::Char('b') => app.switch_best(),
                    KeyCode::Char('r') => app.refresh_all(),
                    KeyCode::Char('s') => app.cycle_sort(),
                    KeyCode::Char('c') => app.clear_global(),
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

    drop(guard);
    Ok(exit_action)
}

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
    }
}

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

    let line = Line::from(vec![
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

    let block = Block::default()
        .borders(Borders::ALL)
        .title(lang.tui_header_title());
    let p = Paragraph::new(line).block(block);
    f.render_widget(p, area);
}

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

fn display_width(s: &str) -> usize {
    s.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum()
}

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

//! TUI 应用运行时状态、区域页签与后台消息定义模块。

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use chrono::{Local, Utc};
use ratatui::widgets::TableState;
use tokio::sync::{mpsc, watch, Semaphore};

use crate::api::{AccountFetchResult, QoderClient, MAX_CONCURRENT_ACCOUNT_FETCHES};
use crate::env_switch::{
    delete_user_persistent_token_for, notify_env_change_in_background, read_process_tokens,
    read_user_persistent_tokens, write_user_persistent_token_for,
};
use crate::format::format_credits;
use crate::i18n::Language;
use crate::models::{
    pick_best_account, sort_snapshots, AccountRecord, AccountSnapshot, AppConfig, EnvTokenSet,
    FetchState, Region, RegionScope, SortBy,
};
use crate::proxy::ProxySettings;
use crate::runner::{configured_cli_bin, pick_import_file_native, resolve_cli_bin};
use crate::store::{add_account, remove_account};
use crate::updater::{
    check_for_update_background, check_update, UpdateCheckCache, CURRENT_VERSION,
};

use super::modal_add::AddModalState;
use super::modal_import::{verify_import, ImportBatch, ImportModalState};
use super::modal_proxy::ProxyModalState;
use super::modal_run_dir::{DirLoad, RunDirModalState};
use super::paste::read_clipboard_text;
use super::save::ConfigSaver;
use super::theme::Theme;

// Ctrl+V 后台读取剪贴板时，记录发起请求的弹窗目标，结果只回填到同源弹窗
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PasteTarget {
    Add,
    Import,
    RunDir,
}

// 等待后台注册表写入结果的切换上下文
struct PendingTokenSwitch {
    request_id: u64,
    name: String,
    key: String,
    region: Region,
    // `Some` 表示来自「择优切换」，成功后展示择优 toast 而非普通切换 toast
    best_credits: Option<f64>,
}

// 后台异步任务向 TUI 主事件循环发送的更新消息
#[derive(Debug)]
pub(super) enum TuiMessage {
    AccountUpdated {
        proxy_revision: u64,
        name: String,
        key: String,
        result: Box<AccountFetchResult>,
    },
    UpdateChecked {
        proxy_revision: u64,
        result: std::result::Result<Option<UpdateCheckCache>, String>,
        manual: bool,
    },
    CliBinResolved {
        tab: RegionTab,
        revision: u64,
        bin: String,
    },
    SaveFailed {
        revision: u64,
        error: String,
    },
    UserTokensLoaded(EnvTokenSet),
    #[cfg(windows)]
    PathRegistered(Result<(), String>),
    ImportFilePicked {
        request_id: u64,
        result: Result<Option<PathBuf>, String>,
    },
    ImportVerified {
        request_id: u64,
        result: Result<ImportBatch, String>,
    },
    DirLoaded {
        request_id: u64,
        recent: Option<Vec<String>>,
        result: Result<DirLoad, String>,
    },
    DirPicked {
        request_id: u64,
        result: Result<Option<PathBuf>, String>,
    },
    ClipboardLoaded {
        target: PasteTarget,
        text: Option<String>,
    },
    ImportTemplateSaved {
        result: std::io::Result<std::path::PathBuf>,
    },
    TokenSwitched {
        request_id: u64,
        result: std::result::Result<(), String>,
    },
    TokenCleared {
        request_id: u64,
        result: std::result::Result<bool, String>,
    },
}

// TUI 主面板顶部的区域页签（隔离 Qoder 国际版与 Qoder CN 国内版）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RegionTab {
    Global,
    China,
}

impl RegionTab {
    fn index(self) -> usize {
        usize::from(self == Self::China)
    }

    pub(super) fn as_region(self) -> Region {
        match self {
            RegionTab::Global => Region::Global,
            RegionTab::China => Region::China,
        }
    }

    pub(super) fn from_region(region: Region) -> Self {
        match region {
            Region::China => RegionTab::China,
            Region::Global | Region::Auto => RegionTab::Global,
        }
    }

    pub(super) fn toggle(self) -> Self {
        match self {
            RegionTab::Global => RegionTab::China,
            RegionTab::China => RegionTab::Global,
        }
    }

    pub(super) fn matches_account(self, account: &AccountRecord) -> bool {
        match self {
            RegionTab::China => account.effective_region() == Region::China,
            RegionTab::Global => account.effective_region() != Region::China,
        }
    }
}

// 更新确认弹窗中当前聚焦的按钮（Tab/方向键切换，Enter 触发焦点项）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UpdateFocus {
    Confirm,
    Later,
}

// 当前激活的居中弹窗类型
#[derive(Debug)]
pub(super) enum Modal {
    None,
    Add(AddModalState),
    Import(ImportModalState),
    Proxy(ProxyModalState),
    ConfirmDelete { name: String },
    ConfirmUpdate { tag: String, focus: UpdateFocus },
    RunDir(Box<RunDirModalState>),
    Help,
    Search(String),
    Buckets,
    Batch {
        region: Option<Region>,
        offset: usize,
    },
}

// TUI 应用核心运行时状态容器
#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum AccountFilter {
    #[default]
    All,
    Healthy,
    Extra,
    Expiring,
}

pub(super) fn expiring(s: &AccountSnapshot) -> bool {
    let now = Utc::now();
    s.account
        .cached_quota
        .as_ref()
        .and_then(|q| q.expires_at)
        .is_some_and(|d| d > now && d <= now + chrono::Duration::days(7))
}

impl AccountFilter {
    fn matches(self, s: &AccountSnapshot) -> bool {
        let q = s.account.cached_quota.as_ref();
        match self {
            Self::All => true,
            Self::Healthy => {
                matches!(s.state, FetchState::Ok)
                    && q.is_some_and(|q| !q.is_quota_exceeded && q.total_remaining() > 0.0)
            }
            Self::Extra => q.is_some_and(|q| {
                [&q.addon, &q.org]
                    .into_iter()
                    .flatten()
                    .any(|b| b.available && (b.total > 0.0 || b.remaining > 0.0))
            }),
            Self::Expiring => expiring(s),
        }
    }
}

pub(super) struct TuiApp {
    pub(super) marked: std::collections::BTreeSet<String>,
    pub(super) query: String,
    pub(super) filter: AccountFilter,
    pub(super) next_refresh: Option<Instant>,
    auto_check: Option<(RegionTab, u64)>,
    user_tokens_loaded: bool,
    pub(super) config: AppConfig,
    pub(super) lang: Language,
    pub(super) theme: Theme,
    pub(super) snapshots: Vec<AccountSnapshot>,
    global_indices: Vec<usize>,
    china_indices: Vec<usize>,
    sort_pending: bool,
    save_pending: bool,
    pub(super) active_tab: RegionTab,
    pub(super) global_table_state: TableState,
    pub(super) china_table_state: TableState,
    pub(super) sort_by: SortBy,
    pub(super) process_tokens: EnvTokenSet,
    pub(super) user_tokens: EnvTokenSet,
    user_token_edits: [bool; 2],
    pub(super) in_flight: usize,
    pub(super) spinner_idx: usize,
    pub(super) last_refresh: Option<String>,
    pub(super) toast: Option<(String, bool, Instant)>,
    pub(super) modal: Modal,
    pub(super) available_update: Option<UpdateCheckCache>,
    pub(super) checking_update: bool,
    manual_update_pending: bool,
    update_prompt_pending: bool,
    pub(super) cli_bin_global: String,
    pub(super) cli_bin_cn: String,
    cli_bin_settings: Option<(String, Option<String>)>,
    cli_bin_revisions: [u64; 2],
    pub(super) hotkeys: String,
    pub(super) dir_request_id: u64,
    import_request_id: u64,
    token_request_id: u64,
    pending_switch: Option<PendingTokenSwitch>,
    pending_clear: Option<(u64, Region)>,
    client: QoderClient,
    pub(super) proxy_revision: u64,
    proxy_changed: watch::Sender<()>,
    refresh_limiter: Arc<Semaphore>,
    pub(super) saver: ConfigSaver,
    pub(super) tx: mpsc::UnboundedSender<TuiMessage>,
}

impl TuiApp {
    // 根据本地配置初始化快照列表，按默认剩余积分降序排列，并为国际版与国内版页签各自选中首行
    pub(super) fn new(
        config: AppConfig,
        lang: Language,
        client: QoderClient,
        tx: mpsc::UnboundedSender<TuiMessage>,
    ) -> Self {
        let process_tokens = read_process_tokens();
        let user_tokens = EnvTokenSet::default();
        let mut snapshots: Vec<AccountSnapshot> = config
            .accounts
            .iter()
            .cloned()
            .map(|acc| AccountSnapshot::from_record(acc, &process_tokens, &user_tokens))
            .collect();

        sort_snapshots(&mut snapshots, SortBy::Remaining);

        let (global_indices, china_indices) =
            Self::partition_indices(&snapshots, "", AccountFilter::All);
        let has_global = !global_indices.is_empty();
        let has_china = !china_indices.is_empty();

        let active_tab = if has_global {
            RegionTab::Global
        } else if has_china {
            RegionTab::China
        } else {
            RegionTab::Global
        };

        let mut global_table_state = TableState::default();
        if has_global {
            global_table_state.select(Some(0));
        }

        let mut china_table_state = TableState::default();
        if has_china {
            china_table_state.select(Some(0));
        }

        let cli_bin_global = configured_cli_bin(&config.settings, Region::Global).to_owned();
        let cli_bin_cn = configured_cli_bin(&config.settings, Region::China).to_owned();
        let hotkeys = lang.tui_hotkeys(if active_tab == RegionTab::China {
            &cli_bin_cn
        } else {
            &cli_bin_global
        });
        let saver = ConfigSaver::new(tx.clone());

        Self {
            marked: Default::default(),
            query: String::new(),
            filter: AccountFilter::All,
            next_refresh: None,
            auto_check: None,
            user_tokens_loaded: false,
            config,
            lang,
            theme: Theme::detect(),
            snapshots,
            global_indices,
            china_indices,
            sort_pending: false,
            save_pending: false,
            active_tab,
            global_table_state,
            china_table_state,
            sort_by: SortBy::Remaining,
            process_tokens,
            user_tokens,
            user_token_edits: [false; 2],
            in_flight: 0,
            spinner_idx: 0,
            last_refresh: None,
            toast: None,
            modal: Modal::None,
            available_update: None,
            checking_update: false,
            manual_update_pending: false,
            update_prompt_pending: false,
            cli_bin_global,
            cli_bin_cn,
            cli_bin_settings: None,
            cli_bin_revisions: [0; 2],
            hotkeys,
            dir_request_id: 0,
            import_request_id: 0,
            token_request_id: 0,
            pending_switch: None,
            pending_clear: None,
            client,
            proxy_revision: 0,
            proxy_changed: watch::Sender::new(()),
            refresh_limiter: Arc::new(Semaphore::new(MAX_CONCURRENT_ACCOUNT_FETCHES)),
            saver,
            tx,
        }
    }

    // 设置底栏临时提示消息（`is_error` 控制文本颜色）
    pub(super) fn set_toast(&mut self, msg: impl Into<String>, is_error: bool) {
        self.toast = Some((msg.into(), is_error, Instant::now()));
    }

    fn partition_indices(
        snapshots: &[AccountSnapshot],
        query: &str,
        filter: AccountFilter,
    ) -> (Vec<usize>, Vec<usize>) {
        let needle = query.trim().to_lowercase();
        let mut global = Vec::new();
        let mut china = Vec::new();
        for (idx, snap) in snapshots.iter().enumerate() {
            if !filter.matches(snap)
                || !(needle.is_empty()
                    || snap.account.name.to_lowercase().contains(&needle)
                    || snap
                        .account
                        .cached_profile
                        .as_ref()
                        .and_then(|p| p.email.as_ref())
                        .is_some_and(|e| e.to_lowercase().contains(&needle)))
            {
                continue;
            }
            if RegionTab::Global.matches_account(&snap.account) {
                global.push(idx);
            } else {
                china.push(idx);
            }
        }
        (global, china)
    }

    pub(super) fn tab_indices(&self, tab: RegionTab) -> &[usize] {
        match tab {
            RegionTab::Global => &self.global_indices,
            RegionTab::China => &self.china_indices,
        }
    }

    pub(super) fn active_indices(&self) -> &[usize] {
        self.tab_indices(self.active_tab)
    }

    pub(super) fn tab_count(&self, tab: RegionTab) -> usize {
        self.tab_indices(tab).len()
    }

    pub(super) fn table_state_for(&self, tab: RegionTab) -> &TableState {
        match tab {
            RegionTab::Global => &self.global_table_state,
            RegionTab::China => &self.china_table_state,
        }
    }

    pub(super) fn table_state_for_mut(&mut self, tab: RegionTab) -> &mut TableState {
        match tab {
            RegionTab::Global => &mut self.global_table_state,
            RegionTab::China => &mut self.china_table_state,
        }
    }

    pub(super) fn cli_bin_for(&self, region: Region) -> &str {
        if region == Region::China {
            &self.cli_bin_cn
        } else {
            &self.cli_bin_global
        }
    }

    pub(super) fn active_cli_bin(&self) -> &str {
        self.cli_bin_for(self.active_tab.as_region())
    }

    fn update_hotkeys(&mut self) {
        self.hotkeys = self.lang.tui_hotkeys(self.active_cli_bin());
    }

    pub(super) fn refresh_cli_bins(&mut self) {
        let settings = &self.config.settings;
        let sources = (settings.cli_bin.clone(), settings.cn_cli_bin.clone());
        let (global_changed, china_changed) =
            self.cli_bin_settings.as_ref().map_or((true, true), |prev| {
                (prev.0 != sources.0, prev.1 != sources.1)
            });
        if !global_changed && !china_changed {
            return;
        }
        self.cli_bin_settings = Some(sources);
        for (tab, changed) in [
            (RegionTab::Global, global_changed),
            (RegionTab::China, china_changed),
        ] {
            if !changed {
                continue;
            }
            let configured = configured_cli_bin(settings, tab.as_region()).to_owned();
            match tab {
                RegionTab::Global => self.cli_bin_global = configured,
                RegionTab::China => self.cli_bin_cn = configured,
            }
            self.cli_bin_revisions[tab.index()] += 1;
            let revision = self.cli_bin_revisions[tab.index()];
            let settings = settings.clone();
            let tx = self.tx.clone();
            tokio::task::spawn_blocking(move || {
                let bin = resolve_cli_bin(&settings, tab.as_region());
                let _ = tx.send(TuiMessage::CliBinResolved { tab, revision, bin });
            });
        }
        self.update_cli_labels();
    }

    pub(super) fn apply_cli_bin(&mut self, tab: RegionTab, revision: u64, bin: String) -> bool {
        if revision != self.cli_bin_revisions[tab.index()]
            || bin == self.cli_bin_for(tab.as_region())
        {
            return false;
        }
        match tab {
            RegionTab::Global => self.cli_bin_global = bin,
            RegionTab::China => self.cli_bin_cn = bin,
        }
        self.update_cli_labels();
        true
    }

    fn update_cli_labels(&mut self) {
        self.update_hotkeys();
        if let Modal::RunDir(state) = &mut self.modal {
            state
                .cli_bin
                .clone_from(if state.account.effective_region() == Region::China {
                    &self.cli_bin_cn
                } else {
                    &self.cli_bin_global
                });
        }
    }

    fn queue_config_save(&mut self) {
        self.save_pending = false;
        self.refresh_cli_bins();
        self.saver.queue(&self.config);
    }

    pub(super) fn apply_save_failure(&mut self, revision: u64, error: &str) -> bool {
        if self.saver.is_latest(revision) {
            self.set_toast(format!("Failed saving config: {error}"), true);
            return true;
        }
        false
    }

    pub(super) fn selected_snapshot_for(&self, tab: RegionTab) -> Option<&AccountSnapshot> {
        let indices = self.tab_indices(tab);
        self.table_state_for(tab)
            .selected()
            .and_then(|row| indices.get(row))
            .and_then(|&idx| self.snapshots.get(idx))
    }

    pub(super) fn selected_snapshot(&self) -> Option<&AccountSnapshot> {
        self.selected_snapshot_for(self.active_tab)
    }

    pub(super) fn selected_name_for(&self, tab: RegionTab) -> Option<String> {
        self.selected_snapshot_for(tab)
            .map(|s| s.account.name.clone())
    }

    pub(super) fn selected_name(&self) -> Option<String> {
        self.selected_snapshot().map(|s| s.account.name.clone())
    }

    // 重排序或增删账号后，优先按原账号别名恢复指定页签的光标位置，否则钳制到合法下标
    fn restore_selection_for(&mut self, tab: RegionTab, preferred_name: Option<&str>) {
        let len = self.tab_count(tab);
        if len == 0 {
            self.table_state_for_mut(tab).select(None);
            return;
        }
        if let Some(name) = preferred_name {
            if let Some(row) = self
                .tab_indices(tab)
                .iter()
                .position(|&idx| self.snapshots[idx].account.name == name)
            {
                self.table_state_for_mut(tab).select(Some(row));
                return;
            }
        }
        let current = self.table_state_for(tab).selected().unwrap_or(0);
        self.table_state_for_mut(tab)
            .select(Some(current.min(len - 1)));
    }

    pub(super) fn restore_all_selections(
        &mut self,
        preferred_global: Option<&str>,
        preferred_china: Option<&str>,
    ) {
        self.restore_selection_for(RegionTab::Global, preferred_global);
        self.restore_selection_for(RegionTab::China, preferred_china);
    }

    pub(super) fn set_active_tab(&mut self, tab: RegionTab) {
        if self.active_tab == tab {
            return;
        }
        self.marked.clear();
        self.active_tab = tab;
        self.update_hotkeys();
        self.restore_selection_for(tab, None);
    }

    // 上下移动当前页签选中行，`rem_euclid` 保证列表首尾无缝循环跳转
    pub(super) fn move_selection(&mut self, delta: isize) {
        let len = self.active_indices().len() as isize;
        let tab = self.active_tab;
        if len == 0 {
            self.table_state_for_mut(tab).select(None);
            return;
        }
        let current = self.table_state_for(tab).selected().unwrap_or(0) as isize;
        let next = (current + delta).rem_euclid(len) as usize;
        self.table_state_for_mut(tab).select(Some(next));
    }

    // 更新两个页签的筛选结果，尽量保留原选中账号。
    pub(super) fn refilter(&mut self) {
        self.marked.clear();
        let g = self.selected_name_for(RegionTab::Global);
        let c = self.selected_name_for(RegionTab::China);
        (self.global_indices, self.china_indices) =
            Self::partition_indices(&self.snapshots, &self.query, self.filter);
        self.restore_all_selections(g.as_deref(), c.as_deref());
    }

    pub(super) fn filtered(&self) -> bool {
        !self.query.is_empty() || self.filter != AccountFilter::All
    }

    pub(super) fn cycle_filter(&mut self) {
        use AccountFilter::*;
        self.filter = match self.filter {
            All => Healthy,
            Healthy => Extra,
            Extra => Expiring,
            Expiring => All,
        };
        self.refilter();
    }

    pub(super) fn toggle_mark(&mut self) {
        if let Some(name) = self.selected_name() {
            if !self.marked.remove(&name) {
                self.marked.insert(name);
            }
        }
    }

    fn batch_busy(&mut self) -> bool {
        if self.in_flight > 0 || self.pending_switch.is_some() || self.pending_clear.is_some() {
            self.set_toast(
                if self.lang == Language::Zh {
                    "请等待刷新或切换完成"
                } else {
                    "Wait for refresh or switching to finish"
                },
                true,
            );
            return true;
        }
        false
    }

    pub(super) fn refresh_marked(&mut self) {
        if self.marked.is_empty() {
            self.refresh_all();
            return;
        }
        if self.batch_busy() {
            return;
        }
        self.auto_check = None;
        let accounts: Vec<_> = self
            .snapshots
            .iter_mut()
            .filter(|s| self.marked.contains(&s.account.name))
            .map(|s| {
                s.state = FetchState::Loading;
                s.account.clone()
            })
            .collect();
        let count = accounts.len();
        self.marked.clear();
        self.schedule_refresh();
        for a in accounts {
            self.spawn_refresh_for(a);
        }
        self.set_toast(
            if self.lang == Language::Zh {
                format!("正在刷新 {count} 个账号")
            } else {
                format!("Refreshing {count} accounts")
            },
            false,
        );
    }

    pub(super) fn open_batch(&mut self, change_region: bool) {
        if self.marked.is_empty() {
            if change_region {
                self.set_toast(
                    if self.lang == Language::Zh {
                        "先按 m 勾选账号"
                    } else {
                        "Mark accounts with m first"
                    },
                    false,
                );
            } else if let Some(name) = self.selected_name() {
                self.modal = Modal::ConfirmDelete { name };
            } else {
                self.set_toast(self.lang.toast_no_accounts_add(), false);
            }
            return;
        }
        if !self.batch_busy() {
            self.modal = Modal::Batch {
                region: change_region.then_some(self.active_tab.toggle().as_region()),
                offset: 0,
            };
        }
    }

    pub(super) fn handle_batch_key(&mut self, key: crossterm::event::KeyEvent) {
        use crossterm::event::KeyCode;
        let Modal::Batch { region, offset } = &mut self.modal else {
            return;
        };
        match key.code {
            KeyCode::Esc | KeyCode::Char('n' | 'N') => self.modal = Modal::None,
            KeyCode::Up => *offset = offset.saturating_sub(1),
            KeyCode::Down => *offset = (*offset + 1).min(self.marked.len().saturating_sub(1)),
            KeyCode::Right | KeyCode::Tab => *region = region.map(|r| r.next()),
            KeyCode::Left | KeyCode::BackTab => *region = region.map(|r| r.next().next()),
            KeyCode::Char('y' | 'Y')
                if key.modifiers.is_empty()
                    || key.modifiers == crossterm::event::KeyModifiers::SHIFT =>
            {
                let target = *region;
                self.modal = Modal::None;
                if self.batch_busy() {
                    return;
                }
                let names = std::mem::take(&mut self.marked);
                let count = names.len();
                if let Some(r) = target {
                    for acc in &mut self.config.accounts {
                        if names.contains(&acc.name) && acc.region != r {
                            acc.change_region(r);
                        }
                    }
                    for snap in &mut self.snapshots {
                        if names.contains(&snap.account.name) && snap.account.region != r {
                            snap.account.change_region(r);
                            snap.cycle_reset = false;
                            snap.state = FetchState::Idle;
                        }
                    }
                } else {
                    self.config.accounts.retain(|a| !names.contains(&a.name));
                    self.snapshots.retain(|s| !names.contains(&s.account.name));
                }
                self.auto_check = None;
                self.sort_pending = true;
                self.save_pending = true;
                self.refilter();
                self.finish_data_batch();
                let zh = self.lang == Language::Zh;
                self.set_toast(
                    match (target, zh) {
                        (Some(r), true) => {
                            format!("{count} 个账号已设为 {} · r 刷新", r.short_tag())
                        }
                        (Some(r), false) => {
                            format!("{count} accounts set to {} · r to refresh", r.short_tag())
                        }
                        (None, true) => format!("已删除 {count} 个账号，环境变量未修改"),
                        (None, false) => format!("Removed {count} accounts. Environment unchanged"),
                    },
                    false,
                );
            }
            _ => {}
        }
    }

    pub(super) fn schedule_refresh(&mut self) {
        let secs = self.config.settings.refresh_secs;
        self.next_refresh =
            (secs > 0).then(|| Instant::now() + std::time::Duration::from_secs(secs.into()));
    }

    pub(super) fn refresh_all(&mut self) {
        if self.in_flight > 0 {
            return;
        }
        self.schedule_refresh();
        if self.snapshots.is_empty() {
            self.set_toast(self.lang.toast_no_accounts_add(), false);
            return;
        }
        self.auto_check = (cfg!(windows) && self.config.settings.auto_switch)
            .then_some((self.active_tab, self.token_request_id));
        let accounts: Vec<AccountRecord> = self
            .snapshots
            .iter_mut()
            .map(|snap| {
                snap.state = FetchState::Loading;
                snap.account.clone()
            })
            .collect();
        for acc in accounts {
            self.spawn_refresh_for(acc);
        }
        self.set_toast(self.lang.toast_refreshing(), false);
    }

    // 为单个账号派生后台异步请求任务，完成后通过 channel 回传结果
    fn spawn_refresh_for(&mut self, account: AccountRecord) {
        let client = self.client.clone();
        let proxy_revision = self.proxy_revision;
        let mut proxy_changed = self.proxy_changed.subscribe();
        let tx = self.tx.clone();
        let limiter = Arc::clone(&self.refresh_limiter);
        self.in_flight += 1;

        tokio::spawn(async move {
            let result = tokio::select! {
                biased;
                _ = proxy_changed.changed() => return,
                result = client.fetch_account_limited(&account, &limiter) => Box::new(result),
            };
            let _ = tx.send(TuiMessage::AccountUpdated {
                proxy_revision,
                name: account.name,
                key: account.key,
                result,
            });
        });
    }

    pub(super) fn apply_proxy_settings(&mut self, proxy: ProxySettings) -> anyhow::Result<()> {
        if self.config.settings.proxy == proxy {
            return Ok(());
        }
        let mut settings = self.config.settings.clone();
        settings.proxy = proxy;
        let client = QoderClient::new(&settings, self.lang)?;
        self.config.settings = settings;
        self.client = client;
        self.proxy_revision += 1;
        self.proxy_changed.send_replace(());
        self.in_flight = 0;
        let manual_check = std::mem::take(&mut self.manual_update_pending);
        let was_checking = std::mem::take(&mut self.checking_update);
        self.queue_config_save();
        if !self.snapshots.is_empty() {
            self.refresh_all();
        }
        if was_checking {
            self.spawn_update_check(manual_check);
        }
        Ok(())
    }

    // 同时使用 `name && key` 匹配，避免更新刷新期间被删除或替换的账号。
    pub(super) fn apply_update(&mut self, name: &str, key: &str, res: AccountFetchResult) {
        self.in_flight = self.in_flight.saturating_sub(1);
        let now = Utc::now();

        let stored = self
            .config
            .accounts
            .iter_mut()
            .find(|a| a.name == name && a.key == key);
        let snapshot = self
            .snapshots
            .iter_mut()
            .find(|s| s.account.name == name && s.account.key == key);
        if let (Some(acc), Some(snap)) = (stored, snapshot) {
            self.sort_pending = true;
            if let Some(reg) = res.detected_region {
                self.save_pending |= acc.detected_region != Some(reg);
                acc.detected_region = Some(reg);
                snap.account.detected_region = Some(reg);
            }
            match res.outcome {
                Ok((quota, profile)) => {
                    self.save_pending = true;
                    snap.cycle_reset = acc.cached_quota.as_ref().is_some_and(|old| {
                        old.expires_at
                            .zip(quota.expires_at)
                            .is_some_and(|(a, b)| b > a)
                            && quota.total_used() < old.total_used()
                    });
                    acc.record_usage(quota, now);
                    if let Some(p) = profile {
                        acc.cached_profile = Some(p);
                    }
                    snap.account.clone_from(acc);
                    snap.state = FetchState::Ok;
                }
                Err(err) => {
                    snap.cycle_reset = false;
                    snap.state = FetchState::Err(err);
                }
            }
        }

        // 所有并发请求均已返回时记录刷新时间（本地时区）。
        if self.in_flight == 0 {
            self.last_refresh = Some(now.with_timezone(&Local).format("%H:%M:%S").to_string());
        }
    }

    // Only use successful results from a full refresh. Search never limits the candidate pool.
    fn auto_candidate(&self) -> Option<&AccountSnapshot> {
        let region = self.active_tab.as_region();
        let current = self.user_tokens.for_region(region)?;
        let active = self.snapshots.iter().find(|s| {
            s.account.key == current
                && s.account.effective_region() == region
                && s.is_active_effective(&self.process_tokens)
        })?;
        let quota = active.account.cached_quota.as_ref()?;
        if !matches!(active.state, FetchState::Ok)
            || quota.total_capacity() <= 0.0
            || quota.total_remaining() > 0.0
        {
            return None;
        }
        pick_best_account(self.snapshots.iter().filter(|s| {
            s.account.effective_region() == region
                && s.account.key != current
                && AccountFilter::Healthy.matches(s)
        }))
    }

    pub(super) fn check_auto_switch(&mut self) {
        if self.in_flight != 0 || !self.user_tokens_loaded {
            return;
        }
        if self.auto_check.take() != Some((self.active_tab, self.token_request_id))
            || self.pending_switch.is_some()
            || self.pending_clear.is_some()
            || !matches!(self.modal, Modal::None)
        {
            return;
        }
        if let Some(best) = self.auto_candidate() {
            let account = best.account.clone();
            let rem = best.remaining_credits();
            self.switch_to_account(
                &account.name,
                &account.key,
                account.effective_region(),
                Some(rem),
                self.user_tokens
                    .for_region(self.active_tab.as_region())
                    .map(str::to_owned),
            );
        }
    }

    pub(super) fn finish_data_batch(&mut self) -> bool {
        if self.save_pending {
            self.queue_config_save();
        }
        if !std::mem::take(&mut self.sort_pending) {
            return false;
        }
        let sel_glb = self.selected_name_for(RegionTab::Global);
        let sel_cn = self.selected_name_for(RegionTab::China);
        self.update_active_flags();
        sort_snapshots(&mut self.snapshots, self.sort_by);
        (self.global_indices, self.china_indices) =
            Self::partition_indices(&self.snapshots, &self.query, self.filter);
        self.restore_all_selections(sel_glb.as_deref(), sel_cn.as_deref());
        if !self.marked.is_empty() {
            let visible: std::collections::BTreeSet<_> = self
                .active_indices()
                .iter()
                .map(|&i| self.snapshots[i].account.name.as_str())
                .collect();
            self.marked.retain(|n| visible.contains(n.as_str()));
        }
        true
    }

    // 同步刷新所有快照上的进程级与 User 级激活标记（按国际/国内区域各自独立匹配）
    fn update_active_flags(&mut self) {
        for snap in &mut self.snapshots {
            let eff = snap.account.effective_region();
            snap.is_active_process = self
                .process_tokens
                .matches_region_key(eff, &snap.account.key);
            snap.is_active_user = self
                .user_tokens
                .matches_region_key(eff, &snap.account.key);
        }
    }

    pub(super) fn load_user_tokens(&self) {
        let tx = self.tx.clone();
        tokio::task::spawn_blocking(move || {
            if let Ok(tokens) = read_user_persistent_tokens() {
                let _ = tx.send(TuiMessage::UserTokensLoaded(tokens));
            }
        });
    }

    pub(super) fn apply_user_tokens(&mut self, tokens: EnvTokenSet) -> bool {
        self.user_tokens_loaded = true;
        let mut changed = false;
        for (idx, region) in [Region::Global, Region::China].into_iter().enumerate() {
            let token = tokens.for_region(region);
            if !self.user_token_edits[idx] && token != self.user_tokens.for_region(region) {
                self.user_tokens
                    .set_for_region(region, token.map(str::to_owned));
                changed = true;
            }
        }
        if changed {
            self.update_active_flags();
        }
        changed
    }

    // 判断账号区域是否尚未探测完成。
    //
    // `effective_region()` 在 `region == Auto` 且 `detected_region == None` 时仍返回 `Auto`，
    // 而 `Auto` 会回退到国际版变量 `QODER_PERSONAL_ACCESS_TOKEN`。若此时允许切换，
    // 一个实际属于国内版的账号就会被写进国际版变量（盲写）。自定义 `base_url` 视为已明确归属。
    pub(super) fn is_region_unresolved(account: &AccountRecord) -> bool {
        account.effective_region() == Region::Auto
            && account
                .base_url
                .as_deref()
                .map(str::trim)
                .is_none_or(str::is_empty)
    }

    // 关闭当前打开的弹窗；主面板无弹窗时返回 false（由调用方决定是否退出程序）。
    pub(super) fn close_active_modal(&mut self) -> bool {
        if matches!(self.modal, Modal::None) {
            return false;
        }
        if let Modal::Search(old) = std::mem::replace(&mut self.modal, Modal::None) {
            self.query = old;
            self.refilter();
        }
        true
    }

    // 处理 `?` 帮助与图例弹窗的按键关闭逻辑
    pub(super) fn handle_help_modal_key(&mut self, key: crossterm::event::KeyEvent) {
        if matches!(
            key.code,
            crossterm::event::KeyCode::Esc
                | crossterm::event::KeyCode::Enter
                | crossterm::event::KeyCode::Char('?' | '？' | 'q' | 'Q')
        ) {
            self.modal = Modal::None;
        }
    }

    // 仅当弹窗当前焦点在单行文本输入框时，Windows 才应将快速连击按键合成为粘贴文本
    pub(super) fn modal_accepts_text_paste(&self) -> bool {
        match &self.modal {
            Modal::Search(_) => true,
            Modal::Add(state) => state.focus != super::modal_add::AddField::Region,
            Modal::Import(state) => state.accepts_input(),
            Modal::Proxy(state) => state.accepts_input(),
            Modal::RunDir(state) => {
                state.focus == super::modal_run_dir::RunDirFocus::Input
                    && !state.is_picking_native()
            }
            _ => false,
        }
    }

    pub(super) fn start_import_picker(&mut self) {
        let Modal::Import(state) = &mut self.modal else {
            return;
        };
        if !state.accepts_input() {
            return;
        }
        self.import_request_id += 1;
        let request_id = self.import_request_id;
        state.picking = true;
        let path = state.file_path();
        let tx = self.tx.clone();
        let prompt = self.lang.modal_import_picker_prompt();
        tokio::task::spawn_blocking(move || {
            let initial_dir = if path.is_dir() {
                Some(path)
            } else {
                path.parent()
                    .filter(|dir| dir.is_dir())
                    .map(PathBuf::from)
                    .or_else(|| std::env::current_dir().ok())
            };
            let result = pick_import_file_native(initial_dir.as_deref(), prompt)
                .map_err(|err| err.to_string());
            let _ = tx.send(TuiMessage::ImportFilePicked { request_id, result });
        });
    }

    pub(super) fn apply_import_file_pick(
        &mut self,
        request_id: u64,
        result: Result<Option<PathBuf>, String>,
    ) -> bool {
        let Modal::Import(state) = &mut self.modal else {
            return false;
        };
        if request_id != self.import_request_id || !state.picking {
            return false;
        }
        state.picking = false;
        match result {
            Ok(Some(file)) => state.fill_file_path(file),
            Ok(None) => {}
            Err(error) => self.set_toast(self.lang.modal_import_pick_error(&error), true),
        }
        true
    }

    pub(super) fn start_import(&mut self, file: PathBuf) {
        let Modal::Import(state) = &mut self.modal else {
            return;
        };
        self.import_request_id += 1;
        let request_id = self.import_request_id;
        let config = self.config.clone();
        let region = self.active_tab.as_region();
        let lang = self.lang;
        let client = self.client.clone();
        let limiter = Arc::clone(&self.refresh_limiter);
        let tx = self.tx.clone();
        state.task = Some(tokio::spawn(async move {
            let result = verify_import(file, config, region, lang, client, limiter).await;
            let _ = tx.send(TuiMessage::ImportVerified { request_id, result });
        }));
    }

    pub(super) fn apply_import(
        &mut self,
        request_id: u64,
        result: Result<ImportBatch, String>,
    ) -> bool {
        let Modal::Import(state) = &mut self.modal else {
            return false;
        };
        if request_id != self.import_request_id || state.task.take().is_none() {
            return false;
        }
        let mut batch = match result {
            Ok(batch) => batch,
            Err(error) => {
                self.set_toast(error, true);
                return true;
            }
        };

        let mut imported = 0;
        for account in batch.verified {
            if add_account(&mut self.config, account.clone(), false).is_err() {
                batch.skipped += 1;
                continue;
            }
            let mut snapshot =
                AccountSnapshot::from_record(account, &self.process_tokens, &self.user_tokens);
            snapshot.state = FetchState::Ok;
            self.snapshots.push(snapshot);
            imported += 1;
        }
        if imported > 0 {
            self.save_pending = true;
            self.sort_pending = true;
        }
        self.modal = Modal::None;
        self.set_toast(
            self.lang.modal_import_summary(imported, batch.skipped, batch.failed),
            imported == 0,
        );
        true
    }

    // 按账号所属区域把全局 User 级 PAT 写入交给后台任务（注册表写入 + 广播会阻塞 UI），
    // 完成后经 TokenSwitched 消息回主线程更新激活指示与 toast。
    fn switch_to_account(
        &mut self,
        name: &str,
        key: &str,
        region: Region,
        best_credits: Option<f64>,
        expected_user: Option<String>,
    ) {
        self.token_request_id += 1;
        let request_id = self.token_request_id;
        self.pending_switch = Some(PendingTokenSwitch {
            request_id,
            name: name.to_string(),
            key: key.to_string(),
            region,
            best_credits,
        });
        let token = key.to_string();
        let tx = self.tx.clone();
        tokio::task::spawn_blocking(move || {
            let result = (|| {
                if let Some(expected) = expected_user {
                    anyhow::ensure!(
                        read_user_persistent_tokens()?.for_region(region)
                            == Some(expected.as_str()),
                        "Active account changed during refresh"
                    );
                }
                write_user_persistent_token_for(region, &token)
            })()
            .map_err(|err| format!("{err:#}"));
            let _ = tx.send(TuiMessage::TokenSwitched { request_id, result });
        });
    }

    pub(super) fn apply_token_switched(&mut self, request_id: u64, result: Result<(), String>) -> bool {
        if self.pending_switch.as_ref().map(|p| p.request_id) != Some(request_id) {
            return false;
        }
        let Some(pending) = self.pending_switch.take() else {
            return false;
        };
        match result {
            Ok(()) => {
                notify_env_change_in_background();
                self.user_token_edits[usize::from(pending.region == Region::China)] = true;
                self.user_tokens
                    .set_for_region(pending.region, Some(pending.key.clone()));
                self.update_active_flags();
                match pending.best_credits {
                    Some(rem) => self.set_toast(
                        self.lang.toast_switched_best(
                            &pending.name,
                            pending.region.env_token_key(),
                            &format_credits(rem),
                        ),
                        false,
                    ),
                    None => {
                        let has_override = self
                            .process_tokens
                            .for_region(pending.region)
                            .is_some_and(|p| p != pending.key);
                        self.set_toast(
                            self.lang.toast_switched(
                                &pending.name,
                                pending.region.env_token_key(),
                                has_override,
                            ),
                            false,
                        );
                    }
                }
            }
            Err(e) => {
                self.set_toast(format!("Failed to switch key: {e}"), true);
            }
        }
        true
    }

    // 尝试切换到指定账号；若区域尚未探测完成则阻止盲写并触发该账号刷新。
    pub(super) fn try_switch_selected(&mut self, account: &AccountRecord) {
        if Self::is_region_unresolved(account) {
            self.set_toast(self.lang.toast_region_unresolved(&account.name), true);
            self.spawn_refresh_for(account.clone());
            return;
        }
        self.switch_to_account(
            &account.name,
            &account.key,
            account.effective_region(),
            None,
            None,
        );
    }

    // 选出当前页签下健康且剩余积分最多的账号并切换
    pub(super) fn switch_best(&mut self) {
        // 择优时跳过尚未解析出真实区域的 Auto 账号，避免把 CN 账号写进国际版变量
        let tab_snaps: Vec<AccountSnapshot> = self
            .active_indices()
            .iter()
            .map(|&idx| self.snapshots[idx].clone())
            .filter(|s| !Self::is_region_unresolved(&s.account))
            .collect();
        let best = pick_best_account(&tab_snaps).map(|s| {
            (
                s.account.name.clone(),
                s.account.key.clone(),
                s.account.effective_region(),
                s.remaining_credits(),
            )
        });
        match best {
            Some((name, key, region, rem)) => {
                self.switch_to_account(&name, &key, region, Some(rem), None);
            }
            None => {
                self.set_toast(self.lang.toast_no_best(self.active_tab.as_region()), true);
            }
        }
    }

    // 清除当前页签对应区域的 User 级 PAT：删除注册表值放入后台任务，完成后经 TokenCleared 回主线程。
    pub(super) fn clear_current_region(&mut self) {
        let region = self.active_tab.as_region();
        self.token_request_id += 1;
        let request_id = self.token_request_id;
        self.pending_clear = Some((request_id, region));
        let scope = RegionScope::from_region(region);
        let tx = self.tx.clone();
        tokio::task::spawn_blocking(move || {
            let result =
                delete_user_persistent_token_for(scope).map_err(|err| format!("{err:#}"));
            let _ = tx.send(TuiMessage::TokenCleared { request_id, result });
        });
    }

    pub(super) fn apply_token_cleared(&mut self, request_id: u64, result: Result<bool, String>) -> bool {
        if self.pending_clear.as_ref().map(|(id, _)| *id) != Some(request_id) {
            return false;
        }
        let Some((_, region)) = self.pending_clear.take() else {
            return false;
        };
        match result {
            Ok(notify) => {
                if notify {
                    notify_env_change_in_background();
                }
                self.user_token_edits[usize::from(region == Region::China)] = true;
                self.user_tokens.set_for_region(region, None);
                self.update_active_flags();
                self.set_toast(self.lang.toast_cleared(region), false);
            }
            Err(e) => {
                self.set_toast(format!("Failed to clear env token: {e}"), true);
            }
        }
        true
    }

    // 在事件线程外读取系统剪贴板，结果经 ClipboardLoaded 消息回填对应弹窗
    pub(super) fn request_clipboard_paste(&mut self, target: PasteTarget) {
        let tx = self.tx.clone();
        tokio::task::spawn_blocking(move || {
            let text = read_clipboard_text();
            let _ = tx.send(TuiMessage::ClipboardLoaded { target, text });
        });
    }

    // 剪贴板结果只回填到发起请求的同类型弹窗；弹窗已切换或关闭时静默丢弃
    pub(super) fn apply_clipboard_paste(&mut self, target: PasteTarget, text: Option<String>) -> bool {
        let Some(text) = text else {
            return false;
        };
        let same_modal = matches!(
            (target, &self.modal),
            (PasteTarget::Add, Modal::Add(_))
                | (PasteTarget::Import, Modal::Import(_))
                | (PasteTarget::RunDir, Modal::RunDir(_))
        );
        if !same_modal {
            return false;
        }
        match target {
            PasteTarget::Add => self.handle_add_modal_paste(&text),
            PasteTarget::Import => self.handle_import_paste(&text),
            PasteTarget::RunDir => self.handle_run_dir_modal_paste(&text),
        }
        true
    }

    // 循环切换排序方式并保持两个页签当前高亮账号不变
    pub(super) fn cycle_sort(&mut self) {
        self.sort_by = self.sort_by.next();
        self.sort_pending = true;
        self.set_toast(self.lang.toast_sorted(self.sort_by), false);
    }

    // 实时切换中英文界面并立即持久化到配置文件
    pub(super) fn toggle_language(&mut self) {
        self.lang = self.lang.toggle();
        self.config.settings.language = self.lang;
        self.update_hotkeys();
        self.queue_config_save();
        self.set_toast(self.lang.toast_lang_toggled(), false);
    }

    // 派发非阻塞后台版本检查任务（自动启动检测静默降级，手动按 `u` 检查则实时反馈结果）
    pub(super) fn spawn_update_check(&mut self, manual: bool) {
        if self.checking_update {
            if manual {
                self.manual_update_pending = true;
                self.set_toast(self.lang.toast_checking_update(), false);
            }
            return;
        }
        self.checking_update = true;
        self.manual_update_pending = manual;
        if manual {
            self.set_toast(self.lang.toast_checking_update(), false);
        }

        let tx = self.tx.clone();
        let timeout_secs = self.config.settings.timeout_secs;
        let proxy = self.config.settings.proxy.clone();
        let proxy_revision = self.proxy_revision;
        let mut proxy_changed = self.proxy_changed.subscribe();
        tokio::spawn(async move {
            let check = async {
                if manual {
                    check_update(None, timeout_secs, &proxy)
                        .await
                        .map(|res| {
                            res.has_update.then(|| UpdateCheckCache {
                                checked_at: Utc::now(),
                                latest_tag: res.release.tag_name,
                                latest_version: res.release.version,
                                html_url: res.release.html_url,
                            })
                        })
                        .map_err(|err| err.to_string())
                } else {
                    Ok(check_for_update_background(timeout_secs, false, &proxy).await)
                }
            };
            let result = tokio::select! {
                biased;
                _ = proxy_changed.changed() => return,
                result = check => result,
            };
            let _ = tx.send(TuiMessage::UpdateChecked {
                proxy_revision,
                result,
                manual,
            });
        });
    }

    pub(super) fn open_update_prompt(&mut self) -> bool {
        if !matches!(self.modal, Modal::None) {
            return false;
        }
        let Some(update) = &self.available_update else {
            return false;
        };
        self.modal = Modal::ConfirmUpdate {
            tag: update.latest_tag.clone(),
            focus: UpdateFocus::Confirm,
        };
        self.update_prompt_pending = false;
        true
    }

    pub(super) fn show_pending_update_prompt(&mut self) -> bool {
        self.update_prompt_pending && self.open_update_prompt()
    }

    // 记录后台检测结果，等待当前弹窗关闭后再询问是否更新。
    pub(super) fn apply_update_check(
        &mut self,
        result: std::result::Result<Option<UpdateCheckCache>, String>,
        manual: bool,
    ) -> bool {
        self.checking_update = false;
        let manual = std::mem::take(&mut self.manual_update_pending) || manual;
        match result {
            Ok(Some(cache)) => {
                let tag = cache.latest_tag.clone();
                self.update_prompt_pending |= manual
                    || self
                        .available_update
                        .as_ref()
                        .is_none_or(|previous| previous.latest_tag != tag);
                self.available_update = Some(cache);
                self.set_toast(self.lang.toast_update_available(&tag), false);
                true
            }
            Ok(None) => {
                self.update_prompt_pending = false;
                let cleared = self.available_update.take().is_some();
                if manual {
                    self.set_toast(self.lang.toast_up_to_date(CURRENT_VERSION), false);
                }
                manual || cleared
            }
            Err(err) => {
                if manual {
                    self.set_toast(self.lang.toast_update_check_failed(&err), true);
                }
                manual
            }
        }
    }

    // 处理“确认删除”弹窗内的按键输入
    pub(super) fn handle_delete_modal_key(&mut self, key: crossterm::event::KeyEvent) {
        let Modal::ConfirmDelete { ref name } = self.modal else {
            return;
        };
        let target_name = name.clone();
        match key.code {
            crossterm::event::KeyCode::Char('y')
            | crossterm::event::KeyCode::Char('Y')
            | crossterm::event::KeyCode::Enter => {
                self.modal = Modal::None;
                if let Err(err) = remove_account(&mut self.config, &target_name) {
                    self.set_toast(format!("Delete failed: {err}"), true);
                    return;
                }
                self.queue_config_save();
                let selections = [
                    self.selected_name_for(RegionTab::Global),
                    self.selected_name_for(RegionTab::China),
                ];
                self.snapshots.retain(|s| s.account.name != target_name);
                (self.global_indices, self.china_indices) =
                    Self::partition_indices(&self.snapshots, &self.query, self.filter);
                self.restore_all_selections(selections[0].as_deref(), selections[1].as_deref());
                self.set_toast(self.lang.toast_deleted(&target_name), false);
            }
            crossterm::event::KeyCode::Char('n')
            | crossterm::event::KeyCode::Char('N')
            | crossterm::event::KeyCode::Esc => {
                self.modal = Modal::None;
                self.set_toast(self.lang.toast_delete_cancelled(), false);
            }
            _ => {}
        }
    }

    // 新增账号后把记录推入快照列表并触发后台刷新
    pub(super) fn commit_added_account(&mut self, record: AccountRecord) {
        let target_tab = RegionTab::from_region(record.effective_region());
        self.set_active_tab(target_tab);

        let mut snap = AccountSnapshot::from_record(
            record.clone(),
            &self.process_tokens,
            &self.user_tokens,
        );
        snap.state = FetchState::Loading;
        let index = self.snapshots.len();
        self.snapshots.push(snap);
        let indices = match target_tab {
            RegionTab::Global => &mut self.global_indices,
            RegionTab::China => &mut self.china_indices,
        };
        indices.push(index);
        let row = indices.len() - 1;
        self.table_state_for_mut(target_tab).select(Some(row));
        self.sort_pending = true;
        self.modal = Modal::None;
        self.set_toast(self.lang.toast_added(&record.name), false);
        self.spawn_refresh_for(record);
    }

    // 保存新增账号（供 `modal_add` 复用的持久化入口）
    pub(super) fn try_save_new_account(
        &mut self,
        record: AccountRecord,
    ) -> std::result::Result<(), String> {
        add_account(&mut self.config, record, false).map_err(|e| e.to_string())?;
        self.queue_config_save();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::tests::{account, test_app};

    #[tokio::test]
    async fn marked_actions_follow_names_and_require_confirmation() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let mut a = account("a", Region::Global);
        a.record_usage(
            crate::api::parse_quota_usage(&serde_json::json!({"userQuota":{"total":100}})).unwrap(),
            Utc::now(),
        );
        let (mut app, _) = test_app(vec![
            a,
            account("b", Region::Global),
            account("c", Region::Global),
        ]);
        app.saver = ConfigSaver::with_writer(app.tx.clone(), |_| Ok(()));
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.toggle_mark();
        app.move_selection(1);
        app.toggle_mark();
        let names = app.marked.clone();
        assert!(names.contains("a"));
        app.cycle_sort();
        app.finish_data_batch();
        assert_eq!(names, app.marked);
        app.open_batch(false);
        app.handle_batch_key(key(KeyCode::Enter));
        assert_eq!(app.config.accounts.len(), 3);
        app.handle_batch_key(key(KeyCode::Esc));
        app.open_batch(true);
        app.handle_batch_key(key(KeyCode::Char('y')));
        assert_eq!(app.tab_count(RegionTab::China), 2);
        assert_eq!(app.tab_count(RegionTab::Global), 1);
        for a in &app.config.accounts {
            assert_eq!(a.region == Region::China, names.contains(&a.name));
            assert!(a.history.is_empty() && a.cached_quota.is_none());
        }
        app.set_active_tab(RegionTab::China);
        app.toggle_mark();
        app.move_selection(1);
        app.toggle_mark();
        app.open_batch(false);
        app.handle_batch_key(key(KeyCode::Char('y')));
        assert_eq!(app.snapshots.len(), 1);
        assert_eq!(app.config.accounts.len(), 1);
        assert!(!names.contains(&app.config.accounts[0].name));
        assert!(app.selected_snapshot().is_none());
        app.saver.flush().await.unwrap();
    }

    #[tokio::test]
    async fn marks_clear_on_scope_change_and_partial_refresh_is_isolated() {
        let (mut app, _) = test_app(vec![
            account("a", Region::Global),
            account("b", Region::Global),
        ]);
        app.toggle_mark();
        app.set_active_tab(RegionTab::China);
        assert!(app.marked.is_empty());
        app.set_active_tab(RegionTab::Global);
        app.toggle_mark();
        app.query = "b".into();
        app.refilter();
        assert!(app.marked.is_empty());
        app.toggle_mark();
        app.config.settings.auto_switch = true;
        app.refresh_marked();
        assert_eq!(app.in_flight, 1);
        assert!(app.auto_check.is_none());
        assert!(app
            .snapshots
            .iter()
            .all(|s| matches!(s.state, FetchState::Loading) == (s.account.name == "b")));
        app.toggle_mark();
        app.open_batch(false);
        assert!(matches!(app.modal, Modal::None));
    }

    #[tokio::test]
    async fn auto_switch_requires_fresh_exhaustion_and_same_region() {
        let (mut app, _) = test_app(vec![
            account("a", Region::Global),
            account("b", Region::Global),
            account("c", Region::China),
        ]);
        app.process_tokens = EnvTokenSet::default();
        for s in &mut app.snapshots {
            if s.account.name == "a" {
                app.user_tokens.global = Some(s.account.key.clone());
            }
            let remaining = match s.account.name.as_str() {
                "a" => 0,
                "b" => 10,
                _ => 100,
            };
            s.account.cached_quota=Some(crate::api::parse_quota_usage(&serde_json::json!({"userQuota":{"total":100,"remaining":remaining},"addOnQuota":{"total":10,"remaining":1}})).unwrap());
            s.state = FetchState::Ok;
        }
        app.update_active_flags();
        assert!(app.auto_candidate().is_none());
        let i = app
            .snapshots
            .iter()
            .position(|s| s.account.name == "a")
            .unwrap();
        app.snapshots[i]
            .account
            .cached_quota
            .as_mut()
            .unwrap()
            .addon = None;
        assert_eq!(app.auto_candidate().unwrap().account.name, "b");
        app.snapshots[i].state = FetchState::Err("timeout".into());
        assert!(app.auto_candidate().is_none());
        app.snapshots[i].state = FetchState::Ok;
        app.process_tokens.global = Some("override".into());
        assert!(app.auto_candidate().is_none());
    }

    #[tokio::test]
    async fn renewal_and_refresh_settings() {
        let mut a = account("a", Region::Global);
        let key = a.key.clone();
        let mut quota = crate::api::parse_quota_usage(
            &serde_json::json!({"userQuota":{"total":100,"remaining":1},"expiresAt":1794240000}),
        )
        .unwrap();
        a.cached_quota = Some(quota.clone());
        let (mut app, _) = test_app(vec![a]);
        assert!(!app.config.settings.auto_switch);
        app.schedule_refresh();
        assert!(app.next_refresh.unwrap() > Instant::now() + std::time::Duration::from_secs(290));
        app.config.settings.refresh_secs = 0;
        app.schedule_refresh();
        assert!(app.next_refresh.is_none());
        quota.expires_at = quota.expires_at.map(|d| d + chrono::Duration::days(30));
        quota.plan.as_mut().unwrap().used = 0.0;
        app.apply_update(
            "a",
            &key,
            AccountFetchResult {
                detected_region: None,
                outcome: Ok((quota.clone(), None)),
            },
        );
        assert!(app.snapshots[0].cycle_reset);
        app.apply_update(
            "a",
            &key,
            AccountFetchResult {
                detected_region: None,
                outcome: Ok((quota, None)),
            },
        );
        assert!(!app.snapshots[0].cycle_reset);
    }

    #[tokio::test]
    async fn import_file_picker_preserves_input_on_cancel_and_waits_for_confirmation() {
        let (mut app, mut messages) = test_app(vec![]);
        app.modal = Modal::Import(ImportModalState::default());
        app.handle_import_paste("previous.csv");
        let Modal::Import(state) = &mut app.modal else {
            panic!("expected import dialog");
        };
        state.picking = true;
        app.import_request_id = 2;
        assert!(!app.apply_import_file_pick(1, Ok(Some(PathBuf::from("stale.txt")))));
        assert!(app.apply_import_file_pick(2, Ok(None)));
        let Modal::Import(state) = &mut app.modal else {
            panic!("expected import dialog after cancellation");
        };
        assert_eq!(state.file_path(), PathBuf::from("previous.csv"));
        assert!(state.accepts_input());

        state.picking = true;
        app.import_request_id = 3;
        let file = PathBuf::from("带空格的 账号.json");
        assert!(app.apply_import_file_pick(3, Ok(Some(file.clone()))));
        let Modal::Import(state) = &app.modal else {
            panic!("expected import dialog after file selection");
        };
        assert_eq!(state.file_path(), file);
        assert!(state.accepts_input());
        assert!(messages.try_recv().is_err());
        assert!(app.config.accounts.is_empty());
    }

    #[tokio::test]
    async fn clipboard_result_lands_only_in_the_modal_that_requested_it() {
        let (mut app, _) = test_app(vec![]);
        app.modal = Modal::Add(AddModalState::default());
        // 空剪贴板与跨弹窗的迟到结果都被丢弃
        assert!(!app.apply_clipboard_paste(PasteTarget::Add, None));
        assert!(!app.apply_clipboard_paste(PasteTarget::Import, Some("stale".into())));
        assert!(app.apply_clipboard_paste(PasteTarget::Add, Some(" pt-ab\r\n".into())));
        let Modal::Add(state) = &app.modal else {
            panic!("expected add dialog")
        };
        assert_eq!(state.name, "pt-ab");

        // 弹窗关闭后迟到结果不再注入主界面
        app.modal = Modal::None;
        assert!(!app.apply_clipboard_paste(PasteTarget::Add, Some("late".into())));
    }

    #[tokio::test]
    async fn obsolete_token_write_results_cannot_replace_pending_state() {
        let (mut app, _) = test_app(vec![]);
        // 无等待中的请求时直接忽略
        assert!(!app.apply_token_switched(1, Ok(())));
        assert!(!app.apply_token_cleared(1, Ok(true)));

        app.token_request_id = 2;
        app.pending_switch = Some(PendingTokenSwitch {
            request_id: 2,
            name: "old".into(),
            key: "synthetic-old".into(),
            region: Region::Global,
            best_credits: None,
        });
        // 过期 id 的结果被丢弃且不打扰当前等待项
        assert!(!app.apply_token_switched(1, Err("stale failure".into())));
        assert!(app.pending_switch.is_some());
        assert!(app.toast.is_none());

        app.pending_clear = Some((3, Region::China));
        assert!(!app.apply_token_cleared(2, Ok(true)));
        assert!(app.pending_clear.is_some());
    }

    #[tokio::test]
    async fn one_data_batch_repartitions_tabs_and_restores_selected_aliases() {
        let alpha = account("Alpha", Region::Global);
        let moving = account("Bravo", Region::Auto);
        let selected = account("Charlie", Region::Global);
        let china = account("China", Region::China);
        let (mut app, _) = test_app(vec![selected.clone(), alpha.clone(), moving.clone(), china]);
        let (tx, _) = mpsc::unbounded_channel();
        app.saver = ConfigSaver::with_writer(tx, |_| Ok(()));
        app.move_selection(2);
        assert_eq!(app.selected_name().as_deref(), Some("Charlie"));
        app.in_flight = 2;
        app.apply_update(
            &alpha.name,
            &alpha.key,
            AccountFetchResult {
                detected_region: None,
                outcome: Err("synthetic response".to_owned()),
            },
        );
        app.apply_update(
            &moving.name,
            &moving.key,
            AccountFetchResult {
                detected_region: Some(Region::China),
                outcome: Err("synthetic response".to_owned()),
            },
        );
        app.cycle_sort();
        assert_eq!(
            app.tab_count(RegionTab::Global),
            3,
            "indices stay stable while data arrives"
        );
        assert!(app.finish_data_batch());
        assert!(!app.finish_data_batch());
        assert_eq!(app.tab_count(RegionTab::Global), 2);
        assert_eq!(app.selected_name().as_deref(), Some("Charlie"));
        app.set_active_tab(RegionTab::China);
        assert_eq!(app.tab_count(RegionTab::China), 2);
        assert_eq!(app.selected_name().as_deref(), Some("China"));
        app.move_selection(1);
        assert_eq!(app.selected_name().as_deref(), Some("Bravo"));
        app.set_active_tab(RegionTab::Global);
        assert_eq!(app.selected_name().as_deref(), Some("Charlie"));
        app.saver.flush().await.unwrap();
    }

    #[tokio::test]
    async fn cli_bin_and_hotkey_caches_ignore_obsolete_resolutions() {
        let (mut app, mut rx) = test_app(vec![]);
        assert_eq!(app.active_cli_bin(), "qodercli");
        app.config.settings.cli_bin = "first-global".into();
        app.config.settings.cn_cli_bin = Some("first-cn".into());
        app.refresh_cli_bins();
        let old_revision = app.cli_bin_revisions[0];
        app.config.settings.cli_bin = "next-global".into();
        app.refresh_cli_bins();
        assert!(!app.apply_cli_bin(RegionTab::Global, old_revision, "stale-global".into()));
        app.refresh_cli_bins();
        assert_eq!(app.cli_bin_revisions, [old_revision + 1, old_revision]);
        assert_eq!(app.active_cli_bin(), "next-global");
        assert!(app.hotkeys.contains("next-global"));
        app.set_active_tab(RegionTab::China);
        assert_eq!(app.active_cli_bin(), "first-cn");
        assert!(app.hotkeys.contains("first-cn"));
        for _ in 0..3 {
            let message = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
                .await
                .unwrap()
                .unwrap();
            let TuiMessage::CliBinResolved { tab, revision, bin } = message else {
                panic!("expected CLI resolution");
            };
            assert!(!app.apply_cli_bin(tab, revision, bin));
        }
    }

    #[tokio::test]
    async fn old_save_failures_and_registry_reads_cannot_replace_new_state() {
        let (mut app, _) = test_app(vec![]);
        let (tx, _) = mpsc::unbounded_channel();
        app.saver = ConfigSaver::with_writer(tx, |_| Ok(()));
        app.config.settings.cli_bin = "fixture-global".into();
        app.config.settings.cn_cli_bin = Some("fixture-cn".into());
        app.toggle_language();
        app.toggle_language();
        assert!(!app.apply_save_failure(1, "old failure"));
        assert!(!app.toast.as_ref().unwrap().1);
        assert!(app.apply_save_failure(2, "latest failure"));
        assert!(app.toast.as_ref().unwrap().1);

        app.user_token_edits[0] = true;
        let mut old_tokens = EnvTokenSet::default();
        old_tokens.set_for_region(Region::Global, Some("synthetic-stale".into()));
        old_tokens.set_for_region(Region::China, Some("synthetic-current".into()));
        assert!(app.apply_user_tokens(old_tokens));
        assert_eq!(app.user_tokens.for_region(Region::Global), None);
        assert_eq!(
            app.user_tokens.for_region(Region::China),
            Some("synthetic-current")
        );
        app.saver.flush().await.unwrap();
    }

    #[tokio::test]
    async fn refresh_all_caps_real_loopback_account_requests() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Condvar, Mutex};
        use std::time::Duration;

        let limit = MAX_CONCURRENT_ACCOUNT_FETCHES;
        let account_count = limit * 2;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let accounts = (0..account_count)
            .map(|index| {
                let mut record = account(&index.to_string(), Region::Global);
                record.key = format!("jt-fixture-{index}");
                record.base_url = Some(endpoint.clone());
                record
            })
            .collect();
        let (mut app, mut rx) = test_app(accounts);
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let in_flight = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let (seen_tx, mut seen) = mpsc::unbounded_channel();
        let server = {
            let gate = Arc::clone(&gate);
            let peak = Arc::clone(&peak);
            std::thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(8);
                std::thread::scope(|workers| {
                    for _ in 0..account_count * 2 {
                        let mut stream = loop {
                            match listener.accept() {
                                Ok((stream, _)) => break stream,
                                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                                    assert!(Instant::now() < deadline, "loopback request timeout");
                                    std::thread::sleep(Duration::from_millis(2));
                                }
                                Err(err) => panic!("loopback accept error: {err}"),
                            }
                        };
                        let (seen, gate, active, peak) = (&seen_tx, &gate, &in_flight, &peak);
                        workers.spawn(move || {
                            stream.set_nonblocking(false).unwrap();
                            stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                            let mut lines = BufReader::new(&stream).lines();
                            let request = lines.next().unwrap().unwrap();
                            for line in lines {
                                if line.unwrap().is_empty() {
                                    break;
                                }
                            }
                            if request.contains("/quota/usage ") {
                                let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                                peak.fetch_max(now, Ordering::SeqCst);
                                let _ = seen.send(());
                                let (open, wake) = &**gate;
                                let _guard = wake.wait_timeout_while(
                                    open.lock().unwrap(), Duration::from_secs(3), |open| !*open,
                                ).unwrap();
                                active.fetch_sub(1, Ordering::SeqCst);
                            }
                            let body = r#"{"data":{"userType":"fixture","userQuota":{"total":100,"used":30}}}"#;
                            write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                        });
                    }
                });
            })
        };
        app.refresh_all();
        for _ in 0..limit {
            tokio::time::timeout(Duration::from_secs(2), seen.recv())
                .await
                .unwrap()
                .unwrap();
        }
        let extra = tokio::time::timeout(Duration::from_millis(60), seen.recv()).await;
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
        assert!(
            extra.is_err(),
            "more accounts started while each permit was held"
        );
        for _ in 0..account_count {
            let message = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .unwrap()
                .unwrap();
            let TuiMessage::AccountUpdated { result, .. } = message else {
                panic!("expected an account update");
            };
            assert!(result.outcome.is_ok());
        }
        server.join().unwrap();
        assert_eq!(peak.load(Ordering::SeqCst), limit);
    }

    fn sample_account(name: &str, region: Region, detected: Option<Region>) -> AccountRecord {
        AccountRecord {
            name: name.to_string(),
            key: format!("key-{name}"),
            region,
            detected_region: detected,
            base_url: None,
            note: None,
            added_at: Utc::now(),
            cached_profile: None,
            cached_quota: None,
            history: Vec::new(),
            last_checked_at: None,
        }
    }

    #[test]
    fn region_tab_partitions_global_auto_and_china_accounts() {
        let glb = sample_account("g1", Region::Global, None);
        let cn = sample_account("c1", Region::China, None);
        let auto_unresolved = sample_account("a1", Region::Auto, None);
        let auto_detected_cn = sample_account("a2", Region::Auto, Some(Region::China));

        assert!(RegionTab::Global.matches_account(&glb));
        assert!(!RegionTab::China.matches_account(&glb));

        assert!(RegionTab::China.matches_account(&cn));
        assert!(!RegionTab::Global.matches_account(&cn));

        assert!(RegionTab::Global.matches_account(&auto_unresolved));
        assert!(!RegionTab::China.matches_account(&auto_unresolved));

        assert!(RegionTab::China.matches_account(&auto_detected_cn));
        assert!(!RegionTab::Global.matches_account(&auto_detected_cn));
    }

    #[test]
    fn region_tab_toggle_and_from_region_work() {
        assert_eq!(RegionTab::from_region(Region::China), RegionTab::China);
        assert_eq!(RegionTab::from_region(Region::Global), RegionTab::Global);
        assert_eq!(RegionTab::from_region(Region::Auto), RegionTab::Global);

        assert_eq!(RegionTab::Global.toggle(), RegionTab::China);
        assert_eq!(RegionTab::China.toggle(), RegionTab::Global);
    }

    /// P2-9 回归：未探测出区域的 Auto 账号必须被识别为「未解析」，
    /// 否则按 Enter / `b` 会把它按国际版写入 `QODER_PERSONAL_ACCESS_TOKEN`。
    #[test]
    fn unresolved_auto_accounts_are_detected_before_blind_write() {
        // Auto 且尚未探测到区域 -> 未解析（盲写会落到国际版变量）
        let unresolved = sample_account("a1", Region::Auto, None);
        assert!(TuiApp::is_region_unresolved(&unresolved));
        // 这正是危险点：effective_region() 会回退成 Auto，而 Auto 映射到国际版变量
        assert_eq!(unresolved.effective_region(), Region::Auto);

        // 已探测出真实区域 -> 可安全切换
        let detected_cn = sample_account("a2", Region::Auto, Some(Region::China));
        assert!(!TuiApp::is_region_unresolved(&detected_cn));

        let detected_glb = sample_account("a3", Region::Auto, Some(Region::Global));
        assert!(!TuiApp::is_region_unresolved(&detected_glb));

        // 显式指定区域 -> 不受探测影响
        assert!(!TuiApp::is_region_unresolved(&sample_account(
            "g1",
            Region::Global,
            None
        )));
        assert!(!TuiApp::is_region_unresolved(&sample_account(
            "c1",
            Region::China,
            None
        )));

        // 自定义 base_url 视为已明确归属
        let mut custom = sample_account("a4", Region::Auto, None);
        custom.base_url = Some("https://openapi.qoder.com.cn".to_string());
        assert!(!TuiApp::is_region_unresolved(&custom));

        // 空白 base_url 仍视为未解析
        let mut blank = sample_account("a5", Region::Auto, None);
        blank.base_url = Some("   ".to_string());
        assert!(TuiApp::is_region_unresolved(&blank));
    }

    #[tokio::test]
    async fn manual_update_check_during_inflight_background_check_surfaces_feedback() {
        let (mut app, _) = test_app(vec![]);
        app.checking_update = true;
        app.spawn_update_check(true);

        assert_eq!(
            app.toast.as_ref().map(|(msg, is_err, _)| (msg.as_str(), *is_err)),
            Some((app.lang.toast_checking_update(), false))
        );

        let dirty = app.apply_update_check(Ok(None), false);
        assert!(dirty);
        assert_eq!(
            app.toast.as_ref().map(|(msg, is_err, _)| (msg.as_str(), *is_err)),
            Some((app.lang.toast_up_to_date(CURRENT_VERSION).as_str(), false))
        );
    }
}

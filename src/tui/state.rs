//! TUI 应用运行时状态、区域页签与后台消息定义模块。

use std::path::PathBuf;
use std::time::Instant;

use chrono::Utc;
use ratatui::style::Color;
use ratatui::widgets::TableState;
use tokio::sync::mpsc;

use crate::api::{AccountFetchResult, QoderClient};
use crate::env_switch::{
    clear_user_persistent_token_for, read_process_tokens, read_user_persistent_tokens,
    set_user_persistent_token_for,
};
use crate::format::format_credits;
use crate::i18n::Language;
use crate::models::{
    pick_best_account, sort_snapshots, AccountRecord, AccountSnapshot, AppConfig, EnvTokenSet,
    FetchState, Region, RegionScope, SortBy,
};
use crate::store::{add_account, remove_account, save_config};
use crate::updater::{
    cached_available_update, check_for_update_background, check_update, UpdateCheckCache,
    CURRENT_VERSION,
};

use super::modal_add::AddModalState;
use super::modal_run_dir::RunDirModalState;
use super::TuiExitAction;

// 后台异步任务向 TUI 主事件循环发送的更新消息
#[derive(Debug)]
pub(super) enum TuiMessage {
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

// TUI 主面板顶部的区域页签（隔离 Qoder 国际版与 Qoder CN 国内版）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RegionTab {
    Global,
    China,
}

impl RegionTab {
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

    pub(super) fn accent_color(self) -> Color {
        match self {
            RegionTab::Global => Color::Cyan,
            RegionTab::China => Color::Magenta,
        }
    }
}

// 当前激活的居中弹窗类型
#[derive(Debug, Clone)]
pub(super) enum Modal {
    None,
    Add(AddModalState),
    ConfirmDelete { name: String },
    RunDir(Box<RunDirModalState>),
}

// TUI 应用核心运行时状态容器
pub(super) struct TuiApp {
    pub(super) config: AppConfig,
    pub(super) lang: Language,
    pub(super) snapshots: Vec<AccountSnapshot>,
    pub(super) active_tab: RegionTab,
    pub(super) global_table_state: TableState,
    pub(super) china_table_state: TableState,
    pub(super) sort_by: SortBy,
    pub(super) process_tokens: EnvTokenSet,
    pub(super) user_tokens: EnvTokenSet,
    pub(super) in_flight: usize,
    pub(super) spinner_idx: usize,
    pub(super) last_refresh: Option<String>,
    pub(super) toast: Option<(String, bool, Instant)>,
    pub(super) modal: Modal,
    pub(super) available_update: Option<UpdateCheckCache>,
    pub(super) checking_update: bool,
    pub(super) client: QoderClient,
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
        let user_tokens = read_user_persistent_tokens().unwrap_or_default();
        let mut snapshots: Vec<AccountSnapshot> = config
            .accounts
            .iter()
            .cloned()
            .map(|acc| AccountSnapshot::from_record(acc, &process_tokens, &user_tokens))
            .collect();

        sort_snapshots(&mut snapshots, SortBy::Remaining);

        let has_global = snapshots
            .iter()
            .any(|s| RegionTab::Global.matches_account(&s.account));
        let has_china = snapshots
            .iter()
            .any(|s| RegionTab::China.matches_account(&s.account));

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

        let available_update = cached_available_update();

        Self {
            config,
            lang,
            snapshots,
            active_tab,
            global_table_state,
            china_table_state,
            sort_by: SortBy::Remaining,
            process_tokens,
            user_tokens,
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
    pub(super) fn set_toast(&mut self, msg: impl Into<String>, is_error: bool) {
        self.toast = Some((msg.into(), is_error, Instant::now()));
    }

    pub(super) fn tab_indices(&self, tab: RegionTab) -> Vec<usize> {
        self.snapshots
            .iter()
            .enumerate()
            .filter_map(|(idx, s)| tab.matches_account(&s.account).then_some(idx))
            .collect()
    }

    pub(super) fn active_indices(&self) -> Vec<usize> {
        self.tab_indices(self.active_tab)
    }

    pub(super) fn tab_count(&self, tab: RegionTab) -> usize {
        self.snapshots
            .iter()
            .filter(|s| tab.matches_account(&s.account))
            .count()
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

    pub(super) fn active_cli_bin(&self) -> String {
        crate::runner::resolve_cli_bin(&self.config.settings, self.active_tab.as_region())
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
        let indices = self.tab_indices(tab);
        if indices.is_empty() {
            self.table_state_for_mut(tab).select(None);
            return;
        }
        if let Some(name) = preferred_name {
            if let Some(row) = indices
                .iter()
                .position(|&idx| self.snapshots[idx].account.name == name)
            {
                self.table_state_for_mut(tab).select(Some(row));
                return;
            }
        }
        let current = self.table_state_for(tab).selected().unwrap_or(0);
        self.table_state_for_mut(tab)
            .select(Some(current.min(indices.len() - 1)));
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
        self.active_tab = tab;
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

    // 触发所有已配置账号的并发刷新
    pub(super) fn refresh_all(&mut self) {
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
    pub(super) fn spawn_refresh_for(&mut self, account: &AccountRecord) {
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
    pub(super) fn apply_update(&mut self, name: &str, key: &str, res: AccountFetchResult) {
        self.in_flight = self.in_flight.saturating_sub(1);
        let sel_glb = self.selected_name_for(RegionTab::Global);
        let sel_cn = self.selected_name_for(RegionTab::China);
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

        self.update_active_flags();
        sort_snapshots(&mut self.snapshots, self.sort_by);
        self.restore_all_selections(sel_glb.as_deref(), sel_cn.as_deref());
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
        self.modal = Modal::None;
        true
    }

    // 按账号所属区域切换对应的全局 User 级 PAT 并刷新列表激活指示
    pub(super) fn switch_to_account(&mut self, name: &str, key: &str, region: Region) {
        match set_user_persistent_token_for(region, key) {
            Ok(()) => {
                self.user_tokens.set_for_region(region, Some(key.to_string()));
                self.update_active_flags();
                let has_override = self
                    .process_tokens
                    .for_region(region)
                    .is_some_and(|p| p != key);
                self.set_toast(
                    self.lang
                        .toast_switched(name, region.env_token_key(), has_override),
                    false,
                );
            }
            Err(e) => {
                self.set_toast(format!("Failed to switch key: {e}"), true);
            }
        }
    }

    // 尝试切换到指定账号；若区域尚未探测完成则阻止盲写并触发该账号刷新。
    pub(super) fn try_switch_selected(&mut self, account: &AccountRecord) {
        if Self::is_region_unresolved(account) {
            self.set_toast(self.lang.toast_region_unresolved(&account.name), true);
            self.spawn_refresh_for(account);
            return;
        }
        self.switch_to_account(
            &account.name,
            &account.key,
            account.effective_region(),
        );
    }

    // 选出当前页签下健康且剩余积分最多的账号并切换
    pub(super) fn switch_best(&mut self) {
        // 择优时跳过尚未解析出真实区域的 Auto 账号，避免把 CN 账号写进国际版变量
        let tab_snaps: Vec<AccountSnapshot> = self
            .active_indices()
            .into_iter()
            .map(|idx| self.snapshots[idx].clone())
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
                self.switch_to_account(&name, &key, region);
                self.set_toast(
                    self.lang.toast_switched_best(
                        &name,
                        region.env_token_key(),
                        &format_credits(rem),
                    ),
                    false,
                );
            }
            None => {
                self.set_toast(self.lang.toast_no_best(self.active_tab.as_region()), true);
            }
        }
    }

    // 清除当前页签对应区域的 User 级 PAT，恢复回退到本地浏览器登录认证
    pub(super) fn clear_current_region(&mut self) {
        let region = self.active_tab.as_region();
        match clear_user_persistent_token_for(RegionScope::from_region(region)) {
            Ok(()) => {
                self.user_tokens.set_for_region(region, None);
                self.update_active_flags();
                self.set_toast(self.lang.toast_cleared(region), false);
            }
            Err(e) => {
                self.set_toast(format!("Failed to clear env token: {e}"), true);
            }
        }
    }

    // 循环切换排序方式并保持两个页签当前高亮账号不变
    pub(super) fn cycle_sort(&mut self) {
        let sel_glb = self.selected_name_for(RegionTab::Global);
        let sel_cn = self.selected_name_for(RegionTab::China);
        self.sort_by = self.sort_by.next();
        sort_snapshots(&mut self.snapshots, self.sort_by);
        self.restore_all_selections(sel_glb.as_deref(), sel_cn.as_deref());
        self.set_toast(self.lang.toast_sorted(self.sort_by), false);
    }

    // 实时切换中英文界面并立即持久化到配置文件
    pub(super) fn toggle_language(&mut self) {
        self.lang = self.lang.toggle();
        self.config.settings.language = self.lang;
        let _ = save_config(&self.config);
        self.set_toast(self.lang.toast_lang_toggled(), false);
    }

    // 派发非阻塞后台版本检查任务（自动启动检测静默降级，手动按 `u` 检查则实时反馈结果）
    pub(super) fn spawn_update_check(&mut self, manual: bool) {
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
    pub(super) fn apply_update_check(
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
                let _ = save_config(&self.config);
                self.snapshots.retain(|s| s.account.name != target_name);
                self.restore_all_selections(None, None);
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
        self.active_tab = target_tab;

        let mut snap = AccountSnapshot::from_record(
            record.clone(),
            &self.process_tokens,
            &self.user_tokens,
        );
        snap.state = FetchState::Loading;
        self.snapshots.push(snap);
        sort_snapshots(&mut self.snapshots, self.sort_by);
        match target_tab {
            RegionTab::Global => self.restore_all_selections(Some(&record.name), None),
            RegionTab::China => self.restore_all_selections(None, Some(&record.name)),
        }
        self.modal = Modal::None;
        self.spawn_refresh_for(&record);
        self.set_toast(self.lang.toast_added(&record.name), false);
    }

    // 校验目标目录并返回退出 TUI 启动动作；`recent_dirs` 由外层真正成功 spawn CLI 后再写入，避免失败路径污染历史
    pub(super) fn confirm_run_dir(&mut self, raw: &str) -> Option<TuiExitAction> {
        let validated = match crate::runner::validate_working_dir(raw) {
            Ok(dir) => dir,
            Err(err) => {
                if let Modal::RunDir(ref mut state) = self.modal {
                    state.error = Some(err.to_string());
                }
                return None;
            }
        };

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

    // 保存新增账号（供 `modal_add` 复用的持久化入口）
    pub(super) fn try_save_new_account(
        &mut self,
        record: AccountRecord,
    ) -> std::result::Result<(), String> {
        add_account(&mut self.config, record, false).map_err(|e| e.to_string())?;
        save_config(&self.config).map_err(|e| format!("Failed saving config: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}

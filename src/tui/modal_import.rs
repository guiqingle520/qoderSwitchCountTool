//! Batch account import from a local file.

use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Wrap};
use ratatui::Frame;
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;

use crate::api::QoderClient;
use crate::i18n::Language;
use crate::models::{AccountRecord, AppConfig, Region};
use crate::runner::normalize_dir_input;
use crate::store::{parse_import_content, stage_import_accounts};

use super::paste::sanitize_pasted_path;
use super::render::display_width;
use super::state::{Modal, PasteTarget, TuiApp, TuiMessage};
use super::theme::centered_rect_clamped;

const IMPORT_TEMPLATE_NAME: &str = "qsw-import-template.txt";
const IMPORT_TEMPLATE: &str = include_str!("../../assets/qsw-import-template.txt");

fn write_import_template(dir: &Path) -> io::Result<PathBuf> {
    let path = dir.join(IMPORT_TEMPLATE_NAME);
    let mut file = File::create_new(&path)?;
    if let Err(error) = file.write_all(IMPORT_TEMPLATE.as_bytes()) {
        drop(file);
        let _ = std::fs::remove_file(&path);
        return Err(error);
    }
    Ok(path)
}

#[derive(Debug, Default)]
pub(super) struct ImportModalState {
    path: String,
    picked_file: Option<PathBuf>,
    pub(super) picking: bool,
    pub(super) task: Option<JoinHandle<()>>,
}

impl ImportModalState {
    pub(super) fn accepts_input(&self) -> bool {
        !self.picking && self.task.is_none()
    }

    pub(super) fn file_path(&self) -> PathBuf {
        self.picked_file
            .clone()
            .unwrap_or_else(|| normalize_dir_input(&self.path))
    }

    pub(super) fn fill_file_path(&mut self, file: PathBuf) {
        self.path = file.to_string_lossy().into_owned();
        self.picked_file = Some(file);
    }

    fn edit_path(&mut self) -> &mut String {
        self.picked_file = None;
        &mut self.path
    }
}

impl Drop for ImportModalState {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct ImportBatch {
    pub(super) verified: Vec<AccountRecord>,
    pub(super) skipped: usize,
    pub(super) failed: usize,
}

pub(super) async fn verify_import(
    file: PathBuf,
    config: AppConfig,
    default_region: Region,
    lang: Language,
    client: QoderClient,
    limiter: Arc<Semaphore>,
) -> Result<ImportBatch, String> {
    let (accounts, skipped) = tokio::task::spawn_blocking(move || {
        let content = std::fs::read_to_string(&file).map_err(|error| {
            let context = lang.cli_err_read_import_file(&file.display().to_string());
            format!("{context} ({error})")
        })?;
        let entries = parse_import_content(&content)
            .map_err(|_| lang.modal_import_invalid().to_owned())?;
        if entries.is_empty() {
            return Err(lang.cli_import_no_entries(&file.display().to_string()));
        }
        let mut skipped = 0;
        let accounts = stage_import_accounts(&config, entries, default_region, false, |_, _| {
            skipped += 1;
        });
        Ok((accounts, skipped))
    })
    .await
    .map_err(|error| error.to_string())??;

    let results = client.fetch_all_accounts_limited(&accounts, &limiter).await;
    let mut batch = ImportBatch {
        skipped,
        ..ImportBatch::default()
    };
    for (mut account, result) in accounts.into_iter().zip(results) {
        if result.apply_to_record(&mut account).is_ok() {
            batch.verified.push(account);
        } else {
            batch.failed += 1;
        }
    }
    Ok(batch)
}

impl TuiApp {
    pub(super) fn handle_import_key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Esc {
            self.close_active_modal();
            return;
        }

        let Modal::Import(state) = &mut self.modal else {
            return;
        };
        if !state.accepts_input() {
            return;
        }

        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('v' | 'V') => {
                    self.request_clipboard_paste(PasteTarget::Import);
                }
                KeyCode::Char('u' | 'U') => state.edit_path().clear(),
                KeyCode::Char('o' | 'O') => self.start_import_picker(),
                KeyCode::Char('s' | 'S') => self.spawn_template_save(),
                _ => {}
            }
            return;
        }

        match key.code {
            KeyCode::Char(ch) if !ch.is_control() => state.edit_path().push(ch),
            KeyCode::Backspace => {
                state.edit_path().pop();
            }
            KeyCode::Enter => {
                let path = state.file_path();
                if !path.as_os_str().is_empty() {
                    self.start_import(path);
                }
            }
            _ => {}
        }
    }

    pub(super) fn handle_import_paste(&mut self, text: &str) {
        if let Modal::Import(state) = &mut self.modal {
            if state.accepts_input() {
                *state.edit_path() = sanitize_pasted_path(text);
            }
        }
    }

    // Ctrl+S：在后台线程写入导入模板文件，避免磁盘 IO 阻塞事件线程（重名失败保留 AlreadyExists 语义）
    fn spawn_template_save(&mut self) {
        let tx = self.tx.clone();
        tokio::task::spawn_blocking(move || {
            let result = std::env::current_dir().and_then(|dir| write_import_template(&dir));
            let _ = tx.send(TuiMessage::ImportTemplateSaved { result });
        });
    }

    pub(super) fn apply_import_template_saved(
        &mut self,
        result: io::Result<PathBuf>,
    ) -> bool {
        match result {
            Ok(path) => self.set_toast(self.lang.modal_import_template_saved(&path), false),
            Err(error) => self.set_toast(
                self.lang.modal_import_template_error(IMPORT_TEMPLATE_NAME, &error),
                error.kind() != io::ErrorKind::AlreadyExists,
            ),
        }
        true
    }
}

pub(super) fn render_import_modal(
    f: &mut Frame,
    area: Rect,
    app: &TuiApp,
    state: &ImportModalState,
) {
    let lang = app.lang;
    let theme = app.theme;
    let accent = theme.region_accent(app.active_tab);
    let popup = centered_rect_clamped(54, 76, 64, 15, area);
    let title = Span::styled(
        format!(" {} ", lang.modal_import_title()),
        Style::default().fg(accent).add_modifier(Modifier::BOLD),
    );
    let block = theme.modal_block(Line::from(title), None, accent);
    let inner = block.inner(popup);
    f.render_widget(Clear, popup);
    f.render_widget(block, popup);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let label =
        Paragraph::new(lang.modal_import_path()).style(Style::default().fg(theme.text_secondary));
    f.render_widget(label, Rect::new(inner.x, inner.y, inner.width, 1));
    if inner.height < 2 {
        return;
    }

    let offset = display_width(&state.path).saturating_sub(usize::from(inner.width));
    let input = Paragraph::new(state.path.as_str())
        .style(Style::default().fg(theme.text_primary).bg(theme.bg_selected))
        .scroll((0, offset.min(u16::MAX as usize) as u16));
    f.render_widget(input, Rect::new(inner.x, inner.y + 1, inner.width, 1));
    if inner.height == 2 {
        return;
    }
    let mut details = if state.picking {
        vec![Line::raw(lang.modal_import_picking())]
    } else if state.task.is_some() {
        vec![Line::raw(lang.modal_import_busy())]
    } else {
        vec![
            Line::raw(lang.modal_import_keys()),
            Line::raw(lang.modal_import_tools()),
        ]
    };
    details.extend([
        Line::raw(lang.modal_import_default_region(app.active_tab.as_region())),
        Line::raw(""),
        Line::styled(
            lang.modal_import_text_examples(),
            Style::default().fg(accent).add_modifier(Modifier::BOLD),
        ),
        Line::raw("pt-example-1"),
        Line::raw("work=pt-example-2"),
        Line::raw("cn-dev,pt-example-3,cn,demo"),
        Line::raw(lang.modal_import_csv_fields()),
        Line::raw(lang.modal_import_regions()),
    ]);
    let details = Paragraph::new(details)
        .style(Style::default().fg(theme.text_secondary))
        .wrap(Wrap { trim: true });
    f.render_widget(
        details,
        Rect::new(inner.x, inner.y + 2, inner.width, inner.height - 2),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::tests::test_app;

    #[tokio::test]
    async fn template_save_toast_distinguishes_success_existing_and_errors() {
        let (mut app, _) = test_app(vec![]);
        let dir = tempfile::tempdir().unwrap();
        assert!(app.apply_import_template_saved(Ok(dir.path().join(IMPORT_TEMPLATE_NAME))));
        assert!(!app.toast.as_ref().unwrap().1);

        let denied = io::Error::new(io::ErrorKind::PermissionDenied, "denied");
        assert!(app.apply_import_template_saved(Err(denied)));
        assert!(app.toast.as_ref().unwrap().1);

        let exists = io::Error::new(io::ErrorKind::AlreadyExists, "exists");
        assert!(app.apply_import_template_saved(Err(exists)));
        assert!(!app.toast.as_ref().unwrap().1);
    }

    #[test]
    fn saves_parseable_utf8_template_and_preserves_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_import_template(dir.path()).unwrap();
        assert_eq!(path, dir.path().join(IMPORT_TEMPLATE_NAME));
        let text = std::fs::read_to_string(&path).unwrap();
        let entries = parse_import_content(&text).unwrap();
        let accounts: Vec<_> = entries
            .iter()
            .map(|entry| (entry.name.as_deref(), entry.region))
            .collect();
        assert_eq!(
            accounts,
            [
                (Some("work"), Some(Region::China)),
                (Some("personal"), Some(Region::Global)),
                (Some("backup"), Some(Region::Auto)),
            ],
        );

        let edited = "work=pt-user-edited\n";
        std::fs::write(&path, edited).unwrap();
        let error = write_import_template(dir.path()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(path).unwrap(), edited);
    }
}

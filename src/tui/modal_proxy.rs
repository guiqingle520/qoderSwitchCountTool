use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui::Frame;

use crate::proxy::{ProxyMode, ProxySettings};

use super::render::char_display_width;
use super::state::{Modal, TuiApp};
use super::theme::centered_rect_clamped;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    Mode,
    Address,
    Bypass,
}

#[derive(Debug)]
pub(super) struct ProxyModalState {
    settings: ProxySettings,
    focus: Field,
    reveal: bool,
    error: Option<String>,
}

impl ProxyModalState {
    pub(super) fn accepts_input(&self) -> bool {
        self.focus != Field::Mode
    }

    pub(super) fn accepts_bypass_input(&self) -> bool {
        self.focus == Field::Bypass
    }

    fn step_focus(&mut self, backwards: bool) {
        use Field::*;
        if self.settings.mode == ProxyMode::Manual {
            self.focus = match (self.focus, backwards) {
                (Mode, false) | (Bypass, true) => Address,
                (Address, false) | (Mode, true) => Bypass,
                (Bypass, false) | (Address, true) => Mode,
            };
        }
    }

    fn step_mode(&mut self, backwards: bool) {
        use ProxyMode::*;
        self.settings.mode = match (self.settings.mode, backwards) {
            (Environment, false) | (Direct, true) => Manual,
            (Manual, false) | (Environment, true) => Direct,
            (Direct, false) | (Manual, true) => Environment,
        };
        self.reveal = false;
        self.error = None;
    }

    fn input(&mut self) -> Option<&mut String> {
        match self.focus {
            Field::Mode => None,
            Field::Address => Some(&mut self.settings.address),
            Field::Bypass => Some(&mut self.settings.bypass),
        }
    }
}

impl TuiApp {
    pub(super) fn open_proxy_modal(&mut self) {
        self.modal = Modal::Proxy(ProxyModalState {
            settings: self.config.settings.proxy.clone(),
            focus: Field::Mode,
            reveal: false,
            error: None,
        });
    }

    pub(super) fn handle_proxy_paste(&mut self, text: &str) {
        let Modal::Proxy(state) = &mut self.modal else {
            return;
        };
        let text = if state.focus == Field::Bypass {
            text.lines().map(str::trim).collect::<Vec<_>>().join(",")
        } else {
            text.trim().to_owned()
        };
        if let Some(input) = state.input() {
            input.extend(text.chars().filter(|ch| !ch.is_control()));
            state.error = None;
        }
    }

    pub(super) fn handle_proxy_key(&mut self, key: KeyEvent) {
        let Modal::Proxy(state) = &mut self.modal else {
            return;
        };
        let plain = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        match key.code {
            KeyCode::Esc => {
                self.close_active_modal();
            }
            KeyCode::Tab | KeyCode::Down => state.step_focus(false),
            KeyCode::BackTab | KeyCode::Up => state.step_focus(true),
            KeyCode::Left | KeyCode::Right | KeyCode::Char(' ')
                if plain && state.focus == Field::Mode =>
            {
                state.step_mode(key.code == KeyCode::Left);
            }
            KeyCode::F(2) if state.settings.mode == ProxyMode::Manual => {
                state.reveal = !state.reveal;
            }
            KeyCode::Enter if plain => {
                let mut settings = state.settings.clone();
                settings.address = settings.address.trim().to_owned();
                settings.bypass = settings.bypass.trim().to_owned();
                match self.apply_proxy_settings(settings) {
                    Ok(()) => {
                        self.close_active_modal();
                        self.set_toast(self.lang.proxy_applied().to_owned(), false);
                    }
                    Err(error) => {
                        if let Modal::Proxy(state) = &mut self.modal {
                            if state.settings.mode == ProxyMode::Manual {
                                state.focus = Field::Address;
                            }
                            state.error = Some(error.to_string());
                        }
                    }
                }
            }
            _ => {
                if let Some(input) = state.input() {
                    match key.code {
                        KeyCode::Backspace => {
                            input.pop();
                        }
                        KeyCode::Char('u' | 'U')
                            if key.modifiers.contains(KeyModifiers::CONTROL) =>
                        {
                            input.clear()
                        }
                        KeyCode::Char(ch) if plain && !ch.is_control() => input.push(ch),
                        _ => return,
                    }
                    state.error = None;
                }
            }
        }
    }
}

pub(super) fn render_proxy_modal(f: &mut Frame, area: Rect, state: &ProxyModalState, app: &TuiApp) {
    let theme = app.theme;
    let lang = app.lang;
    let accent = theme.region_accent(app.active_tab);
    let manual = state.settings.mode == ProxyMode::Manual;
    let popup = centered_rect_clamped(58, 76, 75, if manual { 14 } else { 7 }, area);
    let title = Line::styled(
        format!(" {} ", lang.proxy_title()),
        Style::default().fg(accent),
    );
    let block = theme.modal_block(title, None, accent);
    let inner = block.inner(popup);
    f.render_widget(Clear, popup);
    f.render_widget(block, popup);

    let label = |field: Field, text: &str| {
        let focused = state.focus == field;
        let prefix = if focused { "▸ " } else { "  " };
        let style = if focused {
            Style::default().fg(accent).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.text_secondary)
        };
        Line::styled(format!("{prefix}{text}"), style)
    };
    let muted = Style::default().fg(theme.text_muted);
    let value = |field: Field, text: &str, placeholder: &str| {
        if text.is_empty() && state.focus != field {
            return Line::styled(format!("  {placeholder}"), muted);
        }
        let cursor = if state.focus == field { "▏" } else { "" };
        let max_width = usize::from(inner.width).saturating_sub(3);
        let mut width = 0;
        let mut start = text.len();
        for (offset, ch) in text.char_indices().rev() {
            width += char_display_width(ch);
            if width > max_width {
                break;
            }
            start = offset;
        }
        Line::from(vec![
            Span::styled(
                format!("  {}", &text[start..]),
                Style::default().fg(theme.text_primary),
            ),
            Span::styled(cursor, Style::default().fg(accent)),
        ])
    };
    let mut lines = vec![label(
        Field::Mode,
        &format!("‹ {} ›    ← / →", lang.proxy_mode(state.settings.mode)),
    )];
    if manual {
        let [address, bypass, address_hint, bypass_hint, reveal_hint] = lang.proxy_fields();
        let address_display = if state.reveal {
            state.settings.address.clone()
        } else {
            "•".repeat(state.settings.address.chars().count())
        };
        let show_hints = inner.height >= 11;
        if show_hints {
            lines.push(Line::from(""));
        }
        lines.extend([
            label(Field::Address, &format!("{address}    F2 {reveal_hint}")),
            value(Field::Address, &address_display, "http://127.0.0.1:7890"),
        ]);
        if show_hints {
            lines.push(Line::styled(format!("  {address_hint}"), muted));
            lines.push(Line::from(""));
        }
        lines.extend([
            label(Field::Bypass, bypass),
            value(
                Field::Bypass,
                &state.settings.bypass,
                "localhost,127.0.0.1,example.com",
            ),
        ]);
        if show_hints {
            lines.push(Line::styled(format!("  {bypass_hint}"), muted));
        }
    }
    if let Some(error) = &state.error {
        lines.push(Line::styled(
            format!("  {error}"),
            Style::default().fg(theme.err),
        ));
    } else {
        lines.push(Line::styled(
            format!("  {}", lang.proxy_hint(state.settings.mode)),
            muted,
        ));
    }
    lines.push(Line::styled(
        format!("  {}", lang.proxy_keys(manual)),
        muted,
    ));
    f.render_widget(Paragraph::new(lines), inner);
}

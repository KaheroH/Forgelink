use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent},
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Paragraph, Wrap},
};

use super::Pane;
use crate::app::AppState;
use crate::config::TimeMode;
use crate::ui::{Command, theme};

/// Each forge's connection status, and the switch for hiding its items.
#[derive(Default)]
pub struct Forges {
    /// Index into `AppState::forges`. Forges come from the config, so the list never reorders.
    cursor: usize,
}

impl Pane for Forges {
    fn title(&self, _state: &AppState) -> String {
        "Forges".into()
    }

    fn render(&mut self, frame: &mut Frame, area: Rect, state: &AppState) {
        let mut lines = Vec::new();
        if state.forges.is_empty() {
            lines.push(Line::styled(
                "No [[forge]] blocks in the config",
                theme::WARN,
            ));
        }
        self.cursor = self.cursor.min(state.forges.len().saturating_sub(1));
        for (i, f) in state.forges.iter().enumerate() {
            let hidden = state.forge_hidden(&f.name);
            let status = if hidden {
                Span::styled("hidden", theme::DIM)
            } else if f.loading {
                Span::styled("loading…", theme::DIM)
            } else if f.error.is_some() {
                Span::styled("error", theme::BAD)
            } else {
                Span::styled("ok", theme::GOOD)
            };
            let when = f
                .fetched_at
                .map(|t| format!(" · {}", t.format("%H:%M")))
                .unwrap_or_default();
            let name_style = match (i == self.cursor, hidden) {
                (true, _) => Style::new().add_modifier(Modifier::REVERSED),
                (false, true) => theme::DIM,
                (false, false) => Style::new(),
            };
            lines.push(Line::from(vec![
                Span::styled(format!("{:<10}", f.name), name_style),
                Span::raw(" "),
                status,
                Span::styled(
                    format!(
                        " · {} items{when}",
                        f.items.iter().filter(|i| !i.is_done()).count()
                    ),
                    theme::DIM,
                ),
            ]));
            if let Some(e) = &f.error {
                lines.push(Line::styled(format!("  {e}"), theme::BAD));
            }
        }
        let mode = match state.time_mode {
            TimeMode::Hook => "Taskwarrior hook",
            TimeMode::Direct => "task + timew directly",
            TimeMode::Auto => "auto",
        };
        lines.push(Line::default());
        lines.push(Line::from(vec![
            Span::styled("time via  ", theme::DIM),
            Span::raw(mode),
        ]));
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
    }

    fn handle_key(&mut self, key: KeyEvent, state: &AppState) -> Option<Command> {
        let last = state.forges.len().checked_sub(1)?;
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => self.cursor = (self.cursor + 1).min(last),
            KeyCode::Char('k') | KeyCode::Up => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Char(' ') => {
                return Some(Command::ToggleForge(state.forges[self.cursor].name.clone()));
            }
            _ => return None,
        }
        Some(Command::Redraw)
    }

    fn hints(&self) -> &'static [(&'static str, &'static str)] {
        &[("j/k", "move"), ("Space", "hide/show items")]
    }
}

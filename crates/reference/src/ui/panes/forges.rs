use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Paragraph, Wrap},
};

use super::{Hint, Pane};
use crate::app::AppState;
use crate::config::TimeMode;
use crate::keys::Action;
use crate::ui::{Command, theme};

/// Each forge's connection status, and the switch for hiding its items.
#[derive(Default)]
pub struct Forges {
    /// Index into `AppState::forges`. Forges come from the config, so the list never reorders.
    cursor: usize,
    /// First visible line, kept between frames for `flowmap::scroll::offset`.
    offset: usize,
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
                theme::warn(),
            ));
        }
        self.cursor = self.cursor.min(state.forges.len().saturating_sub(1));
        let mut cursor_line = 0;
        for (i, f) in state.forges.iter().enumerate() {
            if i == self.cursor {
                cursor_line = lines.len();
            }
            let hidden = state.forge_hidden(&f.name);
            let status = if hidden {
                Span::styled("hidden", theme::dim())
            } else if f.loading {
                Span::styled("loading…", theme::dim())
            } else if f.error.is_some() {
                Span::styled("error", theme::bad())
            } else {
                Span::styled("ok", theme::good())
            };
            let when = f
                .fetched_at
                .map(|t| format!(" · {}", t.format("%H:%M")))
                .unwrap_or_default();
            let name_style = match (i == self.cursor, hidden) {
                (true, _) => Style::new().add_modifier(Modifier::REVERSED),
                (false, true) => theme::dim(),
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
                    theme::dim(),
                ),
            ]));
            if let Some(e) = &f.error {
                lines.push(Line::styled(format!("  {e}"), theme::bad()));
            }
        }
        let mode = match state.time_mode {
            TimeMode::Hook => "Taskwarrior hook",
            TimeMode::Direct => "task + timew directly",
            TimeMode::Auto => "auto",
            TimeMode::Off => "off",
        };
        lines.push(Line::default());
        lines.push(Line::from(vec![
            Span::styled("time via  ", theme::dim()),
            Span::raw(mode),
        ]));
        // The margin counts lines before wrapping, so a long wrapped error can push the cursor
        // a row or two off its mark.
        self.offset =
            flowmap::scroll::offset(self.offset, cursor_line, lines.len(), area.height.into());
        frame.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .scroll((self.offset as u16, 0)),
            area,
        );
    }

    fn handle(&mut self, action: Action, state: &AppState) -> Option<Command> {
        let last = state.forges.len().checked_sub(1)?;
        match action {
            Action::Down => self.cursor = (self.cursor + 1).min(last),
            Action::Up => self.cursor = self.cursor.saturating_sub(1),
            Action::HideForge => {
                return Some(Command::ToggleForge(state.forges[self.cursor].name.clone()));
            }
            _ => return None,
        }
        Some(Command::Redraw)
    }

    fn hints(&self) -> &'static [Hint] {
        &[
            (&[Action::Down, Action::Up], "move"),
            (&[Action::HideForge], "hide/show items"),
        ]
    }
}

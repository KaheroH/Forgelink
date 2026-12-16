use ratatui::{
    Frame,
    layout::Rect,
    text::{Line, Span},
    widgets::{Paragraph, Wrap},
};

use super::Pane;
use crate::app::AppState;
use crate::config::TimeMode;
use crate::ui::theme;

pub struct Forges;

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
        for f in &state.forges {
            let status = if f.loading {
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
            lines.push(Line::from(vec![
                Span::raw(format!("{:<10} ", f.name)),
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
}

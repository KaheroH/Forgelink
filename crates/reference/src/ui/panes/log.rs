use std::collections::BTreeMap;

use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Paragraph, Wrap},
};

use super::{Hint, Pane, hm, scroll_key};
use crate::app::AppState;
use crate::keys::Action;
use crate::ui::{Command, theme};

#[derive(Default)]
pub struct Log {
    scroll: u16,
}

impl Pane for Log {
    fn title(&self, state: &AppState) -> String {
        format!("Log – {}", state.log_date.format("%a %d %b %Y"))
    }

    fn render(&mut self, frame: &mut Frame, area: Rect, state: &AppState) {
        let log = match &state.log {
            None => return frame.render_widget(Line::styled("Loading…", theme::dim()), area),
            Some(Err(e)) => {
                return frame.render_widget(
                    Paragraph::new(e.as_str())
                        .style(theme::bad())
                        .wrap(Wrap { trim: false }),
                    area,
                );
            }
            Some(Ok(log)) => log,
        };
        let bold = Style::new().add_modifier(Modifier::BOLD);
        let mut lines = vec![Line::styled("Intervals", bold)];
        if log.intervals.is_empty() {
            lines.push(Line::styled("  nothing tracked", theme::dim()));
        }
        let mut totals: BTreeMap<&str, chrono::Duration> = BTreeMap::new();
        for i in &log.intervals {
            *totals.entry(i.title()).or_default() += i.duration();
            let end = i
                .end
                .map_or("now  ".to_string(), |e| e.format("%H:%M").to_string());
            let mut spans = vec![
                Span::styled(format!("  {}–{end} ", i.start.format("%H:%M")), theme::dim()),
                Span::raw(format!("{:>5}  ", hm(i.duration()))),
                Span::raw(i.title().to_string()),
            ];
            if let Some(note) = &i.annotation {
                spans.push(Span::styled(format!("  “{note}”"), theme::accent()));
            }
            if i.end.is_none() {
                spans.push(Span::styled("  ⏱", theme::tracking()));
            }
            lines.push(Line::from(spans));
        }

        if !totals.is_empty() {
            let sum: chrono::Duration = totals.values().copied().sum();
            lines.push(Line::default());
            lines.push(Line::styled(format!("Totals ({})", hm(sum)), bold));
            let mut totals: Vec<_> = totals.into_iter().collect();
            totals.sort_by_key(|(_, d)| std::cmp::Reverse(*d));
            for (title, d) in totals {
                lines.push(Line::raw(format!("  {:>5}  {title}", hm(d))));
            }
        }

        lines.push(Line::default());
        lines.push(Line::styled("Notes", bold));
        if log.notes.is_empty() {
            lines.push(Line::styled(
                "  none – press a on an item to add one",
                theme::dim(),
            ));
        }
        for n in &log.notes {
            lines.push(Line::from(vec![
                Span::styled(format!("  {} ", n.at.format("%H:%M")), theme::dim()),
                Span::styled(format!("{}: ", n.task), theme::dim()),
                Span::raw(n.text.clone()),
            ]));
        }

        frame.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .scroll((self.scroll, 0)),
            area,
        );
    }

    fn handle(&mut self, action: Action, _state: &AppState) -> Option<Command> {
        let days = match action {
            Action::Left => -1,
            Action::Right => 1,
            Action::Today => 0,
            _ => return scroll_key(action, &mut self.scroll).then_some(Command::Redraw),
        };
        self.scroll = 0;
        Some(Command::LogDay(days))
    }

    fn hints(&self) -> &'static [Hint] {
        &[
            (&[Action::Left, Action::Right], "day"),
            (&[Action::Today], "today"),
            (&[Action::Down, Action::Up], "scroll"),
        ]
    }
}

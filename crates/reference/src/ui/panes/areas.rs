use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use super::{Hint, Pane};
use crate::app::AppState;
use crate::keys::Action;
use crate::ui::{Command, theme};

/// Each area's open and today counts, and the switch for hiding its rows everywhere.
#[derive(Default)]
pub struct Areas {
    /// Index into `AppState::area_counts`, which is sorted `coding` first, then by name.
    cursor: usize,
    /// First visible row, kept between frames for `flowmap::scroll::offset`.
    offset: usize,
}

impl Areas {
    fn name_at(&self, state: &AppState) -> Option<String> {
        state
            .area_counts()
            .into_iter()
            .nth(self.cursor)
            .map(|c| c.name)
    }
}

impl Pane for Areas {
    fn title(&self, state: &AppState) -> String {
        let mut title = match state.saved.hidden_areas.len() {
            0 => "Areas".to_string(),
            n => format!("Areas · {n} hidden"),
        };
        if state.area_filter.is_some() {
            title.push_str(" · items narrowed, Enter again to undo");
        }
        title
    }

    fn render(&mut self, frame: &mut Frame, area: Rect, state: &AppState) {
        let counts = state.area_counts();
        self.cursor = self.cursor.min(counts.len().saturating_sub(1));
        let height = area.height as usize;
        self.offset = flowmap::scroll::offset(self.offset, self.cursor, counts.len(), height);
        let width = counts.iter().map(|c| c.name.len()).max().unwrap_or(0);
        let lines: Vec<Line> = counts
            .iter()
            .enumerate()
            .skip(self.offset)
            .take(height)
            .map(|(i, c)| {
                let hidden = state.area_hidden(&c.name);
                let name_style = match (i == self.cursor, hidden) {
                    (true, _) => Style::new().add_modifier(Modifier::REVERSED),
                    (false, true) => theme::dim(),
                    (false, false) => Style::new(),
                };
                let narrowed = state.area_filter.as_deref() == Some(c.name.as_str());
                let mut spans = vec![
                    Span::styled(if narrowed { "▸ " } else { "  " }, theme::accent()),
                    Span::styled(format!("{:<width$}", c.name), name_style),
                    Span::styled(
                        format!("  {:>3} open · {} today", c.open, c.today),
                        theme::dim(),
                    ),
                ];
                if hidden {
                    spans.push(Span::styled(" · hidden", theme::dim()));
                }
                Line::from(spans)
            })
            .collect();
        frame.render_widget(Paragraph::new(lines), area);
    }

    fn handle(&mut self, action: Action, state: &AppState) -> Option<Command> {
        let last = state.area_counts().len().checked_sub(1)?;
        match action {
            Action::Down => self.cursor = (self.cursor + 1).min(last),
            Action::Up => self.cursor = self.cursor.saturating_sub(1),
            Action::HideForge => return self.name_at(state).map(Command::ToggleArea),
            Action::Select => {
                let name = self.name_at(state)?;
                let on = state.area_filter.as_deref() == Some(name.as_str());
                return Some(Command::FilterArea((!on).then_some(name)));
            }
            _ => return None,
        }
        Some(Command::Redraw)
    }

    fn hints(&self) -> &'static [Hint] {
        &[
            (&[Action::Down, Action::Up], "move"),
            (&[Action::Select], "narrow items"),
            (&[Action::HideForge], "hide/show area"),
        ]
    }
}

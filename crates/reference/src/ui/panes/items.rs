use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent},
    layout::{Constraint, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Cell, Row as TableRow, Table, TableState},
};

use super::Pane;
use crate::app::AppState;
use crate::ui::{Command, theme};

#[derive(Default)]
pub struct Items {
    table: TableState,
}

impl Pane for Items {
    fn title(&self, state: &AppState) -> String {
        let shown = state.visible().len();
        let mut title = match state.filter.as_str() {
            "" if state.epic_filter.is_none() => format!("Items ({shown})"),
            "" => format!("Items ({shown}/{})", state.rows.len()),
            f => format!("Items ({shown}/{}) /{f}", state.rows.len()),
        };
        if let Some(url) = &state.epic_filter {
            let epic = state
                .epic_by_url(url)
                .map_or(url.as_str(), |e| &e.reference);
            title.push_str(&format!(" in {epic}"));
        }
        title
    }

    fn render(&mut self, frame: &mut Frame, area: Rect, state: &AppState) {
        let visible = state.visible();
        if visible.is_empty() {
            let text = if state.loading() {
                "Loading…"
            } else {
                "Nothing here. r refreshes, / filters."
            };
            frame.render_widget(Line::styled(text, theme::DIM), area);
            return;
        }

        let ref_width = visible
            .iter()
            .map(|r| r.item.reference.chars().count())
            .max()
            .unwrap_or(8)
            .min(24) as u16;
        let rows = visible.iter().map(|row| {
            let item = &row.item;
            let next = &row.steps[0];
            let marker = if state.is_tracking(item) {
                Span::styled("⏱", theme::TRACKING)
            } else if item.todo.is_some() {
                Span::styled("●", theme::TODO)
            } else {
                Span::raw(" ")
            };
            TableRow::new(vec![
                Cell::from(marker),
                Cell::from(Span::styled(item.kind.badge(), theme::kind(item.kind))),
                Cell::from(Span::styled(item.reference.clone(), theme::DIM)),
                Cell::from(item.title.clone()),
                Cell::from(Span::styled(
                    next.label.clone(),
                    theme::urgency(next.urgency),
                )),
            ])
        });

        let selected = state
            .selected
            .as_deref()
            .and_then(|k| visible.iter().position(|r| r.item.key() == k));
        self.table.select(selected);

        let table = Table::new(
            rows,
            [
                Constraint::Length(1),
                Constraint::Length(3),
                Constraint::Length(ref_width),
                Constraint::Fill(3),
                Constraint::Fill(2),
            ],
        )
        .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED));
        frame.render_stateful_widget(table, area, &mut self.table);
    }

    fn handle_key(&mut self, key: KeyEvent, _state: &AppState) -> Option<Command> {
        Some(Command::Select(match key.code {
            KeyCode::Char('j') | KeyCode::Down => 1,
            KeyCode::Char('k') | KeyCode::Up => -1,
            KeyCode::PageDown => 10,
            KeyCode::PageUp => -10,
            KeyCode::Char('g') | KeyCode::Home => isize::MIN,
            KeyCode::Char('G') | KeyCode::End => isize::MAX,
            _ => return None,
        }))
    }

    fn hints(&self) -> &'static [(&'static str, &'static str)] {
        &[
            ("s", "track"),
            ("a", "note"),
            ("o", "open"),
            ("c", "comment"),
            ("d", "clear todo"),
        ]
    }
}

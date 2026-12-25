//! What got finished, day by day, newest first: each day's count and how it splits across
//! areas, then the tasks themselves. The history side of the plan, which only looks ahead.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use ratatui::{
    Frame,
    layout::Rect,
    text::{Line, Span},
};

use super::planning::{Cursor, Listing, dim_if, hidden, today};
use super::{Hint, Pane};
use crate::app::{AppState, Row};
use crate::keys::Action;
use crate::plan::editor::chunk_text;
use crate::ui::{Command, theme};

#[derive(Default)]
pub struct Done {
    cursor: Cursor,
}

/// Rows finished in the last `[plan] history_days`, by day, newest day first. Older finished
/// chunks are fetched too (a dish keeps all its attempts), but this pane keeps to the window
/// its title names.
fn by_day(state: &AppState) -> BTreeMap<std::cmp::Reverse<NaiveDate>, Vec<&Row>> {
    let since = today() - chrono::Duration::days(state.plan.history_days.into());
    let mut days: BTreeMap<_, Vec<&Row>> = BTreeMap::new();
    for row in state.shown_rows() {
        if let Some(day) = row.item.planning.completed.filter(|d| *d >= since) {
            days.entry(std::cmp::Reverse(day)).or_default().push(row);
        }
    }
    for rows in days.values_mut() {
        rows.sort_by(|a, b| a.item.title.cmp(&b.item.title));
    }
    days
}

/// `Thu 24 Dec · 3 done · cooking 2 · reading 1`
fn heading(day: NaiveDate, rows: &[&Row]) -> Line<'static> {
    let mut areas: BTreeMap<&str, usize> = BTreeMap::new();
    for r in rows {
        *areas.entry(r.item.area()).or_default() += 1;
    }
    let mut spans = vec![
        Span::styled(day.format("%a %d %b").to_string(), theme::accent()),
        Span::styled(format!(" · {} done", rows.len()), theme::dim()),
    ];
    for (area, n) in areas {
        spans.push(Span::styled(format!(" · {area} {n}"), theme::dim()));
    }
    Line::from(spans)
}

/// `✓ task 7 attempt 3: charred onion  cooking`: a chunk shows its parent's reference.
fn row_line(row: &Row, state: &AppState) -> Line<'static> {
    let item = &row.item;
    let mut spans = vec![Span::styled("✓ ", theme::good())];
    let parent = item
        .planning
        .parent
        .as_deref()
        .and_then(|key| state.rows.iter().find(|r| r.item.key() == key));
    let text = match parent {
        Some(p) => {
            spans.push(Span::styled(format!("{} ", p.item.reference), theme::dim()));
            chunk_text(&p.item.reference, &item.title).to_string()
        }
        None => {
            spans.push(Span::styled(format!("{} ", item.reference), theme::dim()));
            item.title.clone()
        }
    };
    spans.push(Span::raw(text));
    spans.push(Span::styled(format!("  {}", item.area()), theme::dim()));
    dim_if(Line::from(spans), hidden(row, state))
}

fn listing(state: &AppState) -> Listing {
    let mut listing = Listing::default();
    let days = by_day(state);
    if days.is_empty() {
        listing.push(Line::styled(
            format!(
                "Nothing finished in the last {} days.",
                state.plan.history_days
            ),
            theme::dim(),
        ));
    }
    for (std::cmp::Reverse(day), rows) in days {
        if !listing.lines.is_empty() {
            listing.push(Line::default());
        }
        listing.push(heading(day, &rows));
        for row in rows {
            listing.pick(row_line(row, state), row.item.key());
        }
    }
    listing
}

impl Pane for Done {
    fn title(&self, state: &AppState) -> String {
        let days = by_day(state);
        let n: usize = days.values().map(Vec::len).sum();
        format!(
            "Done ({n}) · last {} days · {} with any",
            state.plan.history_days,
            days.len()
        )
    }

    fn render(&mut self, frame: &mut Frame, area: Rect, state: &AppState) {
        self.cursor.render(frame, area, listing(state), state);
    }

    fn handle(&mut self, action: Action, state: &AppState) -> Option<Command> {
        match action {
            Action::Select => self.cursor.show_parent(&listing(state), state),
            _ => self.cursor.handle(action, &listing(state), state),
        }
    }

    fn hints(&self) -> &'static [Hint] {
        &[
            (&[Action::Down, Action::Up], "move"),
            (&[Action::Select], "show parent"),
        ]
    }
}

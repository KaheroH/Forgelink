use chrono::NaiveDate;
use ratatui::{Frame, layout::Rect, text::Line};

use super::planning::{Cursor, Listing, deadline_line, entry_line, heading, load, plan};
use super::{Hint, Pane};
use crate::app::{AppState, DayMove};
use crate::config::Measure;
use crate::keys::Action;
use crate::plan::is_weekend;
use crate::ui::{Command, theme};

/// Every day after today with something on it. Empty days, weekends included, don't appear.
#[derive(Default)]
pub struct Agenda {
    cursor: Cursor,
}

/// The listing, and the day each pick sits on.
fn listing(state: &AppState) -> (Listing, Vec<NaiveDate>) {
    let plan = plan(state);
    let mut out = Listing::default();
    let mut days = vec![];
    for day in plan.agenda() {
        if day.entries.is_empty() && day.deadlines.is_empty() {
            continue;
        }
        let summary = plan.summary(day.date);
        let style = match () {
            _ if summary.over && state.plan.measure == Measure::Hours => theme::bad(),
            _ if is_weekend(day.date) => theme::warn(),
            _ => theme::accent(),
        };
        if !out.lines.is_empty() {
            out.push(Line::default());
        }
        let measure = match state.plan.measure {
            Measure::Hours => format!("{}/{}", load(summary.load), load(plan.capacity)),
            Measure::Tasks => format!("{}/{} done", summary.done, summary.done + summary.tasks),
        };
        out.push(heading(
            format!("{} · {measure}", day.date.format("%a %d %b")),
            style,
        ));
        for e in &day.entries {
            out.pick(entry_line(e, state), e.row.item.key());
            days.push(day.date);
        }
        for row in &day.deadlines {
            out.pick(deadline_line(row, state), row.item.key());
            days.push(day.date);
        }
    }
    if out.lines.is_empty() {
        out.push(Line::styled("Nothing planned after today", theme::dim()));
    }
    (out, days)
}

impl Pane for Agenda {
    fn order(&self, state: &AppState) -> Vec<String> {
        listing(state).0.order()
    }

    fn title(&self, _state: &AppState) -> String {
        "Coming up".into()
    }

    fn render(&mut self, frame: &mut Frame, area: Rect, state: &AppState) {
        self.cursor.render(frame, area, listing(state).0, state);
    }

    fn handle(&mut self, action: Action, state: &AppState) -> Option<Command> {
        let (listing, days) = listing(state);
        let day_of = |cursor: &mut Cursor| {
            let key = cursor.current(&listing, state)?;
            let i = listing.picks.iter().position(|(_, k)| k == key)?;
            Some((key.to_string(), days[i]))
        };
        match action {
            Action::Select => self.cursor.show_parent(&listing, state),
            // Open the highlighted task's day in the day pane.
            Action::Right => {
                let (_, day) = day_of(&mut self.cursor)?;
                Some(Command::PlanDay(DayMove::On(day)))
            }
            // Drop after the highlighted task, on its day.
            Action::Drop => {
                let Some((key, day)) = day_of(&mut self.cursor) else {
                    return Some(Command::Drop {
                        day: None,
                        at: None,
                    });
                };
                let plan = plan(state);
                let at = plan
                    .day(day)
                    .and_then(|d| d.entries.iter().position(|e| e.row.item.key() == key))
                    .map(|i| i + 1);
                Some(Command::Drop { day: Some(day), at })
            }
            _ => self.cursor.handle(action, &listing, state),
        }
    }

    fn hints(&self) -> &'static [Hint] {
        &[
            (&[Action::Select], "issue"),
            (&[Action::Right], "show day"),
            (&[Action::ShiftEarlier, Action::ShiftLater], "move"),
            (&[Action::Grab, Action::Drop], "grab/drop"),
            (&[Action::ScheduleAt], "date"),
        ]
    }
}

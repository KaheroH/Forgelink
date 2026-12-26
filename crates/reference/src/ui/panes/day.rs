use ratatui::{Frame, layout::Rect, text::Line};

use super::planning::{
    Cursor, Listing, deadline_line, done_line, entry_line, heading, key, load, plan, today,
};
use super::{Hint, Pane};
use crate::app::{AppState, DayMove};
use crate::config::Measure;
use crate::keys::Action;
use crate::ui::{Command, theme};

/// One day's tasks: what's carried over (on today), what's planned, what's due, what got done.
#[derive(Default)]
pub struct Day {
    cursor: Cursor,
}

fn listing(state: &AppState) -> Listing {
    let plan = plan(state);
    let date = state.plan_day;
    let mut out = Listing::default();
    let day = plan.day(date);

    let carried = date == plan.today && !plan.carried_over.is_empty();
    if carried {
        out.push(heading(
            format!("Carried over ({})", plan.carried_over.len()),
            theme::warn(),
        ));
        for e in &plan.carried_over {
            out.pick(entry_line(e, state), e.row.item.key());
        }
        out.push(heading("Planned", theme::dim()));
    }
    let entries = day.map_or(&[][..], |d| &d.entries);
    for e in entries {
        out.pick(entry_line(e, state), e.row.item.key());
    }
    if entries.is_empty() && !carried {
        let hint = if date < plan.today {
            "  nothing was left open on this day".to_string()
        } else {
            format!(
                "  nothing planned – {} drops held tasks here, {} breaks an item down",
                key(state, Action::Drop),
                key(state, Action::BreakDown)
            )
        };
        out.push(Line::styled(hint, theme::dim()));
    }

    if let Some(day) = day.filter(|d| !d.deadlines.is_empty()) {
        out.push(Line::default());
        out.push(heading("Due", theme::warn()));
        for row in &day.deadlines {
            out.pick(deadline_line(row, state), row.item.key());
        }
    }
    let done = plan.done(date);
    if !done.is_empty() {
        out.push(Line::default());
        out.push(heading(format!("Done ({})", done.len()), theme::dim()));
        for e in done {
            out.push(done_line(e, state));
        }
    }
    out
}

impl Pane for Day {
    fn order(&self, state: &AppState) -> Vec<String> {
        listing(state).order()
    }

    fn title(&self, state: &AppState) -> String {
        let date = state.plan_day;
        let summary = plan(state).summary(date);
        let when = match (date - today()).num_days() {
            0 => " (today)",
            1 => " (tomorrow)",
            -1 => " (yesterday)",
            _ => "",
        };
        let mut title = match state.plan.measure {
            Measure::Hours => format!(
                "{}{when} · {}/{}",
                date.format("%a %d %b"),
                load(summary.load),
                load(plan(state).capacity)
            ),
            Measure::Tasks => format!(
                "{}{when} · {}/{} done",
                date.format("%a %d %b"),
                summary.done,
                summary.done + summary.tasks
            ),
        };
        if summary.over && state.plan.measure == Measure::Hours {
            title.push_str(" over");
        }
        if !state.grabbed.is_empty() {
            title.push_str(&format!(" · {} held", state.grabbed.len()));
        }
        title
    }

    fn render(&mut self, frame: &mut Frame, area: Rect, state: &AppState) {
        self.cursor.render(frame, area, listing(state), state);
    }

    fn handle(&mut self, action: Action, state: &AppState) -> Option<Command> {
        match action {
            Action::Left => return Some(Command::PlanDay(DayMove::Step(-1))),
            Action::Right => return Some(Command::PlanDay(DayMove::Step(1))),
            Action::Drop => {}
            Action::Select => return self.cursor.show_parent(&listing(state), state),
            _ => return self.cursor.handle(action, &listing(state), state),
        }
        // Drop after the highlighted task, like vim's `p`. Positions count the day's own
        // tasks, so dropping on a carried-over one puts the held tasks first.
        let listing = listing(state);
        let plan = plan(state);
        let current = self.cursor.current(&listing, state);
        let entries = plan.day(state.plan_day).map_or(&[][..], |d| &d.entries);
        let at = current.and_then(|key| {
            if let Some(i) = entries.iter().position(|e| e.row.item.key() == key) {
                Some(i + 1)
            } else if plan.carried_over.iter().any(|e| e.row.item.key() == key) {
                Some(0)
            } else {
                None
            }
        });
        Some(Command::Drop {
            day: Some(state.plan_day),
            at,
        })
    }

    fn hints(&self) -> &'static [Hint] {
        &[
            (&[Action::Left, Action::Right], "day"),
            (&[Action::Select], "issue"),
            (&[Action::ShiftEarlier, Action::ShiftLater], "move"),
            (&[Action::MoveDown, Action::MoveUp], "reorder"),
            (&[Action::Grab, Action::Drop], "grab/drop"),
            (&[Action::ScheduleAt], "date"),
            (&[Action::BreakDown], "break down"),
        ]
    }
}

use ratatui::{
    Frame,
    layout::Rect,
    text::{Line, Span},
};

use super::planning::{Cursor, Listing, dim_if, hidden, plan, short_day};
use super::{Hint, Pane};
use crate::app::AppState;
use crate::keys::Action;
use crate::plan::Waiting;
use crate::ui::{Command, theme};

/// What isn't on a day yet, soonest deadline first.
#[derive(Default)]
pub struct Backlog {
    cursor: Cursor,
}

fn listing(state: &AppState) -> Listing {
    let plan = plan(state);
    let mut out = Listing::default();
    for b in &plan.backlog {
        let (tag, style) = match b.why {
            Waiting::Unscheduled => ("unscheduled", theme::dim()),
            Waiting::BreakDown => ("break down ", theme::warn()),
            Waiting::Review => ("review     ", theme::accent()),
        };
        let item = &b.row.item;
        let held = state.grabbed.iter().any(|k| k == item.key());
        let mut spans = vec![
            Span::styled(if held { "◆ " } else { "  " }, theme::accent()),
            Span::styled(format!("{tag} "), style),
            Span::styled(item.kind.badge(), theme::kind(item.kind)),
            Span::styled(format!(" {} ", item.reference), theme::dim()),
            Span::raw(item.title.clone()),
        ];
        if let Some(deadline) = b.deadline {
            let style = if b.urgent {
                theme::bad()
            } else {
                theme::due(deadline)
            };
            spans.push(Span::styled(
                format!("  due {}", short_day(deadline)),
                style,
            ));
        }
        out.pick(dim_if(Line::from(spans), hidden(b.row, state)), item.key());
    }
    if out.lines.is_empty() {
        out.push(Line::styled("Everything is planned", theme::dim()));
    }
    out
}

impl Pane for Backlog {
    fn order(&self, state: &AppState) -> Vec<String> {
        listing(state).order()
    }

    fn title(&self, state: &AppState) -> String {
        let plan = plan(state);
        let urgent = plan.backlog.iter().filter(|b| b.urgent).count();
        match urgent {
            0 => format!("Backlog ({})", plan.backlog.len()),
            n => format!("Backlog ({}) · {n} due soon", plan.backlog.len()),
        }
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
            (&[Action::Select], "issue"),
            (&[Action::BreakDown], "break down"),
            (&[Action::ScheduleAt], "date"),
            (&[Action::Grab], "grab"),
            (&[Action::ShiftLater], "tomorrow"),
            (&[Action::PlanFromProject], "plan subs"),
        ]
    }
}

//! Notes jotted down (on the phone, or with `w`) and not yet triaged, newest first. `m` turns
//! the selected one into a typed list item or a plain task.

use ratatui::{
    Frame,
    layout::Rect,
    text::{Line, Span},
};
use tend::Stage;

use super::planning::{Cursor, Listing};
use super::{Hint, Pane, ago};
use crate::app::{AppState, Row};
use crate::keys::Action;
use crate::ui::{Command, theme};

#[derive(Default)]
pub struct Inbox {
    cursor: Cursor,
}

pub fn rows(state: &AppState) -> Vec<&Row> {
    let mut rows: Vec<&Row> =
        state.rows.iter().filter(|r| !r.item.is_done() && r.item.planning.tend.stage == Some(Stage::Inbox)).collect();
    rows.sort_by(|a, b| b.item.updated_at.cmp(&a.item.updated_at));
    rows
}

fn listing(state: &AppState) -> Listing {
    let mut l = Listing::default();
    let rows = rows(state);
    if rows.is_empty() {
        l.push(Line::styled("Inbox empty.", theme::dim()));
    }
    for r in rows {
        l.pick(
            Line::from(vec![
                Span::styled("• ", theme::accent()),
                Span::raw(r.item.title.clone()),
                Span::styled(format!("  {}", ago(r.item.updated_at)), theme::dim()),
            ]),
            r.item.key(),
        );
    }
    l
}

impl Pane for Inbox {
    fn title(&self, state: &AppState) -> String {
        format!("Inbox ({})", rows(state).len())
    }

    fn render(&mut self, frame: &mut Frame, area: Rect, state: &AppState) {
        self.cursor.render(frame, area, listing(state), state);
    }

    fn handle(&mut self, action: Action, state: &AppState) -> Option<Command> {
        let l = listing(state);
        match action {
            Action::Select | Action::Triage => Some(match self.cursor.current(&l, state) {
                Some(key) => Command::Triage(key.to_string()),
                None => Command::Redraw,
            }),
            _ => self.cursor.handle(action, &l, state),
        }
    }

    fn hints(&self) -> &'static [Hint] {
        &[(&[Action::Down, Action::Up], "move"), (&[Action::Triage], "triage"), (&[Action::Jot], "jot")]
    }
}

//! Things to watch, hear and read, by type: list items (`○`, wanted some day) and the ones
//! promoted to tasks (`▸`) with their action's state. `+` promotes, `!` retries a failed action.

use std::collections::BTreeMap;

use ratatui::{
    Frame,
    layout::Rect,
    style::Style,
    text::{Line, Span},
};
use tend::{Stage, State};

use super::planning::{Cursor, Listing};
use super::{Hint, Pane};
use crate::app::{AppState, Row};
use crate::keys::Action;
use crate::ui::{Command, theme};

#[derive(Default)]
pub struct Lists {
    cursor: Cursor,
}

/// Open typed rows that are list items or promoted tasks, by type. Types the registry lists
/// come first in its order; a type only the tasks name is still shown.
fn by_type(state: &AppState) -> BTreeMap<String, Vec<&Row>> {
    let mut map: BTreeMap<String, Vec<&Row>> = BTreeMap::new();
    for (name, _) in state.registry.listable() {
        map.entry(name.clone()).or_default();
    }
    for r in state.rows.iter().filter(|r| !r.item.is_done()) {
        let t = &r.item.planning.tend;
        let Some(ty) = &t.ty else { continue };
        let listable = state.registry.types.get(ty).is_none_or(|d| d.is_listable());
        if listable && matches!(t.stage, Some(Stage::List | Stage::Task | Stage::Logged)) {
            map.entry(ty.clone()).or_default().push(r);
        }
    }
    for rows in map.values_mut() {
        // List items first, then tasks; alphabetical within each.
        rows.sort_by(|a, b| {
            let rank = |r: &Row| r.item.planning.tend.stage != Some(Stage::List);
            rank(a).cmp(&rank(b)).then_with(|| a.item.title.to_lowercase().cmp(&b.item.title.to_lowercase()))
        });
    }
    map
}

/// `◆ ` on a held row, like the plan panes' marker.
fn held(r: &Row, state: &AppState) -> Span<'static> {
    if state.grabbed.iter().any(|k| k == r.item.key()) {
        Span::styled("◆ ", theme::accent())
    } else {
        Span::raw("  ")
    }
}

/// `  p. 143/428 · ~5.2 h left`, `  ep. 3/10`, `  1995 · 170 min`: the entry's fields in short,
/// and the time it has left, if any.
fn progress(r: &Row, state: &AppState) -> String {
    let fields = r.item.planning.fields.progress();
    let left = crate::app::time_left(state, &r.item).map(|(m, _)| format!("{} left", crate::app::fmt_minutes(m)));
    let parts: Vec<String> = fields.into_iter().chain(left).collect();
    if parts.is_empty() { String::new() } else { format!("  {}", parts.join(" · ")) }
}

pub fn state_style(s: Option<State>) -> Style {
    match s {
        Some(State::Ready | State::Done) => theme::good(),
        Some(State::Failed) => theme::bad(),
        Some(State::Grabbed | State::Running) => theme::accent(),
        Some(State::Requested | State::Wanted) => theme::warn(),
        None => theme::dim(),
    }
}

fn listing(state: &AppState) -> Listing {
    let mut l = Listing::default();
    let types = by_type(state);
    if types.is_empty() {
        let why = state.registry_error.as_deref().unwrap_or("no listable types in the registry");
        l.push(Line::styled(format!("Nothing listed ({why})."), theme::dim()));
    }
    for (ty, rows) in types {
        if !l.lines.is_empty() {
            l.push(Line::default());
        }
        let listed = rows.iter().filter(|r| r.item.planning.tend.stage == Some(Stage::List)).count();
        let area = match state.registry.types.get(&ty) {
            Some(d) => d.area.clone().unwrap_or_default(),
            None => "not in the registry".into(),
        };
        l.push(Line::from(vec![
            Span::styled(ty.clone(), theme::accent()),
            Span::styled(format!(" · {area} · {listed} listed · {} in progress", rows.len() - listed), theme::dim()),
        ]));
        for r in rows {
            let t = &r.item.planning.tend;
            let line = if t.stage == Some(Stage::List) {
                Line::from(vec![
                    held(r, state),
                    Span::styled("○ ", theme::dim()),
                    Span::raw(r.item.title.clone()),
                    Span::styled(progress(r, state), theme::dim()),
                ])
            } else {
                Line::from(vec![
                    held(r, state),
                    Span::styled("▸ ", state_style(t.state)),
                    Span::raw(r.item.title.clone()),
                    Span::styled(progress(r, state), theme::dim()),
                    Span::styled(format!("  {}", t.badge()), state_style(t.state)),
                ])
            };
            l.pick(line, r.item.key());
        }
    }
    l
}

impl Pane for Lists {
    fn order(&self, state: &AppState) -> Vec<String> {
        listing(state).order()
    }

    fn title(&self, state: &AppState) -> String {
        let types = by_type(state);
        let all: Vec<&&Row> = types.values().flatten().collect();
        let listed = all.iter().filter(|r| r.item.planning.tend.stage == Some(Stage::List)).count();
        let failed = all.iter().filter(|r| r.item.planning.tend.state == Some(State::Failed)).count();
        let failed = if failed > 0 { format!(" · {failed} failed") } else { String::new() };
        format!("Lists · {listed} listed · {} in progress{failed}", all.len() - listed)
    }

    fn render(&mut self, frame: &mut Frame, area: Rect, state: &AppState) {
        self.cursor.render(frame, area, listing(state), state);
    }

    fn handle(&mut self, action: Action, state: &AppState) -> Option<Command> {
        match action {
            Action::LogAdHoc => Some(Command::LogAdHoc(self.cursor.current(&listing(state), state).map(str::to_string))),
            Action::ListAdd => Some(Command::ListForm(None)),
            Action::ListEdit => self.cursor.current(&listing(state), state).map(|k| Command::ListForm(Some(k.to_string()))),
            _ => self.cursor.handle(action, &listing(state), state),
        }
    }

    fn hints(&self) -> &'static [Hint] {
        &[
            (&[Action::Promote], "promote"),
            (&[Action::Retry], "retry"),
            (&[Action::BreakDown], "split"),
            (&[Action::MarkDone], "finish"),
            (&[Action::LogAdHoc], "log"),
            (&[Action::ListAdd], "add"),
            (&[Action::ListEdit], "edit"),
            (&[Action::Grab, Action::Drop], "grab/drop"),
            (&[Action::Visual], "range"),
        ]
    }
}

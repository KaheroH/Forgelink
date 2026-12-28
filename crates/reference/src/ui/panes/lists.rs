//! Things to watch, hear, read and play, by type. Within a type: in progress (`▸`, with the
//! action's state), in progress with nothing logged yet (`▹`), paused (`‖`), listed (`○`,
//! looked up, not begun), and with the filter's
//! switch on, finished (`✓`) and dropped (`✗`). `v` picks the types and that switch; `+`
//! promotes (or resumes, or starts a finished one again), `z` pauses and resumes, `-` unmarks,
//! `d` finishes or drops, `!` retries a failed action.

use std::collections::BTreeMap;

use ratatui::{
    Frame,
    layout::Rect,
    style::Style,
    text::{Line, Span},
};
use tend::State;
use tend::lifecycle::{Group, Phase};

use super::planning::{Cursor, Listing};
use super::{Hint, Pane};
use crate::app::{AppState, Row};
use crate::keys::Action;
use crate::ui::{Command, theme};

#[derive(Default)]
pub struct Lists {
    cursor: Cursor,
}

/// A row's phase, when it's a listable media entry (a type with an area, or one the registry
/// doesn't know).
fn phase(state: &AppState, r: &Row) -> Option<(String, Phase)> {
    let t = &r.item.planning.tend;
    let ty = t.ty.clone()?;
    if r.item.planning.parent.is_some() || !state.registry.types.get(&ty).is_none_or(|d| d.is_listable()) {
        return None;
    }
    Some((ty, t.phase(r.item.is_done())?))
}

/// Every type Lists knows (the registry's listable ones in its order, then any only the tasks
/// name), with its open and finished-or-dropped counts, for the filter picker.
pub fn type_counts(state: &AppState) -> Vec<(String, usize, usize)> {
    let mut map: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for (name, _) in state.registry.listable() {
        map.entry(name.clone()).or_default();
    }
    for r in &state.rows {
        if let Some((ty, p)) = phase(state, r) {
            let c = map.entry(ty).or_default();
            if p.is_open() { c.0 += 1 } else { c.1 += 1 }
        }
    }
    map.into_iter().map(|(t, (o, d))| (t, o, d)).collect()
}

/// The rows the filter lets through, by type, each type's in Lists order: group, then title.
fn by_type(state: &AppState) -> BTreeMap<String, Vec<(&Row, Group)>> {
    let filter = &state.saved.lists;
    let mut map: BTreeMap<String, Vec<(&Row, Group)>> = BTreeMap::new();
    for (name, _) in state.registry.listable() {
        if !filter.hidden_types.contains(name) {
            map.entry(name.clone()).or_default();
        }
    }
    for r in &state.rows {
        let Some((ty, p)) = phase(state, r) else { continue };
        if filter.hidden_types.contains(&ty) || (!p.is_open() && !filter.done) {
            continue;
        }
        map.entry(ty).or_default().push((r, Group::of(p, state.entry_started(&r.item))));
    }
    for rows in map.values_mut() {
        rows.sort_by(|(a, pa), (b, pb)| pa.cmp(pb).then_with(|| a.item.title.to_lowercase().cmp(&b.item.title.to_lowercase())));
    }
    map
}

/// `2 in progress · 1 not begun · 12 listed`: each group present, in Lists order.
fn counts(groups: impl Iterator<Item = Group>) -> String {
    let mut n: BTreeMap<Group, usize> = BTreeMap::new();
    for g in groups {
        *n.entry(g).or_default() += 1;
    }
    let parts: Vec<String> = n.iter().map(|(p, c)| format!("{c} {}", p.label())).collect();
    if parts.is_empty() { "empty".into() } else { parts.join(" · ") }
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

fn group_style(g: Group, s: Option<State>) -> Style {
    match g {
        Group::Begun | Group::NotBegun => state_style(s),
        Group::Paused => theme::warn(),
        Group::Listed => theme::dim(),
        Group::Finished => theme::good(),
        Group::Dropped => theme::bad(),
    }
}

pub(crate) fn listing(state: &AppState) -> Listing {
    let mut l = Listing::default();
    let types = by_type(state);
    if types.is_empty() {
        let why = match (&state.registry_error, state.saved.lists.hidden_types.is_empty()) {
            (_, false) => "every type is filtered out: v picks them".to_string(),
            (Some(e), _) => e.clone(),
            (None, _) => "no listable types in the registry".into(),
        };
        l.push(Line::styled(format!("Nothing listed ({why})."), theme::dim()));
    }
    for (ty, rows) in types {
        if !l.lines.is_empty() {
            l.push(Line::default());
        }
        let area = match state.registry.types.get(&ty) {
            Some(d) => d.area.clone().unwrap_or_default(),
            None => "not in the registry".into(),
        };
        l.push(Line::from(vec![
            Span::styled(ty.clone(), theme::accent()),
            Span::styled(format!(" · {area} · {}", counts(rows.iter().map(|(_, p)| *p))), theme::dim()),
        ]));
        for (r, p) in rows {
            let t = &r.item.planning.tend;
            let mut spans = vec![
                held(r, state),
                Span::styled(format!("{} ", p.mark()), group_style(p, t.state)),
                Span::raw(r.item.title.clone()),
                Span::styled(progress(r, state), theme::dim()),
            ];
            match p {
                // A listed entry's state is its lookup's: shown only when it failed.
                Group::Listed if t.state == Some(State::Failed) => spans.push(Span::styled(format!("  lookup {}", t.badge()), theme::bad())),
                Group::Begun | Group::NotBegun | Group::Paused if !t.badge().is_empty() => spans.push(Span::styled(format!("  {}", t.badge()), state_style(t.state))),
                Group::Finished | Group::Dropped => {
                    if let Some(day) = r.item.planning.completed {
                        spans.push(Span::styled(format!("  {}", day.format("%d %b %Y")), theme::dim()));
                    }
                }
                _ => {}
            }
            l.pick(Line::from(spans), r.item.key());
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
        let all: Vec<&(&Row, Group)> = types.values().flatten().collect();
        let failed = all.iter().filter(|(r, g)| !matches!(g, Group::Finished | Group::Dropped) && r.item.planning.tend.state == Some(State::Failed)).count();
        let failed = if failed > 0 { format!(" · {failed} failed") } else { String::new() };
        let hidden = state.saved.lists.hidden_types.len();
        let hidden = if hidden > 0 { format!(" · {hidden} types hidden") } else { String::new() };
        format!("Lists · {}{failed}{hidden}", counts(all.iter().map(|(_, p)| *p)))
    }

    fn render(&mut self, frame: &mut Frame, area: Rect, state: &AppState) {
        self.cursor.render(frame, area, listing(state), state);
    }

    fn handle(&mut self, action: Action, state: &AppState) -> Option<Command> {
        match action {
            Action::LogAdHoc => Some(Command::LogAdHoc(self.cursor.current(&listing(state), state).map(str::to_string))),
            Action::ListAdd => Some(Command::ListForm(None)),
            Action::ListEdit => self.cursor.current(&listing(state), state).map(|k| Command::ListForm(Some(k.to_string()))),
            Action::ListFilter => Some(Command::ListFilter),
            _ => self.cursor.handle(action, &listing(state), state),
        }
    }

    fn hints(&self) -> &'static [Hint] {
        &[
            (&[Action::Promote], "promote/again"),
            (&[Action::Pause], "pause"),
            (&[Action::Unmark], "unmark"),
            (&[Action::ListFilter], "filter"),
            (&[Action::Retry], "retry"),
            (&[Action::BreakDown], "split"),
            (&[Action::MarkDone], "finish/drop"),
            (&[Action::LogAdHoc], "log"),
            (&[Action::ListAdd], "add"),
            (&[Action::ListEdit], "edit"),
            (&[Action::Grab, Action::Drop], "grab/drop"),
            (&[Action::Visual], "range"),
        ]
    }
}

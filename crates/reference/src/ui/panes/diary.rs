//! The media diary: every finished film, series, book, paper or album, and every finished chunk
//! of one (`pp. 101–200`), newest first, by month, with the feelings and note logged as it was
//! finished. An entry dropped part-way is marked `✗` with how far it got. `stats` (Stats pane)
//! is the same events counted by month, dropped apart from finished.

use std::collections::BTreeMap;

use chrono::{Datelike, NaiveDate};
use ratatui::{
    Frame,
    layout::Rect,
    text::{Line, Span},
};
use tend::Split;

use super::planning::{Cursor, Listing};
use super::{Hint, Pane};
use crate::app::{AppState, Row};
use crate::keys::Action;
use crate::ui::{Command, theme};

/// One finished thing: an entry, or a chunk of one.
pub struct Event<'a> {
    pub row: &'a Row,
    pub day: NaiveDate,
    /// The entry's type (`film`, `book`): the chunk's parent's, for a chunk.
    pub ty: String,
    pub chunk: bool,
    /// An entry given up part-way (`tend_outcome:dropped`).
    pub dropped: bool,
    pub split: Option<Split>,
    /// Pages or episodes this event covers (see `events`).
    pub amount: u32,
    /// Minutes watched: a film's runtime, or episodes × the series' episode length.
    pub minutes: u32,
    /// Minutes read: the time given at `d`, else the pages at the type's reading speed.
    pub read: f64,
}

/// Minutes `pages` of `entry` took: `given`, else an estimate at the type's speed.
fn read_minutes(state: &AppState, entry: &Row, pages: u32, given: Option<u32>) -> f64 {
    given.map(f64::from).unwrap_or_else(|| {
        crate::app::unit_minutes(state, &entry.item, Split::Pages).map_or(0.0, |each| each * f64::from(pages))
    })
}

fn number(row: &Row, key: &str) -> Option<u32> {
    row.item.planning.fields.get(key).and_then(|v| v.parse().ok())
}

/// The entry's type, when `row` is a tend media entry (its type has an area).
fn media_type(state: &AppState, row: &Row) -> Option<String> {
    let ty = row.item.planning.tend.ty.clone()?;
    state.registry.types.get(&ty)?.area.as_ref()?;
    Some(ty)
}

/// Finished entries and chunks, newest first. A chunk's amount is its span. An entry's is what
/// its finished chunks didn't cover of its total, so a book read in chunks isn't counted twice
/// and one finished in a sitting counts whole.
pub fn events(state: &AppState) -> Vec<Event<'_>> {
    let by_key: BTreeMap<&str, &Row> = state.rows.iter().map(|r| (r.item.key(), r)).collect();
    let mut chunked: BTreeMap<&str, u32> = BTreeMap::new();
    let mut out = vec![];
    for row in &state.rows {
        let Some(day) = row.item.planning.completed else { continue };
        let Some((from, to)) = row.item.planning.tend.span else { continue };
        let Some(parent) = row.item.planning.parent.as_deref().and_then(|p| by_key.get(p)) else { continue };
        let Some(ty) = media_type(state, parent) else { continue };
        let split = state.registry.types.get(&ty).and_then(|t| t.split);
        let amount = to.saturating_sub(from) + 1;
        *chunked.entry(parent.item.key()).or_default() += amount;
        let minutes = match split {
            Some(Split::Episodes) => number(parent, "runtime").unwrap_or(0) * amount,
            _ => 0,
        };
        let read = match split {
            Some(Split::Pages) => read_minutes(state, parent, amount, row.item.planning.tend.minutes),
            _ => 0.0,
        };
        out.push(Event { row, day, ty, chunk: true, dropped: false, split, amount, minutes, read });
    }
    for row in &state.rows {
        let Some(day) = row.item.planning.completed else { continue };
        if row.item.planning.parent.is_some() {
            continue;
        }
        let Some(ty) = media_type(state, row) else { continue };
        let split = state.registry.types.get(&ty).and_then(|t| t.split);
        let dropped = row.item.planning.tend.dropped;
        // A game counts only its played sessions: finishing one isn't playing its time to beat.
        // A dropped entry counts up to where it got, not its end.
        let amount = split
            .filter(|s| *s != Split::Time)
            .and_then(|s| number(row, if dropped { s.fields().0 } else { s.fields().1 }))
            .map_or(0, |upto| upto.saturating_sub(chunked.get(row.item.key()).copied().unwrap_or(0)));
        let area = state.registry.types.get(&ty).and_then(|t| t.area.clone()).unwrap_or_default();
        let minutes = match split {
            Some(Split::Episodes) => number(row, "runtime").unwrap_or(0) * amount,
            None if area == "watching" && !dropped => number(row, "runtime").unwrap_or(0),
            _ => 0,
        };
        let read = match split {
            Some(Split::Pages) if amount > 0 => read_minutes(state, row, amount, None),
            _ => 0.0,
        };
        out.push(Event { row, day, ty, chunk: false, dropped, split, amount, minutes, read });
    }
    out.sort_by(|a, b| b.day.cmp(&a.day).then_with(|| a.row.item.title.cmp(&b.row.item.title)));
    out
}

/// `1 session`, `3 sessions`: finished chunks.
fn sessions(n: usize) -> String {
    if n == 1 { "1 session".into() } else { format!("{n} sessions") }
}

/// The first day of `day`'s month, the key both panes group by.
pub fn month_of(day: NaiveDate) -> NaiveDate {
    day.with_day(1).unwrap_or(day)
}

#[derive(Default)]
pub struct Diary {
    cursor: Cursor,
}

fn line(e: &Event) -> Line<'static> {
    let item = &e.row.item;
    let mut spans = vec![
        Span::styled(format!("{}  ", e.day.format("%a %d")), theme::dim()),
        Span::styled(format!("{:<8}", e.ty), if e.chunk { theme::dim() } else { theme::accent() }),
        Span::raw(item.title.clone()),
    ];
    if e.dropped {
        let at = item.planning.fields.progress().map(|p| format!(" at {p}")).unwrap_or_default();
        spans.push(Span::styled(format!("  ✗ dropped{at}"), theme::bad()));
    }
    let feelings = &item.planning.tend.feelings;
    if !feelings.is_empty() {
        spans.push(Span::styled(format!("  · {}", feelings.join(", ")), theme::warn()));
    }
    if let Some(note) = &item.planning.closing_note {
        let first = note.lines().next().unwrap_or_default();
        spans.push(Span::styled(format!("  “{first}”"), theme::dim()));
    }
    Line::from(spans)
}

fn listing(state: &AppState) -> Listing {
    let mut l = Listing::default();
    let events = events(state);
    if events.is_empty() {
        l.push(Line::styled("Nothing finished yet: d on a film, book or chunk logs it here.", theme::dim()));
    }
    let mut month = None;
    for (i, e) in events.iter().enumerate() {
        let m = month_of(e.day);
        if month != Some(m) {
            month = Some(m);
            let this: Vec<&Event> = events[i..].iter().take_while(|x| month_of(x.day) == m).collect();
            let entries = this.iter().filter(|x| !x.chunk && !x.dropped).count();
            let dropped = this.iter().filter(|x| x.dropped).count();
            let chunks = this.iter().filter(|x| x.chunk).count();
            let dropped = if dropped > 0 { format!(" · {dropped} dropped") } else { String::new() };
            if !l.lines.is_empty() {
                l.push(Line::default());
            }
            l.push(Line::from(vec![
                Span::styled(m.format("%B %Y").to_string(), theme::key()),
                Span::styled(format!(" · {entries} finished{dropped} · {}", sessions(chunks)), theme::dim()),
            ]));
        }
        l.pick(line(e), e.row.item.key());
    }
    l
}

impl Pane for Diary {
    fn order(&self, state: &AppState) -> Vec<String> {
        listing(state).order()
    }

    fn title(&self, state: &AppState) -> String {
        let events = events(state);
        let entries = events.iter().filter(|e| !e.chunk && !e.dropped).count();
        let dropped = events.iter().filter(|e| e.dropped).count();
        let chunks = events.iter().filter(|e| e.chunk).count();
        let dropped = if dropped > 0 { format!(" · {dropped} dropped") } else { String::new() };
        format!("Diary · {entries} finished{dropped} · {}", sessions(chunks))
    }

    fn render(&mut self, frame: &mut Frame, area: Rect, state: &AppState) {
        self.cursor.render(frame, area, listing(state), state);
    }

    fn handle(&mut self, action: Action, state: &AppState) -> Option<Command> {
        match action {
            Action::Select => self.cursor.show_parent(&listing(state), state),
            // Edit what was logged: the finishing popups again, filled in.
            Action::Comment => {
                let listing = listing(state);
                self.cursor.current(&listing, state).map(|key| Command::Relog(key.to_string())).or(Some(Command::Redraw))
            }
            Action::LogAdHoc => Some(Command::LogAdHoc(self.cursor.current(&listing(state), state).map(str::to_string))),
            _ => self.cursor.handle(action, &listing(state), state),
        }
    }

    fn hints(&self) -> &'static [Hint] {
        &[(&[Action::Down, Action::Up], "move"), (&[Action::Select], "entry"), (&[Action::Comment], "edit"), (&[Action::LogAdHoc], "log")]
    }
}

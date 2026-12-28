//! Panes: self-contained widgets that read `AppState` and turn keys into `Command`s.
//!
//! To add a pane, write a struct that implements `Pane` and add it to `REGISTRY`. It then shows
//! up in the Ctrl-w pickers and can be named in `[[view]]` layouts.

mod agenda;
mod areas;
mod backlog;
mod day;
mod detail;
pub mod diary;
mod directory;
mod done;
pub(crate) use detail::{chunk_lines, link_lines};
mod epics;
mod forges;
mod inbox;
mod items;
pub mod lists;
mod log;
mod planning;
mod stats;
mod tendapp;
mod week;

use ratatui::{
    Frame,
    layout::Rect,
    style::Modifier,
    text::Span,
    widgets::{Cell, Row, TableState},
};

use super::{Command, theme};
use crate::app::AppState;
use crate::keys::Action;
use crate::sort::{Sort, SortKey};

pub trait Pane {
    fn title(&self, state: &AppState) -> String;

    /// Draw inside `area`. The border and title are drawn for you.
    fn render(&mut self, frame: &mut Frame, area: Rect, state: &AppState);

    /// What an action means to this pane while focused. `None` falls through to the global
    /// meaning.
    fn handle(&mut self, _action: Action, _state: &AppState) -> Option<Command> {
        None
    }

    /// The keys of the rows this pane lists, top to bottom, for `V` ranges. Empty for panes
    /// whose rows can't be grabbed.
    fn order(&self, _state: &AppState) -> Vec<String> {
        vec![]
    }

    /// Footer hints while focused: the actions, whose keys the keymap supplies, and what they do.
    fn hints(&self) -> &'static [Hint] {
        &[]
    }
}

/// `(&[Action::Left, Action::Right], "day")` shows as `h/i day`.
pub type Hint = (&'static [Action], &'static str);

pub struct PaneKind {
    pub name: &'static str,
    pub about: &'static str,
    make: fn() -> Box<dyn Pane>,
}

pub const REGISTRY: &[PaneKind] = &[
    PaneKind {
        name: "week",
        about: "The plan's week, each day's load against capacity",
        make: || Box::new(week::Week),
    },
    PaneKind {
        name: "day",
        about: "One day's tasks, with what's carried over and what's due",
        make: || Box::new(day::Day::default()),
    },
    PaneKind {
        name: "agenda",
        about: "Every day after today with something on it",
        make: || Box::new(agenda::Agenda::default()),
    },
    PaneKind {
        name: "backlog",
        about: "What isn't on a day yet, soonest deadline first",
        make: || Box::new(backlog::Backlog::default()),
    },
    PaneKind {
        name: "items",
        about: "Issues and MRs with their next step",
        make: || Box::new(items::Items::default()),
    },
    PaneKind {
        name: "detail",
        about: "Status and next steps for the selected item",
        make: || Box::new(detail::Detail::default()),
    },
    PaneKind {
        name: "epics",
        about: "Epics your work is in or you opened, with progress",
        make: || Box::new(epics::Epics::default()),
    },
    PaneKind {
        name: "log",
        about: "What you tracked and noted on a day",
        make: || Box::new(log::Log::default()),
    },
    PaneKind {
        name: "forges",
        about: "Forge status and time-tracking mode; Space hides a forge",
        make: || Box::new(forges::Forges::default()),
    },
    PaneKind {
        name: "areas",
        about: "Open and today counts per area (coding, reading, …); Space hides an area",
        make: || Box::new(areas::Areas::default()),
    },
    PaneKind {
        name: "done",
        about: "What was finished each day, newest first, with per-area counts",
        make: || Box::new(done::Done::default()),
    },
    PaneKind {
        name: "inbox",
        about: "Notes jotted down and not yet triaged; m makes one a list item or a task",
        make: || Box::new(inbox::Inbox::default()),
    },
    PaneKind {
        name: "lists",
        about: "Things to watch, hear and read, by type; + promotes, ! retries",
        make: || Box::new(lists::Lists::default()),
    },
    PaneKind {
        name: "diary",
        about: "Finished films, books, albums and chunks by month, with feelings and notes",
        make: || Box::new(diary::Diary::default()),
    },
    PaneKind {
        name: "stats",
        about: "The diary by month: finished by type, pages, episodes, hours, feelings",
        make: || Box::new(stats::Stats::default()),
    },
    PaneKind {
        name: "directory",
        about: "tend's apps with unit health, types and open tasks; l opens one",
        make: || Box::new(directory::Directory::default()),
    },
    PaneKind {
        name: "app",
        about: "The Directory's selected app: units, timers and task types",
        make: || Box::new(tendapp::TendApp::default()),
    },
];

pub fn create(name: &str) -> Option<Box<dyn Pane>> {
    REGISTRY.iter().find(|k| k.name == name).map(|k| (k.make)())
}

/// Format a duration as `h:mm`.
pub fn hm(d: chrono::Duration) -> String {
    let m = d.num_minutes().max(0);
    format!("{}:{:02}", m / 60, m % 60)
}

/// `just now`, then `5h ago` up to two days, `3d ago` after that.
pub fn ago(at: chrono::DateTime<chrono::Utc>) -> String {
    let hours = (chrono::Utc::now() - at).num_hours();
    if hours < 1 {
        "just now".into()
    } else if hours < 48 {
        format!("{hours}h ago")
    } else {
        format!("{}d ago", hours / 24)
    }
}

/// Actions every table pane shares, htop-style.
enum TableKey {
    ToggleHeaders,
    /// Previous / next sort key.
    Cycle(isize),
    /// Invert the current one.
    Flip,
}

fn table_key(action: Action) -> Option<TableKey> {
    Some(match action {
        Action::ToggleHeaders => TableKey::ToggleHeaders,
        Action::SortPrev => TableKey::Cycle(-1),
        Action::SortNext => TableKey::Cycle(1),
        Action::SortInvert => TableKey::Flip,
        _ => return None,
    })
}

impl TableKey {
    /// The sort this key leads to, or `None` for the headers toggle.
    fn apply<K: SortKey>(&self, sort: Sort<K>) -> Option<Sort<K>> {
        match self {
            TableKey::ToggleHeaders => None,
            TableKey::Cycle(d) => Some(sort.cycled(*d)),
            TableKey::Flip => Some(sort.flipped()),
        }
    }
}

const TABLE_HINTS: [Hint; 2] = [
    (&[Action::SortPrev, Action::SortNext], "sort"),
    (
        &[Action::SortInvert, Action::ToggleHeaders],
        "invert/headers",
    ),
];

/// A header row, with the arrow on the column the sort is keyed on. Columns pass the sort key
/// they show, if any.
fn header<K: SortKey>(columns: &[(&'static str, Option<K>)], sort: Sort<K>) -> Row<'static> {
    let style = theme::dim().add_modifier(Modifier::BOLD);
    Row::new(columns.iter().map(|(name, key)| {
        let text = match key {
            Some(k) if *k == sort.key => {
                format!("{name} {}", if sort.reversed { "▲" } else { "▼" })
            }
            _ => name.to_string(),
        };
        Cell::from(Span::styled(text, style))
    }))
}

/// Sets a table's first visible row so the selection keeps `flowmap::scroll::SCROLL_PADDING`
/// rows above and below it. Ratatui then leaves the offset alone, since the selection is already
/// in view. `height` is the table's area, `header` whether a header row takes one line of it.
fn table_scroll(table: &mut TableState, len: usize, height: u16, header: bool) {
    let rows = usize::from(height).saturating_sub(usize::from(header));
    let Some(cursor) = table.selected() else {
        return;
    };
    let offset = flowmap::scroll::offset(table.offset(), cursor, len, rows);
    if offset != table.offset() {
        tracing::trace!(
            cursor,
            len,
            rows,
            from = table.offset(),
            to = offset,
            "scrolled table to keep its margin"
        );
    }
    *table.offset_mut() = offset;
}

/// Shared scrolling for text panes.
fn scroll_key(action: Action, scroll: &mut u16) -> bool {
    match action {
        Action::Down => *scroll = scroll.saturating_add(1),
        Action::Up => *scroll = scroll.saturating_sub(1),
        Action::PageDown => *scroll = scroll.saturating_add(10),
        Action::PageUp => *scroll = scroll.saturating_sub(10),
        Action::Top => *scroll = 0,
        _ => return false,
    }
    true
}

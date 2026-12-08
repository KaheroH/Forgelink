//! Panes: self-contained widgets that read `AppState` and turn keys into `Command`s.
//!
//! To add a pane, write a struct that implements `Pane` and add it to `REGISTRY`. It then shows
//! up in the Ctrl-w pickers and can be named in `[[view]]` layouts.

mod detail;
mod epics;
mod forges;
mod items;
mod log;

use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent},
    layout::Rect,
    style::Modifier,
    text::Span,
    widgets::{Cell, Row},
};

use super::{Command, theme};
use crate::app::AppState;
use crate::sort::{Sort, SortKey};

pub trait Pane {
    fn title(&self, state: &AppState) -> String;

    /// Draw inside `area`. The border and title are drawn for you.
    fn render(&mut self, frame: &mut Frame, area: Rect, state: &AppState);

    /// Keys this pane understands while focused. `None` falls through to the global bindings.
    fn handle_key(&mut self, _key: KeyEvent, _state: &AppState) -> Option<Command> {
        None
    }

    /// Short `(key, action)` hints for the footer while focused.
    fn hints(&self) -> &'static [(&'static str, &'static str)] {
        &[]
    }
}

pub struct PaneKind {
    pub name: &'static str,
    pub about: &'static str,
    make: fn() -> Box<dyn Pane>,
}

pub const REGISTRY: &[PaneKind] = &[
    PaneKind {
        name: "items",
        about: "Issues, MRs and TODOs with their next step",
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

/// Keys every table pane shares, htop-style.
enum TableKey {
    ToggleHeaders,
    /// `<` / `>`: previous / next sort key.
    Cycle(isize),
    /// `I`: invert the current one.
    Flip,
}

fn table_key(key: KeyEvent) -> Option<TableKey> {
    Some(match key.code {
        KeyCode::Char('H') => TableKey::ToggleHeaders,
        KeyCode::Char('<') => TableKey::Cycle(-1),
        KeyCode::Char('>') => TableKey::Cycle(1),
        KeyCode::Char('I') => TableKey::Flip,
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

const TABLE_HINTS: [(&str, &str); 2] = [("< >", "sort"), ("I/H", "invert/headers")];

/// A header row, with the arrow on the column the sort is keyed on. Columns pass the sort key
/// they show, if any.
fn header<K: SortKey>(columns: &[(&'static str, Option<K>)], sort: Sort<K>) -> Row<'static> {
    let style = theme::DIM.add_modifier(Modifier::BOLD);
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

/// Shared scrolling for text panes: j/k, PageUp/PageDown, g.
fn scroll_key(key: KeyEvent, scroll: &mut u16) -> bool {
    use ratatui::crossterm::event::KeyCode::*;
    match key.code {
        Char('j') | Down => *scroll = scroll.saturating_add(1),
        Char('k') | Up => *scroll = scroll.saturating_sub(1),
        PageDown => *scroll = scroll.saturating_add(10),
        PageUp => *scroll = scroll.saturating_sub(10),
        Char('g') | Home => *scroll = 0,
        _ => return false,
    }
    true
}

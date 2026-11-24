//! Styles in one place, so a palette change is a one-file edit.

use ratatui::style::{Color, Modifier, Style};

use crate::model::ItemKind;

pub const DIM: Style = Style::new().fg(Color::DarkGray);
pub const GOOD: Style = Style::new().fg(Color::Green);
pub const WARN: Style = Style::new().fg(Color::Yellow);
pub const BAD: Style = Style::new().fg(Color::Red);
pub const TODO: Style = Style::new().fg(Color::Blue);
pub const TRACKING: Style = Style::new().fg(Color::Green).add_modifier(Modifier::BOLD);
pub const FOCUS: Style = Style::new().fg(Color::Magenta);
pub const KEY: Style = Style::new().fg(Color::Magenta).add_modifier(Modifier::BOLD);

pub fn kind(kind: ItemKind) -> Style {
    match kind {
        ItemKind::MergeRequest => Style::new().fg(Color::Magenta),
        ItemKind::Issue => Style::new().fg(Color::Cyan),
        ItemKind::Other => DIM,
        ItemKind::Task => Style::new().fg(Color::Green),
    }
}

pub fn priority(rank: i64) -> Style {
    match rank {
        4.. => BAD,
        3 => WARN,
        _ => Style::new(),
    }
}

/// Red when overdue, yellow within two weeks.
pub fn due(date: chrono::NaiveDate) -> Style {
    match (date - chrono::Local::now().date_naive()).num_days() {
        ..0 => BAD,
        0..14 => WARN,
        _ => DIM,
    }
}

pub fn urgency(urgency: u8) -> Style {
    match urgency {
        8.. => BAD,
        5..=7 => WARN,
        2..=4 => Style::new(),
        _ => DIM,
    }
}

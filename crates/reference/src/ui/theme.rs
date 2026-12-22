//! Styles in one place, so a palette change is a one-file edit.
//!
//! Colours come from Carnation (`flowmap::palette`, canonical copy in KaheroH/nixos
//! `themes/carnation.nix`), mapped by hue onto the base16 slots the terminal's ANSI colours use:
//! red BASE08, yellow BASE0A, green BASE0B, cyan BASE0C, blue BASE0D, magenta BASE0E,
//! dark gray BASE03.

use flowmap::palette as pal;
use ratatui::{
    buffer::Buffer,
    style::{Color, Modifier, Style},
};

use crate::model::ItemKind;

pub const DIM: Style = Style::new().fg(pal::MUTED);
pub const GOOD: Style = Style::new().fg(pal::OK);
pub const WARN: Style = Style::new().fg(pal::WARN);
pub const BAD: Style = Style::new().fg(pal::ERROR);
pub const ACCENT: Style = Style::new().fg(pal::INFO);
pub const TRACKING: Style = Style::new().fg(pal::OK).add_modifier(Modifier::BOLD);
pub const FOCUS: Style = Style::new().fg(pal::ACCENT);
pub const KEY: Style = Style::new().fg(pal::ACCENT).add_modifier(Modifier::BOLD);
/// Today's column header in the week pane.
pub const TODAY: Style = Style::new().fg(pal::BASE0C).add_modifier(Modifier::BOLD);

pub fn kind(kind: ItemKind) -> Style {
    match kind {
        ItemKind::MergeRequest => Style::new().fg(pal::ACCENT),
        ItemKind::Issue => Style::new().fg(pal::BASE0C),
        ItemKind::Task => Style::new().fg(pal::OK),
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

/// Give every cell still on the terminal's default colours Carnation's background and
/// foreground. Runs over the finished frame, so it also covers areas widgets `Clear` (modals,
/// the flow view) and leaves explicit colours alone. Reversed cells swap the two, as before.
pub fn paint_background(buf: &mut Buffer) {
    for cell in buf.content.iter_mut() {
        if cell.bg == Color::Reset {
            cell.bg = pal::BG;
        }
        if cell.fg == Color::Reset {
            cell.fg = pal::FG;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::layout::Rect;

    #[test]
    fn paints_only_default_cells() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 3, 1));
        buf[(1, 0)].set_fg(pal::ERROR);
        buf[(2, 0)].set_bg(pal::SELECTION);
        paint_background(&mut buf);
        assert_eq!((buf[(0, 0)].fg, buf[(0, 0)].bg), (pal::FG, pal::BG));
        assert_eq!((buf[(1, 0)].fg, buf[(1, 0)].bg), (pal::ERROR, pal::BG));
        assert_eq!((buf[(2, 0)].fg, buf[(2, 0)].bg), (pal::FG, pal::SELECTION));
    }
}

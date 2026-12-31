//! Styles in one place, so a palette change is a one-file edit.
//!
//! Colours come from the active theme through the shared `palette` crate (KaheroH/palette),
//! which loads `~/.config/theme/palette.toml` and reloads it live. Each function reads the
//! current theme, so the next frame after a reload uses the new colours. Roles first; the two
//! cyan uses have no role and take base16 slot 0x0C.

use palette::tui as pal;
use ratatui::{
    buffer::Buffer,
    style::{Color, Modifier, Style},
};

use crate::model::ItemKind;

pub fn dim() -> Style {
    Style::new().fg(pal::muted())
}
pub fn good() -> Style {
    Style::new().fg(pal::ok())
}
pub fn warn() -> Style {
    Style::new().fg(pal::warn())
}
pub fn bad() -> Style {
    Style::new().fg(pal::error())
}
pub fn accent() -> Style {
    Style::new().fg(pal::info())
}
/// Rows inside a `V` range.
pub fn range() -> Style {
    Style::new().bg(pal::selection())
}
pub fn tracking() -> Style {
    Style::new().fg(pal::ok()).add_modifier(Modifier::BOLD)
}
pub fn focus() -> Style {
    Style::new().fg(pal::accent())
}
/// The selected row, from the shared chrome every TUI uses.
pub fn selected() -> Style {
    pal::chrome::selected(true)
}
pub fn key() -> Style {
    Style::new().fg(pal::accent()).add_modifier(Modifier::BOLD)
}
/// Today's column header in the week pane.
pub fn today() -> Style {
    Style::new().fg(pal::base(0xC)).add_modifier(Modifier::BOLD)
}

pub fn kind(kind: ItemKind) -> Style {
    match kind {
        ItemKind::MergeRequest => Style::new().fg(pal::accent()),
        ItemKind::Issue => Style::new().fg(pal::base(0xC)),
        ItemKind::Task => Style::new().fg(pal::ok()),
    }
}

pub fn priority(rank: i64) -> Style {
    match rank {
        4.. => bad(),
        3 => warn(),
        _ => Style::new(),
    }
}

/// Red when overdue, yellow within two weeks.
pub fn due(date: chrono::NaiveDate) -> Style {
    match (date - chrono::Local::now().date_naive()).num_days() {
        ..0 => bad(),
        0..14 => warn(),
        _ => dim(),
    }
}

/// Give every cell still on the terminal's default colours the theme's background and
/// foreground. Runs over the finished frame, so it also covers areas widgets `Clear` (modals,
/// the flow view) and leaves explicit colours alone. Reversed cells swap the two, as before.
pub fn paint_background(buf: &mut Buffer) {
    let (bg, fg) = (pal::bg(), pal::fg());
    for cell in buf.content.iter_mut() {
        if cell.bg == Color::Reset {
            cell.bg = bg;
        }
        if cell.fg == Color::Reset {
            cell.fg = fg;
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
        buf[(1, 0)].set_fg(pal::error());
        buf[(2, 0)].set_bg(pal::selection());
        paint_background(&mut buf);
        assert_eq!((buf[(0, 0)].fg, buf[(0, 0)].bg), (pal::fg(), pal::bg()));
        assert_eq!((buf[(1, 0)].fg, buf[(1, 0)].bg), (pal::error(), pal::bg()));
        assert_eq!((buf[(2, 0)].fg, buf[(2, 0)].bg), (pal::fg(), pal::selection()));
    }
}

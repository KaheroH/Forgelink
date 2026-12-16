//! Global key bindings, the count prefix, and the help text that lists them.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::Command;

/// Shown by `?`. Keep in step with `global_key`, the panes' own keys and the Ctrl-w handler.
pub const KEYS: &[(&str, &str)] = &[
    ("j/k ↑/↓ g/G", "move / scroll (a count repeats: 5j)"),
    ("Tab / S-Tab", "focus next / previous pane"),
    ("M-1..9  [ ]", "go to view / previous, next view"),
    ("s", "start or stop tracking the item"),
    ("S", "stop whatever is being tracked"),
    ("a", "annotate: note what you did"),
    ("R", "reviewed: hide until tomorrow, or unhide"),
    ("3R / 0R", "hide for 3 days / until a date you type"),
    ("o  Enter", "open in browser"),
    ("c", "comment (opens $EDITOR)"),
    ("A / U", "approve / unapprove MR"),
    ("M", "merge MR"),
    ("d", "mark TODO done / task done"),
    ("< / >", "tables: sort by the previous / next key"),
    ("I", "tables: invert the sort"),
    ("T", "items: group by type (TODOs, MRs, issues, tasks)"),
    ("H", "tables: show or hide column headers"),
    ("Space", "forges: hide or show that forge's items"),
    ("/", "filter items"),
    ("Esc", "clear the filter and epic narrowing"),
    ("W", "show or hide waiting and reviewed items"),
    ("Enter", "epics: narrow items to the epic"),
    ("r", "refresh everything"),
    ("h/l t", "log: previous/next day, today"),
    ("^w v / ^w s", "split pane side by side / stacked"),
    ("^w c", "close pane"),
    ("^w n / ^w x", "new view / close view"),
    ("^w w", "focus next pane"),
    ("q  ^c", "quit"),
];

pub fn global_key(key: KeyEvent) -> Option<Command> {
    if key.modifiers.contains(KeyModifiers::ALT) {
        return match key.code {
            KeyCode::Char(c @ '1'..='9') => Some(Command::GotoView(c as usize - '1' as usize)),
            _ => None,
        };
    }
    Some(match key.code {
        KeyCode::Char('q') => Command::Quit,
        KeyCode::Char('r') => Command::Refresh,
        KeyCode::Char('s') => Command::ToggleTracking,
        KeyCode::Char('S') => Command::StopTracking,
        KeyCode::Char('a') => Command::Annotate,
        KeyCode::Char('R') => Command::Review(None),
        KeyCode::Char('o') | KeyCode::Enter => Command::Open,
        KeyCode::Char('c') => Command::Comment,
        KeyCode::Char('A') => Command::Approve,
        KeyCode::Char('U') => Command::Unapprove,
        KeyCode::Char('M') => Command::Merge,
        KeyCode::Char('d') => Command::ClearTodo,
        KeyCode::Char('/') => Command::Filter,
        KeyCode::Esc => Command::ClearFilters,
        KeyCode::Char('W') => Command::ToggleDeferred,
        KeyCode::Char('?') => Command::Help,
        KeyCode::Tab => Command::FocusNext,
        KeyCode::BackTab => Command::FocusPrev,
        KeyCode::Char('[') => Command::CycleView(-1),
        KeyCode::Char(']') => Command::CycleView(1),
        _ => return None,
    })
}

/// A bare digit, which builds up a count for the next key.
pub fn count_digit(key: KeyEvent) -> Option<u32> {
    match key.code {
        KeyCode::Char(c) if key.modifiers.difference(KeyModifiers::SHIFT).is_empty() => {
            c.to_digit(10)
        }
        _ => None,
    }
}

/// Apply a count typed before the key that produced `cmd`, vim-style. Commands that have no use
/// for one ignore it.
pub fn with_count(cmd: Command, count: Option<u32>) -> Command {
    match (cmd, count) {
        // Zero days makes no sense, so `0R` asks for a date instead.
        (Command::Review(_), Some(0)) => Command::ReviewPrompt,
        (Command::Review(_), count) => Command::Review(count),
        (Command::Select(delta), Some(n)) if n > 1 => {
            Command::Select(delta.saturating_mul(n as isize))
        }
        (cmd, _) => cmd,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_feed_review_and_movement_only() {
        assert!(matches!(
            with_count(Command::Review(None), Some(3)),
            Command::Review(Some(3))
        ));
        assert!(matches!(
            with_count(Command::Review(None), Some(0)),
            Command::ReviewPrompt
        ));
        assert!(matches!(
            with_count(Command::Select(-1), Some(5)),
            Command::Select(-5)
        ));
        assert!(matches!(
            with_count(Command::Select(isize::MIN), Some(5)),
            Command::Select(isize::MIN)
        ));
        assert!(matches!(with_count(Command::Quit, Some(2)), Command::Quit));
    }

    #[test]
    fn alt_digits_switch_views_and_bare_digits_count() {
        let alt = KeyEvent::new(KeyCode::Char('2'), KeyModifiers::ALT);
        assert!(matches!(global_key(alt), Some(Command::GotoView(1))));
        assert_eq!(count_digit(alt), None);
        assert_eq!(
            count_digit(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE)),
            Some(2)
        );
    }
}

//! What actions mean when no pane claims them, the count prefix, and the `?` and footer text
//! built from the keymap.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::layout::Toward;
use super::{Command, panes};
use crate::app::DayMove;
use crate::forge::ForgeAction;
use crate::keys::{Action, Keymap};

/// Shown by `?`, with each action's keys filled in from the keymap, and the panes a line is
/// about: `?` lists the lines for the panes in the current view (an empty list is every view).
const HELP: &[(&[Action], &str, &[&str])] = &[
    (&[Action::Left, Action::Down, Action::Up, Action::Right], "move / scroll (arrows too)", &[]),
    (&[Action::Top, Action::Bottom], "top / bottom (Home, End too)", &[]),
    (&[Action::FocusNext, Action::FocusPrev], "focus next / previous pane", &[]),
    (&[Action::FocusLeft, Action::FocusDown, Action::FocusUp, Action::FocusRight], "focus the pane left / below / above / right", &[]),
    (&[Action::PrevView, Action::NextView], "previous / next view (M-1..9 go to one)", &[]),
    (&[Action::Track], "start or stop tracking the item", &[]),
    (&[Action::StopTracking], "stop whatever is being tracked", &[]),
    (&[Action::Undo, Action::Redo], "undo / redo a Taskwarrior change made this session", &[]),
    (&[Action::StartWork], "start work: issue to In Progress (a chunk's issue), or task start", &[]),
    (&[Action::Annotate], "annotate: note what you did", &[]),
    (&[Action::Review], "reviewed: hide till tomorrow (3R: 3 days, 0R: a date)", &["items", "backlog"]),
    (&[Action::Open, Action::Select], "open in browser", &[]),
    (&[Action::Comment], "comment (opens $EDITOR)", &[]),
    (&[Action::Approve, Action::Unapprove], "approve / unapprove MR", &["items", "backlog", "epics"]),
    (&[Action::Merge], "merge MR", &["items", "backlog", "epics"]),
    (&[Action::MarkDone], "mark task done", &[]),
    (&[Action::SortPrev, Action::SortNext], "tables: sort by the previous / next key", &["items", "epics"]),
    (&[Action::SortInvert], "tables: invert the sort", &["items", "epics"]),
    (&[Action::ToggleHeaders], "tables: show or hide column headers", &["items", "epics"]),
    (&[Action::GroupByType], "items: group by type (MRs, issues, tasks)", &["items"]),
    (&[Action::Filter], "filter items", &["items"]),
    (&[Action::ClearFilters], "clear the filter and epic narrowing", &[]),
    (&[Action::ToggleWaiting], "show or hide waiting and reviewed items", &["items"]),
    (&[Action::HideForge], "forges, areas: hide or show that forge's or area's rows", &["forges", "areas"]),
    (&[Action::ToggleChunks], "items: list chunks on their own, or fold them", &["items"]),
    (&[Action::Select], "epics: narrow items to the epic", &["epics"]),
    (&[Action::Refresh], "refresh everything", &[]),
    (&[Action::Left, Action::Right, Action::Today], "plan, log: previous / next day, today", &["week", "day", "agenda", "log"]),
    (&[Action::ShiftEarlier, Action::ShiftLater], "plan: move the task a working day earlier / later", &["week", "day", "agenda", "backlog"]),
    (&[Action::MoveDown, Action::MoveUp], "plan: move the task down / up its day", &["day"]),
    (&[Action::Grab, Action::Drop], "pick up or put back (any pane) / drop on the day; with nothing held, p moves the selection", &[]),
    (&[Action::Visual], "start a range: move, then x grabs every row in it; Esc cancels", &[]),
    (&[Action::ScheduleAt], "plan: schedule for a date (fri, eow; empty unschedules)", &["week", "day", "agenda", "backlog", "items"]),
    (&[Action::Estimate], "plan: set the estimate (2h, 90m)", &["week", "day", "agenda", "backlog", "items"]),
    (&[Action::BreakDown], "break the item into chunks ($EDITOR); on a book or series, split what's left a day apart", &["week", "day", "agenda", "backlog", "items", "lists"]),
    (&[Action::EditFields], "edit the task's area fields: pages, medium, word target ($EDITOR)", &["week", "day", "agenda", "backlog", "items", "lists", "detail"]),
    (&[Action::PlanFromProject], "plan: sub-issues on their Project start date (on an issue: all of them)", &["backlog", "items", "epics"]),
    (&[Action::Delete], "plan: delete the task", &["week", "day", "agenda", "backlog"]),
    (&[Action::AddLink], "link the task to docs (a URL, then a title)", &[]),
    (&[Action::Select], "plan: show the task's issue (Enter again opens it)", &["day", "backlog"]),
    (&[Action::Right], "agenda: show the task's day", &["agenda"]),
    (&[Action::ToggleFlow], "flow view: components, logs, traces (Esc or q closes)", &[]),
    (&[Action::Jot], "jot a note into the inbox", &[]),
    (&[Action::LogAdHoc], "log something watched, read or played (Diary, Lists)", &["diary", "lists"]),
    (&[Action::ListAdd], "add to a list, or define a list type (Lists)", &["lists"]),
    (&[Action::ListEdit], "edit the selected list item (Lists)", &["lists"]),
    (&[Action::Triage], "inbox: make the note a list item of a type, or a plain task", &["inbox"]),
    (&[Action::Promote], "lists: put the item in progress (its type's action runs on htpc), resume it, or start a finished one again", &["lists"]),
    (&[Action::Pause], "lists: pause the entry in progress, or resume it", &["lists"]),
    (&[Action::Unmark], "lists: unmark in progress (back to the list, or paused once started)", &["lists"]),
    (&[Action::ListFilter], "lists: choose the types and phases shown", &["lists"]),
    (&[Action::Retry], "run a tend task's action again", &["lists", "directory", "app"]),
    (&[Action::Launch], "directory: open the app (over ssh when it runs elsewhere)", &["directory", "app"]),
    (&[Action::Quit], "quit (^c too)", &[]),
];

/// Not in the keymap: counts and the window chord are the same everywhere.
const WINDOW_HELP: &[(&str, &str)] = &[
    ("0-9", "count for the next key (5n moves 5)"),
    ("^w v / ^w s", "split pane side by side / stacked"),
    ("^w c", "close pane"),
    ("^w n / ^w x", "new view / close view"),
    ("^w w", "focus next pane"),
];

/// The `?` screen's lines as `(keys, what)`. Unbound actions drop out. With `panes` (the
/// current view's pane names), only the lines that apply everywhere or to one of them.
pub fn help_entries(keys: &Keymap, panes: Option<&[&str]>) -> Vec<(String, &'static str)> {
    HELP.iter()
        .filter(|(_, _, only)| only.is_empty() || panes.is_none_or(|p| only.iter().any(|o| p.contains(o))))
        .map(|(actions, what, _)| (keys.labels(actions), *what))
        .filter(|(label, _)| !label.is_empty())
        .chain(WINDOW_HELP.iter().map(|(k, what)| (k.to_string(), *what)))
        .collect()
}

/// The footer's hints for a pane as `(keys, what)`, then the ones every pane shows.
pub fn footer_entries(keys: &Keymap, hints: &[panes::Hint]) -> Vec<(String, &'static str)> {
    let always: &[panes::Hint] = &[(&[Action::FocusNext], "pane"), (&[Action::Help], "help")];
    hints
        .iter()
        .chain(always)
        .map(|(actions, what)| (keys.labels(actions), *what))
        .filter(|(label, _)| !label.is_empty())
        .chain([("^w".to_string(), "window")])
        .collect()
}

/// What an action means when the focused pane leaves it alone.
pub fn global(action: Action) -> Option<Command> {
    Some(match action {
        Action::Quit => Command::Quit,
        Action::Refresh => Command::Refresh,
        Action::Track => Command::ToggleTracking,
        Action::StopTracking => Command::StopTracking,
        Action::StartWork => Command::Perform(ForgeAction::StartWork),
        Action::Undo => Command::Undo,
        Action::Redo => Command::Redo,
        Action::Annotate => Command::Annotate,
        Action::Open | Action::Select => Command::Open,
        Action::Comment => Command::Comment,
        Action::Approve => Command::Approve,
        Action::Unapprove => Command::Unapprove,
        Action::Merge => Command::Merge,
        Action::MarkDone => Command::MarkDone,
        Action::Filter => Command::Filter,
        Action::ClearFilters => Command::ClearFilters,
        Action::ToggleWaiting => Command::ToggleDeferred,
        Action::Review => Command::Review(None),
        Action::ToggleChunks => Command::ToggleChunks,
        Action::Help => Command::Help,
        Action::FocusNext => Command::FocusNext,
        Action::FocusPrev => Command::FocusPrev,
        Action::FocusLeft => Command::FocusToward(Toward::Left),
        Action::FocusDown => Command::FocusToward(Toward::Down),
        Action::FocusUp => Command::FocusToward(Toward::Up),
        Action::FocusRight => Command::FocusToward(Toward::Right),
        Action::PrevView => Command::CycleView(-1),
        Action::NextView => Command::CycleView(1),
        Action::Today => Command::PlanDay(DayMove::Today),
        Action::ShiftEarlier => Command::Shift(-1),
        Action::ShiftLater => Command::Shift(1),
        Action::MoveDown => Command::Reorder(1),
        Action::MoveUp => Command::Reorder(-1),
        Action::Grab => Command::Grab,
        Action::Visual => Command::Visual,
        Action::Drop => Command::Drop {
            day: None,
            at: None,
        },
        Action::ScheduleAt => Command::ScheduleAt,
        Action::Estimate => Command::Estimate,
        Action::BreakDown => Command::BreakDown,
        Action::EditFields => Command::EditFields,
        Action::PlanFromProject => Command::PlanFromProject,
        Action::Delete => Command::Delete,
        Action::AddLink => Command::AddLink,
        Action::ToggleFlow => Command::ToggleFlow,
        Action::Triage => Command::TriageSelected,
        Action::Promote => Command::Promote,
        Action::Retry => Command::Retry,
        Action::Pause => Command::Pause,
        Action::Unmark => Command::Unmark,
        Action::Jot => Command::Jot,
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
    use std::collections::HashMap;

    use super::*;
    use crate::keys::Binding;

    fn find(entries: &[(String, &str)], what: &str) -> Option<String> {
        entries
            .iter()
            .find(|(_, w)| *w == what)
            .map(|(k, _)| k.clone())
    }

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
    fn bare_digits_count_and_modified_ones_do_not() {
        assert_eq!(
            count_digit(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE)),
            Some(2)
        );
        let alt = KeyEvent::new(KeyCode::Char('2'), KeyModifiers::ALT);
        assert_eq!(count_digit(alt), None);
    }

    #[test]
    fn help_shows_the_views_panes_and_whatever_applies_everywhere() {
        let keys = Keymap::default();
        let lists = help_entries(&keys, Some(&["lists", "detail", "inbox"]));
        let has = |h: &[(String, &str)], what: &str| h.iter().any(|(_, w)| *w == what);
        for here in ["lists: pause the entry in progress, or resume it", "inbox: make the note a list item of a type, or a plain task", "move / scroll (arrows too)", "quit (^c too)", "close pane"] {
            assert!(has(&lists, here), "{here}");
        }
        for elsewhere in ["plan: move the task down / up its day", "tables: invert the sort", "epics: narrow items to the epic", "directory: open the app (over ssh when it runs elsewhere)"] {
            assert!(!has(&lists, elsewhere), "{elsewhere}");
        }
        let plan = help_entries(&keys, Some(&["week", "day", "backlog", "detail"]));
        assert!(has(&plan, "plan: move the task down / up its day"));
        assert!(!has(&plan, "lists: choose the types and phases shown"));
        assert!(help_entries(&keys, None).len() > lists.len() + 10, "all keys is the full list");
    }

    #[test]
    fn every_help_scope_names_a_pane() {
        for (_, what, only) in HELP {
            for name in *only {
                assert!(panes::REGISTRY.iter().any(|k| k.name == *name), "{what}: no pane {name}");
            }
        }
    }

    #[test]
    fn help_and_footer_show_whatever_is_bound() {
        let defaults = Keymap::default();
        let help = help_entries(&defaults, None);
        assert_eq!(
            find(&help, "move / scroll (arrows too)").as_deref(),
            Some("h/n/e/i")
        );
        assert_eq!(find(&help, "tables: invert the sort").as_deref(), Some("="));
        assert_eq!(find(&help, "close pane").as_deref(), Some("^w c"));

        let hints: &[panes::Hint] = &[(&[Action::Down, Action::Up], "scroll")];
        let footer = footer_entries(&defaults, hints);
        assert_eq!(
            footer,
            [
                ("n/e".to_string(), "scroll"),
                ("Tab".to_string(), "pane"),
                ("?".to_string(), "help"),
                ("^w".to_string(), "window"),
            ]
        );

        let qwerty = Keymap::new(&HashMap::from([
            (Action::Down, Binding::One("j".into())),
            (Action::Up, Binding::One("k".into())),
            (Action::Help, Binding::Many(vec![])),
        ]))
        .unwrap();
        assert_eq!(
            find(&help_entries(&qwerty, None), "move / scroll (arrows too)").as_deref(),
            Some("h/j/k/i")
        );
        let footer = footer_entries(&qwerty, hints);
        assert_eq!(find(&footer, "scroll").as_deref(), Some("j/k"));
        assert_eq!(find(&footer, "help"), None, "unbound, so not offered");
    }
}

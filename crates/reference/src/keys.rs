//! The keymap: which key does what, by name, so any of it can be rebound in `[keys]`.
//!
//! Keys turn into `Action`s before anything else sees them. A pane decides what an action means
//! to it – `left` is the previous day in the log, the previous day in the week strip – and the
//! footer, the `?` help and the next-step hints all ask the keymap for labels, so what they show
//! is always what's bound.
//!
//! The defaults suit classic Colemak: `h`/`n`/`e`/`i` sit where QWERTY's `h`/`j`/`k`/`l` do. A
//! few keys aren't in the map, because they're positional or belong to a dialog: arrows,
//! PageUp/PageDown and Home/End always navigate, bare digits are a count for the next key (`3R`),
//! `M-1`–`M-9` pick a view, `^c` quits, and `^w` starts a window command. Typing in an input box, and `y`/Enter/Esc in a confirmation, are
//! never remapped either.

use std::collections::{BTreeMap, HashMap};
use std::fmt;

use anyhow::{Result, bail};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde::Deserialize;
use tracing::debug;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Left,
    Down,
    Up,
    Right,
    Top,
    Bottom,
    PageUp,
    PageDown,
    /// Enter: open the item, or whatever a pane makes of it (epics: narrow the items list).
    Select,
    Quit,
    Refresh,
    Track,
    StopTracking,
    /// Take back the newest Taskwarrior change made from a key this session.
    Undo,
    /// Put back the newest undone change.
    Redo,
    /// Mark work begun on the selected item: a GitHub issue to In Progress (a chunk's issue),
    /// or `task start`. Unbound by default; with `[taskwarrior] time = "off"` it takes `s`.
    StartWork,
    Annotate,
    Open,
    Comment,
    Approve,
    Unapprove,
    Merge,
    MarkDone,
    Filter,
    ClearFilters,
    ToggleWaiting,
    ToggleChunks,
    /// Hide the item until tomorrow, or for a count of days (`3R`); `0R` asks for a date.
    Review,
    /// Forges and Areas panes: hide or show that forge's or area's rows everywhere.
    HideForge,
    Help,
    FocusNext,
    FocusPrev,
    FocusLeft,
    FocusDown,
    FocusUp,
    FocusRight,
    PrevView,
    NextView,
    SortPrev,
    SortNext,
    SortInvert,
    ToggleHeaders,
    GroupByType,
    Today,
    ShiftEarlier,
    ShiftLater,
    MoveDown,
    MoveUp,
    Grab,
    Drop,
    ScheduleAt,
    Estimate,
    BreakDown,
    /// Edit the selected task's area fields (a book's pages, a painting's medium) in `$EDITOR`.
    EditFields,
    /// Put sub-issues on the plan on their GitHub Project start date.
    PlanFromProject,
    Delete,
    /// Save a link (documentation, say) on the selected task, as an annotation.
    AddLink,
    /// Open or close the flow view: forgelink's own components, their logs and traces.
    ToggleFlow,
    /// Inbox: make the selected note a typed list item or a plain task.
    Triage,
    /// Put the selected list item in progress (the dispatcher acts on it), resume a paused
    /// one, or read or watch a finished one again.
    Promote,
    /// Lists: pause an entry in progress, or resume a paused one.
    Pause,
    /// Lists: unmark an entry in progress: back to the list, or paused once started.
    Unmark,
    /// Lists: pick which types and phases show.
    ListFilter,
    /// Run a tend task's action again (after it failed, say).
    Retry,
    /// Directory: open the selected app, over ssh when it runs elsewhere.
    Launch,
    /// Jot a note into the inbox.
    Jot,
    /// Diary and Lists: log something watched or read ad hoc.
    LogAdHoc,
    /// Lists: the list form, to add an item (or define a list type).
    ListAdd,
    /// Lists: the list form on the selected item.
    ListEdit,
    /// Start a range at the selection; `x` then grabs every row up to where the cursor is.
    Visual,
}

impl Action {
    /// The name `[keys]` uses.
    pub fn name(self) -> String {
        // The serde name, without a second table to keep in step.
        let debug = format!("{self:?}");
        let mut name = String::new();
        for (i, c) in debug.chars().enumerate() {
            if c.is_ascii_uppercase() && i > 0 {
                name.push('_');
            }
            name.push(c.to_ascii_lowercase());
        }
        name
    }
}

/// Classic Colemak defaults.
const DEFAULTS: &[(Action, &[&str])] = &[
    (Action::Left, &["h"]),
    (Action::Down, &["n"]),
    (Action::Up, &["e"]),
    (Action::Right, &["i"]),
    (Action::Top, &["g"]),
    (Action::Bottom, &["G"]),
    (Action::Select, &["Enter"]),
    (Action::Quit, &["q"]),
    (Action::Refresh, &["r"]),
    (Action::Track, &["s"]),
    (Action::StopTracking, &["S"]),
    (Action::Annotate, &["a"]),
    (Action::Open, &["o"]),
    (Action::Comment, &["c"]),
    (Action::Approve, &["A"]),
    (Action::Unapprove, &["U"]),
    (Action::Merge, &["M"]),
    (Action::MarkDone, &["d"]),
    (Action::Undo, &["u"]),
    (Action::Redo, &["C-r"]),
    (Action::Filter, &["/"]),
    (Action::ClearFilters, &["Esc"]),
    (Action::ToggleWaiting, &["W"]),
    (Action::ToggleChunks, &["C"]),
    (Action::Review, &["R"]),
    (Action::HideForge, &["Space"]),
    (Action::Help, &["?"]),
    (Action::FocusNext, &["Tab"]),
    (Action::FocusPrev, &["S-Tab"]),
    // A terminal sends C-i as Tab unless it speaks the kitty keyboard protocol (see `ui::run`),
    // so elsewhere it moves to the next pane, which is often the one on the right anyway.
    (Action::FocusLeft, &["C-h"]),
    (Action::FocusDown, &["C-n"]),
    (Action::FocusUp, &["C-e"]),
    // A-Tab is what the WezTerm config forwards for C-i (as Ctrl-Alt-i), because a plain C-i
    // reaches forgelink as Tab. Typed, Alt-Tab never gets past the window manager.
    (Action::FocusRight, &["C-i", "A-Tab"]),
    (Action::PrevView, &["["]),
    (Action::NextView, &["]"]),
    (Action::SortPrev, &["<"]),
    (Action::SortNext, &[">"]),
    (Action::SortInvert, &["="]),
    (Action::ToggleHeaders, &["_"]),
    (Action::GroupByType, &["T"]),
    (Action::Today, &["t"]),
    (Action::ShiftEarlier, &["H"]),
    (Action::ShiftLater, &["I"]),
    (Action::MoveDown, &["N"]),
    (Action::MoveUp, &["E"]),
    (Action::Grab, &["x"]),
    (Action::Drop, &["p"]),
    (Action::ScheduleAt, &["@"]),
    (Action::Estimate, &["~"]),
    (Action::BreakDown, &["b"]),
    (Action::EditFields, &["f"]),
    (Action::PlanFromProject, &["P"]),
    (Action::Delete, &["D"]),
    (Action::AddLink, &["L"]),
    (Action::ToggleFlow, &["F"]),
    (Action::Triage, &["m"]),
    (Action::Promote, &["+"]),
    (Action::Retry, &["!"]),
    (Action::Pause, &["z"]),
    (Action::Unmark, &["-"]),
    (Action::ListFilter, &["v"]),
    (Action::Launch, &["l"]),
    (Action::Jot, &["w"]),
    (Action::LogAdHoc, &["J"]),
    (Action::ListAdd, &["y"]),
    (Action::ListEdit, &["Y"]),
    (Action::Visual, &["V"]),
];

/// One key, as the keymap compares them: Shift is folded into the character (`H`, not S-h),
/// since terminals disagree on whether to report it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key {
    code: KeyCode,
    ctrl: bool,
    alt: bool,
}

impl Key {
    fn from_event(event: &KeyEvent) -> Key {
        Key {
            code: event.code,
            ctrl: event.modifiers.contains(KeyModifiers::CONTROL),
            alt: event.modifiers.contains(KeyModifiers::ALT),
        }
    }

    /// `h`, `H`, `<`, `Enter`, `Esc`, `Tab`, `S-Tab`, `Space`, `Up`, `PageDown`, `C-x`, `A-x`.
    pub fn parse(spec: &str) -> Result<Key> {
        let (mut ctrl, mut alt, mut rest) = (false, false, spec);
        loop {
            if let Some(r) = rest.strip_prefix("C-").filter(|r| !r.is_empty()) {
                (ctrl, rest) = (true, r);
            } else if let Some(r) = rest.strip_prefix("A-").filter(|r| !r.is_empty()) {
                (alt, rest) = (true, r);
            } else {
                break;
            }
        }
        let code = match rest {
            "Enter" => KeyCode::Enter,
            "Esc" => KeyCode::Esc,
            "Tab" => KeyCode::Tab,
            "S-Tab" | "BackTab" => KeyCode::BackTab,
            "Space" => KeyCode::Char(' '),
            "Backspace" => KeyCode::Backspace,
            "Up" => KeyCode::Up,
            "Down" => KeyCode::Down,
            "Left" => KeyCode::Left,
            "Right" => KeyCode::Right,
            "PageUp" => KeyCode::PageUp,
            "PageDown" => KeyCode::PageDown,
            "Home" => KeyCode::Home,
            "End" => KeyCode::End,
            single if single.chars().count() == 1 => {
                KeyCode::Char(single.chars().next().expect("one char"))
            }
            other => bail!(
                "`{other}` isn't a key: use one character, or Enter, Esc, Tab, S-Tab, Space, \
                 Backspace, Up, Down, Left, Right, PageUp, PageDown, Home, End, with C- or A- \
                 in front for Ctrl or Alt"
            ),
        };
        Ok(Key { code, ctrl, alt })
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        if self.ctrl {
            f.write_str("^")?;
        }
        if self.alt {
            f.write_str("A-")?;
        }
        match self.code {
            KeyCode::Char(' ') => f.write_str("Space"),
            KeyCode::Char(c) => write!(f, "{c}"),
            KeyCode::BackTab => f.write_str("S-Tab"),
            KeyCode::PageUp => f.write_str("PgUp"),
            KeyCode::PageDown => f.write_str("PgDn"),
            other => write!(f, "{other}"),
        }
    }
}

/// Keys kept out of the map: `^c` and `^w` mean the same everywhere.
/// Keys the UI handles before the keymap: `^c`, the `^w` chord, digits (a count), and Alt with
/// a digit (a view).
fn reserved(key: &Key) -> bool {
    let digit = matches!(key.code, KeyCode::Char('0'..='9'));
    (key.ctrl && matches!(key.code, KeyCode::Char('c' | 'w'))) || (digit && !key.ctrl)
}

/// `[keys]` entries take one key or a list: `left = "h"` or `left = ["h", "C-b"]`.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Binding {
    One(String),
    Many(Vec<String>),
}

impl Binding {
    fn specs(&self) -> Vec<&str> {
        match self {
            Binding::One(s) => vec![s.as_str()],
            Binding::Many(v) => v.iter().map(String::as_str).collect(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Keymap {
    by_key: HashMap<Key, Action>,
    by_action: BTreeMap<Action, Vec<Key>>,
}

impl Default for Keymap {
    fn default() -> Self {
        Keymap::new(&HashMap::new()).expect("the defaults don't conflict")
    }
}

impl Keymap {
    /// The defaults with `overrides` on top. An override replaces that action's keys outright;
    /// `[]` unbinds it. Two actions on one key is an error, naming both.
    pub fn new(overrides: &HashMap<Action, Binding>) -> Result<Keymap> {
        let mut by_action: BTreeMap<Action, Vec<Key>> = BTreeMap::new();
        for (action, specs) in DEFAULTS {
            let keys = specs.iter().map(|s| Key::parse(s)).collect::<Result<_>>()?;
            by_action.insert(*action, keys);
        }
        for (action, binding) in overrides {
            let keys = binding
                .specs()
                .into_iter()
                .map(|s| {
                    Key::parse(s).map_err(|e| anyhow::anyhow!("[keys] {}: {e}", action.name()))
                })
                .collect::<Result<_>>()?;
            debug!(action = %action.name(), ?binding, "rebound from the config");
            by_action.insert(*action, keys);
        }

        let mut by_key = HashMap::new();
        for (action, keys) in &by_action {
            for key in keys {
                if reserved(key) {
                    bail!("[keys] {}: {key} is reserved", action.name());
                }
                if let Some(other) = by_key.insert(*key, *action) {
                    bail!(
                        "[keys] {key} is bound to both {} and {} – unbind one with `{} = []` or give it another key",
                        other.name(),
                        action.name(),
                        other.name(),
                    );
                }
            }
        }
        Ok(Keymap { by_key, by_action })
    }

    /// Bind `spec` to `action` when the action has no keys yet (from the defaults or the
    /// config) and the key is free. Returns whether it did.
    pub fn bind_if_free(&mut self, action: Action, spec: &str) -> bool {
        let Ok(key) = Key::parse(spec) else {
            return false;
        };
        if self.by_action.get(&action).is_some_and(|k| !k.is_empty())
            || self.by_key.contains_key(&key)
        {
            return false;
        }
        self.by_key.insert(key, action);
        self.by_action.insert(action, vec![key]);
        true
    }

    /// Drop every key bound to `actions`, so they do nothing and their hints and help lines go.
    pub fn unbind(&mut self, actions: &[Action]) {
        for action in actions {
            if let Some(keys) = self.by_action.remove(action) {
                for key in keys {
                    self.by_key.remove(&key);
                }
            }
        }
    }

    /// What a key press means, if anything. The navigation keys that aren't in the map come
    /// last, so the map can take them over.
    pub fn action(&self, event: &KeyEvent) -> Option<Action> {
        let key = Key::from_event(event);
        if let Some(action) = self.by_key.get(&key) {
            return Some(*action);
        }
        if key.ctrl || key.alt {
            return None;
        }
        Some(match key.code {
            KeyCode::Left => Action::Left,
            KeyCode::Down => Action::Down,
            KeyCode::Up => Action::Up,
            KeyCode::Right => Action::Right,
            KeyCode::Home => Action::Top,
            KeyCode::End => Action::Bottom,
            KeyCode::PageUp => Action::PageUp,
            KeyCode::PageDown => Action::PageDown,
            _ => return None,
        })
    }

    /// The keys bound to `action`, as the footer shows them: `n` or `h/C-b`. Empty if unbound.
    pub fn label(&self, action: Action) -> String {
        self.by_action
            .get(&action)
            .map(|keys| {
                keys.iter()
                    .map(Key::to_string)
                    .collect::<Vec<_>>()
                    .join("/")
            })
            .unwrap_or_default()
    }

    /// Several actions' labels together, `h/n/e/i` – how the help lists related keys.
    pub fn labels(&self, actions: &[Action]) -> String {
        actions
            .iter()
            .map(|a| self.label(*a))
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join("/")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    fn key(c: char) -> KeyEvent {
        press(KeyCode::Char(c), KeyModifiers::NONE)
    }

    #[test]
    fn unbinding_drops_the_keys_and_their_labels() {
        let mut keys = Keymap::default();
        assert_eq!(keys.action(&key('s')), Some(Action::Track));
        keys.unbind(&[Action::Track, Action::StopTracking]);
        assert_eq!(keys.action(&key('s')), None);
        assert_eq!(
            keys.action(&press(KeyCode::Char('S'), KeyModifiers::SHIFT)),
            None
        );
        assert_eq!(keys.label(Action::Track), "");
    }

    #[test]
    fn bind_if_free_takes_a_free_key_for_an_unbound_action_only() {
        let mut keys = Keymap::default();
        assert!(
            !keys.bind_if_free(Action::StartWork, "s"),
            "s is still tracking's"
        );
        keys.unbind(&[Action::Track]);
        assert!(keys.bind_if_free(Action::StartWork, "s"));
        assert_eq!(keys.action(&key('s')), Some(Action::StartWork));
        assert!(
            !keys.bind_if_free(Action::StartWork, "z"),
            "already has a key"
        );
    }

    #[test]
    fn colemak_defaults_and_arrows() {
        let map = Keymap::default();
        assert_eq!(map.action(&key('h')), Some(Action::Left));
        assert_eq!(map.action(&key('n')), Some(Action::Down));
        assert_eq!(map.action(&key('e')), Some(Action::Up));
        assert_eq!(map.action(&key('i')), Some(Action::Right));
        assert_eq!(map.action(&key('j')), None, "QWERTY's j is free");
        assert_eq!(
            map.action(&press(KeyCode::Down, KeyModifiers::NONE)),
            Some(Action::Down)
        );
        assert_eq!(
            map.action(&press(KeyCode::End, KeyModifiers::NONE)),
            Some(Action::Bottom)
        );
    }

    #[test]
    fn shift_is_part_of_the_character() {
        let map = Keymap::default();
        // Some terminals report Shift with an uppercase letter, some don't.
        assert_eq!(map.action(&key('I')), Some(Action::ShiftLater));
        assert_eq!(
            map.action(&press(KeyCode::Char('I'), KeyModifiers::SHIFT)),
            Some(Action::ShiftLater)
        );
        // Ctrl is part of the key too: C-i is a different action from i and I.
        assert_eq!(
            map.action(&press(KeyCode::Char('i'), KeyModifiers::CONTROL)),
            Some(Action::FocusRight)
        );
    }

    #[test]
    fn overrides_replace_and_unbind() {
        let overrides = HashMap::from([
            (Action::Down, Binding::Many(vec!["j".into(), "C-j".into()])),
            (Action::Up, Binding::One("k".into())),
            (Action::Delete, Binding::Many(vec![])),
        ]);
        let map = Keymap::new(&overrides).unwrap();
        assert_eq!(map.action(&key('j')), Some(Action::Down));
        assert_eq!(
            map.action(&press(KeyCode::Char('j'), KeyModifiers::CONTROL)),
            Some(Action::Down)
        );
        assert_eq!(map.action(&key('n')), None, "replaced, not added to");
        assert_eq!(map.action(&key('D')), None);
        assert_eq!(map.label(Action::Down), "j/^j");
        assert_eq!(map.label(Action::Delete), "");
        assert_eq!(
            map.labels(&[Action::Down, Action::Delete, Action::Up]),
            "j/^j/k"
        );
    }

    #[test]
    fn conflicts_and_bad_keys_are_errors() {
        let clash = HashMap::from([(Action::Grab, Binding::One("n".into()))]);
        let err = Keymap::new(&clash).unwrap_err().to_string();
        assert!(err.contains("n is bound to both down and grab"), "{err}");

        let reserved = HashMap::from([(Action::Quit, Binding::One("C-w".into()))]);
        assert!(
            Keymap::new(&reserved)
                .unwrap_err()
                .to_string()
                .contains("reserved")
        );

        // Digits are a count, and Alt with one picks a view, before the keymap sees them.
        for digit in ["3", "A-3"] {
            let taken = HashMap::from([(Action::Review, Binding::One(digit.into()))]);
            let err = Keymap::new(&taken).unwrap_err().to_string();
            assert!(err.contains("reserved"), "{digit}: {err}");
        }

        let bad = HashMap::from([(Action::Quit, Binding::One("Hyper".into()))]);
        let err = Keymap::new(&bad).unwrap_err().to_string();
        assert!(err.starts_with("[keys] quit: `Hyper` isn't a key"), "{err}");
    }

    #[test]
    fn keys_parse_and_print_back() {
        for spec in [
            "h", "H", "<", "Enter", "Esc", "Tab", "S-Tab", "Space", "Up", "C-x", "A-x",
        ] {
            let key = Key::parse(spec).unwrap();
            let shown = key.to_string();
            let reparsed = Key::parse(&shown.replace('^', "C-")).unwrap();
            assert_eq!(reparsed, key, "{spec} → {shown}");
        }
    }

    #[test]
    fn action_names_match_the_config() {
        #[derive(Deserialize)]
        struct K {
            keys: HashMap<Action, Binding>,
        }
        let k: K = toml::from_str("[keys]\nshift_later = \"L\"\npage_down = []").unwrap();
        assert!(k.keys.contains_key(&Action::ShiftLater));
        assert_eq!(Action::ShiftLater.name(), "shift_later");
        assert_eq!(Action::PageDown.name(), "page_down");
    }
}

//! The terminal UI: views (tabs) of panes, modal popups, and the key → `Command` → effect loop.
//!
//! Keys flow through five layers, first match wins:
//!   1. an open modal (input box, confirmation, pane picker, help)
//!   2. a pending Ctrl-w window command
//!   3. a digit, which builds up a count for the next key
//!   4. the focused pane's own keys (`Pane::handle_key`)
//!   5. the global bindings in `keys::global_key`
//!
//! Every layer produces a `Command`, and `execute` is the one place commands take effect. Each
//! command runs under a fresh trace ID, so the log shows everything one key set off.

mod editor;
mod keys;
pub mod layout;
mod modal;
mod panes;
mod theme;
mod view;

use std::time::Duration;

use anyhow::Result;
use ratatui::{
    DefaultTerminal, Frame,
    crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    layout::{Alignment, Constraint, Layout, Rect},
    text::{Line, Span},
    widgets::{Block, Clear, Paragraph, Tabs},
};
use tracing::{debug, info_span};

use crate::app::{App, AppState, DayMove};
use crate::config::ViewSpec;
use crate::forge::ForgeAction;
use crate::keys::{Action, Keymap};
use crate::plan::editor;
use crate::sort::{ItemSort, Sort};
use crate::telemetry;
use layout::{LayoutSpec, SplitDir};
use modal::{InputPurpose, Modal};
use panes::hm;
use view::View;

#[derive(Debug, Clone)]
pub enum Command {
    Quit,
    /// Handled entirely inside a pane (e.g. scrolling); just redraw.
    Redraw,
    Refresh,
    Select(isize),
    SortItems(Sort<ItemSort>),
    ToggleByType,
    ToggleTracking,
    StopTracking,
    Annotate,
    Note(String),
    /// Hide the selected item for this many days, tomorrow by default, or unhide it.
    Review(Option<u32>),
    /// Ask for the date to hide the selected item until.
    ReviewPrompt,
    ReviewUntil(String),
    Open,
    OpenUrl(String),
    Comment,
    Approve,
    Unapprove,
    Merge,
    MarkDone,
    Perform(ForgeAction),
    Filter,
    /// Narrow the items list to one epic, or stop narrowing.
    FilterEpic(Option<String>),
    ClearFilters,
    ToggleWaiting,
    ToggleChunks,
    Help,
    /// Step the log pane's day; 0 is today.
    LogDay(i64),
    /// Change the day the plan panes show.
    PlanDay(DayMove),
    /// Select a row by key, for panes that list rows their own way.
    SelectKey(String),
    /// Move the selected task this many working days.
    Shift(i64),
    /// Move the selected task down (positive) or up its day.
    Reorder(isize),
    Grab,
    /// Drop what's held on `day` (the plan's day when `None`) after position `at` (the end
    /// when `None`).
    Drop {
        day: Option<chrono::NaiveDate>,
        at: Option<usize>,
    },
    ScheduleAt,
    ScheduleTo(String),
    Estimate,
    SetEstimate(String),
    BreakDown,
    Delete,
    DeleteTask(String),
    FocusNext,
    FocusPrev,
    Split(SplitDir),
    NewView,
    Place(Placement, &'static str),
    ClosePane,
    CloseView,
    GotoView(usize),
    CycleView(isize),
}

/// Where a pane chosen in the picker goes.
#[derive(Debug, Clone, Copy)]
pub enum Placement {
    Split(SplitDir),
    NewView,
}

enum Modal {
    Input {
        purpose: InputPurpose,
        buffer: String,
    },
    Confirm {
        prompt: String,
        then: Command,
    },
    Picker {
        placement: Placement,
        index: usize,
    },
    Help,
}

#[derive(Clone, Copy, PartialEq)]
enum InputPurpose {
    Annotate,
    Filter,
    Schedule,
    Estimate,
}

/// Shown by `?`, with each action's keys filled in from the keymap.
const HELP: &[(&[Action], &str)] = &[
    (
        &[Action::Left, Action::Down, Action::Up, Action::Right],
        "move / scroll (arrows too)",
    ),
    (
        &[Action::Top, Action::Bottom],
        "top / bottom (Home, End too)",
    ),
    (
        &[Action::FocusNext, Action::FocusPrev],
        "focus next / previous pane",
    ),
    (
        &[Action::PrevView, Action::NextView],
        "previous / next view (1-9 go to one)",
    ),
    (&[Action::Track], "start or stop tracking the item"),
    (&[Action::StopTracking], "stop whatever is being tracked"),
    (&[Action::Annotate], "annotate: note what you did"),
    (&[Action::Open, Action::Select], "open in browser"),
    (&[Action::Comment], "comment (opens $EDITOR)"),
    (
        &[Action::Approve, Action::Unapprove],
        "approve / unapprove MR",
    ),
    (&[Action::Merge], "merge MR"),
    (&[Action::MarkDone], "mark task done"),
    (
        &[Action::SortPrev, Action::SortNext],
        "tables: sort by the previous / next key",
    ),
    (&[Action::SortInvert], "tables: invert the sort"),
    (
        &[Action::ToggleHeaders],
        "tables: show or hide column headers",
    ),
    (
        &[Action::GroupByType],
        "items: group by type (MRs, issues, tasks)",
    ),
    (&[Action::Filter], "filter items"),
    (
        &[Action::ClearFilters],
        "clear the filter and epic narrowing",
    ),
    (
        &[Action::ToggleWaiting],
        "show or hide items whose start date is ahead",
    ),
    (
        &[Action::ToggleChunks],
        "items: list chunks on their own, or fold them",
    ),
    (&[Action::Select], "epics: narrow items to the epic"),
    (&[Action::Refresh], "refresh everything"),
    (
        &[Action::Left, Action::Right, Action::Today],
        "plan, log: previous / next day, today",
    ),
    (
        &[Action::ShiftEarlier, Action::ShiftLater],
        "plan: move the task a working day earlier / later",
    ),
    (
        &[Action::MoveDown, Action::MoveUp],
        "plan: move the task down / up its day",
    ),
    (
        &[Action::Grab, Action::Drop],
        "plan: pick up or put back / drop after the cursor",
    ),
    (
        &[Action::ScheduleAt],
        "plan: schedule for a date (fri, eow; empty unschedules)",
    ),
    (&[Action::Estimate], "plan: set the estimate (2h, 90m)"),
    (
        &[Action::BreakDown],
        "plan: break the item into chunks ($EDITOR)",
    ),
    (&[Action::Delete], "plan: delete the task"),
    (&[Action::Select], "agenda: show the day"),
    (&[Action::Quit], "quit (^c too)"),
];

/// Not in the keymap: the window chord is the same everywhere.
const WINDOW_HELP: &[(&str, &str)] = &[
    ("^w v / ^w s", "split pane side by side / stacked"),
    ("^w c", "close pane"),
    ("^w n / ^w x", "new view / close view"),
    ("^w w", "focus next pane"),
];

/// The `?` screen's lines as `(keys, what)`. Unbound actions drop out.
fn help_entries(keys: &Keymap) -> Vec<(String, &'static str)> {
    HELP.iter()
        .map(|(actions, what)| (keys.labels(actions), *what))
        .filter(|(label, _)| !label.is_empty())
        .chain(WINDOW_HELP.iter().map(|(k, what)| (k.to_string(), *what)))
        .collect()
}

/// The footer's hints for a pane as `(keys, what)`, then the ones every pane shows.
fn footer_entries(keys: &Keymap, hints: &[panes::Hint]) -> Vec<(String, &'static str)> {
    let always: &[panes::Hint] = &[(&[Action::FocusNext], "pane"), (&[Action::Help], "help")];
    hints
        .iter()
        .chain(always)
        .map(|(actions, what)| (keys.labels(actions), *what))
        .filter(|(label, _)| !label.is_empty())
        .chain([("^w".to_string(), "window")])
        .collect()
}

struct Ui {
    views: Vec<View>,
    current: usize,
    modal: Option<Modal>,
    ctrl_w: bool,
    /// Digits typed so far, waiting for the key they count.
    count: Option<u32>,
    quit: bool,
}

pub fn default_views() -> Vec<ViewSpec> {
    let pane = |name: &str, weight| LayoutSpec::Pane {
        pane: name.into(),
        weight,
        size: None,
    };
    let row = |children| LayoutSpec::Split {
        split: SplitDir::Row,
        weight: 1,
        size: None,
        children,
    };
    vec![
        ViewSpec {
            name: "Plan".into(),
            layout: row(vec![
                LayoutSpec::Split {
                    split: SplitDir::Column,
                    weight: 3,
                    size: None,
                    children: vec![
                        LayoutSpec::Pane {
                            pane: "week".into(),
                            weight: 1,
                            size: Some(6),
                        },
                        pane("day", 1),
                    ],
                },
                LayoutSpec::Split {
                    split: SplitDir::Column,
                    weight: 2,
                    size: None,
                    children: vec![pane("agenda", 1), pane("backlog", 1)],
                },
            ]),
        },
        ViewSpec {
            name: "Work".into(),
            layout: row(vec![pane("items", 3), pane("detail", 2)]),
        },
        ViewSpec {
            name: "Epics".into(),
            layout: row(vec![
                pane("epics", 2),
                LayoutSpec::Split {
                    split: SplitDir::Column,
                    weight: 3,
                    size: None,
                    children: vec![pane("items", 1), pane("detail", 1)],
                },
            ]),
        },
        ViewSpec {
            name: "Log".into(),
            layout: row(vec![pane("log", 3), pane("forges", 2)]),
        },
    ]
}

pub fn run(app: &mut App, specs: &[ViewSpec]) -> Result<()> {
    let views = specs
        .iter()
        .map(View::from_spec)
        .collect::<Result<Vec<_>>>()?;
    let mut ui = Ui {
        views,
        current: 0,
        modal: None,
        ctrl_w: false,
        count: None,
        quit: false,
    };
    let mut terminal = ratatui::init();
    let result = ui.event_loop(&mut terminal, app);
    ratatui::restore();
    result
}

impl Ui {
    fn event_loop(&mut self, terminal: &mut DefaultTerminal, app: &mut App) -> Result<()> {
        while !self.quit {
            app.tick();
            terminal.draw(|f| self.draw(f, &app.state))?;
            // The timeout doubles as the tick rate: background results and the running timer
            // show up within a quarter second even when no key is pressed.
            if !event::poll(Duration::from_millis(250))? {
                continue;
            }
            if let Event::Key(key) = event::read()?
                && key.kind == KeyEventKind::Press
            {
                // Here rather than in `execute`, which calls itself for some commands and
                // would otherwise nest one action inside another.
                let span = telemetry::action("key");
                let _action = span.enter();
                let Some(cmd) = self.on_key(key, &mut app.state) else {
                    continue;
                };
                span.record("command", tracing::field::debug(&cmd));
                tracing::debug!("running the command");
                if let Err(error) = self.execute(cmd, app, terminal) {
                    tracing::error!(error = format!("{error:#}"), "command failed, quitting");
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    /// Break the selected item – or the issue a selected chunk belongs to – into chunks in
    /// `$EDITOR`. A file with mistakes reopens with them listed on top until it reads cleanly
    /// or is backed out of.
    fn break_down(&mut self, app: &mut App, terminal: &mut DefaultTerminal) -> Result<()> {
        let Some(row) = app.state.selected_row() else {
            app.state.notify("Nothing selected", true);
            return Ok(());
        };
        let parent = match &row.item.planning.parent {
            Some(url) => match app.state.rows.iter().find(|r| r.item.key() == url) {
                Some(parent) => parent.item.clone(),
                None => {
                    app.state.notify(
                        "This chunk's issue isn't on your list any more, so it can't be broken down here",
                        true,
                    );
                    return Ok(());
                }
            },
            None if row.item.task_uuid().is_some() => {
                app.state.notify(
                    format!(
                        "\"{}\" is a plain task – only issues and MRs break into chunks",
                        row.item.title
                    ),
                    true,
                );
                return Ok(());
            }
            None => row.item.clone(),
        };
        let chunks: Vec<_> = app
            .state
            .rows
            .iter()
            .filter(|r| r.item.planning.parent.as_deref() == Some(parent.url.as_str()))
            .map(|r| r.item.clone())
            .collect();
        let refs: Vec<_> = chunks.iter().collect();
        tracing::debug!(parent = %parent.reference, chunks = chunks.len(), "breaking down");

        let outcome = editor::session(&parent, &refs, |text| edit_file(terminal, text, ".txt"))?;
        match outcome {
            editor::Outcome::Cancelled => app.state.notify("Breakdown cancelled", false),
            editor::Outcome::BackedOut => app
                .state
                .notify("Breakdown backed out – nothing changed", false),
            editor::Outcome::Apply(changes) => app.apply_breakdown(parent, changes),
        }
        Ok(())
    }

    fn view(&mut self) -> &mut View {
        &mut self.views[self.current]
    }

    fn on_key(&mut self, key: KeyEvent, state: &mut AppState) -> Option<Command> {
        if let Some(modal) = self.modal.take() {
            tracing::debug!(key = ?key.code, "key pressed, going to the open dialog");
            return self.modal_key(modal, key, state);
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('c') {
            return Some(Command::Quit);
        }
        if std::mem::take(&mut self.ctrl_w) {
            return match key.code {
                KeyCode::Char('v') => Some(Command::Split(SplitDir::Row)),
                KeyCode::Char('s') => Some(Command::Split(SplitDir::Column)),
                KeyCode::Char('c' | 'q') => Some(Command::ClosePane),
                KeyCode::Char('n' | 't') => Some(Command::NewView),
                KeyCode::Char('x') => Some(Command::CloseView),
                KeyCode::Char('w') | KeyCode::Tab => Some(Command::FocusNext),
                KeyCode::Char('W') | KeyCode::BackTab => Some(Command::FocusPrev),
                _ => None,
            };
        }
        if ctrl && key.code == KeyCode::Char('w') {
            self.ctrl_w = true;
            return None;
        }
        let action = state.keys.action(&key);
        tracing::debug!(
            key = ?key.code,
            modifiers = ?key.modifiers,
            action = action.map(Action::name),
            "key pressed"
        );
        let Some(action) = action else {
            // View numbers are positional, so they stay out of the keymap.
            return match key.code {
                KeyCode::Char(c @ '1'..='9') => Some(Command::GotoView(c as usize - '1' as usize)),
                _ => None,
            };
        };
        if let Some(cmd) = self.view().focused().handle(action, state) {
            return Some(cmd);
        }
        global(action)
    }

    fn modal_key(&mut self, modal: Modal, key: KeyEvent, state: &mut AppState) -> Option<Command> {
        match modal {
            Modal::Help => None,
            Modal::Confirm { then, .. } => {
                matches!(key.code, KeyCode::Char('y' | 'Y') | KeyCode::Enter).then_some(then)
            }
            Modal::Picker {
                placement,
                mut index,
            } => match (key.code, state.keys.action(&key)) {
                (_, Some(Action::Down)) => {
                    index = (index + 1) % REGISTRY.len();
                    self.modal = Some(Modal::Picker { placement, index });
                    None
                }
                (_, Some(Action::Up)) => {
                    index = (index + REGISTRY.len() - 1) % REGISTRY.len();
                    self.modal = Some(Modal::Picker { placement, index });
                    None
                }
                (KeyCode::Enter, _) | (_, Some(Action::Select)) => {
                    Some(Command::Place(placement, REGISTRY[index].name))
                }
                (KeyCode::Esc, _) | (_, Some(Action::Quit)) => None,
                _ => {
                    self.modal = Some(Modal::Picker { placement, index });
                    None
                }
            },
            Modal::Input {
                purpose,
                mut buffer,
            } => {
                match key.code {
                    KeyCode::Esc => {
                        if purpose == InputPurpose::Filter {
                            state.set_filter(String::new());
                        }
                        return None;
                    }
                    KeyCode::Enter => {
                        return match purpose {
                            InputPurpose::Annotate if !buffer.trim().is_empty() => {
                                Some(Command::Note(buffer.trim().to_string()))
                            }
                            // Empty is meaningful for these: unschedule, back to the default.
                            InputPurpose::Schedule => Some(Command::ScheduleTo(buffer)),
                            InputPurpose::Estimate => Some(Command::SetEstimate(buffer)),
                            _ => None,
                        };
                    }
                    KeyCode::Backspace => drop(buffer.pop()),
                    KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        buffer.clear()
                    }
                    KeyCode::Char(c) => buffer.push(c),
                    _ => {}
                }
                if purpose == InputPurpose::Filter {
                    // Filter as you type.
                    state.set_filter(buffer.clone());
                }
                self.modal = Some(Modal::Input { purpose, buffer });
                None
            }
        }
        let count = self.count.take();
        let cmd = self
            .view()
            .focused()
            .handle_key(key, state)
            .or_else(|| keys::global_key(key))?;
        Some(keys::with_count(cmd, count))
    }

    fn confirm(&mut self, state: &AppState, verb: &str, action: ForgeAction) {
        if let Some(row) = state.selected_row() {
            self.modal = Some(Modal::Confirm {
                prompt: format!("{verb} {}?", row.item.reference),
                then: Command::Perform(action),
            });
        }
    }

    fn input(&mut self, purpose: InputPurpose, buffer: String) {
        self.modal = Some(Modal::Input { purpose, buffer });
    }

    fn execute(
        &mut self,
        cmd: Command,
        app: &mut App,
        terminal: &mut DefaultTerminal,
    ) -> Result<()> {
        match cmd {
            Command::Quit => self.quit = true,
            Command::Redraw => {}
            Command::Refresh => {
                app.refresh();
                app.refresh_tracking();
                app.load_day();
            }
            Command::Select(delta) => app.state.move_selection(delta),
            Command::SortItems(sort) => app.state.set_items_sort(sort),
            Command::ToggleByType => app.state.toggle_by_type(),
            Command::ToggleTracking => app.toggle_tracking(),
            Command::StopTracking => app.stop_tracking(),
            Command::Annotate => self.ask_about_selected(&mut app.state, InputPurpose::Annotate),
            Command::Note(text) => app.annotate(text),
            Command::Review(days) => app.review(days),
            Command::ReviewPrompt => {
                self.ask_about_selected(&mut app.state, InputPurpose::ReviewUntil)
            }
            Command::ReviewUntil(expr) => app.review_until(expr),
            Command::Open => app.open_selected(),
            Command::OpenUrl(url) => app.open_url(&url),
            Command::Comment => {
                let Some(row) = app.state.selected_row() else {
                    return Ok(());
                };
                let header = format!("Comment on {} – {}", row.item.reference, row.item.title);
                match editor::edit_text(terminal, &header)? {
                    Some(body) => app.perform(ForgeAction::Comment(body)),
                    None => app.state.notify("Comment cancelled", false),
                }
            }
            Command::Approve => self.confirm(&app.state, "Approve", ForgeAction::Approve),
            Command::Unapprove => self.confirm(&app.state, "Unapprove", ForgeAction::Unapprove),
            Command::Merge => self.confirm(&app.state, "Merge", ForgeAction::Merge),
            Command::MarkDone => app.perform(ForgeAction::MarkDone),
            Command::Perform(action) => app.perform(action),
            Command::Filter => {
                self.modal = Some(Modal::input(InputPurpose::Filter, app.state.filter.clone()))
            }
            Command::FilterEpic(epic) => app.state.set_epic_filter(epic),
            Command::ToggleWaiting => app.state.toggle_waiting(),
            Command::ToggleChunks => app.state.toggle_chunks(),
            Command::ClearFilters => {
                app.state.set_filter(String::new());
                app.state.set_epic_filter(None);
            }
            Command::Help => self.modal = Some(Modal::Help),
            Command::LogDay(days) => app.shift_day(days),
            Command::PlanDay(to) => app.move_plan_day(to),
            Command::SelectKey(key) => app.state.select(key),
            Command::Shift(days) => {
                if let Some(key) = selected_key(app) {
                    app.shift(&key, days)
                }
            }
            Command::Reorder(delta) => {
                if let Some(key) = selected_key(app) {
                    app.reorder(&key, delta)
                }
            }
            Command::Grab => {
                if let Some(key) = selected_key(app) {
                    app.toggle_grab(&key)
                }
            }
            Command::Drop { day, at } => {
                let day = day.unwrap_or(app.state.plan_day);
                app.drop_grabbed(day, at)
            }
            Command::ScheduleAt if app.state.selected_row().is_some() => {
                self.input(InputPurpose::Schedule, String::new())
            }
            // Starts empty: a pre-filled `2h` with `90m` typed after it would read as 3h30m.
            Command::Estimate if app.state.selected_row().is_some() => {
                self.input(InputPurpose::Estimate, String::new())
            }
            Command::ScheduleAt | Command::Estimate => app.state.notify("Nothing selected", true),
            Command::ScheduleTo(input) => {
                if let Some(key) = selected_key(app) {
                    app.schedule_at(&key, &input)
                }
            }
            Command::SetEstimate(input) => {
                if let Some(key) = selected_key(app) {
                    app.set_estimate(&key, &input)
                }
            }
            Command::BreakDown => self.break_down(app, terminal)?,
            Command::Delete if app.state.selected_row().is_some() => {
                let row = app.state.selected_row().expect("checked above");
                self.modal = Some(Modal::Confirm {
                    prompt: format!("Delete \"{}\"?", row.item.title),
                    then: Command::DeleteTask(row.item.key().to_string()),
                });
            }
            Command::Delete => app.state.notify("Nothing selected", true),
            Command::DeleteTask(key) => app.delete_task(&key),
            Command::FocusNext => self.view().cycle_focus(1),
            Command::FocusPrev => self.view().cycle_focus(-1),
            Command::Split(dir) => {
                self.modal = Some(Modal::Picker {
                    placement: Placement::Split(dir),
                    index: 0,
                })
            }
            Command::NewView => {
                self.modal = Some(Modal::Picker {
                    placement: Placement::NewView,
                    index: 0,
                })
            }
            Command::Place(Placement::Split(dir), kind) => self.view().split_focused(dir, kind)?,
            Command::Place(Placement::NewView, kind) => {
                let mut name = kind.to_string();
                name[..1].make_ascii_uppercase();
                self.views.push(View::single(&name, kind)?);
                self.current = self.views.len() - 1;
            }
            Command::ClosePane => {
                if !self.view().close_focused() {
                    // Closing a view's last pane closes the view.
                    self.execute(Command::CloseView, app, terminal)?;
                }
            }
            Command::CloseView if self.views.len() > 1 => {
                self.views.remove(self.current);
                self.current = self.current.min(self.views.len() - 1);
            }
            Command::CloseView => app.state.notify("That's the last view", true),
            Command::GotoView(i) if i < self.views.len() => self.current = i,
            Command::GotoView(_) => {}
            Command::CycleView(d) => {
                self.current =
                    (self.current as isize + d).rem_euclid(self.views.len() as isize) as usize
            }
        }
        Ok(())
    }

    fn draw(&mut self, frame: &mut Frame, state: &AppState) {
        let [header, body, footer] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length(1),
        ])
        .areas(frame.area());

        let titles = self
            .views
            .iter()
            .enumerate()
            .map(|(i, v)| format!("{} {}", i + 1, v.name));
        frame.render_widget(
            Tabs::new(titles)
                .select(self.current)
                .highlight_style(theme::KEY)
                .divider("│"),
            header,
        );
        let freshness = if state.loading() {
            "↻ refreshing".to_string()
        } else {
            state
                .forges
                .iter()
                .filter_map(|f| f.fetched_at)
                .min()
                .map(|t| format!("updated {}", t.format("%H:%M")))
                .unwrap_or_default()
        };
        frame.render_widget(
            Line::styled(freshness, theme::DIM).alignment(Alignment::Right),
            header,
        );

        let view = &mut self.views[self.current];
        for (id, rect) in view.root.areas(body) {
            let focused = id == view.focus;
            let pane = view.panes.get_mut(&id).expect("layout and panes agree");
            let block = Block::bordered()
                .title(format!(" {} ", pane.title(state)))
                .border_style(if focused { theme::FOCUS } else { theme::DIM });
            let inner = block.inner(rect);
            frame.render_widget(block, rect);
            pane.render(frame, inner, state);
        }

        self.draw_footer(frame, footer, state);
        if let Some(modal) = &self.modal {
            modal.draw(frame, state);
        }
    }

    fn draw_footer(&mut self, frame: &mut Frame, area: Rect, state: &AppState) {
        let mut spans = match &state.tracking.running {
            Some(i) => vec![Span::styled(
                format!(" ⏱ {} {} ", i.title(), hm(i.duration())),
                theme::TRACKING,
            )],
            None => vec![Span::styled(" not tracking ", theme::DIM)],
        };
        spans.push(Span::styled("│ ", theme::DIM));
        if let Some(n) = self.count {
            spans.push(Span::styled(format!("{n}…  "), theme::KEY));
        }
        if self.ctrl_w {
            spans.push(Span::styled(
                "^w: v split │ s stack │ c close │ n new view │ x close view │ w next",
                theme::KEY,
            ));
        } else if let Some(m) = &state.message {
            spans.push(Span::styled(
                m.text.clone(),
                if m.error { theme::BAD } else { theme::GOOD },
            ));
        } else {
            for (keys, what) in footer_entries(&state.keys, self.view().focused().hints()) {
                spans.push(Span::styled(keys, theme::KEY));
                spans.push(Span::styled(format!(" {what}  "), theme::DIM));
            }
        }
        frame.render_widget(Line::from(spans), area);
    }

    fn draw_modal(&self, frame: &mut Frame, state: &AppState) {
        let Some(modal) = &self.modal else { return };
        let area = frame.area();
        match modal {
            Modal::Input { purpose, buffer } => {
                let title = match purpose {
                    InputPurpose::Filter => " Filter (Enter keeps, Esc clears) ".to_string(),
                    InputPurpose::Annotate => {
                        let what = state
                            .selected_row()
                            .map_or("", |r| r.item.reference.as_str());
                        format!(" What did you do on {what}? ")
                    }
                    InputPurpose::Schedule => {
                        " Schedule for (fri, eow, today+3d, 2026-12-18; empty unschedules) "
                            .to_string()
                    }
                    InputPurpose::Estimate => {
                        let default = editor::format_estimate(state.plan.default_estimate());
                        let now = state
                            .selected_row()
                            .and_then(|r| r.item.planning.estimate)
                            .map_or(format!("{default}, the default"), editor::format_estimate);
                        format!(" Estimate, now {now} (2h, 90m; empty means {default}) ")
                    }
                };
                let rect = centered(area, 60, 3);
                frame.render_widget(Clear, rect);
                frame.render_widget(
                    Paragraph::new(format!("{buffer}▏"))
                        .block(Block::bordered().title(title).border_style(theme::FOCUS)),
                    rect,
                );
            }
            Modal::Confirm { prompt, .. } => {
                let rect = centered(area, 40, 3);
                frame.render_widget(Clear, rect);
                let line = Line::from(vec![
                    Span::raw(format!("{prompt}  ")),
                    Span::styled("y", theme::KEY),
                    Span::raw("es / "),
                    Span::styled("n", theme::KEY),
                    Span::raw("o"),
                ]);
                frame.render_widget(
                    Paragraph::new(line).block(
                        Block::bordered()
                            .title(" Confirm ")
                            .border_style(theme::WARN),
                    ),
                    rect,
                );
            }
            Modal::Picker { placement, index } => {
                let title = match placement {
                    Placement::Split(SplitDir::Row) => " Split side by side with… ",
                    Placement::Split(SplitDir::Column) => " Split stacked with… ",
                    Placement::NewView => " New view with… ",
                };
                let lines: Vec<Line> = REGISTRY
                    .iter()
                    .enumerate()
                    .map(|(i, k)| {
                        let style = if i == *index {
                            Style::new().add_modifier(Modifier::REVERSED)
                        } else {
                            Style::new()
                        };
                        Line::from(vec![
                            Span::styled(format!("{:<8}", k.name), style),
                            Span::styled(format!(" {}", k.about), theme::DIM),
                        ])
                    })
                    .collect();
                let rect = centered(area, 60, lines.len() as u16 + 2);
                frame.render_widget(Clear, rect);
                frame.render_widget(
                    Paragraph::new(lines)
                        .block(Block::bordered().title(title).border_style(theme::FOCUS)),
                    rect,
                );
            }
            Modal::Help => {
                let lines: Vec<Line> = help_entries(&state.keys)
                    .into_iter()
                    .map(|(keys, what)| {
                        Line::from(vec![
                            Span::styled(format!("{keys:<14}"), theme::KEY),
                            Span::raw(what),
                        ])
                    })
                    .collect();
                // Two columns when one doesn't fit, so nothing falls off a short terminal.
                let columns = if lines.len() as u16 + 2 > area.height {
                    2
                } else {
                    1
                };
                let per_column = lines.len().div_ceil(columns);
                let rect = centered(area, 45 * columns as u16, per_column as u16 + 2);
                let block = Block::bordered()
                    .title(" Keys (any key closes) ")
                    .border_style(theme::FOCUS);
                let inner = block.inner(rect);
                frame.render_widget(Clear, rect);
                frame.render_widget(block, rect);
                let halves = Layout::horizontal(vec![Constraint::Fill(1); columns]).split(inner);
                for (chunk, half) in lines.chunks(per_column).zip(halves.iter()) {
                    frame.render_widget(Paragraph::new(chunk.to_vec()), *half);
                }
            }
        }
    }
}

/// What an action means when the focused pane leaves it alone.
fn global(action: Action) -> Option<Command> {
    Some(match action {
        Action::Quit => Command::Quit,
        Action::Refresh => Command::Refresh,
        Action::Track => Command::ToggleTracking,
        Action::StopTracking => Command::StopTracking,
        Action::Annotate => Command::Annotate,
        Action::Open | Action::Select => Command::Open,
        Action::Comment => Command::Comment,
        Action::Approve => Command::Approve,
        Action::Unapprove => Command::Unapprove,
        Action::Merge => Command::Merge,
        Action::MarkDone => Command::MarkDone,
        Action::Filter => Command::Filter,
        Action::ClearFilters => Command::ClearFilters,
        Action::ToggleWaiting => Command::ToggleWaiting,
        Action::ToggleChunks => Command::ToggleChunks,
        Action::Help => Command::Help,
        Action::FocusNext => Command::FocusNext,
        Action::FocusPrev => Command::FocusPrev,
        Action::PrevView => Command::CycleView(-1),
        Action::NextView => Command::CycleView(1),
        Action::Today => Command::PlanDay(DayMove::Today),
        Action::ShiftEarlier => Command::Shift(-1),
        Action::ShiftLater => Command::Shift(1),
        Action::MoveDown => Command::Reorder(1),
        Action::MoveUp => Command::Reorder(-1),
        Action::Grab => Command::Grab,
        Action::Drop => Command::Drop {
            day: None,
            at: None,
        },
        Action::ScheduleAt => Command::ScheduleAt,
        Action::Estimate => Command::Estimate,
        Action::BreakDown => Command::BreakDown,
        Action::Delete => Command::Delete,
        _ => return None,
    })
}

fn centered(area: Rect, percent_width: u16, height: u16) -> Rect {
    let width = (area.width * percent_width / 100).max(30).min(area.width);
    let height = height.min(area.height);
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 3,
        width,
        height,
    )
}

const MARKER: &str = "<!-- forgelink:";

/// Hand the terminal to `$VISUAL`/`$EDITOR` for a longer text, like `git commit` does.
fn edit_text(terminal: &mut DefaultTerminal, header: &str) -> Result<Option<String>> {
    let initial = format!(
        "\n\n{MARKER} {header}\n     This block is removed. Save an empty file to cancel. -->\n"
    );
    let Some(text) = edit_file(terminal, &initial, ".md")? else {
        return Ok(None);
    };
    let text = match text.find(MARKER) {
        Some(start) => {
            let end = text[start..]
                .find("-->")
                .map_or(text.len(), |e| start + e + 3);
            format!("{}{}", &text[..start], &text[end..])
        }
        None => text,
    };
    let text = text.trim();
    Ok((!text.is_empty()).then(|| text.to_string()))
}

/// Edit `initial` in `$VISUAL`/`$EDITOR` and return the saved text, or `None` when the editor
/// exits with an error (`:cq` in vim), which is how to back out.
fn edit_file(
    terminal: &mut DefaultTerminal,
    initial: &str,
    suffix: &str,
) -> Result<Option<String>> {
    let mut file = tempfile::Builder::new()
        .prefix("forgelink-")
        .suffix(suffix)
        .tempfile()?;
    file.write_all(initial.as_bytes())?;
    file.flush()?;

    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".into());
    disable_raw_mode()?;
    execute!(std::io::stdout(), LeaveAlternateScreen)?;
    // `sh -c` so EDITOR can carry arguments, e.g. `code --wait`.
    let status = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("{editor} \"$1\""))
        .arg("sh")
        .arg(file.path())
        .status();
    enable_raw_mode()?;
    execute!(std::io::stdout(), EnterAlternateScreen)?;
    terminal.clear()?;

    let status = status?;
    tracing::debug!(%editor, ?status, "editor closed");
    if !status.success() {
        return Ok(None);
    }
    Ok(Some(std::fs::read_to_string(file.path())?))
}

/// The selected row's key, or a notice that nothing is selected.
fn selected_key(app: &mut App) -> Option<String> {
    let key = app.state.selected.clone();
    if key.is_none() {
        app.state.notify("Nothing selected", true);
    }
    key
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
    fn the_example_and_default_views_build_with_plan_first() {
        let cfg: crate::config::Config = toml::from_str(crate::config::EXAMPLE).unwrap();
        for specs in [cfg.views, default_views()] {
            assert_eq!(specs[0].name, "Plan");
            for spec in &specs {
                View::from_spec(spec).unwrap_or_else(|e| panic!("{}: {e:#}", spec.name));
            }
        }
    }

    #[test]
    fn help_and_footer_show_whatever_is_bound() {
        let defaults = Keymap::default();
        let help = help_entries(&defaults);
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
            find(&help_entries(&qwerty), "move / scroll (arrows too)").as_deref(),
            Some("h/j/k/i")
        );
        let footer = footer_entries(&qwerty, hints);
        assert_eq!(find(&footer, "scroll").as_deref(), Some("j/k"));
        assert_eq!(find(&footer, "help"), None, "unbound, so not offered");
    }
}

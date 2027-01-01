//! The terminal UI: views (tabs) of panes, modal popups, and the key → `Command` → effect loop.
//!
//! Keys flow through four layers, first match wins:
//!   1. an open modal (input box, confirmation, pane picker, help)
//!   2. a pending Ctrl-w window command
//!   3. a digit, which builds up a count for the next key
//!   4. the keymap turns the key into an `Action`, which the focused pane handles if it wants
//!      to (`Pane::handle`), and `keys::global` otherwise
//!
//! Every layer produces a `Command`, and `execute` is the one place commands take effect. Each
//! command runs under a fresh trace ID, so the log shows everything one key set off.

mod editor;
pub mod form;
mod keys;
mod launch;
pub mod layout;
mod modal;
pub(crate) mod panes;
mod term;
mod textbox;
mod theme;
mod view;

use std::time::Duration;

use anyhow::Result;
use ratatui::{
    DefaultTerminal, Frame,
    crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    layout::{Constraint, Layout, Rect},
    text::{Line, Span},
    style::Style,
};
use tracing::{debug, error, info_span};
use palette::tui::chrome;

use crate::app::{App, AppState, DayMove};
use crate::config::{Background, TimeMode, ViewSpec};
use crate::forge::ForgeAction;
use crate::keys::Action;
use crate::plan::editor as plan_editor;
use crate::sort::{ItemSort, Sort};
use crate::trace;
use layout::{LayoutSpec, SplitDir, Toward};
use modal::{InputPurpose, Modal};
use panes::hm;
use view::View;

#[derive(Debug, Clone)]
pub enum Command {
    Quit,
    /// Handled entirely inside a pane (e.g. scrolling); just redraw.
    Redraw,
    Refresh,
    Undo,
    Redo,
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
    /// Narrow the items list to one area, or stop narrowing.
    FilterArea(Option<String>),
    ClearFilters,
    ToggleDeferred,
    ToggleChunks,
    /// Start or cancel a range at the selection (`V`).
    Visual,
    /// Feelings chosen for a chunk or entry about to be finished.
    FeelingsPicked(String, crate::app::Finishing, Vec<String>),
    /// Diary `c`: edit what was logged on this finished chunk, session or entry.
    Relog(String),
    /// `J` with this row selected: log something watched or read ad hoc.
    LogAdHoc(Option<String>),
    LogPicked(crate::app::LogPick),
    /// A new entry's title, and `@ day` if it wasn't today.
    LogTitle(String),
    /// Where `J`'s entry got to (`230 40m`), for the log waiting in `pending`.
    LogReached(String),
    /// Where an open session stopped (`230`, `230 45m`), for the one waiting in `pending`.
    Reached(String),
    /// The note for the chunk or session waiting in `pending` (empty: none).
    ChunkNote(String),
    /// Split the selected media entry: chunk size, then optional weekdays (`100 mon wed fri`).
    SplitBy(String),
    /// Hide or show one forge's items, by its config name.
    ToggleForge(String),
    ToggleArea(String),
    Help,
    /// Pop up the selected task's parent: the issue or MR a chunk belongs to.
    ShowParent,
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
    AddLink,
    SaveLink(String),
    BreakDown,
    EditFields,
    /// Sub-issues onto the plan on their Project start date.
    PlanFromProject,
    Delete,
    DeleteTask(String),
    FocusNext,
    FocusPrev,
    /// Focus the pane next to the focused one.
    FocusToward(Toward),
    Split(SplitDir),
    NewView,
    Place(Placement, &'static str),
    ClosePane,
    CloseView,
    GotoView(usize),
    CycleView(isize),
    /// Open the full-screen flow view.
    ToggleFlow,
    /// Pick a type for the selected inbox note.
    TriageSelected,
    /// Pick a type for this inbox note.
    Triage(String),
    /// The type picked for a note (`None`: a plain task).
    TriageTo(String, Option<String>),
    Promote,
    Retry,
    Pause,
    Unmark,
    /// The Lists filter picker.
    ListFilter,
    ListFilterSet(crate::store::ListFilter),
    /// Ask for a note to jot into the inbox.
    Jot,
    JotSave(String),
    /// The list form: a new item (`None`), or the item with this key filled in.
    ListForm(Option<String>),
    /// Save what the list form holds.
    SaveForm(Box<form::ListForm>),
    /// Show this app in the Directory panes.
    SelectApp(String),
    /// Open this app's interface, handing it the terminal.
    Launch(String),
}

/// Where a pane chosen in the picker goes.
#[derive(Debug, Clone, Copy)]
pub enum Placement {
    Split(SplitDir),
    NewView,
}

struct Ui {
    views: Vec<View>,
    current: usize,
    modal: Option<Modal>,
    ctrl_w: bool,
    /// Digits typed so far, waiting for the key they count.
    count: Option<u32>,
    /// Where panes were drawn last frame, for moving focus by direction.
    body: Rect,
    quit: bool,
    /// The flow view, drawn full-screen instead of the panes while open. It keeps its state
    /// (selection, filters) between openings.
    flow: flowmap::FlowView,
    flow_open: bool,
    background: Background,
    /// Narrower than this, a view draws only its focused pane. See `[ui] compact_below`.
    compact_below: u16,
    /// Whether the last frame was compact, to log the switch once rather than every frame.
    compact: bool,
}

/// A pane's title up to its first ` · `, for naming it in a compact view's corner.
fn short_title(title: &str) -> String {
    let name = title.split(" · ").next().unwrap_or(title);
    // Titles such as `Items (6)` keep only the name.
    name.split(" (").next().unwrap_or(name).to_string()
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
            // Areas sits under the detail: it scopes the items list, so it stays beside it.
            layout: row(vec![
                pane("items", 3),
                LayoutSpec::Split {
                    split: SplitDir::Column,
                    weight: 2,
                    size: None,
                    children: vec![pane("detail", 3), pane("areas", 1)],
                },
            ]),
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

pub fn run(
    app: &mut App,
    specs: &[ViewSpec],
    flow: flowmap::Flow,
    background: Background,
    compact_below: u16,
) -> Result<()> {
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
        body: Rect::default(),
        quit: false,
        flow: flowmap::FlowView::new(flow),
        flow_open: false,
        background,
        compact_below,
        compact: false,
    };
    tracing::info!(?background, "background chosen from [ui] background");
    let mut terminal = ratatui::init();
    term::enhance();
    let result = ui.event_loop(&mut terminal, app);
    term::release();
    ratatui::restore();
    result
}

impl Ui {
    fn event_loop(&mut self, terminal: &mut DefaultTerminal, app: &mut App) -> Result<()> {
        while !self.quit {
            app.tick();
            terminal.draw(|f| {
                if self.flow_open {
                    self.flow.render(f, f.area());
                } else {
                    self.draw(f, &app.state);
                }
                if self.background == Background::Theme {
                    theme::paint_background(f.buffer_mut());
                }
            })?;
            // The timeout doubles as the tick rate: background results and the running timer
            // show up within a quarter second even when no key is pressed.
            if !event::poll(Duration::from_millis(250))? {
                continue;
            }
            if let Event::Key(key) = event::read()?
                && key.kind == KeyEventKind::Press
            {
                if self.flow_open {
                    self.flow_key(key);
                    continue;
                }
                // Here rather than in `execute`, which calls itself for some commands and
                // would otherwise nest one action inside another.
                let Some(cmd) = self.on_key(key, &mut app.state) else {
                    continue;
                };
                let id = trace::new_id();
                let _trace = trace::enter(&id);
                let _span = info_span!("command", trace_id = %id, command = ?cmd).entered();
                debug!(key = ?key.code, modifiers = ?key.modifiers, "executing");
                if let Err(error) = self.execute(cmd, app, terminal) {
                    error!(error = format!("{error:#}"), "command failed, quitting");
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    /// `d`. A cooking attempt (an unfinished chunk of a dish) asks for a tasting note first;
    /// everything else is finished straight away.
    fn mark_done(&mut self, app: &mut App, terminal: &mut DefaultTerminal) -> Result<()> {
        // A chunk of a book or series, or a film, book or album: feelings first, then a note.
        if let Some(item) = app.state.selected_row().map(|r| r.item.clone())
            && let Some(finishing) = crate::app::finishing(&app.state, &item)
        {
            let key = item.key().to_string();
            if let crate::app::Finishing::Session { .. } = finishing {
                tracing::info!(task = %item.reference, "media: an open session, so asking where it stopped first");
                app.state.pending = Some(crate::app::Pending { key, finishing, log: None, reached: None, minutes: None, feelings: vec![], note: None });
                self.modal = Some(Modal::input(InputPurpose::Reached, String::new()));
                return Ok(());
            }
            tracing::info!(task = %item.reference, ?finishing, "media: asking for feelings before finishing it");
            self.modal = Some(Modal::feelings(&app.state, key, finishing));
            return Ok(());
        }
        let attempt = app
            .state
            .selected_row()
            .map(|r| r.item.clone())
            .filter(|i| {
                i.area() == "cooking"
                    && i.planning.parent.is_some()
                    && i.task_uuid().is_some()
                    && !i.is_done()
            });
        let Some(attempt) = attempt else {
            app.perform(ForgeAction::MarkDone { note: None });
            return Ok(());
        };
        let dish = attempt
            .planning
            .parent
            .as_deref()
            .and_then(|p| app.state.rows.iter().find(|r| r.item.key() == p))
            .map_or_else(|| attempt.title.clone(), |r| r.item.title.clone());
        let header = format!(
            "Tasting note for {dish}: what you changed, how it tasted.
                  Leave it empty to finish without a note. Exit with an error (:cq in vim) to keep
                  the attempt open."
        );
        match editor::edit_note(terminal, &header)? {
            editor::Note::BackedOut => {
                tracing::info!(task = %attempt.reference, "tasting note backed out, so the attempt stays open");
                app.state.notify("Attempt left open", false);
            }
            editor::Note::Empty => {
                tracing::info!(task = %attempt.reference, "attempt finished without a tasting note");
                app.perform(ForgeAction::MarkDone { note: None });
            }
            editor::Note::Text(note) => {
                tracing::info!(task = %attempt.reference, chars = note.len(), "attempt finished with a tasting note");
                app.perform(ForgeAction::MarkDone { note: Some(note) });
            }
        }
        Ok(())
    }

    /// `J`: more of the selected entry (or the selected chunk's), when it's an open book, paper
    /// or series, then something new of each listable type.
    fn log_picker(&mut self, app: &mut App, key: Option<String>) {
        let mut options: Vec<(crate::app::LogPick, String)> = vec![];
        if let Some(entry) = key.as_deref().and_then(|k| crate::app::progress_target(&app.state, k)) {
            let verb = crate::app::split_of(&app.state, &entry).map_or("Read", tend::Split::verb);
            options.push((crate::app::LogPick::Progress(entry.key().to_string()), format!("{verb} more of {}", entry.title)));
        }
        options.extend(app.state.registry.listable().map(|(name, t)| {
            let about = if t.description.is_empty() { String::new() } else { format!(" – {}", t.description) };
            (crate::app::LogPick::New(name.clone()), format!("a new {name}{about}"))
        }));
        if options.is_empty() {
            app.state.notify("No types in the tend registry to log", true);
            return;
        }
        tracing::info!(progress = matches!(options[0].0, crate::app::LogPick::Progress(_)), types = options.len(), "J: picker opened");
        self.modal = Some(Modal::LogPicker { options, index: 0 });
    }

    /// Feelings picked for something logged ad hoc: a whole new entry gets its review in
    /// `$EDITOR`, as `d` on an entry does; a part (or progress) gets a one-line note.
    fn log_felt(&mut self, app: &mut App, terminal: &mut DefaultTerminal, feelings: Vec<String>) -> Result<()> {
        let Some(mut p) = app.state.pending.take() else { return Ok(()) };
        let Some(log) = p.log.clone() else { return Ok(()) };
        p.feelings = feelings;
        let (Some(ty), None) = (&log.ty, p.reached) else {
            app.state.pending = Some(p);
            self.modal = Some(Modal::input(InputPurpose::ChunkNote, String::new()));
            return Ok(());
        };
        let felt = if p.feelings.is_empty() { String::new() } else { format!(" ({})", p.feelings.join(", ")) };
        let header = format!(
            "How was {}{felt}? What stayed with you.\n\
             Leave it empty to log it without a note. Exit with an error (:cq in vim) to log nothing.",
            log.title
        );
        match editor::edit_note(terminal, &header)? {
            editor::Note::BackedOut => {
                tracing::info!(title = %log.title, "ad hoc review backed out, so nothing is logged");
                app.state.notify("Nothing logged", false);
            }
            editor::Note::Empty => app.log_new(ty, &log.title, log.day, None, p.minutes, p.feelings, None),
            editor::Note::Text(note) => app.log_new(ty, &log.title, log.day, None, p.minutes, p.feelings, Some(note)),
        }
        Ok(())
    }

    /// The review note for a finished entry, in `$EDITOR`, like a tasting note: empty finishes
    /// it without one, and backing out keeps it open.
    fn review_note(&mut self, app: &mut App, terminal: &mut DefaultTerminal, key: &str, feelings: Vec<String>, dropped: bool) -> Result<()> {
        let title = app.state.rows.iter().find(|r| r.item.key() == key).map(|r| r.item.title.clone()).unwrap_or_default();
        let felt = if feelings.is_empty() { String::new() } else { format!(" ({})", feelings.join(", ")) };
        let header = format!(
            "How was {title}{felt}{}? What stayed with you.\n\
             Leave it empty to finish without a note. Exit with an error (:cq in vim) to keep it open.",
            if dropped { ", dropped" } else { "" }
        );
        match editor::edit_note(terminal, &header)? {
            editor::Note::BackedOut => {
                tracing::info!(%key, "review note backed out, so the entry stays open");
                app.state.notify(format!("{title} left open"), false);
            }
            editor::Note::Empty => app.finish_entry(key, feelings, None, dropped),
            editor::Note::Text(note) => app.finish_entry(key, feelings, Some(note), dropped),
        }
        Ok(())
    }

    /// Edit the selected task's area fields as `key: value` lines in `$EDITOR`. A file with a
    /// mistake is refused whole, with the line named, so nothing half-applies.
    /// The type picker for an inbox note: each listable type, then "plain task".
    fn triage_picker(&mut self, app: &mut App, key: String) {
        let is_inbox = app
            .state
            .rows
            .iter()
            .find(|r| r.item.key() == key)
            .is_some_and(|r| r.item.planning.tend.stage == Some(tend::Stage::Inbox));
        if !is_inbox {
            app.state.notify("m triages inbox notes; this isn't one", true);
            return;
        }
        let mut options: Vec<(Option<String>, String)> = app
            .state
            .registry
            .listable()
            .map(|(name, t)| {
                let area = t.area.clone().unwrap_or_default();
                let about = if t.description.is_empty() { String::new() } else { format!(" – {}", t.description) };
                (Some(name.clone()), format!("{name} ({area}){about}"))
            })
            .collect();
        options.push((None, "plain task".into()));
        self.modal = Some(Modal::TypePicker { key, options, index: 0 });
    }

    /// Hand the terminal to the app, as with `$EDITOR`, and refresh when it exits.
    fn launch(&mut self, app: &mut App, terminal: &mut DefaultTerminal, name: &str) -> Result<()> {
        let Some(def) = app.state.registry.apps.get(name) else {
            app.state.notify(format!("{name} isn't in the registry"), true);
            return Ok(());
        };
        let Some(argv) = crate::tendlink::launch_argv(def, &app.state.host) else {
            app.state.notify(format!("{name} is headless: it has no interface to open"), true);
            return Ok(());
        };
        let status = launch::run(terminal, &argv)?;
        if status.success() {
            app.state.notify(format!("Back from {name}"), false);
        } else {
            app.state.notify(format!("{name} exited {status}"), true);
        }
        // Whatever the app changed (a task it made, a unit it restarted) shows straight away.
        app.refresh();
        Ok(())
    }

    fn edit_fields(&mut self, app: &mut App, terminal: &mut DefaultTerminal) -> Result<()> {
        let Some(row) = app.state.selected_row() else {
            app.state.notify("Nothing selected", true);
            return Ok(());
        };
        let item = row.item.clone();
        let area = item.area().to_string();
        if item.task_uuid().is_none() {
            app.state.notify(
                format!(
                    "{} is a forge item – area fields live on Taskwarrior tasks",
                    item.reference
                ),
                true,
            );
            return Ok(());
        }
        if crate::fields::keys(&area).is_empty() {
            let why = if area == "cooking" {
                "a dish's attempts are its chunks, so cooking has no fields to edit".to_string()
            } else {
                format!(
                    "{area} has no fields – projects under life.reading, life.painting or life.writing do"
                )
            };
            app.state.notify(why, true);
            return Ok(());
        }
        let split = crate::app::split_of(&app.state, &item);
        let text = crate::fields::editor_text(&item.title, &area, split, &item.planning.fields);
        let Some(saved) = editor::edit_file(terminal, &text, ".txt")? else {
            app.state
                .notify("Fields backed out – nothing changed", false);
            return Ok(());
        };
        match crate::fields::parse(&area, split, &item.planning.fields, &saved) {
            Ok(changes) => app.apply_fields(&item, changes),
            Err(e) => {
                tracing::info!(task = %item.reference, area, error = %e, "fields file refused, so nothing is written");
                app.state.notify(format!("Fields not saved: {e}"), true);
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
        // A book, paper or series splits by pages or episodes instead.
        if let Some(prompt) = crate::app::split_prompt(&app.state, &row.item) {
            match prompt {
                Ok(_) => self.modal = Some(Modal::input(InputPurpose::Split, String::new())),
                Err(why) => app.state.notify(why, true),
            }
            return Ok(());
        }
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

        let outcome = plan_editor::session(&parent, &refs, |text| {
            editor::edit_file(terminal, text, ".txt")
        })?;
        match outcome {
            plan_editor::Outcome::Cancelled => app.state.notify("Breakdown cancelled", false),
            plan_editor::Outcome::BackedOut => app
                .state
                .notify("Breakdown backed out – nothing changed", false),
            plan_editor::Outcome::Apply(changes) => app.apply_breakdown(parent, changes),
        }
        Ok(())
    }

    /// A key while the flow view is open. The view gets it first; Esc and `q` it leaves alone
    /// close the view, and `^c` still quits.
    fn flow_key(&mut self, key: KeyEvent) {
        let id = trace::new_id();
        let _trace = trace::enter(&id);
        let _span = info_span!("command", trace_id = %id, command = "flow_key").entered();
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('c') {
            debug!("quitting from the flow view because of ^c");
            self.quit = true;
            return;
        }
        if self.flow.handle_key(key) {
            return;
        }
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                debug!(key = ?key.code, "closing the flow view: the view had nothing to back out of");
                self.flow_open = false;
            }
            other => debug!(key = ?other, "flow view ignored the key"),
        }
    }

    fn view(&mut self) -> &mut View {
        &mut self.views[self.current]
    }

    fn on_key(&mut self, key: KeyEvent, state: &mut AppState) -> Option<Command> {
        if let Some(modal) = self.modal.take() {
            debug!(key = ?key.code, "key pressed, going to the open dialog");
            let (modal, cmd) = modal.handle(key, state);
            self.modal = modal;
            return cmd;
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
        // View numbers are positional, so they stay out of the keymap.
        if key.modifiers.contains(KeyModifiers::ALT)
            && let KeyCode::Char(c @ '1'..='9') = key.code
        {
            return Some(Command::GotoView(c as usize - '1' as usize));
        }
        if let Some(digit) = keys::count_digit(key) {
            self.count = Some(
                self.count
                    .unwrap_or(0)
                    .saturating_mul(10)
                    .saturating_add(digit),
            );
            return None;
        }
        let count = self.count.take();
        let action = state.keys.action(&key);
        debug!(
            key = ?key.code,
            modifiers = ?key.modifiers,
            action = action.map(Action::name),
            count,
            "key pressed"
        );
        let action = action?;
        let cmd = self
            .view()
            .focused()
            .handle(action, state)
            .or_else(|| keys::global(action))?;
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

    /// Open an input box about the selected item, or say there is none.
    fn ask_about_selected(&mut self, state: &mut AppState, purpose: InputPurpose) {
        match state.selected_row() {
            Some(_) => self.modal = Some(Modal::input(purpose, String::new())),
            None => state.notify("Nothing selected", true),
        }
    }

    fn execute(
        &mut self,
        cmd: Command,
        app: &mut App,
        terminal: &mut DefaultTerminal,
    ) -> Result<()> {
        match cmd {
            Command::Quit => self.quit = true,
            Command::ToggleFlow => {
                debug!("opening the flow view");
                self.flow_open = true;
            }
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
            Command::MarkDone => self.mark_done(app, terminal)?,
            Command::Perform(ForgeAction::StartWork) => app.start_work(),
            Command::Undo => app.undo(),
            Command::Redo => app.redo(),
            Command::Perform(action) => app.perform(action),
            Command::Filter => {
                self.modal = Some(Modal::input(InputPurpose::Filter, app.state.filter.clone()))
            }
            Command::FilterEpic(epic) => app.state.set_epic_filter(epic),
            Command::FilterArea(area) => app.state.set_area_filter(area),
            Command::ToggleDeferred => app.state.toggle_deferred(),
            Command::ToggleChunks => app.state.toggle_chunks(),
            Command::ToggleForge(name) => app.toggle_forge(name),
            Command::ToggleArea(name) => app.toggle_area(name),
            // Esc undoes the most recent kind of thing first: a range, then a grab, then filters.
            Command::ClearFilters => {
                if app.state.visual.take().is_some() {
                    app.state.notify("Range cancelled", false);
                } else if !app.state.grabbed.is_empty() {
                    let n = app.state.grabbed.len();
                    app.state.grabbed.clear();
                    app.state.notify(format!("Let go of {n} held"), false);
                } else {
                    app.state.set_filter(String::new());
                    app.state.set_epic_filter(None);
                    app.state.set_area_filter(None);
                }
            }
            Command::Help => {
                let view = &self.views[self.current];
                let panes = view.pane_names();
                tracing::debug!(view = %view.name, ?panes, "help: the keys for this view's panes");
                self.modal = Some(Modal::Help { view: view.name.clone(), panes, all: false });
            }
            Command::TriageSelected => {
                if let Some(key) = selected_key(app) {
                    self.triage_picker(app, key);
                }
            }
            Command::Triage(key) => self.triage_picker(app, key),
            Command::TriageTo(key, ty) => app.triage(&key, ty),
            Command::ListForm(None) => {
                let ty = selected_key(app).and_then(|k| app.state.rows.iter().find(|r| r.item.key() == k)).and_then(|r| r.item.planning.tend.ty.clone());
                tracing::info!(?ty, "list form opened to add, on the selected row's type when it has one");
                self.modal = Some(Modal::Form(Box::new(form::ListForm::add(&app.state, ty.as_deref()))));
            }
            Command::ListForm(Some(key)) => {
                let item = app.state.rows.iter().find(|r| r.item.key() == key).map(|r| r.item.clone());
                match item.filter(|i| i.planning.tend.ty.as_deref().and_then(|t| app.state.registry.types.get(t)).is_some_and(|t| t.is_listable())) {
                    Some(item) => {
                        tracing::info!(task = %item.reference, "list form opened to edit");
                        self.modal = Some(Modal::Form(Box::new(form::ListForm::edit(&app.state, &item))));
                    }
                    None => app.state.notify("Y edits a list item: select one in Lists", true),
                }
            }
            Command::SaveForm(mut f) => {
                let fields: Vec<(&'static str, String)> = f.fields.iter().filter(|x| !matches!(x.key, "type" | "title")).map(|x| (x.key, x.value())).collect();
                let (ty, title) = (f.value("type"), f.value("title"));
                let saved = match f.mode.clone() {
                    form::Mode::Add => app.add_list_item(&ty, &title, &fields),
                    form::Mode::Edit(key) => app.edit_list_item(&key, &ty, &title, &fields),
                    form::Mode::NewType => {
                        let split = match f.value("split").as_str() {
                            "pages" => Some(tend::Split::Pages),
                            "episodes" => Some(tend::Split::Episodes),
                            "time" => Some(tend::Split::Time),
                            "listen" => Some(tend::Split::Listen),
                            _ => None,
                        };
                        let name = f.value("name");
                        let def = tend::LocalType { description: f.value("description"), area: f.value("area"), split };
                        app.add_list_type(&name, def).map(|()| {
                            // Straight on to its first item.
                            self.modal = Some(Modal::Form(Box::new(form::ListForm::add(&app.state, Some(&name)))));
                        })
                    }
                };
                if let Err(why) = saved {
                    tracing::info!(mode = ?f.mode, %why, "list form save refused, so it reopens as it was with the reason");
                    f.error = Some(why);
                    self.modal = Some(Modal::Form(f));
                }
            }
            Command::Promote => {
                if let Some(key) = selected_key(app) {
                    app.promote(&key)
                }
            }
            Command::Retry => {
                if let Some(key) = selected_key(app) {
                    app.retry(&key)
                }
            }
            Command::Pause => {
                if let Some(key) = selected_key(app) {
                    app.toggle_pause(&key)
                }
            }
            Command::Unmark => {
                if let Some(key) = selected_key(app) {
                    app.unmark(&key)
                }
            }
            Command::ListFilter => self.modal = Some(Modal::list_filter(&app.state)),
            Command::ListFilterSet(filter) => app.set_list_filter(filter),
            Command::Jot => self.modal = Some(Modal::input(InputPurpose::Jot, String::new())),
            Command::JotSave(text) => app.jot(&text),
            Command::SelectApp(name) => app.state.app_selected = Some(name),
            Command::Launch(name) => self.launch(app, terminal, &name)?,
            Command::ShowParent => match app.state.selected_row() {
                Some(row) => {
                    let from = row.item.key().to_string();
                    // Something with no parent is its own: an issue in the backlog, a plain task.
                    let item = row
                        .item
                        .planning
                        .parent
                        .clone()
                        .unwrap_or_else(|| from.clone());
                    debug!(%from, parent = %item, "showing the parent");
                    self.modal = Some(Modal::Parent { item, from });
                }
                None => app.state.notify("Nothing selected", true),
            },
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
            Command::Grab => match app.state.visual.take() {
                Some(anchor) => {
                    let order = self.view().focused_order(&app.state);
                    app.grab_range(&anchor, &order);
                }
                None => {
                    if let Some(key) = selected_key(app) {
                        app.toggle_grab(&key)
                    }
                }
            },
            Command::Visual => match app.state.visual.take() {
                Some(_) => app.state.notify("Range cancelled", false),
                None => {
                    if let Some(key) = selected_key(app) {
                        let grab = app.state.keys.label(crate::keys::Action::Grab);
                        app.state.visual = Some(key);
                        app.state.notify(format!("Range started – move, then {grab} grabs it; Esc cancels"), false);
                    }
                }
            },
            Command::Reached(text) => {
                let Some(key) = app.state.pending.as_ref().map(|p| p.key.clone()) else {
                    return Ok(());
                };
                match crate::app::session_reached(&app.state, &key, &text) {
                    Ok((reached, minutes, note)) => {
                        let pending = app.state.pending.as_mut().expect("checked above");
                        pending.reached = Some(reached);
                        pending.minutes = minutes;
                        pending.note = note;
                        let finishing = pending.finishing.clone();
                        self.modal = Some(Modal::feelings(&app.state, key, finishing));
                    }
                    Err(why) => {
                        tracing::info!(%key, input = %text, %why, "stop point refused, so the prompt stays open with what was typed");
                        app.state.notify(why, true);
                        self.modal = Some(Modal::input(InputPurpose::Reached, text));
                    }
                }
            }
            Command::Relog(key) => {
                let Some(item) = app.state.rows.iter().find(|r| r.item.key() == key).map(|r| r.item.clone()) else {
                    return Ok(());
                };
                let entry = item.planning.tend.span.is_none();
                tracing::info!(task = %item.reference, entry, "diary: editing what was logged, starting from it");
                let finishing = crate::app::Finishing::Relog { entry };
                self.modal = Some(Modal::feelings_from(&app.state, key, finishing, &item.planning.tend.feelings));
            }
            Command::FeelingsPicked(key, crate::app::Finishing::Relog { entry }, feelings) => {
                let Some(item) = app.state.rows.iter().find(|r| r.item.key() == key).map(|r| r.item.clone()) else {
                    return Ok(());
                };
                let note = item.planning.closing_note.clone().unwrap_or_default();
                if entry {
                    let header = format!("Your review of {}. Exit with an error (:cq in vim) to change nothing.", item.title);
                    match editor::edit_note_from(terminal, &header, &note)? {
                        editor::Note::BackedOut => app.state.notify("Nothing changed", false),
                        editor::Note::Empty => app.relog(&key, feelings, item.planning.tend.minutes, None),
                        editor::Note::Text(text) => app.relog(&key, feelings, item.planning.tend.minutes, Some(text)),
                    }
                } else {
                    // The time leads the note, as when it was finished: `40m The water of life`.
                    let time = item.planning.tend.minutes.map(|m| format!("{m}m ")).unwrap_or_default();
                    let prefill = format!("{time}{note}").trim_end().to_string();
                    let finishing = crate::app::Finishing::Relog { entry: false };
                    app.state.pending = Some(crate::app::Pending { key, finishing, log: None, reached: None, minutes: None, feelings, note: None });
                    self.modal = Some(Modal::input(InputPurpose::ChunkNote, prefill));
                }
            }
            Command::FeelingsPicked(_, crate::app::Finishing::Log, feelings) => self.log_felt(app, terminal, feelings)?,
            Command::LogAdHoc(key) => self.log_picker(app, key),
            Command::LogPicked(pick) => {
                let today = chrono::Local::now().date_naive();
                let (key, ty, purpose) = match pick {
                    crate::app::LogPick::Progress(key) => (key, None, InputPurpose::LogReached),
                    crate::app::LogPick::New(ty) => (String::new(), Some(ty), InputPurpose::LogTitle),
                };
                tracing::info!(%key, ?ty, "J: logging ad hoc, progress on an entry or something new");
                let log = Some(crate::app::AdHoc { ty, title: String::new(), day: today });
                app.state.pending = Some(crate::app::Pending { key, finishing: crate::app::Finishing::Log, log, reached: None, minutes: None, feelings: vec![], note: None });
                self.modal = Some(Modal::input(purpose, String::new()));
            }
            Command::LogTitle(text) => {
                let today = chrono::Local::now().date_naive();
                let parsed = crate::app::split_day(&text, today).and_then(|(t, d)| if t.is_empty() { Err("The title first".to_string()) } else { Ok((t, d)) });
                let Some(log) = app.state.pending.as_mut().and_then(|p| p.log.as_mut()) else { return Ok(()) };
                match parsed {
                    Ok((title, day)) => {
                        log.title = title;
                        log.day = day;
                        let ty = log.ty.clone().unwrap_or_default();
                        let split = app.state.registry.types.get(&ty).and_then(|t| t.split);
                        tracing::info!(%ty, %day, split = ?split, "ad hoc title read: a book or series asks where it got to, anything else goes to feelings");
                        self.modal = Some(match split {
                            Some(_) => Modal::input(InputPurpose::LogReached, String::new()),
                            None => Modal::feelings(&app.state, String::new(), crate::app::Finishing::Log),
                        });
                    }
                    Err(why) => {
                        app.state.notify(why, true);
                        self.modal = Some(Modal::input(InputPurpose::LogTitle, text));
                    }
                }
            }
            Command::LogReached(text) => {
                let today = chrono::Local::now().date_naive();
                let Some(p) = app.state.pending.clone() else { return Ok(()) };
                let Some(log) = p.log.as_ref() else { return Ok(()) };
                let parsed = match &log.ty {
                    None => crate::app::parse_progress(&app.state, &p.key, &text, today).map(|(r, m, d)| (Some(r), m, d)),
                    Some(ty) if app.state.registry.types.get(ty.as_str()).and_then(|t| t.split) == Some(tend::Split::Time) => {
                        crate::app::parse_new_played(&text).map(|(r, m)| (r, m, log.day))
                    }
                    Some(ty) if app.state.registry.types.get(ty.as_str()).and_then(|t| t.split) == Some(tend::Split::Listen) => {
                        crate::app::parse_new_listened(&text).map(|(r, m)| (r, m, log.day))
                    }
                    Some(_) => crate::app::parse_new_reached(&text).map(|(r, m)| (r, m, log.day)),
                };
                match parsed {
                    Ok((reached, minutes, day)) => {
                        let p = app.state.pending.as_mut().expect("cloned above");
                        p.reached = reached;
                        p.minutes = minutes;
                        if let Some(l) = p.log.as_mut() {
                            l.day = day;
                        }
                        let key = p.key.clone();
                        self.modal = Some(Modal::feelings(&app.state, key, crate::app::Finishing::Log));
                    }
                    Err(why) => {
                        tracing::info!(input = %text, %why, "ad hoc stop point refused, so the prompt stays open with what was typed");
                        app.state.notify(why, true);
                        self.modal = Some(Modal::input(InputPurpose::LogReached, text));
                    }
                }
            }
            Command::FeelingsPicked(key, finishing, feelings) => match finishing {
                crate::app::Finishing::Chunk { .. } => {
                    app.state.pending = Some(crate::app::Pending { key, finishing, log: None, reached: None, minutes: None, feelings, note: None });
                    self.modal = Some(Modal::input(InputPurpose::ChunkNote, String::new()));
                }
                crate::app::Finishing::Session { .. } => {
                    let timed = app.state.pending.as_ref().is_some_and(|p| p.key == key && p.note.is_some());
                    if timed && let Some(p) = app.state.pending.take() {
                        // A game session's note came with its time (`1h30m Beat the second boss`).
                        tracing::info!(%key, "timed session: the note came with the time, so no note prompt");
                        let (Some(reached), crate::app::Finishing::Session { parent }) = (p.reached, p.finishing) else { return Ok(()) };
                        if app.finish_session(&key, reached, p.minutes, feelings, p.note.filter(|n| !n.is_empty())) {
                            self.modal = Some(Modal::feelings(&app.state, parent, crate::app::Finishing::Entry { dropped: false }));
                        }
                    } else if let Some(p) = app.state.pending.as_mut().filter(|p| p.key == key) {
                        p.feelings = feelings;
                        self.modal = Some(Modal::input(InputPurpose::ChunkNote, String::new()));
                    }
                }
                crate::app::Finishing::Entry { dropped } => self.review_note(app, terminal, &key, feelings, dropped)?,
                crate::app::Finishing::Relog { .. } | crate::app::Finishing::Log => unreachable!("matched above"),
            },
            Command::ChunkNote(text) => match app.state.pending.take() {
                Some(crate::app::Pending { key, finishing: crate::app::Finishing::Chunk { .. }, feelings, .. }) => {
                    let (minutes, note) = crate::app::split_note(&text);
                    app.finish_chunk(&key, feelings, minutes, note);
                }
                Some(crate::app::Pending {
                    key,
                    finishing: crate::app::Finishing::Session { parent },
                    reached: Some(reached),
                    minutes,
                    feelings,
                    ..
                }) => {
                    let note = Some(text.trim().to_string()).filter(|t| !t.is_empty());
                    if app.finish_session(&key, reached, minutes, feelings, note) {
                        tracing::info!(entry = %parent, "the session reached the end, so the entry's own finish follows");
                        self.modal = Some(Modal::feelings(&app.state, parent, crate::app::Finishing::Entry { dropped: false }));
                    }
                }
                Some(crate::app::Pending { key, finishing: crate::app::Finishing::Relog { .. }, feelings, .. }) => {
                    let (minutes, note) = crate::app::split_note(&text);
                    app.relog(&key, feelings, minutes, note);
                }
                Some(crate::app::Pending { key, finishing: crate::app::Finishing::Log, log: Some(log), reached, minutes, feelings, .. }) => {
                    let note = Some(text.trim().to_string()).filter(|t| !t.is_empty());
                    match (&log.ty, reached) {
                        (None, Some(reached)) => {
                            if app.log_progress(&key, reached, minutes, log.day, feelings, note) {
                                tracing::info!(entry = %key, "ad hoc progress reached the end, so the entry's own finish follows");
                                self.modal = Some(Modal::feelings(&app.state, key, crate::app::Finishing::Entry { dropped: false }));
                            }
                        }
                        (Some(ty), _) => app.log_new(ty, &log.title, log.day, reached, minutes, feelings, note),
                        (None, None) => tracing::warn!("ad hoc progress with no stop point: nothing logged"),
                    }
                }
                other => tracing::warn!(?other, "a note arrived with no chunk or session waiting for it: ignored"),
            },
            Command::SplitBy(size) => {
                if let Some(key) = selected_key(app) {
                    app.split_entry(&key, &size)
                }
            }
            Command::Drop { day, at } => {
                let day = day.unwrap_or(app.state.plan_day);
                app.drop_grabbed(day, at)
            }
            Command::ScheduleAt => self.ask_about_selected(&mut app.state, InputPurpose::Schedule),
            // Starts empty: a pre-filled `2h` with `90m` typed after it would read as 3h30m.
            Command::Estimate => self.ask_about_selected(&mut app.state, InputPurpose::Estimate),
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
            Command::AddLink => self.ask_about_selected(&mut app.state, InputPurpose::Link),
            Command::SaveLink(input) => {
                if let Some(key) = selected_key(app) {
                    app.add_link(&key, &input)
                }
            }
            Command::BreakDown => self.break_down(app, terminal)?,
            Command::EditFields => self.edit_fields(app, terminal)?,
            Command::PlanFromProject => app.plan_from_project(),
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
            Command::FocusToward(toward) => {
                let body = self.body;
                // Past forgelink's edge the terminal's panes come next, and when nothing is
                // beyond either, focus wraps to forgelink's far side.
                if !self.view().focus_toward(toward, body) && !term::hand_off(toward) {
                    self.view().focus_wrap(toward, body);
                }
            }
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
        let holding = !state.grabbed.is_empty() || state.visual.is_some();
        let [header, body, footer] = chrome::frame(frame, frame.area());
        let [body, held] =
            Layout::vertical([Constraint::Fill(1), Constraint::Length(u16::from(holding))]).areas(body);

        let mut tabs = vec![];
        for (i, v) in self.views.iter().enumerate() {
            if i > 0 {
                tabs.push(Span::raw("  "));
            }
            let style = if i == self.current {
                theme::key()
            } else {
                Style::new().fg(palette::tui::subtle())
            };
            tabs.push(Span::styled(format!("{} {}", i + 1, v.name), style));
        }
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
        let mut segs = vec![Line::from(tabs)];
        if !freshness.is_empty() {
            segs.push(Line::styled(freshness, Style::new().fg(palette::tui::subtle())));
        }
        frame.render_widget(chrome::bar(chrome::header("forgelink", segs)), header);

        let compact = body.width < self.compact_below;
        if compact != self.compact {
            debug!(
                width = body.width,
                threshold = self.compact_below,
                compact,
                "switched layout: compact shows one pane at a time because the terminal is narrower than [ui] compact_below"
            );
            self.compact = compact;
        }
        // Focus moves are worked out on the full layout even when compact, so the next pane
        // along each direction is the same one key away it would be on a wide screen.
        self.body = if compact {
            Rect {
                width: self.compact_below.max(body.width),
                ..body
            }
        } else {
            body
        };
        let view = &mut self.views[self.current];
        let areas = if compact {
            vec![(view.focus, body)]
        } else {
            view.root.areas(body)
        };
        let order = view.root.leaves();
        let names: Vec<String> = order
            .iter()
            .map(|id| {
                view.panes
                    .get(id)
                    .map_or_else(String::new, |p| short_title(&p.title(state)))
            })
            .collect();
        for (id, rect) in areas {
            let focused = id == view.focus;
            let pane = view.panes.get_mut(&id).expect("layout and panes agree");
            let mut block = chrome::block(chrome::title(pane.title(state)), focused);
            if compact && order.len() > 1 {
                // Where this pane sits among the view's others, and what Tab reaches next.
                let at = order.iter().position(|p| *p == id).unwrap_or(0);
                let next = &names[(at + 1) % order.len()];
                block = block.title(
                    Line::styled(
                        format!(" {}/{} · Tab {next} ", at + 1, order.len()),
                        theme::dim(),
                    )
                    .right_aligned(),
                );
            }
            let inner = block.inner(rect);
            frame.render_widget(block, rect);
            pane.render(frame, inner, state);
        }

        if holding {
            frame.render_widget(held_line(state), held);
        }
        self.draw_footer(frame, footer, state);
        if let Some(modal) = &self.modal {
            modal.draw(frame, state);
        }
    }

    fn draw_footer(&mut self, frame: &mut Frame, area: Rect, state: &AppState) {
        let mut spans = match (&state.tracking.running, state.time_mode) {
            (_, TimeMode::Off) => vec![Span::raw(" ")],
            (Some(i), _) => vec![Span::styled(
                format!(" ⏱ {} {} ", i.title(), hm(i.duration())),
                theme::tracking(),
            )],
            (None, _) => vec![Span::styled(" not tracking ", theme::dim())],
        };
        if state.time_mode != TimeMode::Off {
            spans.push(Span::styled("│ ", theme::dim()));
        }
        if let Some(n) = self.count {
            spans.push(Span::styled(format!("{n}…  "), theme::key()));
        }
        if self.ctrl_w {
            spans.push(Span::styled(
                "^w: v split │ s stack │ c close │ n new view │ x close view │ w next",
                theme::key(),
            ));
        } else if let Some(m) = &state.message {
            spans.push(Span::styled(
                m.text.clone(),
                if m.error { theme::bad() } else { theme::good() },
            ));
        } else if let Some(p) = self.flow.flow().latest_problem(std::time::Duration::from_secs(chrome::PROBLEM_SECS)) {
            spans.extend(chrome::problem(&p.at.format("%H:%M:%S").to_string(), p.level, p.text).spans);
        } else {
            let hint = Style::new().fg(palette::tui::subtle());
            for (keys, what) in keys::footer_entries(&state.keys, self.view().focused().hints()) {
                spans.push(Span::styled(keys, hint));
                spans.push(Span::styled(format!(" {what}  "), hint));
            }
        }
        frame.render_widget(chrome::bar(Line::from(spans)), area);
    }
}

/// The selected row's key, or a notice that nothing is selected.
/// `◆ Holding 3: Water the plants · Call the bank · Dune – p drops on Fri 25, Esc lets go`, or
/// the range in progress. Shown above the footer in every view while anything is held.
fn held_line(state: &AppState) -> Line<'static> {
    let label = |a| state.keys.label(a);
    if state.visual.is_some() {
        return Line::from(vec![
            Span::styled("▌ Range ", theme::key()),
            Span::styled(format!("– move, then {} grabs it; Esc cancels", label(crate::keys::Action::Grab)), theme::dim()),
        ]);
    }
    let title = |k: &String| state.rows.iter().find(|r| r.item.key() == k).map_or_else(|| k.clone(), |r| r.item.title.clone());
    let titles: Vec<String> = state.grabbed.iter().map(title).collect();
    Line::from(vec![
        Span::styled(format!("◆ Holding {}: ", state.grabbed.len()), theme::key()),
        Span::raw(titles.join(" · ")),
        Span::styled(
            format!(
                " – {} drops on {}, Esc lets go",
                label(crate::keys::Action::Drop),
                state.plan_day.format("%a %d %b")
            ),
            theme::dim(),
        ),
    ])
}

fn selected_key(app: &mut App) -> Option<String> {
    let key = app.state.selected.clone();
    if key.is_none() {
        app.state.notify("Nothing selected", true);
    }
    key
}

#[cfg(test)]
mod tests {
    use super::*;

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
}

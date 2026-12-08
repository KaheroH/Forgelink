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
    widgets::{Block, Tabs},
};
use tracing::{debug, info_span};

use crate::app::{App, AppState};
use crate::config::ViewSpec;
use crate::forge::ForgeAction;
use crate::sort::{ItemSort, Sort};
use crate::trace;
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
    ClearTodo,
    Perform(ForgeAction),
    Filter,
    /// Narrow the items list to one epic, or stop narrowing.
    FilterEpic(Option<String>),
    ClearFilters,
    ToggleDeferred,
    /// Hide or show one forge's items, by its config name.
    ToggleForge(String),
    Help,
    ShiftDay(i64),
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
    };
    let row = |children| LayoutSpec::Split {
        split: SplitDir::Row,
        weight: 1,
        children,
    };
    vec![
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
                && let Some(cmd) = self.on_key(key, &mut app.state)
            {
                let id = trace::new_id();
                let _trace = trace::enter(&id);
                let _span = info_span!("command", trace_id = %id, command = ?cmd).entered();
                debug!(key = ?key.code, modifiers = ?key.modifiers, "executing");
                self.execute(cmd, app, terminal)?;
            }
        }
        Ok(())
    }

    fn view(&mut self) -> &mut View {
        &mut self.views[self.current]
    }

    fn on_key(&mut self, key: KeyEvent, state: &mut AppState) -> Option<Command> {
        if let Some(modal) = self.modal.take() {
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
                action,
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
            Command::ClearTodo => app.perform(ForgeAction::MarkTodoDone),
            Command::Perform(action) => app.perform(action),
            Command::Filter => {
                self.modal = Some(Modal::input(InputPurpose::Filter, app.state.filter.clone()))
            }
            Command::FilterEpic(epic) => app.state.set_epic_filter(epic),
            Command::ToggleDeferred => app.state.toggle_deferred(),
            Command::ToggleForge(name) => app.toggle_forge(name),
            Command::ClearFilters => {
                app.state.set_filter(String::new());
                app.state.set_epic_filter(None);
            }
            Command::Help => self.modal = Some(Modal::Help),
            Command::ShiftDay(days) => app.shift_day(days),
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
            let hints = self.view().focused().hints();
            for (key, what) in
                hints
                    .iter()
                    .chain(&[("Tab", "pane"), ("^w", "window"), ("?", "help")])
            {
                spans.push(Span::styled(*key, theme::KEY));
                spans.push(Span::styled(format!(" {what}  "), theme::DIM));
            }
        }
        frame.render_widget(Line::from(spans), area);
    }
}

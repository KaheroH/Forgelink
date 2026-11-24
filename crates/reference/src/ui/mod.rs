//! The terminal UI: views (tabs) of panes, modal popups, and the key → `Command` → effect loop.
//!
//! Keys flow through four layers, first match wins:
//!   1. an open modal (input box, confirmation, pane picker, help)
//!   2. a pending Ctrl-w window command
//!   3. the focused pane's own keys (`Pane::handle_key`)
//!   4. the global bindings in `global_key`
//!
//! Every layer produces a `Command`, and `execute` is the one place commands take effect.

pub mod layout;
mod panes;
mod theme;
mod view;

use std::io::Write;
use std::time::Duration;

use anyhow::Result;
use ratatui::{
    DefaultTerminal, Frame,
    crossterm::{
        event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
        execute,
        terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
    },
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Clear, Paragraph, Tabs, Wrap},
};

use crate::app::{App, AppState};
use crate::config::ViewSpec;
use crate::forge::ForgeAction;
use crate::sort::{ItemSort, Sort};
use layout::{LayoutSpec, SplitDir};
use panes::{REGISTRY, hm};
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
    ToggleWaiting,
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

enum Modal {
    Input {
        purpose: InputPurpose,
        buffer: String,
    },
    Confirm {
        prompt: String,
        action: ForgeAction,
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
}

/// Shown by `?`. Keep in step with `global_key` and the Ctrl-w handler.
const KEYS: &[(&str, &str)] = &[
    ("j/k ↑/↓ g/G", "move / scroll"),
    ("Tab / S-Tab", "focus next / previous pane"),
    ("1-9  [ ]", "go to view / previous, next view"),
    ("s", "start or stop tracking the item"),
    ("S", "stop whatever is being tracked"),
    ("a", "annotate: note what you did"),
    ("o  Enter", "open in browser"),
    ("c", "comment (opens $EDITOR)"),
    ("A / U", "approve / unapprove MR"),
    ("M", "merge MR"),
    ("d", "mark TODO done / task done"),
    ("< / >", "tables: sort by the previous / next key"),
    ("I", "tables: invert the sort"),
    ("T", "items: group by type (TODOs, MRs, issues, tasks)"),
    ("H", "tables: show or hide column headers"),
    ("/", "filter items"),
    ("Esc", "clear the filter and epic narrowing"),
    ("W", "show or hide items whose start date is ahead"),
    ("Enter", "epics: narrow items to the epic"),
    ("r", "refresh everything"),
    ("h/l t", "log: previous/next day, today"),
    ("^w v / ^w s", "split pane side by side / stacked"),
    ("^w c", "close pane"),
    ("^w n / ^w x", "new view / close view"),
    ("^w w", "focus next pane"),
    ("q  ^c", "quit"),
];

struct Ui {
    views: Vec<View>,
    current: usize,
    modal: Option<Modal>,
    ctrl_w: bool,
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
        if let Some(cmd) = self.view().focused().handle_key(key, state) {
            return Some(cmd);
        }
        global_key(key)
    }

    fn modal_key(&mut self, modal: Modal, key: KeyEvent, state: &mut AppState) -> Option<Command> {
        match modal {
            Modal::Help => None,
            Modal::Confirm { action, .. } => {
                matches!(key.code, KeyCode::Char('y' | 'Y') | KeyCode::Enter)
                    .then_some(Command::Perform(action))
            }
            Modal::Picker {
                placement,
                mut index,
            } => match key.code {
                KeyCode::Char('j') | KeyCode::Down => {
                    index = (index + 1) % REGISTRY.len();
                    self.modal = Some(Modal::Picker { placement, index });
                    None
                }
                KeyCode::Char('k') | KeyCode::Up => {
                    index = (index + REGISTRY.len() - 1) % REGISTRY.len();
                    self.modal = Some(Modal::Picker { placement, index });
                    None
                }
                KeyCode::Enter => Some(Command::Place(placement, REGISTRY[index].name)),
                KeyCode::Esc | KeyCode::Char('q') => None,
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
    }

    fn confirm(&mut self, state: &AppState, verb: &str, action: ForgeAction) {
        if let Some(row) = state.selected_row() {
            self.modal = Some(Modal::Confirm {
                prompt: format!("{verb} {}?", row.item.reference),
                action,
            });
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
            Command::Annotate if app.state.selected_row().is_some() => {
                self.modal = Some(Modal::Input {
                    purpose: InputPurpose::Annotate,
                    buffer: String::new(),
                })
            }
            Command::Annotate => app.state.notify("Nothing selected", true),
            Command::Note(text) => app.annotate(text),
            Command::Open => app.open_selected(),
            Command::OpenUrl(url) => app.open_url(&url),
            Command::Comment => {
                let Some(row) = app.state.selected_row() else {
                    return Ok(());
                };
                let header = format!("Comment on {} – {}", row.item.reference, row.item.title);
                match edit_text(terminal, &header)? {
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
                self.modal = Some(Modal::Input {
                    purpose: InputPurpose::Filter,
                    buffer: app.state.filter.clone(),
                })
            }
            Command::FilterEpic(epic) => app.state.set_epic_filter(epic),
            Command::ToggleWaiting => app.state.toggle_waiting(),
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
        self.draw_modal(frame, state);
    }

    fn draw_footer(&mut self, frame: &mut Frame, area: Rect, state: &AppState) {
        let mut spans = match &state.tracking.active {
            Some(a) => vec![Span::styled(
                format!(
                    " ⏱ {} {} ",
                    a.description,
                    hm(chrono::Local::now() - a.since)
                ),
                theme::TRACKING,
            )],
            None => vec![Span::styled(" not tracking ", theme::DIM)],
        };
        spans.push(Span::styled("│ ", theme::DIM));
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
                let lines: Vec<Line> = KEYS
                    .iter()
                    .map(|(k, what)| {
                        Line::from(vec![
                            Span::styled(format!("{k:<14}"), theme::KEY),
                            Span::raw(*what),
                        ])
                    })
                    .collect();
                let rect = centered(area, 60, lines.len() as u16 + 2);
                frame.render_widget(Clear, rect);
                frame.render_widget(
                    Paragraph::new(lines).wrap(Wrap { trim: false }).block(
                        Block::bordered()
                            .title(" Keys (any key closes) ")
                            .border_style(theme::FOCUS),
                    ),
                    rect,
                );
            }
        }
    }
}

fn global_key(key: KeyEvent) -> Option<Command> {
    Some(match key.code {
        KeyCode::Char('q') => Command::Quit,
        KeyCode::Char('r') => Command::Refresh,
        KeyCode::Char('s') => Command::ToggleTracking,
        KeyCode::Char('S') => Command::StopTracking,
        KeyCode::Char('a') => Command::Annotate,
        KeyCode::Char('o') | KeyCode::Enter => Command::Open,
        KeyCode::Char('c') => Command::Comment,
        KeyCode::Char('A') => Command::Approve,
        KeyCode::Char('U') => Command::Unapprove,
        KeyCode::Char('M') => Command::Merge,
        KeyCode::Char('d') => Command::ClearTodo,
        KeyCode::Char('/') => Command::Filter,
        KeyCode::Esc => Command::ClearFilters,
        KeyCode::Char('W') => Command::ToggleWaiting,
        KeyCode::Char('?') => Command::Help,
        KeyCode::Tab => Command::FocusNext,
        KeyCode::BackTab => Command::FocusPrev,
        KeyCode::Char('[') => Command::CycleView(-1),
        KeyCode::Char(']') => Command::CycleView(1),
        KeyCode::Char(c @ '1'..='9') => Command::GotoView(c as usize - '1' as usize),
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
    let mut file = tempfile::Builder::new()
        .prefix("forgelink-")
        .suffix(".md")
        .tempfile()?;
    writeln!(
        file,
        "\n\n{MARKER} {header}\n     This block is removed. Save an empty file to cancel. -->"
    )?;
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

    if !status?.success() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(file.path())?;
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

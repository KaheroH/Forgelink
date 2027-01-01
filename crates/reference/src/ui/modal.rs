//! Popups that take every key while open: text input, confirmation, the pane picker and help.

use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent},
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Clear, Paragraph},
};

use super::keys::help_entries;
use super::layout::SplitDir;
use super::panes::{REGISTRY, chunk_lines, link_lines};
use super::{Command, Placement, theme};
use crate::app::AppState;
use crate::keys::Action;
use crate::model::TASK_URL;
use crate::plan::editor::format_estimate;
use super::textbox::TextBox;

pub enum Modal {
    /// The list form: add, edit, or define a list type.
    Form(Box<super::form::ListForm>),
    Input {
        purpose: InputPurpose,
        buffer: TextBox,
    },
    /// `then` runs on yes.
    Confirm {
        prompt: String,
        then: Command,
    },
    Picker {
        placement: Placement,
        index: usize,
    },
    /// `?`: the keys for the panes in `view` (`panes`, by name), or with `all`, every key.
    Help {
        view: String,
        panes: Vec<String>,
        all: bool,
    },
    /// Choose a type for inbox note `key`: `(type, label)`, `None` being a plain task.
    TypePicker {
        key: String,
        options: Vec<(Option<String>, String)>,
        index: usize,
    },
    /// `J`: what to log, more of the selected entry or something new of a type.
    LogPicker {
        options: Vec<(crate::app::LogPick, String)>,
        index: usize,
    },
    /// How a chunk or entry made you feel, before `d` finishes it: any of `[media] feelings`.
    Feelings {
        key: String,
        finishing: crate::app::Finishing,
        /// `[media] feelings`, then any already logged on it that the list no longer has.
        options: Vec<String>,
        chosen: Vec<bool>,
        index: usize,
    },
    /// `v` in Lists: each type (ticked when shown), then finished and dropped.
    ListFilter {
        /// A type's name with its count, or `None` for the finished-and-dropped switch.
        options: Vec<(Option<String>, String)>,
        chosen: Vec<bool>,
        index: usize,
    },
    /// The parent of task `from` (or `from` itself, when it has none), keyed by URL.
    Parent {
        item: String,
        from: String,
    },
}

#[derive(Clone, Copy, PartialEq)]
pub enum InputPurpose {
    Annotate,
    Filter,
    /// A date for `0R`, in anything `task calc` reads.
    ReviewUntil,
    /// A do-date for the selected task; empty unschedules it.
    Schedule,
    /// An estimate for the selected task; empty goes back to the default.
    Estimate,
    /// A link for the selected task: a URL, then a title.
    Link,
    /// A note for the inbox.
    Jot,
    /// Pages or episodes per chunk, for `b` on a book or series.
    Split,
    /// A note on a finished chunk; empty finishes it without one.
    ChunkNote,
    /// Where an open session stopped: `230`, or `230 45m`.
    Reached,
    /// `J` on something new: its title, then `@ day` if it wasn't today.
    LogTitle,
    /// `J`: where it got to and the time (`120 40m`); for something new, empty is all of it.
    LogReached,
}

impl Modal {
    pub fn input(purpose: InputPurpose, buffer: String) -> Modal {
        Modal::Input { purpose, buffer: TextBox::new(buffer) }
    }

    /// The feelings checklist for `key`, nothing picked yet.
    pub fn feelings(state: &AppState, key: String, finishing: crate::app::Finishing) -> Modal {
        Modal::feelings_from(state, key, finishing, &[])
    }

    /// The feelings checklist for `key` with `logged` already ticked, for editing them.
    pub fn feelings_from(state: &AppState, key: String, finishing: crate::app::Finishing, logged: &[String]) -> Modal {
        let mut options = state.media.feelings.clone();
        options.extend(logged.iter().filter(|f| !options.contains(f)).cloned().collect::<Vec<_>>());
        let chosen = options.iter().map(|f| logged.contains(f)).collect();
        Modal::Feelings { key, finishing, options, chosen, index: 0 }
    }

    /// The Lists filter picker on the current filter: every type Lists knows, with its open
    /// and finished counts, then the finished-and-dropped switch.
    pub fn list_filter(state: &AppState) -> Modal {
        let filter = &state.saved.lists;
        let mut options = vec![];
        let mut chosen = vec![];
        for (ty, open, done) in crate::ui::panes::lists::type_counts(state) {
            options.push((Some(ty.clone()), format!("{ty}  {open} open · {done} finished or dropped")));
            chosen.push(!filter.hidden_types.contains(&ty));
        }
        options.push((None, "finished and dropped entries".into()));
        chosen.push(filter.done);
        Modal::ListFilter { options, chosen, index: 0 }
    }

    /// Handle a key. Returns the modal if it stays open, and the command the key produced.
    pub fn handle(self, key: KeyEvent, state: &mut AppState) -> (Option<Modal>, Option<Command>) {
        match self {
            Modal::Form(mut f) => match f.handle(&key, state) {
                None => (Some(Modal::Form(f)), None),
                Some(true) => (None, Some(Command::SaveForm(f))),
                Some(false) => {
                    state.notify("Nothing saved", false);
                    (None, None)
                }
            },
            // `?` again switches between this view's keys and all of them; anything else closes.
            Modal::Help { view, panes, all } if state.keys.action(&key) == Some(Action::Help) => {
                tracing::debug!(%view, all = !all, "help: switched between this view's keys and every key");
                (Some(Modal::Help { view, panes, all: !all }), None)
            }
            Modal::Help { .. } => (None, None),
            Modal::Feelings { key: item, finishing, options, mut chosen, index } => {
                let len = chosen.len();
                let stay = |chosen, index| {
                    Some(Modal::Feelings { key: item.clone(), finishing: finishing.clone(), options: options.clone(), chosen, index })
                };
                match (key.code, state.keys.action(&key)) {
                    (KeyCode::Char(' '), _) if len > 0 => {
                        chosen[index] = !chosen[index];
                        (stay(chosen, index), None)
                    }
                    // Finishing an entry: Tab flips between finished and dropped.
                    (KeyCode::Tab, _) if matches!(finishing, crate::app::Finishing::Entry { .. }) => {
                        let crate::app::Finishing::Entry { dropped } = finishing else { unreachable!() };
                        tracing::debug!(dropped = !dropped, "finishing: recorded as dropped or finished, flipped by hand");
                        let modal = Modal::Feelings { key: item.clone(), finishing: crate::app::Finishing::Entry { dropped: !dropped }, options: options.clone(), chosen, index };
                        (Some(modal), None)
                    }
                    (_, Some(Action::Down)) if len > 0 => (stay(chosen, (index + 1) % len), None),
                    (_, Some(Action::Up)) if len > 0 => (stay(chosen, (index + len - 1) % len), None),
                    // Across the columns: the same row in the next or previous one.
                    (_, Some(Action::Right)) if len > 0 => {
                        let (_, rows) = feelings_grid(&options);
                        (stay(chosen, if index + rows < len { index + rows } else { index }), None)
                    }
                    (_, Some(Action::Left)) if len > 0 => {
                        let (_, rows) = feelings_grid(&options);
                        (stay(chosen, index.checked_sub(rows).unwrap_or(index)), None)
                    }
                    (KeyCode::Enter, _) => {
                        let picked = options.iter().zip(&chosen).filter(|(_, c)| **c).map(|(f, _)| f.clone()).collect();
                        (None, Some(Command::FeelingsPicked(item, finishing, picked)))
                    }
                    (KeyCode::Esc, _) | (_, Some(Action::Quit)) => {
                        state.pending = None;
                        let left = match finishing {
                            crate::app::Finishing::Relog { .. } => "Nothing changed",
                            crate::app::Finishing::Log => "Nothing logged",
                            _ => "Left open",
                        };
                        state.notify(left, false);
                        (None, None)
                    }
                    _ => (stay(chosen, index), None),
                }
            }
            Modal::ListFilter { options, mut chosen, index } => {
                let len = options.len();
                match (key.code, state.keys.action(&key)) {
                    (KeyCode::Char(' '), _) => {
                        chosen[index] = !chosen[index];
                        (Some(Modal::ListFilter { options, chosen, index }), None)
                    }
                    (_, Some(Action::Down)) => (Some(Modal::ListFilter { options, chosen, index: (index + 1) % len }), None),
                    (_, Some(Action::Up)) => (Some(Modal::ListFilter { options, chosen, index: (index + len - 1) % len }), None),
                    (KeyCode::Enter, _) => {
                        let mut filter = crate::store::ListFilter::default();
                        for ((ty, _), on) in options.iter().zip(&chosen) {
                            match ty {
                                Some(t) if !on => drop(filter.hidden_types.insert(t.clone())),
                                Some(_) => {}
                                None => filter.done = *on,
                            }
                        }
                        (None, Some(Command::ListFilterSet(filter)))
                    }
                    (KeyCode::Esc, _) | (_, Some(Action::Quit)) => (None, None),
                    _ => (Some(Modal::ListFilter { options, chosen, index }), None),
                }
            }
            Modal::LogPicker { options, index } => {
                let len = options.len();
                match (key.code, state.keys.action(&key)) {
                    (_, Some(Action::Down)) => (Some(Modal::LogPicker { options, index: (index + 1) % len }), None),
                    (_, Some(Action::Up)) => (Some(Modal::LogPicker { options, index: (index + len - 1) % len }), None),
                    (KeyCode::Enter, _) | (_, Some(Action::Select)) => (None, Some(Command::LogPicked(options[index].0.clone()))),
                    (KeyCode::Esc, _) | (_, Some(Action::Quit)) => (None, None),
                    _ => (Some(Modal::LogPicker { options, index }), None),
                }
            }
            Modal::TypePicker { key: item, options, index } => {
                let len = options.len();
                match (key.code, state.keys.action(&key)) {
                    (_, Some(Action::Down)) => (Some(Modal::TypePicker { key: item, options, index: (index + 1) % len }), None),
                    (_, Some(Action::Up)) => (Some(Modal::TypePicker { key: item, options, index: (index + len - 1) % len }), None),
                    (KeyCode::Enter, _) | (_, Some(Action::Select)) => {
                        let ty = options[index].0.clone();
                        (None, Some(Command::TriageTo(item, ty)))
                    }
                    (KeyCode::Esc, _) | (_, Some(Action::Quit)) => (None, None),
                    _ => (Some(Modal::TypePicker { key: item, options, index }), None),
                }
            }
            Modal::Parent { item, from } => match key.code {
                KeyCode::Esc => (None, None),
                // A plain task's key isn't a web page; the popup says so and stays put.
                // A digit opens the task's link with that number.
                KeyCode::Char(c @ '1'..='9') => {
                    let n = c as usize - '1' as usize;
                    let url = state
                        .rows
                        .iter()
                        .find(|r| r.item.key() == from)
                        .and_then(|r| r.item.planning.links.get(n))
                        .map(|l| l.url.clone());
                    match url {
                        Some(url) => (None, Some(Command::OpenUrl(url))),
                        None => (Some(Modal::Parent { item, from }), None),
                    }
                }
                _ if opens(&key, state) && item.starts_with(TASK_URL) => {
                    (Some(Modal::Parent { item, from }), None)
                }
                _ if opens(&key, state) => (None, Some(Command::OpenUrl(item))),
                _ if state.keys.action(&key) == Some(Action::Quit) => (None, None),
                _ => (Some(Modal::Parent { item, from }), None),
            },
            Modal::Confirm { then, .. } => {
                let yes = matches!(key.code, KeyCode::Char('y' | 'Y') | KeyCode::Enter);
                (None, yes.then_some(then))
            }
            Modal::Picker { placement, index } => {
                let len = REGISTRY.len();
                let moved = |index| (Some(Modal::Picker { placement, index }), None);
                match (key.code, state.keys.action(&key)) {
                    (_, Some(Action::Down)) => moved((index + 1) % len),
                    (_, Some(Action::Up)) => moved((index + len - 1) % len),
                    (KeyCode::Enter, _) | (_, Some(Action::Select)) => {
                        (None, Some(Command::Place(placement, REGISTRY[index].name)))
                    }
                    (KeyCode::Esc, _) | (_, Some(Action::Quit)) => (None, None),
                    _ => moved(index),
                }
            }
            Modal::Input {
                purpose,
                mut buffer,
            } => {
                match key.code {
                    KeyCode::Esc => {
                        if purpose == InputPurpose::Filter {
                            state.set_filter(String::new());
                        }
                        if matches!(purpose, InputPurpose::ChunkNote | InputPurpose::Reached | InputPurpose::LogTitle | InputPurpose::LogReached)
                            && let Some(p) = state.pending.take()
                        {
                            state.notify(
                                match p.finishing {
                                    crate::app::Finishing::Relog { .. } => "Nothing changed",
                                    crate::app::Finishing::Log => "Nothing logged",
                                    _ => "Left open",
                                },
                                false,
                            );
                        }
                        return (None, None);
                    }
                    KeyCode::Enter => return (None, submit(purpose, buffer.text().trim())),
                    _ => {
                        let inner = buffer.drawn();
                        buffer.handle(&key, inner);
                    }
                }
                if purpose == InputPurpose::Filter {
                    // Filter as you type.
                    state.set_filter(buffer.text().to_string());
                }
                (Some(Modal::Input { purpose, buffer }), None)
            }
        }
    }

    pub fn draw(&self, frame: &mut Frame, state: &AppState) {
        let area = frame.area();
        match self {
            Modal::Form(f) => f.draw(frame),
            Modal::Input { purpose, buffer } => {
                let what = state
                    .selected_row()
                    .map_or("", |r| r.item.reference.as_str());
                let title = match purpose {
                    InputPurpose::Filter => " Filter (Enter keeps, Esc clears) ".to_string(),
                    InputPurpose::Annotate => format!(" What did you do on {what}? "),
                    InputPurpose::ReviewUntil => {
                        format!(" Hide {what} until… (fri, eow, +3d, 2026-12-15) ")
                    }
                    InputPurpose::Schedule => {
                        " Schedule for (fri, eow, today+3d, 2026-12-18; empty unschedules) "
                            .to_string()
                    }
                    InputPurpose::Link => {
                        format!(" Link {what} to: a URL, then a title if you like ")
                    }
                    InputPurpose::Jot => " Jot into the inbox (triage it later with m) ".to_string(),
                    InputPurpose::Split => state
                        .selected_row()
                        .and_then(|r| crate::app::split_prompt(state, &r.item))
                        .and_then(Result::ok)
                        .unwrap_or_else(|| " Split into chunks of how many? ".into()),
                    InputPurpose::ChunkNote => {
                        let pending = state.pending.as_ref();
                        let title = pending
                            .and_then(|p| state.rows.iter().find(|r| r.item.key() == p.key))
                            .map_or("it", |r| r.item.title.as_str());
                        // A session's time was asked with where it stopped; a chunk's comes here.
                        match pending.map(|p| &p.finishing) {
                            Some(crate::app::Finishing::Chunk { .. }) => {
                                format!(" A note on {title}? Start with the time (`45m …`) to log it. Enter saves (empty skips), Esc keeps it open ")
                            }
                            Some(crate::app::Finishing::Relog { .. }) => {
                                format!(" {title}: time (`45m`) then note. Enter saves (empty clears both), Esc changes nothing ")
                            }
                            Some(crate::app::Finishing::Log) => {
                                let title = logged_title(state);
                                format!(" A note on {title}? Enter logs it (empty: no note), Esc logs nothing ")
                            }
                            _ => format!(" A note on {title}? Enter saves (empty skips), Esc keeps it open "),
                        }
                    }
                    InputPurpose::Reached => state
                        .pending
                        .as_ref()
                        .map_or_else(|| " Where did you stop? ".into(), |p| crate::app::reached_prompt(state, &p.key)),
                    InputPurpose::LogTitle => {
                        let ty = state.pending.as_ref().and_then(|p| p.log.as_ref()).and_then(|l| l.ty.clone()).unwrap_or_default();
                        format!(" Log a {ty}: its title, then `@ yesterday`, `@ mon` or `@ dec 20` if it wasn't today ")
                    }
                    InputPurpose::LogReached => match state.pending.as_ref() {
                        Some(p) if p.log.as_ref().is_some_and(|l| l.ty.is_none()) => crate::app::progress_prompt(state, &p.key),
                        p => {
                            let ty = p.and_then(|p| p.log.as_ref()).and_then(|l| l.ty.as_deref()).unwrap_or_default();
                            match state.registry.types.get(ty).and_then(|t| t.split) {
                                Some(tend::Split::Time) => format!(" {}: the time played (`1h30m`) if you're still playing; `20h done` or empty if you finished it ", logged_title(state)),
                                Some(tend::Split::Listen) => format!(" {}: the position you stopped at and the time (`5h10m 40m`), or empty if you finished it ", logged_title(state)),
                                split => {
                                    let place = split.map_or("place", tend::Split::place);
                                    format!(" {}: the {place} you stopped at and the time (`120 40m`), or empty if you finished it ", logged_title(state))
                                }
                            }
                        }
                    },
                    InputPurpose::Estimate => {
                        let default = format_estimate(state.plan.default_estimate());
                        let now = state
                            .selected_row()
                            .and_then(|r| r.item.planning.estimate)
                            .map_or(format!("{default}, the default"), format_estimate);
                        format!(" Estimate, now {now} (2h, 90m; empty means {default}) ")
                    }
                };
                let (rect, scroll) = input_box(area, &title, buffer);
                frame.render_widget(Clear, rect);
                frame.render_widget(
                    Paragraph::new(buffer.lines(rect.width.saturating_sub(2).max(1)))
                        .scroll((scroll, 0))
                        .block(Block::bordered().title(title).border_style(theme::focus())),
                    rect,
                );
            }
            Modal::Confirm { prompt, .. } => {
                let rect = centered(area, 40, 3);
                frame.render_widget(Clear, rect);
                let line = Line::from(vec![
                    Span::raw(format!("{prompt}  ")),
                    Span::styled("y", theme::key()),
                    Span::raw("es / "),
                    Span::styled("n", theme::key()),
                    Span::raw("o"),
                ]);
                frame.render_widget(
                    Paragraph::new(line).block(
                        Block::bordered()
                            .title(" Confirm ")
                            .border_style(theme::warn()),
                    ),
                    rect,
                );
            }
            Modal::Feelings { key, options, chosen, index, finishing } => {
                let logged = logged_title(state);
                let title = match finishing {
                    crate::app::Finishing::Log => logged.as_str(),
                    _ => state.rows.iter().find(|r| r.item.key() == key).map_or("it", |r| r.item.title.as_str()),
                };

                // In as many columns as fit the popup, read down each column, so the 27 default
                // feelings take 14 rows rather than 27.
                let cell = options.iter().map(|f| f.chars().count()).max().unwrap_or(0) + 6;
                let (cols, rows) = feelings_grid(options);
                let mut lines: Vec<Line> = (0..rows)
                    .map(|r| {
                        let spans: Vec<Span> = (0..cols)
                            .filter_map(|c| {
                                let i = c * rows + r;
                                let (f, on) = (options.get(i)?, chosen.get(i).copied().unwrap_or(false));
                                let mark = if on { "[x] " } else { "[ ] " };
                                let style = if i == *index { theme::selected() } else { Style::new() };
                                Some(Span::styled(format!("{mark}{f:<w$}", w = cell - 4), style))
                            })
                            .collect();
                        Line::from(spans)
                    })
                    .collect();
                if lines.is_empty() {
                    lines.push(Line::styled("No feelings in [media] feelings – Enter goes on", theme::dim()));
                }
                lines.push(Line::default());
                if let crate::app::Finishing::Entry { dropped } = finishing {
                    let row = state.rows.iter().find(|r| r.item.key() == key);
                    let at = row.and_then(|r| r.item.planning.fields.progress()).map(|p| format!(" at {p}")).unwrap_or_default();
                    let (now, other) = if *dropped { (format!("dropped{at}"), "finished") } else { ("finished".to_string(), "dropped") };
                    lines.push(Line::from(vec![Span::styled("as ", theme::dim()), Span::styled(now, if *dropped { theme::bad() } else { theme::good() }), Span::styled(format!(" · Tab: {other}"), theme::dim())]));
                }
                let esc = match finishing {
                    crate::app::Finishing::Relog { .. } => "changes nothing",
                    crate::app::Finishing::Log => "logs nothing",
                    _ => "keeps it open",
                };
                lines.push(Line::styled(format!("Space picks · Enter saves (none is fine) · Esc {esc}"), theme::dim()));
                let rect = centered(area, 64, lines.len() as u16 + 2);
                frame.render_widget(Clear, rect);
                frame.render_widget(
                    Paragraph::new(lines).block(
                        Block::bordered()
                            .title(format!(" How did {title} make you feel? "))
                            .border_style(theme::focus()),
                    ),
                    rect,
                );
            }
            Modal::ListFilter { options, chosen, index } => {
                let mut lines: Vec<Line> = options
                    .iter()
                    .zip(chosen)
                    .enumerate()
                    .map(|(i, ((_, label), on))| {
                        let mark = if *on { "[x] " } else { "[ ] " };
                        let style = if i == *index { theme::selected() } else { Style::new() };
                        Line::styled(format!("{mark}{label}"), style)
                    })
                    .collect();
                lines.push(Line::default());
                lines.push(Line::styled("Space toggles · Enter applies · Esc changes nothing", theme::dim()));
                let rect = centered(area, 64, lines.len() as u16 + 2);
                frame.render_widget(Clear, rect);
                frame.render_widget(Paragraph::new(lines).block(Block::bordered().title(" Show in Lists ").border_style(theme::focus())), rect);
            }
            Modal::LogPicker { options, index } => {
                let lines: Vec<Line> = options
                    .iter()
                    .enumerate()
                    .map(|(i, (_, label))| {
                        let style = if i == *index { theme::selected() } else { Style::new() };
                        Line::styled(label.clone(), style)
                    })
                    .collect();
                let rect = centered(area, 72, lines.len() as u16 + 2);
                frame.render_widget(Clear, rect);
                frame.render_widget(
                    Paragraph::new(lines).block(Block::bordered().title(" Log what you watched or read ").border_style(theme::focus())),
                    rect,
                );
            }
            Modal::TypePicker { key, options, index } => {
                let title = state
                    .rows
                    .iter()
                    .find(|r| r.item.key() == key)
                    .map_or(" Triage as… ".to_string(), |r| format!(" Triage \"{}\" as… ", r.item.title));
                let lines: Vec<Line> = options
                    .iter()
                    .enumerate()
                    .map(|(i, (_, label))| {
                        let style = if i == *index { theme::selected() } else { Style::new() };
                        Line::styled(label.clone(), style)
                    })
                    .collect();
                let rect = centered(area, 60, lines.len() as u16 + 2);
                frame.render_widget(Clear, rect);
                frame.render_widget(
                    Paragraph::new(lines).block(Block::bordered().title(title).border_style(theme::focus())),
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
                            theme::selected()
                        } else {
                            Style::new()
                        };
                        Line::from(vec![
                            Span::styled(format!("{:<8}", k.name), style),
                            Span::styled(format!(" {}", k.about), theme::dim()),
                        ])
                    })
                    .collect();
                let rect = centered(area, 60, lines.len() as u16 + 2);
                frame.render_widget(Clear, rect);
                frame.render_widget(
                    Paragraph::new(lines)
                        .block(Block::bordered().title(title).border_style(theme::focus())),
                    rect,
                );
            }
            Modal::Parent { item, from } => {
                let (title, lines) = parent_lines(item, from, state);
                let rect = centered(area, 60, lines.len() as u16 + 2);
                frame.render_widget(Clear, rect);
                frame.render_widget(
                    Paragraph::new(lines)
                        .block(Block::bordered().title(title).border_style(theme::focus())),
                    rect,
                );
            }
            Modal::Help { view, panes, all } => {
                let names: Vec<&str> = panes.iter().map(String::as_str).collect();
                let entries = help_entries(&state.keys, (!*all).then_some(names.as_slice()));
                let key_width = entries.iter().map(|(k, _)| k.chars().count()).max().unwrap_or(0) + 2;
                let lines: Vec<Line> = entries
                    .into_iter()
                    .map(|(keys, what)| {
                        Line::from(vec![
                            Span::styled(format!("{keys:<key_width$}"), theme::key()),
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
                // As wide as the longest line (and the title), so descriptions aren't cut short.
                let widest = lines.iter().map(Line::width).max().unwrap_or(0) as u16 + 1;
                let help = state.keys.labels(&[Action::Help]);
                let title_width = (format!(" Keys in {view} · {help} every key · any other key closes ").chars().count() + 2) as u16;
                let width = (widest * columns as u16 + 2).max(title_width).min(area.width);
                // `centered` takes a percentage of the area's width.
                let rect = centered(area, (width * 100).div_ceil(area.width.max(1)), per_column as u16 + 2);
                let title = match all {
                    true => format!(" Every key · {help} this view's only · any other key closes "),
                    false => format!(" Keys in {view} · {help} every key · any other key closes "),
                };
                let block = Block::bordered()
                    .title(title)
                    .border_style(theme::focus());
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

/// What `J` is logging, for the popups' titles: the new entry's title, or the entry's.
fn logged_title(state: &AppState) -> String {
    let Some(p) = state.pending.as_ref() else { return "it".into() };
    match p.log.as_ref() {
        Some(l) if !l.title.is_empty() => l.title.clone(),
        _ => state.rows.iter().find(|r| r.item.key() == p.key).map_or_else(|| "it".into(), |r| r.item.title.clone()),
    }
}

/// What Enter does with the text typed. The filter has applied as you typed, so it only closes.
fn submit(purpose: InputPurpose, text: &str) -> Option<Command> {
    match purpose {
        // Empty is meaningful for these: unschedule, back to the default estimate.
        InputPurpose::Schedule => return Some(Command::ScheduleTo(text.to_string())),
        InputPurpose::Estimate => return Some(Command::SetEstimate(text.to_string())),
        InputPurpose::ChunkNote => return Some(Command::ChunkNote(text.to_string())),
        InputPurpose::Reached => return Some(Command::Reached(text.to_string())),
        InputPurpose::LogTitle => return Some(Command::LogTitle(text.to_string())),
        InputPurpose::LogReached => return Some(Command::LogReached(text.to_string())),
        _ if text.is_empty() => return None,
        _ => {}
    }
    match purpose {
        InputPurpose::Annotate => Some(Command::Note(text.to_string())),
        InputPurpose::ReviewUntil => Some(Command::ReviewUntil(text.to_string())),
        InputPurpose::Link => Some(Command::SaveLink(text.to_string())),
        InputPurpose::Jot => Some(Command::JotSave(text.to_string())),
        InputPurpose::Split => Some(Command::SplitBy(text.to_string())),
        InputPurpose::Filter
        | InputPurpose::Schedule
        | InputPurpose::Estimate
        | InputPurpose::ChunkNote
        | InputPurpose::Reached
        | InputPurpose::LogTitle
        | InputPurpose::LogReached => None,
    }
}

/// The links on the task the popup was opened from, headed with its title when that isn't
/// the item the popup is about.
fn from_links(from: &str, state: &AppState, named: bool) -> Vec<Line<'static>> {
    let Some(row) = state.rows.iter().find(|r| r.item.key() == from) else {
        return vec![];
    };
    let mut lines = link_lines(&row.item);
    if let Some(heading) = lines.get_mut(1).filter(|_| named) {
        *heading = Line::styled(
            format!("Links on \"{}\"", row.item.title),
            Style::new().add_modifier(Modifier::BOLD),
        );
    }
    lines
}

/// Enter, or whatever `open` is bound to (`o`).
fn opens(key: &KeyEvent, state: &AppState) -> bool {
    key.code == KeyCode::Enter || state.keys.action(key) == Some(Action::Open)
}

/// The popup's title and lines: the item, its chunks with `from` marked, and what Enter does.
fn parent_lines(item: &str, from: &str, state: &AppState) -> (String, Vec<Line<'static>>) {
    let field = |name: &str, value: Span<'static>| {
        Line::from(vec![Span::styled(format!("{name:<9}"), theme::dim()), value])
    };
    let mut lines = vec![];
    let title = match state.rows.iter().find(|r| r.item.key() == item) {
        Some(row) => {
            let i = &row.item;
            lines.push(Line::from(vec![
                Span::styled(i.kind.badge(), theme::kind(i.kind)),
                Span::styled(format!(" {} ", i.reference), theme::dim()),
                Span::styled(i.title.clone(), Style::new().add_modifier(Modifier::BOLD)),
            ]));
            lines.push(Line::default());
            lines.push(field("project", Span::raw(i.project.clone())));
            lines.push(field("state", Span::raw(i.state.clone())));
            if let Some(due) = i.due_date {
                let text = due.format("%a %d %b").to_string();
                lines.push(field("due", Span::styled(text, theme::due(due))));
            }
            if !i.labels.is_empty() {
                lines.push(field("labels", Span::raw(i.labels.join(", "))));
            }
            lines.extend(chunk_lines(i, state, Some(from)));
            if item != from {
                lines.extend(from_links(from, state, true));
            }
            if item == from {
                format!(" {} ", i.reference)
            } else {
                format!(" Parent: {} ", i.reference)
            }
        }
        None => {
            lines.push(Line::styled(
                "Not on your list any more – closed, or assigned to someone else",
                theme::warn(),
            ));
            " Parent ".to_string()
        }
    };
    if item == from {
        lines.extend(from_links(from, state, false));
    }
    lines.push(Line::default());
    let has_links = state
        .rows
        .iter()
        .any(|r| r.item.key() == from && !r.item.planning.links.is_empty());
    if has_links {
        lines.push(Line::from(vec![
            Span::styled("1-9", theme::key()),
            Span::styled(" opens that link", theme::dim()),
        ]));
    }
    lines.push(if item.starts_with(TASK_URL) {
        Line::from(vec![
            Span::styled("Esc", theme::key()),
            Span::styled(" closes · a plain task has no web page", theme::dim()),
        ])
    } else {
        Line::from(vec![
            Span::styled(
                format!("Enter {}", state.keys.label(Action::Open)),
                theme::key(),
            ),
            Span::styled(format!(" opens {} · ", item), theme::dim()),
            Span::styled("Esc", theme::key()),
            Span::styled(" closes", theme::dim()),
        ])
    });
    (title, lines)
}

/// The input box for `title` holding `text`: 60% of the screen wide, or wider to fit the title,
/// and as tall as the text wraps to, so a long note grows the box instead of running off its
/// edge. Past the screen's height it stops growing and scrolls just enough to keep the
/// cursor's row in view: the second value is the rows scrolled.
fn input_box(area: Rect, title: &str, text: &TextBox) -> (Rect, u16) {
    let title_width = u16::try_from(Line::from(title).width()).unwrap_or(u16::MAX).saturating_add(4);
    let width = (area.width * 60 / 100).max(30).max(title_width).min(area.width);
    let inner = width.saturating_sub(2).max(1);
    let rows = u16::try_from(text.rows(inner).len()).unwrap_or(u16::MAX);
    let shown = rows.min(area.height.saturating_sub(4).max(1));
    let height = (shown + 2).min(area.height);
    let rect = Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 3,
        width,
        height,
    );
    let cursor_row = u16::try_from(text.cursor_at(inner).0).unwrap_or(u16::MAX);
    (rect, (cursor_row + 1).saturating_sub(shown))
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

/// The feelings popup's (columns, rows): as many columns as fit its 62 inner columns, each as
/// wide as the longest feeling plus its check box.
fn feelings_grid(options: &[String]) -> (usize, usize) {
    let cell = options.iter().map(|f| f.chars().count()).max().unwrap_or(0) + 6;
    let cols = (62 / cell.max(1)).max(1);
    (cols, options.len().div_ceil(cols))
}

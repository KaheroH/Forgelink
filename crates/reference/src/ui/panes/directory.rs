//! The apps tend knows, one line each: health from their units, how many task types they own,
//! and how many open tasks those types have. Enter or `l` opens the app; the App pane next to
//! this shows the selected one in full.

use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use super::{Hint, Pane};
use crate::app::AppState;
use crate::keys::Action;
use crate::ui::{Command, theme};

#[derive(Default)]
pub struct Directory {
    offset: usize,
}

/// (ok, known, total) over the app's units.
pub fn unit_health(state: &AppState, app: &tend::App) -> (usize, usize, usize) {
    let Some(Ok(units)) = &state.units else { return (0, 0, app.units.len()) };
    let known: Vec<_> = app.units.iter().filter_map(|u| units.get(u)).filter_map(|u| u.healthy()).collect();
    (known.iter().filter(|h| **h).count(), known.len(), app.units.len())
}

/// Open tasks of the app's types.
pub fn open_tasks(state: &AppState, app: &str) -> usize {
    state
        .rows
        .iter()
        .filter(|r| !r.item.is_done())
        .filter(|r| r.item.planning.tend.ty.as_ref().and_then(|t| state.registry.types.get(t)).is_some_and(|t| t.app == app))
        .count()
}

pub fn mark(state: &AppState, app: &tend::App) -> Span<'static> {
    let (ok, known, total) = unit_health(state, app);
    match (total, known) {
        (0, _) => Span::styled("○", theme::dim()),
        (_, 0) => Span::styled("?", theme::dim()),
        _ if ok == known && known == total => Span::styled("●", theme::good()),
        _ if ok == 0 => Span::styled("●", theme::bad()),
        _ => Span::styled("●", theme::warn()),
    }
}

fn names(state: &AppState) -> Vec<&String> {
    state.registry.apps.keys().collect()
}

impl Pane for Directory {
    fn title(&self, state: &AppState) -> String {
        let units = match &state.units {
            None => " · units not read yet".to_string(),
            Some(Err(_)) => " · units unreadable".to_string(),
            Some(Ok(_)) => String::new(),
        };
        format!("Directory ({} apps, {} types){units}", state.registry.apps.len(), state.registry.types.len())
    }

    fn render(&mut self, frame: &mut Frame, area: Rect, state: &AppState) {
        let names = names(state);
        if names.is_empty() {
            let why = state.registry_error.clone().unwrap_or_else(|| "the registry lists no apps".into());
            frame.render_widget(Paragraph::new(Line::styled(why, theme::dim())), area);
            return;
        }
        let selected = state.app_selected.as_ref().and_then(|s| names.iter().position(|n| *n == s)).unwrap_or(0);
        self.offset = flowmap::scroll::offset(self.offset, selected, names.len(), area.height.into());
        let lines: Vec<Line> = names
            .iter()
            .enumerate()
            .skip(self.offset)
            .map(|(i, name)| {
                let app = &state.registry.apps[*name];
                let (ok, known, total) = unit_health(state, app);
                let types = state.registry.types_of(name).count();
                let units = if total == 0 { "no units".to_string() } else { format!("{ok}/{total} units ok{}", if known < total { " (some unknown)" } else { "" }) };
                let line = Line::from(vec![
                    mark(state, app),
                    Span::raw(format!(" {name:<12}")),
                    Span::styled(
                        format!(" {:<8} {types} types · {units} · {} open", app.host.as_deref().unwrap_or("any"), open_tasks(state, name)),
                        theme::dim(),
                    ),
                ]);
                if i == selected { line.patch_style(Style::new().add_modifier(Modifier::REVERSED)) } else { line }
            })
            .collect();
        frame.render_widget(Paragraph::new(lines), area);
    }

    fn handle(&mut self, action: Action, state: &AppState) -> Option<Command> {
        let names = names(state);
        if names.is_empty() {
            return None;
        }
        let at = state.app_selected.as_ref().and_then(|s| names.iter().position(|n| *n == s)).unwrap_or(0);
        let last = names.len() - 1;
        let to = match action {
            Action::Down => (at + 1).min(last),
            Action::Up => at.saturating_sub(1),
            Action::PageDown => (at + 10).min(last),
            Action::PageUp => at.saturating_sub(10),
            Action::Top => 0,
            Action::Bottom => last,
            Action::Select | Action::Launch => return Some(Command::Launch(names[at].clone())),
            _ => return None,
        };
        Some(Command::SelectApp(names[to].clone()))
    }

    fn hints(&self) -> &'static [Hint] {
        &[(&[Action::Down, Action::Up], "move"), (&[Action::Launch], "open app"), (&[Action::Refresh], "reread units")]
    }
}

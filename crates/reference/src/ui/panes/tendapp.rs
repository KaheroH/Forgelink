//! The app the Directory has selected: where it runs and how it opens, each unit's state (and a
//! timer's next run), and each task type it owns with its trigger and open tasks by state.

use std::collections::BTreeMap;

use ratatui::{
    Frame,
    layout::Rect,
    text::{Line, Span},
    widgets::{Paragraph, Wrap},
};

use super::lists::state_style;
use super::{Hint, Pane, scroll_key};
use crate::app::AppState;
use crate::keys::Action;
use crate::ui::{Command, theme};

#[derive(Default)]
pub struct TendApp {
    scroll: u16,
}

fn selected(state: &AppState) -> Option<(&String, &tend::App)> {
    match &state.app_selected {
        Some(name) => state.registry.apps.get_key_value(name),
        None => state.registry.apps.iter().next(),
    }
}

fn field(label: &str, value: impl Into<String>) -> Line<'static> {
    Line::from(vec![Span::styled(format!("{label:<9}"), theme::dim()), Span::raw(value.into())])
}

fn lines(state: &AppState) -> Vec<Line<'static>> {
    let Some((name, app)) = selected(state) else {
        return vec![Line::styled("No app selected.", theme::dim())];
    };
    let mut out = vec![Line::from(vec![super::directory::mark(state, app), Span::styled(format!(" {name}"), theme::accent())])];
    if !app.description.is_empty() {
        out.push(Line::raw(app.description.clone()));
    }
    out.push(field("host", app.host.clone().unwrap_or_else(|| "any (runs where forgelink does)".into())));
    out.push(field(
        "opens",
        match crate::tendlink::launch_argv(app, &state.host) {
            Some(argv) => argv.join(" "),
            None => "headless".into(),
        },
    ));
    if let Some(repo) = &app.repo {
        out.push(field("repo", repo.clone()));
    }
    out.push(Line::default());
    out.push(Line::styled(format!("Units ({})", app.units.len()), theme::accent()));
    for u in &app.units {
        let line = match &state.units {
            None => Line::styled(format!("  {u}  not read yet"), theme::dim()),
            Some(Err(e)) => Line::styled(format!("  {u}  unreadable: {e}"), theme::bad()),
            Some(Ok(map)) => match map.get(u) {
                None => Line::styled(format!("  {u}  no answer"), theme::dim()),
                Some(s) => {
                    let style = match s.healthy() {
                        Some(true) => theme::good(),
                        Some(false) => theme::bad(),
                        None => theme::dim(),
                    };
                    let mut spans = vec![Span::raw(format!("  {u}  ")), Span::styled(format!("{} {}/{}", s.scope, s.active, s.sub), style)];
                    if !s.next.is_empty() {
                        spans.push(Span::styled(format!("  next {}", s.next), theme::dim()));
                    }
                    if !s.last.is_empty() {
                        spans.push(Span::styled(format!("  last {}", s.last), theme::dim()));
                    }
                    Line::from(spans)
                }
            },
        };
        out.push(line);
    }
    out.push(Line::default());
    let types: Vec<_> = state.registry.types_of(name).collect();
    out.push(Line::styled(format!("Types ({})", types.len()), theme::accent()));
    for (tn, t) in types {
        let mut by_state: BTreeMap<String, usize> = BTreeMap::new();
        for r in state.rows.iter().filter(|r| !r.item.is_done() && r.item.planning.tend.ty.as_deref() == Some(tn.as_str())) {
            let tend = &r.item.planning.tend;
            let label = match (tend.state, tend.stage) {
                (Some(s), _) => s.to_string(),
                (None, Some(stage)) => stage.to_string(),
                (None, None) => "untyped".into(),
            };
            *by_state.entry(label).or_default() += 1;
        }
        let on = match t.on {
            tend::Trigger::Promote => "on promote",
            tend::Trigger::Schedule => "on schedule",
            tend::Trigger::None => "no action",
        };
        let mut spans = vec![Span::raw(format!("  {tn:<20}")), Span::styled(on.to_string(), theme::dim())];
        if let Some(a) = &t.area {
            spans.push(Span::styled(format!(" · {a}"), theme::dim()));
        }
        if let Some(timer) = &t.timer {
            spans.push(Span::styled(format!(" · {timer}"), theme::dim()));
        }
        out.push(Line::from(spans));
        if !t.description.is_empty() {
            out.push(Line::styled(format!("    {}", t.description), theme::dim()));
        }
        if !by_state.is_empty() {
            let mut spans = vec![Span::raw("    ")];
            for (i, (label, n)) in by_state.iter().enumerate() {
                if i > 0 {
                    spans.push(Span::styled(" · ", theme::dim()));
                }
                spans.push(Span::styled(format!("{label} {n}"), state_style(tend::State::parse(label))));
            }
            out.push(Line::from(spans));
        }
        if !t.action.is_empty() {
            out.push(Line::styled(format!("    runs {}", t.action.join(" ")), theme::dim()));
        }
        if !t.lookup.is_empty() {
            out.push(Line::styled(format!("    looks up {}", t.lookup.join(" ")), theme::dim()));
        }
    }
    out
}

impl Pane for TendApp {
    fn title(&self, state: &AppState) -> String {
        match selected(state) {
            Some((name, _)) => format!("App · {name}"),
            None => "App".into(),
        }
    }

    fn render(&mut self, frame: &mut Frame, area: Rect, state: &AppState) {
        frame.render_widget(Paragraph::new(lines(state)).wrap(Wrap { trim: false }).scroll((self.scroll, 0)), area);
    }

    fn handle(&mut self, action: Action, state: &AppState) -> Option<Command> {
        if action == Action::Launch || action == Action::Select {
            return selected(state).map(|(n, _)| Command::Launch(n.clone()));
        }
        scroll_key(action, &mut self.scroll).then_some(Command::Redraw)
    }

    fn hints(&self) -> &'static [Hint] {
        &[(&[Action::Down, Action::Up], "scroll"), (&[Action::Launch], "open app")]
    }
}

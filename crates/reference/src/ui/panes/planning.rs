//! What the plan panes share: a cursor over the rows they list, and how a task looks in a list.
//!
//! The plan panes don't keep a selection of their own. They highlight whatever row the app has
//! selected, so picking a task in the day pane shows it in the detail pane, and picking one in
//! the items pane highlights it on its day. A row can be listed twice (a task on its day and
//! again where it's due), so the cursor remembers which line it's on and only goes looking when
//! the selection changes under it.

use chrono::{Duration, Local, NaiveDate};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use crate::app::{AppState, Row};
use crate::config::Measure;
use crate::keys::Action;
use crate::plan::editor::{chunk_text, format_estimate};
use crate::plan::{Entry, Plan};
use crate::ui::panes::hm;
use crate::ui::{Command, theme};

pub fn today() -> NaiveDate {
    Local::now().date_naive()
}

pub fn plan(state: &AppState) -> Plan<'_> {
    Plan::build(&state.rows, today(), &state.plan)
}

/// Lines to draw, and which of them can be selected.
#[derive(Default)]
pub struct Listing {
    pub lines: Vec<Line<'static>>,
    /// `(line index, row key)` in display order.
    pub picks: Vec<(usize, String)>,
}

impl Listing {
    /// The picks' keys in display order, each once (a row listed twice counts where it's first).
    pub fn order(&self) -> Vec<String> {
        let mut seen = std::collections::HashSet::new();
        self.picks.iter().filter(|(_, k)| seen.insert(k.clone())).map(|(_, k)| k.clone()).collect()
    }

    pub fn push(&mut self, line: Line<'static>) {
        self.lines.push(line);
    }

    pub fn pick(&mut self, line: Line<'static>, key: &str) {
        self.picks.push((self.lines.len(), key.to_string()));
        self.lines.push(line);
    }
}

#[derive(Default)]
pub struct Cursor {
    pick: usize,
    offset: u16,
}

impl Cursor {
    /// The pick that shows the app's selection, if this listing has it.
    fn sync(&mut self, picks: &[(usize, String)], selected: Option<&str>) -> Option<usize> {
        let selected = selected?;
        if picks.get(self.pick).is_some_and(|(_, k)| k == selected) {
            return Some(self.pick);
        }
        let found = picks.iter().position(|(_, k)| k == selected)?;
        self.pick = found;
        Some(found)
    }

    /// Movement keys select the next row in this listing. When the selection isn't in it yet,
    /// the first press selects the row under the cursor instead of moving.
    pub fn handle(
        &mut self,
        action: Action,
        listing: &Listing,
        state: &AppState,
    ) -> Option<Command> {
        let delta: isize = match action {
            Action::Down => 1,
            Action::Up => -1,
            Action::PageDown => 10,
            Action::PageUp => -10,
            Action::Top => isize::MIN,
            Action::Bottom => isize::MAX,
            _ => return None,
        };
        let picks = &listing.picks;
        if picks.is_empty() {
            return Some(Command::Redraw);
        }
        let last = picks.len() - 1;
        self.pick = match self.sync(picks, state.selected.as_deref()) {
            Some(at) => at.saturating_add_signed(delta).min(last),
            None if delta == isize::MIN => 0,
            None if delta == isize::MAX => last,
            None => self.pick.min(last),
        };
        Some(Command::SelectKey(picks[self.pick].1.clone()))
    }

    /// Enter on a highlighted task shows its parent. With nothing highlighted here, Enter does
    /// nothing rather than opening whatever another pane selected.
    pub fn show_parent(&mut self, listing: &Listing, state: &AppState) -> Option<Command> {
        Some(match self.current(listing, state) {
            Some(_) => Command::ShowParent,
            None => Command::Redraw,
        })
    }

    /// The key of the highlighted row, when the selection is in this listing.
    pub fn current<'l>(&mut self, listing: &'l Listing, state: &AppState) -> Option<&'l str> {
        let at = self.sync(&listing.picks, state.selected.as_deref())?;
        Some(&listing.picks[at].1)
    }

    pub fn render(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        mut listing: Listing,
        state: &AppState,
    ) {
        if let Some(at) = self.sync(&listing.picks, state.selected.as_deref()) {
            // A `V` range from its anchor to here, when both are in this listing.
            if let Some(anchor) = state.visual.as_deref()
                && let Some(from) = listing.picks.iter().position(|(_, k)| k == anchor)
            {
                let (a, b) = (from.min(at), from.max(at));
                for &(line, _) in &listing.picks[a..=b] {
                    let l = std::mem::take(&mut listing.lines[line]);
                    listing.lines[line] = l.patch_style(theme::range());
                }
            }
            let line = listing.picks[at].0;
            let highlighted = std::mem::take(&mut listing.lines[line]);
            listing.lines[line] =
                highlighted.patch_style(Style::new().add_modifier(Modifier::REVERSED));
            // Keep 10 lines (headings count) above and below the highlight, like `scrolloff`.
            self.offset = flowmap::scroll::offset(
                self.offset.into(),
                line,
                listing.lines.len(),
                area.height.into(),
            ) as u16;
        }
        let max = (listing.lines.len() as u16).saturating_sub(area.height);
        self.offset = self.offset.min(max);
        frame.render_widget(Paragraph::new(listing.lines).scroll((self.offset, 0)), area);
    }
}

/// `3h`, `1h30m`, and `0h` rather than `0m` for an empty day.
pub fn load(d: Duration) -> String {
    if d.is_zero() {
        "0h".into()
    } else {
        format_estimate(d)
    }
}

/// `Thu 17`
pub fn short_day(day: NaiveDate) -> String {
    day.format("%a %d").to_string()
}

/// Whether `row` comes from a hidden forge or a hidden area. Hidden rows stay on the plan,
/// because the work is still scheduled, but they're drawn dimmed. A chunk counts as hidden when
/// its issue's forge is. Its area is its own, since chunks copy their parent's project.
pub fn hidden(row: &Row, state: &AppState) -> bool {
    state.area_hidden(row.item.area())
        || from_hidden_forge(row, &state.rows, |forge| state.forge_hidden(forge))
}

fn from_hidden_forge(row: &Row, rows: &[Row], hidden: impl Fn(&str) -> bool) -> bool {
    hidden(&row.item.forge)
        || row
            .item
            .planning
            .parent
            .as_deref()
            .and_then(|key| rows.iter().find(|r| r.item.key() == key))
            .is_some_and(|parent| hidden(&parent.item.forge))
}

/// `line` with every span dimmed when `dim` is set, so colours like a red deadline go too.
pub fn dim_if(line: Line<'static>, dim: bool) -> Line<'static> {
    if !dim {
        return line;
    }
    Line::from(
        line.spans
            .into_iter()
            .map(|span| span.style(theme::dim()))
            .collect::<Vec<_>>(),
    )
}

fn marker(row: &Row, state: &AppState) -> Span<'static> {
    let parent_tracked = row
        .item
        .planning
        .parent
        .as_deref()
        .is_some_and(|key| state.tracked.as_deref() == Some(key));
    if state.grabbed.iter().any(|k| k == row.item.key()) {
        Span::styled("◆ ", theme::accent())
    } else if state.is_tracking(&row.item) {
        Span::styled("⏱ ", theme::tracking())
    } else if parent_tracked {
        // Tracking the issue itself, from the Work view: its chunks are what it's made of.
        Span::styled("⏱ ", theme::dim())
    } else if row.item.planning.started.is_some() {
        // Started (`task start`) with no time running against it.
        Span::styled("▶ ", theme::accent())
    } else {
        Span::raw("  ")
    }
}

/// `  ⏱ 0:25` after the task being tracked.
fn elapsed(row: &Row, state: &AppState) -> Option<Span<'static>> {
    let running = state.tracking.running.as_ref()?;
    state
        .is_tracking(&row.item)
        .then(|| Span::styled(format!("  ⏱ {}", hm(running.duration())), theme::tracking()))
}

/// A task to do: its parent's reference, its own text, the estimate, and the deadline if it
/// has one. Late tasks say so in red.
pub fn entry_line(e: &Entry, state: &AppState) -> Line<'static> {
    let item = &e.row.item;
    let mut spans = vec![marker(e.row, state)];
    let text = match e.parent {
        Some(parent) => {
            spans.push(Span::styled(
                format!("{} ", parent.item.reference),
                theme::dim(),
            ));
            chunk_text(&parent.item.reference, &item.title)
        }
        None => &item.title,
    };
    let tracking = state.is_tracking(item);
    spans.push(match tracking {
        true => Span::styled(text.to_string(), theme::tracking()),
        false => Span::raw(text.to_string()),
    });
    if state.plan.measure == Measure::Hours {
        spans.push(Span::styled(
            format!(" ~{}", format_estimate(e.estimate)),
            theme::dim(),
        ));
    }
    spans.extend(elapsed(e.row, state));
    // A deadline on the very day the task is planned says nothing new – with nothing
    // scheduled, `due` is the do-date.
    if let Some(deadline) = e
        .deadline
        .filter(|d| e.late() || Some(*d) != item.do_date())
    {
        let badge = if e.late() {
            Span::styled(format!("  late: due {}", short_day(deadline)), theme::bad())
        } else {
            Span::styled(
                format!("  due {}", short_day(deadline)),
                theme::due(deadline),
            )
        };
        spans.push(badge);
    }
    dim_if(Line::from(spans), hidden(e.row, state))
}

/// A finished task, dimmed.
pub fn done_line(e: &Entry, state: &AppState) -> Line<'static> {
    let item = &e.row.item;
    let text = match e.parent {
        Some(parent) => format!(
            "{} {}",
            parent.item.reference,
            chunk_text(&parent.item.reference, &item.title)
        ),
        None => item.title.clone(),
    };
    match state.plan.measure {
        Measure::Hours => Line::styled(
            format!("✓ {text} ~{}", format_estimate(e.estimate)),
            theme::dim(),
        ),
        Measure::Tasks => Line::styled(format!("✓ {text}"), theme::dim()),
    }
}

/// Something due on a day it isn't planned for.
pub fn deadline_line(row: &Row, state: &AppState) -> Line<'static> {
    let line = Line::from(vec![
        marker(row, state),
        Span::styled("⚑ due ", theme::warn()),
        Span::styled(format!("{} ", row.item.reference), theme::dim()),
        Span::raw(row.item.title.clone()),
    ])
    .patch_style(if state.is_tracking(&row.item) {
        theme::tracking()
    } else {
        Style::new()
    });
    dim_if(line, hidden(row, state))
}

pub fn heading(text: impl Into<String>, style: Style) -> Line<'static> {
    Line::styled(text.into(), style.add_modifier(Modifier::BOLD))
}

/// The key bound to `action`, or the action's name when nothing is.
pub fn key(state: &AppState, action: Action) -> String {
    let label = state.keys.label(action);
    if label.is_empty() {
        action.name().to_string()
    } else {
        label
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::sample;

    fn row(url: &str, forge: &str, parent: Option<&str>) -> Row {
        let mut item = sample(url);
        item.forge = forge.into();
        item.planning.parent = parent.map(Into::into);
        Row {
            item,
            priority: None,
        }
    }

    #[test]
    fn a_chunk_is_hidden_with_its_issues_forge() {
        let issue = row("https://github.com/o/r/issues/1", "github", None);
        let chunk = row("task:1", "taskwarrior", Some(&issue.item.url));
        let plain = row("task:2", "taskwarrior", None);
        let rows = vec![issue, chunk, plain];
        let github_hidden = |forge: &str| forge == "github";
        assert!(from_hidden_forge(&rows[0], &rows, github_hidden));
        assert!(from_hidden_forge(&rows[1], &rows, github_hidden));
        assert!(!from_hidden_forge(&rows[2], &rows, github_hidden));
        assert!(!from_hidden_forge(&rows[1], &rows, |_| false));
    }

    #[test]
    fn dimming_replaces_every_colour() {
        let line = Line::from(vec![Span::raw("a"), Span::styled("late", theme::bad())]);
        let dimmed = dim_if(line.clone(), true);
        assert!(dimmed.spans.iter().all(|s| s.style == theme::dim()));
        assert_eq!(dim_if(line.clone(), false), line);
    }
}

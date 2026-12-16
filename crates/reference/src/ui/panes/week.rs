use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use super::planning::{load, plan, today};
use super::{Hint, Pane};
use crate::app::{AppState, DayMove};
use crate::keys::Action;
use crate::plan::DaySummary;
use crate::ui::{Command, theme};

/// The week holding the plan's day, one column per day with its load against capacity.
pub struct Week;

/// `███▒▒░░░`: done, still to do, free. Red all the way when the day is over capacity.
fn bar(day: &DaySummary, capacity: chrono::Duration, width: usize) -> Line<'static> {
    let cells = |d: chrono::Duration| {
        let share = d.num_minutes() as f64 / capacity.num_minutes().max(1) as f64;
        ((share * width as f64).round() as usize).min(width)
    };
    let done = cells(day.done_load);
    let open = cells(day.load).saturating_sub(done);
    let free = width - done - open;
    if day.over {
        return Line::styled("█".repeat(width), theme::BAD);
    }
    Line::from(vec![
        Span::styled("█".repeat(done), theme::GOOD),
        Span::styled("▒".repeat(open), theme::ACCENT),
        Span::styled("░".repeat(free), theme::DIM),
    ])
}

impl Pane for Week {
    fn title(&self, state: &AppState) -> String {
        let monday = state.plan_day
            - chrono::Duration::days(
                chrono::Datelike::weekday(&state.plan_day)
                    .num_days_from_monday()
                    .into(),
            );
        format!("Week of {}", monday.format("%d %b"))
    }

    fn render(&mut self, frame: &mut Frame, area: Rect, state: &AppState) {
        let plan = plan(state);
        let week = plan.week(state.plan_day);
        let columns = Layout::horizontal(week.iter().map(|_| Constraint::Fill(1))).split(area);
        let today = today();
        for (day, rect) in week.iter().zip(columns.iter()) {
            let mut name = Style::new();
            if day.date == today {
                name = name
                    .fg(ratatui::style::Color::Cyan)
                    .add_modifier(Modifier::BOLD);
            }
            if day.date == state.plan_day {
                name = name.add_modifier(Modifier::REVERSED);
            }
            let width = rect.width.saturating_sub(1) as usize;
            let deadlines = plan.day(day.date).map_or(0, |d| d.deadlines.len());
            let mut counts = format!("{} to do", day.tasks);
            if day.done > 0 {
                counts.push_str(&format!(" ✓{}", day.done));
            }
            if deadlines > 0 {
                counts.push_str(&format!(" ⚑{deadlines}"));
            }
            let lines = vec![
                Line::styled(day.date.format("%a %d").to_string(), name),
                Line::styled(
                    format!("{}/{}", load(day.load), load(plan.capacity)),
                    if day.over { theme::BAD } else { Style::new() },
                ),
                bar(day, plan.capacity, width),
                Line::styled(counts, theme::DIM),
            ];
            frame.render_widget(Paragraph::new(lines), *rect);
        }
    }

    fn handle(&mut self, action: Action, _state: &AppState) -> Option<Command> {
        match action {
            Action::Left => Some(Command::PlanDay(DayMove::Step(-1))),
            Action::Right => Some(Command::PlanDay(DayMove::Step(1))),
            _ => None,
        }
    }

    fn hints(&self) -> &'static [Hint] {
        &[
            (&[Action::Left, Action::Right], "day"),
            (&[Action::Today], "today"),
            (&[Action::Drop], "drop here"),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(load_h: i64, done_h: i64, over: bool) -> DaySummary {
        DaySummary {
            date: "2026-12-16".parse().unwrap(),
            load: chrono::Duration::hours(load_h),
            done_load: chrono::Duration::hours(done_h),
            tasks: 0,
            done: 0,
            over,
        }
    }

    fn text(line: &Line) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn the_bar_splits_done_open_and_free() {
        let six = chrono::Duration::hours(6);
        assert_eq!(text(&bar(&summary(3, 1, false), six, 6)), "█▒▒░░░");
        assert_eq!(text(&bar(&summary(0, 0, false), six, 6)), "░░░░░░");
        let over = bar(&summary(8, 0, true), six, 6);
        assert_eq!(text(&over), "██████");
        assert_eq!(over.style, theme::BAD);
    }
}

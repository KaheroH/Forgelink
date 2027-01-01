//! The diary counted by month: what got finished by type, pages and episodes, hours watched, and
//! the feelings logged most. It has no cursor of its own: the month of whatever is selected (a
//! diary line, say) is highlighted, so it follows the Diary next to it.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use ratatui::{
    Frame,
    layout::{Constraint, Rect},
    style::Modifier,
    text::Span,
    widgets::{Cell, Row as TableRow, Table},
};
use tend::Split;

use super::Pane;
use super::diary::{Event, events, month_of};
use crate::app::AppState;
use crate::ui::theme;

#[derive(Default)]
pub struct Stats {
    offset: usize,
}

/// One month's totals.
#[derive(Default, Debug, PartialEq)]
pub struct Month {
    pub finished: BTreeMap<String, usize>,
    /// Entries dropped part-way, by type.
    pub dropped: BTreeMap<String, usize>,
    pub pages: u32,
    pub episodes: u32,
    /// Minutes played: games' finished sessions.
    pub played: u32,
    /// Minutes listened: audiobooks' finished sessions and chunks, and what a finished one
    /// covered beyond them.
    pub listened: u32,
    pub minutes: u32,
    pub read: f64,
    pub feelings: BTreeMap<String, usize>,
}

pub fn months(events: &[Event]) -> BTreeMap<std::cmp::Reverse<NaiveDate>, Month> {
    let mut out: BTreeMap<std::cmp::Reverse<NaiveDate>, Month> = BTreeMap::new();
    for e in events {
        let m = out.entry(std::cmp::Reverse(month_of(e.day))).or_default();
        if e.dropped {
            *m.dropped.entry(e.ty.clone()).or_default() += 1;
        } else if !e.chunk {
            *m.finished.entry(e.ty.clone()).or_default() += 1;
        }
        match e.split {
            Some(Split::Pages) => m.pages += e.amount,
            Some(Split::Episodes) => m.episodes += e.amount,
            Some(Split::Time) => m.played += e.amount,
            Some(Split::Listen) => m.listened += e.amount,
            None => {}
        }
        m.minutes += e.minutes;
        m.read += e.read;
        for f in &e.row.item.planning.tend.feelings {
            *m.feelings.entry(f.clone()).or_default() += 1;
        }
    }
    out
}

/// `2 film · 1 book`
fn finished(m: &Month) -> String {
    m.finished.iter().map(|(t, n)| format!("{n} {t}")).collect::<Vec<_>>().join(" · ")
}

/// `1 book`: dropped, `–` for none.
fn dropped(m: &Month) -> String {
    if m.dropped.is_empty() {
        return "–".into();
    }
    m.dropped.iter().map(|(t, n)| format!("{n} {t}")).collect::<Vec<_>>().join(" · ")
}

/// The three most logged, most first: `moved 3 · tense 2 · curious 1`.
fn top_feelings(m: &Month) -> String {
    let mut v: Vec<(&String, &usize)> = m.feelings.iter().collect();
    v.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
    v.iter().take(3).map(|(f, n)| format!("{f} {n}")).collect::<Vec<_>>().join(" · ")
}

/// Hours with one decimal, `–` for none.
fn hours(minutes: f64) -> String {
    if minutes < 0.5 { "–".into() } else { format!("{:.1}", minutes / 60.0) }
}

fn count(n: u32) -> String {
    if n == 0 { "–".into() } else { n.to_string() }
}

impl Pane for Stats {
    fn title(&self, state: &AppState) -> String {
        let events = events(state);
        let ms = months(&events);
        let minutes: u32 = ms.values().map(|m| m.minutes).sum();
        let read: f64 = ms.values().map(|m| m.read).sum();
        let played: u32 = ms.values().map(|m| m.played).sum();
        let listened: u32 = ms.values().map(|m| m.listened).sum();
        let months = if ms.len() == 1 { "1 month".to_string() } else { format!("{} months", ms.len()) };
        format!(
            "Stats · {months} · {:.1} h watched · {:.1} h read · {:.1} h listened · {:.1} h played",
            f64::from(minutes) / 60.0,
            read / 60.0,
            f64::from(listened) / 60.0,
            f64::from(played) / 60.0
        )
    }

    fn render(&mut self, frame: &mut Frame, area: Rect, state: &AppState) {
        let events = events(state);
        let selected_month = state
            .selected
            .as_deref()
            .and_then(|k| events.iter().find(|e| e.row.item.key() == k))
            .map(|e| month_of(e.day));
        let ms = months(&events);
        let at = selected_month.and_then(|m| ms.keys().position(|k| k.0 == m)).unwrap_or(0);
        let height = usize::from(area.height.saturating_sub(1));
        self.offset = flowmap::scroll::offset(self.offset, at, ms.len(), height);
        let rows = ms.iter().enumerate().skip(self.offset).take(height).map(|(i, (std::cmp::Reverse(month), m))| {
            let row = TableRow::new(vec![
                Cell::from(month.format("%b %Y").to_string()),
                Cell::from(finished(m)),
                Cell::from(Span::styled(dropped(m), theme::bad())),
                Cell::from(count(m.pages)),
                Cell::from(count(m.episodes)),
                Cell::from(hours(f64::from(m.minutes))),
                Cell::from(hours(m.read)),
                Cell::from(hours(f64::from(m.listened))),
                Cell::from(hours(f64::from(m.played))),
                Cell::from(Span::styled(top_feelings(m), theme::warn())),
            ]);
            if Some(*month) == selected_month && i == at { row.style(theme::range()) } else { row }
        });
        let header = TableRow::new(["month", "finished", "dropped", "pages", "eps", "watch h", "read h", "listen h", "play h", "felt most"])
            .style(theme::dim().add_modifier(Modifier::BOLD));
        let widths = [
            Constraint::Length(8),
            Constraint::Fill(2),
            Constraint::Fill(1),
            Constraint::Length(5),
            Constraint::Length(4),
            Constraint::Length(7),
            Constraint::Length(6),
            Constraint::Length(8),
            Constraint::Length(6),
            Constraint::Fill(2),
        ];
        if ms.is_empty() {
            frame.render_widget(ratatui::text::Line::styled("Nothing finished yet.", theme::dim()), area);
            return;
        }
        frame.render_widget(Table::new(rows, widths).header(header), area);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn top_feelings_are_most_logged_first_then_alphabetical() {
        let m = Month {
            feelings: [("tense", 2), ("moved", 3), ("curious", 2), ("bored", 1)].map(|(f, n)| (f.to_string(), n)).into(),
            ..Month::default()
        };
        assert_eq!(top_feelings(&m), "moved 3 · curious 2 · tense 2");
        assert_eq!(count(0), "–");
    }
}

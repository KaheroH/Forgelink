use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Cell, Paragraph, Row as TableRow, Table, TableState, Wrap},
};

use super::{Hint, Pane, TABLE_HINTS, ago, header, table_key, table_scroll};
use crate::app::AppState;
use crate::keys::Action;
use crate::model::Epic;
use crate::sort::{EpicRow, EpicSort, Sort};
use crate::ui::{Command, theme};

/// Epics have their own selection and sort, separate from the items list: moving through epics
/// shouldn't change which item the detail pane shows. Enter narrows the items list instead.
#[derive(Default)]
pub struct Epics {
    /// URL of the selected epic, so the selection survives refreshes that reorder the list.
    selected: Option<String>,
    table: TableState,
    /// `None` until changed, meaning "whatever the config says".
    sort: Option<Sort<EpicSort>>,
    headers: Option<bool>,
}

const BAR: usize = 8;

/// `▰▰▰▱▱▱▱▱ 3/8`
fn progress(epic: &Epic) -> Span<'static> {
    match epic.progress {
        None => Span::styled("?", theme::dim()),
        Some((_, 0)) => Span::styled("no issues", theme::dim()),
        Some((closed, total)) => {
            let filled = closed * BAR / total;
            let style = if closed == total {
                theme::good()
            } else {
                Style::new()
            };
            Span::styled(
                format!(
                    "{}{} {closed}/{total}",
                    "▰".repeat(filled),
                    "▱".repeat(BAR - filled)
                ),
                style,
            )
        }
    }
}

fn due(epic: &Epic) -> Span<'static> {
    let Some(date) = epic.due_date else {
        return Span::raw("");
    };
    let style = if epic.state == "open" {
        theme::due(date)
    } else {
        theme::dim()
    };
    Span::styled(date.format("%d %b %y").to_string(), style)
}

/// `&3024` – the group is in the info line, and the title needs the room more.
fn short(epic: &Epic) -> String {
    epic.reference
        .rfind('&')
        .map_or(epic.reference.clone(), |i| epic.reference[i..].to_string())
}

impl Epics {
    fn sort(&self, state: &AppState) -> Sort<EpicSort> {
        self.sort.unwrap_or(state.epics_sort)
    }

    fn position(&self, epics: &[EpicRow]) -> usize {
        self.selected
            .as_deref()
            .and_then(|url| epics.iter().position(|e| e.epic.url == url))
            .unwrap_or(0)
    }
}

impl Pane for Epics {
    fn title(&self, state: &AppState) -> String {
        let sort = self.sort(state);
        let n = state.epics(sort).len();
        let narrowed = match &state.epic_filter {
            Some(_) => " · items narrowed, Enter again to undo",
            None => "",
        };
        format!("Epics ({n}) · {}{narrowed}", sort.describe())
    }

    fn render(&mut self, frame: &mut Frame, area: Rect, state: &AppState) {
        let errors: Vec<Line> = state
            .forges
            .iter()
            .filter_map(|f| f.epic_error.as_ref().map(|e| (f, e)))
            .map(|(f, e)| Line::styled(format!("{}: {e}", f.name), theme::bad()))
            .collect();
        let sort = self.sort(state);
        let epics = state.epics(sort);
        if epics.is_empty() {
            let mut lines = errors;
            lines.push(Line::styled(
                if state.loading() {
                    "Loading…"
                } else {
                    "No epics: none of your issues are in one, and you opened none."
                },
                theme::dim(),
            ));
            frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
            return;
        }

        let at = self.position(&epics);
        let epic = epics[at].epic;
        self.selected = Some(epic.url.clone());

        // The selected epic's particulars go underneath, when there's room for them.
        let [list, info] = if area.height > 12 {
            Layout::vertical([Constraint::Fill(1), Constraint::Length(5)]).areas(area)
        } else {
            [area, Rect::default()]
        };

        let show_priority =
            sort.key == EpicSort::Priority || epics.iter().any(|e| e.priority.is_some());
        let show_updated = sort.key == EpicSort::Updated;
        let ref_width = epics
            .iter()
            .map(|e| short(e.epic).chars().count())
            .max()
            .unwrap_or(5)
            .min(12) as u16;
        let mut columns = vec![("", None), ("epic", None), ("title", None)];
        let mut widths = vec![
            Constraint::Length(1),
            Constraint::Length(ref_width),
            Constraint::Fill(1),
        ];
        if show_priority {
            columns.push(("prio", Some(EpicSort::Priority)));
            widths.push(Constraint::Length(8));
        }
        columns.extend([
            ("progress", Some(EpicSort::Progress)),
            ("due", Some(EpicSort::Due)),
            ("yours", Some(EpicSort::Yours)),
        ]);
        widths.extend([
            Constraint::Length(BAR as u16 + 8),
            Constraint::Length(9),
            Constraint::Length(8),
        ]);
        if show_updated {
            columns.push(("updated", Some(EpicSort::Updated)));
            widths.push(Constraint::Length(9));
        }

        let rows = epics.iter().map(|row| {
            let e = row.epic;
            let marker = if state.epic_filter.as_deref() == Some(&e.url) {
                Span::styled("▶", theme::focus())
            } else {
                Span::raw(" ")
            };
            let yours = match row.yours {
                0 if e.authored => Span::styled("opened", theme::dim()),
                0 => Span::raw(""),
                n => Span::styled(format!("{n} yours"), theme::accent()),
            };
            let title_style = if e.state == "open" {
                Style::new()
            } else {
                theme::dim()
            };
            let mut cells = vec![
                Cell::from(marker),
                Cell::from(Span::styled(short(e), theme::dim())),
                Cell::from(Span::styled(e.title.clone(), title_style)),
            ];
            if show_priority {
                let p = row.priority.as_ref();
                cells.push(Cell::from(Span::styled(
                    p.map_or(String::new(), |p| p.label.clone()),
                    p.map_or(theme::dim(), |p| theme::priority(p.rank)),
                )));
            }
            cells.extend([
                Cell::from(progress(e)),
                Cell::from(due(e)),
                Cell::from(yours),
            ]);
            if show_updated {
                cells.push(Cell::from(Span::styled(ago(e.updated_at), theme::dim())));
            }
            TableRow::new(cells)
        });
        self.table.select(Some(at));
        let headers = self.headers.unwrap_or(state.headers);
        let mut table = Table::new(rows, widths)
            .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED));
        if headers {
            table = table.header(header(&columns, sort));
        }

        let [errors_area, list] =
            Layout::vertical([Constraint::Length(errors.len() as u16), Constraint::Fill(1)])
                .areas(list);
        table_scroll(&mut self.table, epics.len(), list.height, headers);
        frame.render_widget(Paragraph::new(errors), errors_area);
        frame.render_stateful_widget(table, list, &mut self.table);

        if info.height > 0 {
            let dates = match (epic.start_date, epic.due_date) {
                (None, None) => "no dates".to_string(),
                (start, due) => format!(
                    "{} → {}",
                    start.map_or("?".into(), |d| d.format("%d %b %Y").to_string()),
                    due.map_or("?".into(), |d| d.format("%d %b %Y").to_string()),
                ),
            };
            let mut lines = vec![
                Line::default(),
                Line::from(vec![
                    Span::raw(format!("{} ", epic.reference)),
                    Span::styled(epic.url.clone(), theme::dim()),
                ]),
                Line::from(vec![
                    Span::styled(
                        format!("{} · {} · by {} · ", epic.forge, epic.state, epic.author),
                        theme::dim(),
                    ),
                    Span::raw(dates),
                ]),
            ];
            if !epic.labels.is_empty() {
                lines.push(Line::styled(epic.labels.join(", "), theme::dim()));
            }
            frame.render_widget(Paragraph::new(lines), info);
        }
    }

    fn handle(&mut self, action: Action, state: &AppState) -> Option<Command> {
        if let Some(k) = table_key(action) {
            match k.apply(self.sort(state)) {
                Some(sort) => self.sort = Some(sort),
                None => self.headers = Some(!self.headers.unwrap_or(state.headers)),
            }
            return Some(Command::Redraw);
        }
        let epics = state.epics(self.sort(state));
        if epics.is_empty() {
            return None;
        }
        let at = self.position(&epics);
        let last = epics.len() - 1;
        let to = match action {
            Action::Down => (at + 1).min(last),
            Action::Up => at.saturating_sub(1),
            Action::PageDown => (at + 10).min(last),
            Action::PageUp => at.saturating_sub(10),
            Action::Top => 0,
            Action::Bottom => last,
            Action::Open => return Some(Command::OpenUrl(epics[at].epic.url.clone())),
            Action::Select => {
                let url = &epics[at].epic.url;
                let on = state.epic_filter.as_deref() == Some(url);
                return Some(Command::FilterEpic((!on).then(|| url.clone())));
            }
            _ => return None,
        };
        self.selected = Some(epics[to].epic.url.clone());
        Some(Command::Redraw)
    }

    fn hints(&self) -> &'static [Hint] {
        &[
            (&[Action::Select], "narrow items"),
            (&[Action::Open], "open epic"),
            (&[Action::ClearFilters], "clear"),
            TABLE_HINTS[0],
            TABLE_HINTS[1],
        ]
    }
}

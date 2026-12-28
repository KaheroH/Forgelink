use ratatui::{
    Frame,
    layout::{Constraint, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Cell, Row as TableRow, Table, TableState},
};

use super::{Hint, Pane, TABLE_HINTS, ago, header, table_key, table_scroll};
use crate::app::{AppState, Deferred};
use crate::keys::Action;
use crate::plan::{self, Progress};
use crate::sort::ItemSort;
use crate::ui::{Command, theme};

#[derive(Default)]
pub struct Items {
    table: TableState,
    /// `None` until toggled, meaning "whatever the config says".
    headers: Option<bool>,
}

impl Pane for Items {
    fn order(&self, state: &AppState) -> Vec<String> {
        state.visible().iter().map(|r| r.item.key().to_string()).collect()
    }

    fn title(&self, state: &AppState) -> String {
        let shown = state.visible().len();
        let mut title = match state.filter.as_str() {
            "" if state.epic_filter.is_none() && state.area_filter.is_none() => {
                format!("Items ({shown})")
            }
            "" => format!("Items ({shown}/{})", state.rows.len()),
            f => format!("Items ({shown}/{}) /{f}", state.rows.len()),
        };
        if let Some(url) = &state.epic_filter {
            let epic = state
                .epic_by_url(url)
                .map_or(url.as_str(), |e| &e.reference);
            title.push_str(&format!(" in {epic}"));
        }
        if let Some(area) = &state.area_filter {
            title.push_str(&format!(" in {area}"));
        }
        let key = state.keys.label(Action::ToggleChunks);
        match state.folded_chunks() {
            0 => {}
            _ if state.show_chunks => {
                title.push_str(&format!(" · chunks listed, {key} folds them"))
            }
            n => title.push_str(&format!(" · {n} chunks folded, {key} lists them")),
        }
        let deferred = match state.deferred_counts() {
            (0, 0) => None,
            (w, 0) => Some(format!("{w} waiting")),
            (0, r) => Some(format!("{r} reviewed")),
            (w, r) => Some(format!("{w} waiting, {r} reviewed")),
        };
        let key = state.keys.label(Action::ToggleWaiting);
        match deferred {
            None => {}
            Some(d) if state.show_deferred => title.push_str(&format!(" · {d} shown")),
            Some(d) => title.push_str(&format!(" · {d}, {key} shows")),
        }
        let hidden: Vec<&str> = state
            .saved
            .hidden_forges
            .iter()
            .chain(&state.saved.hidden_areas)
            .map(String::as_str)
            .collect();
        if !hidden.is_empty() {
            title.push_str(&format!(" · {} hidden", hidden.join(", ")));
        }
        let by_type = if state.by_type { "by type, then " } else { "" };
        title.push_str(&format!(" · {by_type}{}", state.items_sort.describe()));
        title
    }

    fn render(&mut self, frame: &mut Frame, area: Rect, state: &AppState) {
        let visible = state.visible();
        if visible.is_empty() {
            let text = if state.loading() {
                "Loading…"
            } else {
                "Nothing here. r refreshes, / filters."
            };
            frame.render_widget(Line::styled(text, theme::dim()), area);
            return;
        }

        // Optional columns show up when something in them is worth seeing, or when they are
        // what the list is sorted by.
        let sort = state.items_sort;
        let show_priority =
            sort.key == ItemSort::Priority || visible.iter().any(|r| r.priority.is_some());
        let show_due =
            sort.key == ItemSort::Due || visible.iter().any(|r| r.item.due_date.is_some());
        let show_updated = sort.key == ItemSort::Updated;
        let progress = plan::progress(&state.rows);
        // On a narrow pane (a phone), titles keep the room: chunks stay in the detail pane
        // instead.
        let narrow = area.width < 80;
        let show_chunks = !narrow && visible.iter().any(|r| progress.contains_key(r.item.key()));
        let area_progress: Vec<Option<String>> = visible
            .iter()
            .map(|r| state.area_progress(&r.item))
            .collect();
        let progress_width = area_progress
            .iter()
            .flatten()
            .map(|p| p.chars().count())
            .max()
            .map(|w| w.max("progress".len()).min(24) as u16);

        let ref_width = visible
            .iter()
            .map(|r| r.item.reference.chars().count())
            .max()
            .unwrap_or(8)
            .min(24) as u16;
        let mut columns = vec![("", None), ("", None), ("ref", Some(ItemSort::Project))];
        let mut widths = vec![
            Constraint::Length(1),
            Constraint::Length(3),
            Constraint::Length(ref_width),
        ];
        columns.push(("title", None));
        widths.push(Constraint::Fill(3));
        if show_chunks {
            columns.push(("chunks", None));
            widths.push(Constraint::Length(16));
        }
        if let Some(width) = progress_width {
            columns.push(("progress", None));
            widths.push(Constraint::Length(width));
        }
        if show_priority {
            columns.push(("prio", Some(ItemSort::Priority)));
            widths.push(Constraint::Length(8));
        }
        if show_due {
            columns.push(("due", Some(ItemSort::Due)));
            widths.push(Constraint::Length(9));
        }
        if show_updated {
            columns.push(("updated", Some(ItemSort::Updated)));
            widths.push(Constraint::Length(9));
        }

        let today = chrono::Local::now().date_naive();
        // A `V` range: the visible rows between its anchor and the selection.
        let at = |k: Option<&str>| k.and_then(|k| visible.iter().position(|r| r.item.key() == k));
        let range = match (at(state.visual.as_deref()), at(state.selected.as_deref())) {
            (Some(a), Some(b)) => Some(a.min(b)..=a.max(b)),
            _ => None,
        };
        let rows = visible
            .iter()
            .zip(&area_progress)
            .enumerate()
            .map(|(i, (row, area_progress))| {
                let in_range = range.as_ref().is_some_and(|r| r.contains(&i));
                let item = &row.item;
                let marker = if state.is_tracking(item) {
                    Span::styled("⏱", theme::tracking())
                } else if item.planning.started.is_some() {
                    Span::styled("▶", theme::accent())
                } else {
                    match state.deferred(item, today) {
                        Some(Deferred::Waiting) => Span::styled("◌", theme::dim()),
                        Some(Deferred::Reviewed(_)) => Span::styled("✓", theme::dim()),
                        None => Span::raw(" "),
                    }
                };
                let mut cells = vec![
                    Cell::from(marker),
                    Cell::from(Span::styled(item.kind.badge(), theme::kind(item.kind))),
                    Cell::from(Span::styled(item.reference.clone(), theme::dim())),
                    Cell::from(item.title.clone()),
                ];
                if show_chunks {
                    cells.push(match progress.get(item.key()) {
                        Some(p) => chunks_cell(p),
                        None => Cell::from(""),
                    });
                }
                if progress_width.is_some() {
                    cells.push(Cell::from(area_progress.clone().unwrap_or_default()));
                }
                if show_priority {
                    let p = row.priority.as_ref();
                    cells.push(Cell::from(Span::styled(
                        p.map_or(String::new(), |p| p.label.clone()),
                        p.map_or(theme::dim(), |p| theme::priority(p.rank)),
                    )));
                }
                if show_due {
                    cells.push(Cell::from(Span::styled(
                        item.due_date
                            .map_or(String::new(), |d| d.format("%d %b %y").to_string()),
                        item.due_date.map_or(theme::dim(), theme::due),
                    )));
                }
                if show_updated {
                    cells.push(Cell::from(Span::styled(ago(item.updated_at), theme::dim())));
                }
                let row = TableRow::new(cells);
                if in_range { row.style(theme::range()) } else { row }
            });

        let selected = state
            .selected
            .as_deref()
            .and_then(|k| visible.iter().position(|r| r.item.key() == k));
        self.table.select(selected);
        let headers = self.headers.unwrap_or(state.headers);
        table_scroll(&mut self.table, visible.len(), area.height, headers);

        let mut table = Table::new(rows, widths)
            .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED));
        if headers {
            table = table.header(header(&columns, sort));
        }
        frame.render_stateful_widget(table, area, &mut self.table);
    }

    fn handle(&mut self, action: Action, state: &AppState) -> Option<Command> {
        if action == Action::GroupByType {
            return Some(Command::ToggleByType);
        }
        if let Some(k) = table_key(action) {
            return Some(match k.apply(state.items_sort) {
                Some(sort) => Command::SortItems(sort),
                None => {
                    self.headers = Some(!self.headers.unwrap_or(state.headers));
                    Command::Redraw
                }
            });
        }
        Some(Command::Select(match action {
            Action::Down => 1,
            Action::Up => -1,
            Action::PageDown => 10,
            Action::PageUp => -10,
            Action::Top => isize::MIN,
            Action::Bottom => isize::MAX,
            _ => return None,
        }))
    }

    fn hints(&self) -> &'static [Hint] {
        &[
            (&[Action::Track], "track"),
            (&[Action::StartWork], "start"),
            (&[Action::Annotate], "note"),
            (&[Action::Open], "open"),
            (&[Action::Comment], "comment"),
            (&[Action::MarkDone], "done"),
            (&[Action::Review], "reviewed"),
            (&[Action::GroupByType], "by type"),
            (&[Action::ToggleChunks], "chunks"),
            (&[Action::PlanFromProject], "plan subs"),
            TABLE_HINTS[0],
            TABLE_HINTS[1],
        ]
    }
}

/// `2/5 · Wed 16`: chunks done of all, and the next day one is planned for. Open chunks with
/// no day show as a warning, since nothing will happen to them on their own.
fn chunks_cell(p: &Progress) -> Cell<'static> {
    let count = format!("{}/{}", p.done, p.total);
    match p.next {
        _ if p.done == p.total => Cell::from(Span::styled(format!("{count} ✓"), theme::good())),
        Some(day) => Cell::from(Span::styled(
            format!("{count} · {}", day.format("%a %d")),
            theme::dim(),
        )),
        None => Cell::from(Span::styled(format!("{count} · unplanned"), theme::warn())),
    }
}

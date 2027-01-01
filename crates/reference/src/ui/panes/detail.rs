use chrono::Local;
use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Paragraph, Wrap},
};

use super::{Pane, ago, hm, scroll_key};
use crate::app::{AppState, Deferred, Row};
use crate::config::TimeMode;
use crate::keys::Action;
use crate::model::{Comment, MergeState, PipelineState, Role, WorkItem};
use crate::plan::editor::{chunk_text, format_estimate};
use crate::ui::{Command, theme};

#[derive(Default)]
pub struct Detail {
    scroll: u16,
    /// Reset scrolling when the selection changes.
    last: Option<String>,
}

fn field<'a>(name: &'a str, value: impl Into<Span<'a>>) -> Line<'a> {
    Line::from(vec![
        Span::styled(format!("{name:<10}"), theme::dim()),
        value.into(),
    ])
}

/// Lines of a comment body worth showing: blank lines go, long comments are cut short.
const BODY_LINES: usize = 6;

fn comment_lines(c: &Comment) -> Vec<Line<'static>> {
    let mut lines = vec![Line::from(vec![
        Span::styled(c.author.clone(), theme::accent()),
        Span::styled(format!(" · {}", ago(c.created_at)), theme::dim()),
    ])];
    let body: Vec<&str> = c
        .body
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .collect();
    for l in body.iter().take(BODY_LINES) {
        lines.push(Line::raw(format!("  {l}")));
    }
    if body.len() > BODY_LINES {
        lines.push(Line::styled(
            format!("  … {} more lines", body.len() - BODY_LINES),
            theme::dim(),
        ));
    }
    lines
}

fn day(d: chrono::NaiveDate) -> String {
    d.format("%a %d %b").to_string()
}

/// For a task: its issue, the day it's planned for, its estimate, and the deadline it has to
/// beat – its own `due` or its issue's, whichever is sooner.
fn planning_lines(row: &Row, state: &AppState) -> Vec<Line<'static>> {
    let item = &row.item;
    let mut lines = vec![];
    let parent = item
        .planning
        .parent
        .as_deref()
        .map(|url| (url, state.rows.iter().find(|r| r.item.key() == url)));
    match parent {
        Some((_, Some(p))) => lines.push(field(
            "chunk of",
            format!("{} {}", p.item.reference, p.item.title),
        )),
        Some((url, None)) => lines.push(field(
            "chunk of",
            Span::styled(format!("{url} (not on your list)"), theme::dim()),
        )),
        None => {}
    }
    if let Some(done) = item.planning.completed {
        lines.push(field("finished", Span::styled(day(done), theme::good())));
    } else if let Some(scheduled) = item.planning.scheduled {
        lines.push(field("do on", day(scheduled)));
    }
    if let Some(started) = item.planning.started {
        let tracking = if state.is_tracking(item) { ", tracking now" } else { "" };
        lines.push(field("started", Span::styled(format!("{}{tracking}", day(started)), theme::accent())));
    }
    if let Some(estimate) = item.planning.estimate {
        lines.push(field("estimate", format_estimate(estimate)));
    }
    let tend = &item.planning.tend;
    if tend.is_tend() {
        if let Some(ty) = &tend.ty {
            let app = state.registry.types.get(ty).map(|t| t.app.as_str()).unwrap_or("not in the registry");
            lines.push(field("type", format!("{ty} ({app})")));
        }
        if let Some(stage) = tend.stage {
            let phase = tend
                .phase(item.is_done())
                .filter(|_| tend.ty.is_some())
                .map(|p| tend::lifecycle::Group::of(p, state.entry_started(item)).label())
                .filter(|label| *label != stage.as_str())
                .map(|label| format!(" ({label})"))
                .unwrap_or_default();
            lines.push(field("stage", format!("{stage}{phase}")));
        }
        if tend.acted {
            lines.push(field("acted", "yes"));
        }
        if let Some(prev) = &tend.previous {
            let when = state.rows.iter().find(|r| r.item.key() == prev).and_then(|r| r.item.planning.completed.map(|d| format!(", finished {d}")));
            lines.push(field("again of", format!("{prev}{}", when.unwrap_or_default())));
        }
        if let Some(st) = tend.state {
            lines.push(field("action", st.to_string()));
        }
        if !tend.status.is_empty() {
            lines.push(field("status", tend.status.clone()));
        }
        if !tend.reference.is_empty() {
            lines.push(field("ref", tend.reference.clone()));
        }
        if !tend.file.is_empty() {
            lines.push(field("file", tend.file.clone()));
        }
    }
    // A chunk of a book or series has no tend type of its own, so these sit outside the block.
    if let Some((from, to)) = tend.span {
        let unit = item
            .planning
            .parent
            .as_deref()
            .and_then(|p| state.rows.iter().find(|r| r.item.key() == p))
            .and_then(|p| crate::app::split_of(state, &p.item));
        let span = unit.map_or_else(|| format!("{from}–{to}"), |u| u.span(from, to));
        lines.push(field("covers", span));
    }
    if let Some(days) = tend.days.as_deref().filter(|_| tend.span.is_none()) {
        lines.push(field("session", format!("open, rolls {}", days.replace(',', ", "))));
    }
    if let Some(minutes) = tend.minutes {
        lines.push(field("took", crate::app::fmt_minutes(f64::from(minutes)).trim_start_matches('~').to_string()));
    }
    if !tend.feelings.is_empty() {
        lines.push(field("felt", Span::styled(tend.feelings.join(", "), theme::warn())));
    }
    if let Some((minutes, basis)) = crate::app::time_left(state, item) {
        lines.push(field("left", format!("{} {basis}", crate::app::fmt_minutes(minutes))));
    }
    let area = item.area();
    if area != crate::area::CODING {
        lines.push(field("area", area.to_string()));
    }
    for key in crate::fields::keys_for(area, crate::app::split_of(state, item)) {
        if let Some(value) = item.planning.fields.get(key.name) {
            lines.push(field(key.label, key.display(&value)));
        }
    }
    // The synopsis a tend action stored (Radarr's, Sonarr's), wrapped under the fields.
    if !item.planning.tend.overview.is_empty() {
        lines.push(Line::default());
        lines.push(Line::raw(item.planning.tend.overview.clone()));
    }
    if area == "cooking" && item.planning.parent.is_none() && item.task_uuid().is_some() {
        let (count, last) = crate::fields::attempts(&state.rows, item.key());
        lines.push(field(
            "attempts",
            crate::fields::cooking_progress(count, last),
        ));
    }
    let parent_due = parent.and_then(|(_, p)| p).and_then(|p| p.item.due_date);
    if let Some(deadline) = parent_due.filter(|d| item.due_date.is_none_or(|own| *d < own)) {
        lines.push(field(
            "deadline",
            format!("{} (the issue's)", day(deadline)),
        ));
    }
    let deadline = [item.due_date, parent_due].into_iter().flatten().min();
    if let (Some(on), Some(deadline), false) = (item.do_date(), deadline, item.is_done())
        && on > deadline
    {
        lines.push(field(
            "",
            Span::styled(
                match (on - deadline).num_days() {
                    1 => "planned the day after its deadline".to_string(),
                    n => format!("planned {n} days after its deadline"),
                },
                theme::bad(),
            ),
        ));
    }
    lines
}

/// For an issue or MR: its chunks, open ones by day, then the finished ones.
/// `item`'s links, numbered: the popup opens them by number.
pub(crate) fn link_lines(item: &WorkItem) -> Vec<Line<'static>> {
    if item.planning.links.is_empty() {
        return vec![];
    }
    let mut lines = vec![
        Line::default(),
        Line::styled("Links", Style::new().add_modifier(Modifier::BOLD)),
    ];
    for (i, link) in item.planning.links.iter().enumerate() {
        let mut spans = vec![
            Span::styled(format!("  {} ", i + 1), theme::key()),
            Span::raw(link.label().to_string()),
        ];
        if link.title.is_some() {
            spans.push(Span::styled(format!("  {}", link.url), theme::dim()));
        }
        lines.push(Line::from(spans));
    }
    lines
}

/// `item`'s chunks: open ones by day, then unplanned, then finished. `current` gets a marker.
pub(crate) fn chunk_lines(
    item: &WorkItem,
    state: &AppState,
    current: Option<&str>,
) -> Vec<Line<'static>> {
    let mut chunks: Vec<&WorkItem> = state
        .rows
        .iter()
        .map(|r| &r.item)
        .filter(|c| c.planning.parent.as_deref() == Some(item.url.as_str()))
        .collect();
    if chunks.is_empty() {
        return vec![];
    }
    chunks.sort_by_key(|c| (c.is_done(), c.do_date().is_none(), c.do_date()));
    let done = chunks.iter().filter(|c| c.is_done()).count();
    let mut lines = vec![
        Line::default(),
        Line::styled(
            format!("Chunks ({done}/{})", chunks.len()),
            Style::new().add_modifier(Modifier::BOLD),
        ),
    ];
    for c in chunks {
        let this_one = current == Some(c.key());
        let text = chunk_text(&item.reference, &c.title).to_string();
        let estimate = c
            .planning
            .estimate
            .map_or(String::new(), |e| format!(" ~{}", format_estimate(e)));
        let line = if c.is_done() {
            Line::styled(format!("  ✓          {text}{estimate}"), theme::dim())
        } else {
            let when = c.do_date().map_or("unplanned".to_string(), day);
            let style = if c.do_date().is_some() {
                Style::new()
            } else {
                theme::warn()
            };
            Line::from(vec![
                Span::styled(format!("  {when:<11}"), style),
                Span::raw(text),
                Span::styled(estimate, theme::dim()),
            ])
        };
        let line = match this_one {
            true => line.patch_style(theme::accent()),
            false => line,
        };
        lines.push(line);
    }
    lines
}

impl Pane for Detail {
    fn title(&self, _state: &AppState) -> String {
        "Detail".into()
    }

    fn render(&mut self, frame: &mut Frame, area: Rect, state: &AppState) {
        let Some(row) = state.selected_row() else {
            frame.render_widget(Line::styled("Nothing selected", theme::dim()), area);
            return;
        };
        if self.last.as_deref() != Some(row.item.key()) {
            self.last = Some(row.item.key().to_string());
            self.scroll = 0;
        }
        let item = &row.item;

        let mut lines = vec![
            Line::styled(
                item.title.clone(),
                Style::new().add_modifier(Modifier::BOLD),
            ),
            Line::from(vec![
                Span::styled(item.kind.badge(), theme::kind(item.kind)),
                Span::raw(format!(
                    " {} · {} · {}",
                    item.reference, item.project, item.forge
                )),
            ]),
            Line::styled(item.url.clone(), theme::dim()),
            Line::default(),
            field("state", item.state.clone()),
        ];
        if !item.author.is_empty() {
            lines.push(field("author", item.author.clone()));
        }
        lines.push(field("updated", ago(item.updated_at)));
        if !item.roles.is_empty() {
            let roles: Vec<&str> = item
                .roles
                .iter()
                .map(|r| match r {
                    Role::Author => "author",
                    Role::Assignee => "assignee",
                    Role::Reviewer => "reviewer",
                })
                .collect();
            lines.push(field("you are", roles.join(", ")));
        }
        if let Some(p) = &row.priority {
            lines.push(field("priority", p.label.clone()));
        }
        if let Some(start) = item.start_date {
            let style = if start > Local::now().date_naive() {
                theme::warn()
            } else {
                Style::new()
            };
            lines.push(field(
                "starts",
                Span::styled(start.format("%a %d %b %Y").to_string(), style),
            ));
        }
        if let Some(due) = item.due_date {
            lines.push(field("due", due.format("%a %d %b %Y").to_string()));
        }
        if let Some(start) = item.planning.project_start {
            // The Project's Start date: where P puts it on the plan.
            lines.push(field("planned", start.format("%a %d %b %Y").to_string()));
        }
        lines.extend(planning_lines(row, state));
        lines.extend(link_lines(item));
        if !item.labels.is_empty() {
            lines.push(field("labels", item.labels.join(", ")));
        }
        if let Some(url) = &item.epic {
            let epic = match state.epic_by_url(url) {
                Some(e) => format!("{} {}", e.reference, e.title),
                None => url.clone(),
            };
            lines.push(field("epic", epic));
        }

        lines.extend(chunk_lines(item, state, None));

        if let Some(mr) = &item.mr {
            lines.push(Line::default());
            if !mr.source_branch.is_empty() {
                lines.push(field("branch", mr.source_branch.clone()));
            }
            if mr.draft {
                lines.push(field("draft", Span::styled("yes", theme::warn())));
            }
            if let Some(p) = &mr.pipeline {
                let style = match p {
                    PipelineState::Success => theme::good(),
                    PipelineState::Failed => theme::bad(),
                    _ => theme::warn(),
                };
                lines.push(field(
                    "pipeline",
                    Span::styled(p.label().to_string(), style),
                ));
            }
            let merge = match &mr.merge {
                MergeState::Mergeable => Span::styled("mergeable", theme::good()),
                MergeState::NeedsRebase => Span::styled("needs rebase", theme::warn()),
                MergeState::Checking => Span::styled("checking", theme::dim()),
                MergeState::Blocked(why) => Span::styled(why.replace('_', " "), theme::warn()),
                MergeState::Unknown => Span::styled("unknown", theme::dim()),
            };
            lines.push(field("merge", merge));
            let approvals = match (mr.approved_by.is_empty(), mr.approvals_left) {
                (true, Some(n)) if n > 0 => format!("none, {n} needed"),
                (true, _) => "none".to_string(),
                (false, Some(n)) if n > 0 => {
                    format!("{} ({n} more needed)", mr.approved_by.join(", "))
                }
                (false, _) => mr.approved_by.join(", "),
            };
            lines.push(field("approved", approvals));
            if mr.conflicts {
                lines.push(field("conflicts", Span::styled("yes", theme::bad())));
            }
            if mr.unresolved_threads {
                lines.push(field("threads", Span::styled("unresolved", theme::warn())));
            }
            if mr.changes_requested {
                lines.push(field(
                    "review",
                    Span::styled("changes requested", theme::bad()),
                ));
            }
        }

        lines.push(Line::default());
        if state.time_mode != TimeMode::Off {
            let mut time = vec![
                Span::styled(format!("{:<10}", "time"), theme::dim()),
                Span::raw(format!("{} today", hm(state.tracking.today_for(item)))),
            ];
            if let Some(running) = state
                .tracking
                .running
                .as_ref()
                .filter(|_| state.is_tracking(item))
            {
                time.push(Span::styled(
                    format!("  ⏱ running {}", hm(running.duration())),
                    theme::tracking(),
                ));
            }
            lines.push(Line::from(time));
        }
        if let Some(Deferred::Reviewed(until)) = state.deferred(item, Local::now().date_naive()) {
            lines.push(field(
                "reviewed",
                Span::styled(
                    format!("hidden until {}", until.format("%a %d %b")),
                    theme::dim(),
                ),
            ));
        }

        lines.push(Line::default());
        lines.push(Line::styled(
            "Comments",
            Style::new().add_modifier(Modifier::BOLD),
        ));
        match state.comments.get(item.key()).map(|c| &c.result) {
            None => lines.push(Line::styled("  loading…", theme::dim())),
            Some(Err(e)) => lines.push(Line::styled(format!("  {e}"), theme::bad())),
            Some(Ok(comments)) if comments.is_empty() => {
                lines.push(Line::styled("  none", theme::dim()))
            }
            Some(Ok(comments)) => {
                // Newest at the bottom, like the web UI, so scroll down to catch up.
                for c in comments {
                    lines.extend(comment_lines(c));
                    lines.push(Line::default());
                }
                lines.pop();
            }
        }

        let para = Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .scroll((self.scroll, 0));
        frame.render_widget(para, area);
    }

    fn handle(&mut self, action: Action, _state: &AppState) -> Option<Command> {
        scroll_key(action, &mut self.scroll).then_some(Command::Redraw)
    }
}

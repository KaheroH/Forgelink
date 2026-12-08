use chrono::Local;
use ratatui::{
    Frame,
    crossterm::event::KeyEvent,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Paragraph, Wrap},
};

use super::{Pane, ago, hm, scroll_key};
use crate::app::{AppState, Deferred};
use crate::model::{Comment, MergeState, PipelineState, Role};
use crate::ui::{Command, theme};

#[derive(Default)]
pub struct Detail {
    scroll: u16,
    /// Reset scrolling when the selection changes.
    last: Option<String>,
}

fn field<'a>(name: &'a str, value: impl Into<Span<'a>>) -> Line<'a> {
    Line::from(vec![
        Span::styled(format!("{name:<10}"), theme::DIM),
        value.into(),
    ])
}

/// Lines of a comment body worth showing: blank lines go, long comments are cut short.
const BODY_LINES: usize = 6;

fn comment_lines(c: &Comment) -> Vec<Line<'static>> {
    let mut lines = vec![Line::from(vec![
        Span::styled(c.author.clone(), theme::TODO),
        Span::styled(format!(" · {}", ago(c.created_at)), theme::DIM),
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
            theme::DIM,
        ));
    }
    lines
}

impl Pane for Detail {
    fn title(&self, _state: &AppState) -> String {
        "Detail".into()
    }

    fn render(&mut self, frame: &mut Frame, area: Rect, state: &AppState) {
        let Some(row) = state.selected_row() else {
            frame.render_widget(Line::styled("Nothing selected", theme::DIM), area);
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
            Line::styled(item.url.clone(), theme::DIM),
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
                theme::WARN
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
        if let Some(todo) = &item.todo {
            lines.push(field(
                "todo",
                Span::styled(todo.reason.describe(), theme::TODO),
            ));
        }

        if let Some(mr) = &item.mr {
            lines.push(Line::default());
            if !mr.source_branch.is_empty() {
                lines.push(field("branch", mr.source_branch.clone()));
            }
            if mr.draft {
                lines.push(field("draft", Span::styled("yes", theme::WARN)));
            }
            if let Some(p) = &mr.pipeline {
                let style = match p {
                    PipelineState::Success => theme::GOOD,
                    PipelineState::Failed => theme::BAD,
                    _ => theme::WARN,
                };
                lines.push(field(
                    "pipeline",
                    Span::styled(p.label().to_string(), style),
                ));
            }
            let merge = match &mr.merge {
                MergeState::Mergeable => Span::styled("mergeable", theme::GOOD),
                MergeState::NeedsRebase => Span::styled("needs rebase", theme::WARN),
                MergeState::Checking => Span::styled("checking", theme::DIM),
                MergeState::Blocked(why) => Span::styled(why.replace('_', " "), theme::WARN),
                MergeState::Unknown => Span::styled("unknown", theme::DIM),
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
                lines.push(field("conflicts", Span::styled("yes", theme::BAD)));
            }
            if mr.unresolved_threads {
                lines.push(field("threads", Span::styled("unresolved", theme::WARN)));
            }
            if mr.changes_requested {
                lines.push(field(
                    "review",
                    Span::styled("changes requested", theme::BAD),
                ));
            }
        }

        lines.push(Line::default());
        lines.push(Line::styled(
            "Next steps",
            Style::new().add_modifier(Modifier::BOLD),
        ));
        for step in &row.steps {
            let key = step
                .hint
                .key()
                .map(|k| format!(" [{k}]"))
                .unwrap_or_default();
            lines.push(Line::from(vec![
                Span::styled("→ ", theme::urgency(step.urgency)),
                Span::raw(step.label.clone()),
                Span::styled(key, theme::DIM),
            ]));
        }

        lines.push(Line::default());
        let mut time = vec![
            Span::styled(format!("{:<10}", "time"), theme::DIM),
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
                theme::TRACKING,
            ));
        }
        lines.push(Line::from(time));
        if let Some(Deferred::Reviewed(until)) = state.deferred(item, Local::now().date_naive()) {
            lines.push(field(
                "reviewed",
                Span::styled(
                    format!("hidden until {}", until.format("%a %d %b")),
                    theme::DIM,
                ),
            ));
        }

        lines.push(Line::default());
        lines.push(Line::styled(
            "Comments",
            Style::new().add_modifier(Modifier::BOLD),
        ));
        match state.comments.get(item.key()).map(|c| &c.result) {
            None => lines.push(Line::styled("  loading…", theme::DIM)),
            Some(Err(e)) => lines.push(Line::styled(format!("  {e}"), theme::BAD)),
            Some(Ok(comments)) if comments.is_empty() => {
                lines.push(Line::styled("  none", theme::DIM))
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

    fn handle_key(&mut self, key: KeyEvent, _state: &AppState) -> Option<Command> {
        scroll_key(key, &mut self.scroll).then_some(Command::Redraw)
    }
}

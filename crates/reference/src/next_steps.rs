//! Derive "what should I do next" from an item's state.
//!
//! This is a pure function over `WorkItem`, so it is the easiest part of the app to unit test and
//! the most personal: tweak the rules and urgencies to match how you actually work.

use chrono::{Local, Utc};

use crate::model::{ItemKind, MergeState, PipelineState, Role, TodoReason, WorkItem};

/// What pressing the matching key would do for this step, so the detail pane can show the key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hint {
    Open,
    Comment,
    Approve,
    Merge,
    MarkDone,
    Track,
    Wait,
}

impl Hint {
    pub fn key(self) -> Option<&'static str> {
        match self {
            Hint::Open => Some("o"),
            Hint::Comment => Some("c"),
            Hint::Approve => Some("A"),
            Hint::Merge => Some("M"),
            Hint::MarkDone => Some("d"),
            Hint::Track => Some("s"),
            Hint::Wait => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextStep {
    pub label: String,
    pub hint: Hint,
    /// 0–10. The list is sorted by each item's most urgent step.
    pub urgency: u8,
}

fn step(label: impl Into<String>, hint: Hint, urgency: u8) -> NextStep {
    NextStep {
        label: label.into(),
        hint,
        urgency,
    }
}

/// Days after which an assigned issue nags for a status update.
const STALE_DAYS: i64 = 14;

pub fn suggest(item: &WorkItem) -> Vec<NextStep> {
    let mut steps = Vec::new();

    if !item.is_open() {
        if item.todo.is_some() {
            steps.push(step(
                format!("Already {} – clear the TODO", item.state),
                Hint::MarkDone,
                3,
            ));
        }
        return finish(steps);
    }

    if let Some(todo) = &item.todo {
        let approved = item.mr.as_ref().is_some_and(|mr| mr.approved_by_me);
        match &todo.reason {
            TodoReason::ReviewRequested if approved => {
                steps.push(step("Approved already – clear the TODO", Hint::MarkDone, 2))
            }
            TodoReason::ReviewRequested => steps.push(step("Review the changes", Hint::Open, 8)),
            TodoReason::Mentioned | TodoReason::DirectlyAddressed => {
                steps.push(step("Reply to the mention", Hint::Comment, 7))
            }
            TodoReason::BuildFailed => steps.push(step("Fix the failing pipeline", Hint::Open, 9)),
            TodoReason::Unmergeable => steps.push(step("Resolve conflicts", Hint::Open, 8)),
            TodoReason::ApprovalRequired => steps.push(step("Approve or review", Hint::Approve, 7)),
            TodoReason::MarkedByMe => steps.push(step("Follow up on your TODO", Hint::Open, 4)),
            // Assignment is covered by the role rules below.
            TodoReason::Assigned => {}
            TodoReason::Other(_) => steps.push(step("Catch up on new activity", Hint::Open, 3)),
        }
    }

    match (item.kind, &item.mr) {
        (ItemKind::MergeRequest, Some(mr)) if item.is_mine() => {
            let pipeline_ok = matches!(
                mr.pipeline,
                None | Some(PipelineState::Success) | Some(PipelineState::Skipped)
            );
            if mr.draft {
                steps.push(step("Mark ready for review when done", Hint::Open, 4));
            }
            match mr.pipeline {
                Some(PipelineState::Failed) => {
                    steps.push(step("Fix the failing pipeline", Hint::Open, 9))
                }
                Some(PipelineState::Running | PipelineState::Pending) => {
                    steps.push(step("Wait for the pipeline", Hint::Wait, 1))
                }
                Some(PipelineState::Manual) => {
                    steps.push(step("Trigger the manual job", Hint::Open, 6))
                }
                _ => {}
            }
            if mr.conflicts {
                steps.push(step("Resolve merge conflicts", Hint::Open, 8));
            } else if mr.merge == MergeState::NeedsRebase {
                steps.push(step("Rebase onto the target branch", Hint::Open, 7));
            }
            if mr.changes_requested {
                steps.push(step("Address requested changes", Hint::Open, 8));
            }
            if mr.unresolved_threads {
                steps.push(step("Reply to open threads", Hint::Comment, 7));
            }
            let blocked = mr.draft || mr.conflicts || mr.changes_requested || mr.unresolved_threads;
            if !blocked && pipeline_ok {
                if mr.merge == MergeState::Mergeable && mr.approvals_left.unwrap_or(0) == 0 {
                    steps.push(step("Merge it", Hint::Merge, 9));
                } else if let Some(n @ 1..) = mr.approvals_left {
                    steps.push(step(
                        format!("Ping reviewers ({n} approval(s) left)"),
                        Hint::Comment,
                        5,
                    ));
                } else if mr.approved_by.is_empty() {
                    steps.push(step("Waiting on review", Hint::Wait, 2));
                }
            }
        }
        (ItemKind::MergeRequest, Some(mr)) if item.has_role(Role::Reviewer) => {
            if mr.approved_by_me {
                steps.push(step("Approved – waiting on the author", Hint::Wait, 1));
            } else {
                steps.push(step("Review the changes", Hint::Open, 8));
                steps.push(step("Approve when happy", Hint::Approve, 6));
            }
        }
        (ItemKind::Issue, _) if item.has_role(Role::Assignee) => {
            let idle = (Utc::now() - item.updated_at).num_days();
            if idle >= STALE_DAYS {
                steps.push(step(
                    format!("Post a status update (idle {idle}d)"),
                    Hint::Comment,
                    6,
                ));
            }
            steps.push(step("Start work and track time", Hint::Track, 5));
        }
        // No forge to wait on, so the due date is the only signal there is.
        (ItemKind::Task, _) => {
            let days = item
                .due_date
                .map(|d| (d - Local::now().date_naive()).num_days());
            match days {
                Some(d) if d < 0 => steps.push(step(
                    format!("Overdue {}d – finish or reschedule", -d),
                    Hint::MarkDone,
                    8,
                )),
                Some(0) => steps.push(step("Due today", Hint::Track, 7)),
                Some(d) if d <= 3 => steps.push(step(format!("Due in {d}d"), Hint::Track, 6)),
                _ => steps.push(step("Work on it", Hint::Track, 3)),
            }
            steps.push(step("Mark done when finished", Hint::MarkDone, 1));
        }
        _ => {}
    }

    if item.todo.is_some() && !steps.iter().any(|s| s.hint == Hint::MarkDone) {
        steps.push(step("Clear the TODO when handled", Hint::MarkDone, 1));
    }

    finish(steps)
}

fn finish(mut steps: Vec<NextStep>) -> Vec<NextStep> {
    steps.dedup_by(|a, b| a.label == b.label);
    // Stable sort: equal urgencies keep rule order, which reads top-down like a checklist.
    steps.sort_by_key(|s| std::cmp::Reverse(s.urgency));
    if steps.is_empty() {
        steps.push(step("Nothing to do", Hint::Wait, 0));
    }
    steps
}

pub fn urgency(steps: &[NextStep]) -> u8 {
    steps.first().map_or(0, |s| s.urgency)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{MrStatus, TodoInfo, sample};

    fn my_mr(mr: MrStatus) -> WorkItem {
        let mut item = sample("u");
        item.roles = vec![Role::Author];
        item.mr = Some(mr);
        item
    }

    #[test]
    fn overdue_tasks_say_so() {
        let mut item = sample("task:x");
        item.kind = ItemKind::Task;
        item.due_date = Local::now().date_naive().pred_opt();
        let steps = suggest(&item);
        assert_eq!(steps[0].label, "Overdue 1d – finish or reschedule");
        assert_eq!(steps[0].hint, Hint::MarkDone);
    }

    #[test]
    fn failing_pipeline_comes_first() {
        let item = my_mr(MrStatus {
            pipeline: Some(PipelineState::Failed),
            unresolved_threads: true,
            ..Default::default()
        });
        let steps = suggest(&item);
        assert_eq!(steps[0].label, "Fix the failing pipeline");
        assert!(steps.iter().any(|s| s.hint == Hint::Comment));
        assert!(!steps.iter().any(|s| s.hint == Hint::Merge));
    }

    #[test]
    fn clean_approved_mr_is_mergeable() {
        let item = my_mr(MrStatus {
            pipeline: Some(PipelineState::Success),
            merge: MergeState::Mergeable,
            approvals_left: Some(0),
            ..Default::default()
        });
        assert_eq!(suggest(&item)[0].hint, Hint::Merge);
    }

    #[test]
    fn reviewer_who_approved_waits() {
        let mut item = sample("u");
        item.roles = vec![Role::Reviewer];
        item.mr = Some(MrStatus {
            approved_by_me: true,
            ..Default::default()
        });
        item.todo = Some(TodoInfo {
            id: "1".into(),
            reason: TodoReason::ReviewRequested,
        });
        let steps = suggest(&item);
        assert_eq!(steps[0].hint, Hint::MarkDone);
        assert!(steps.iter().any(|s| s.label.starts_with("Approved")));
    }

    #[test]
    fn closed_items_only_offer_clearing_the_todo() {
        let mut item = sample("u");
        item.state = "merged".into();
        item.todo = Some(TodoInfo {
            id: "1".into(),
            reason: TodoReason::Mentioned,
        });
        let steps = suggest(&item);
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].hint, Hint::MarkDone);
    }

    #[test]
    fn stale_issue_asks_for_an_update() {
        let mut item = sample("u");
        item.kind = ItemKind::Issue;
        item.roles = vec![Role::Assignee];
        item.updated_at = Utc::now() - chrono::Duration::days(30);
        assert_eq!(suggest(&item)[0].hint, Hint::Comment);
    }
}

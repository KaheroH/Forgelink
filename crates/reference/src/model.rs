//! The forge-agnostic domain model.
//!
//! Every forge converts its own API shapes into a `WorkItem`, so nothing outside `forge/` ever
//! sees a GitLab or GitHub type. Adding a forge means producing these, nothing more.

use chrono::{DateTime, NaiveDate, Utc};

/// Plain tasks have no web page, so their key is made up: `task:<uuid>`.
pub const TASK_URL: &str = "task:";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ItemKind {
    Issue,
    MergeRequest,
    /// A TODO/notification whose target is neither an issue nor an MR (commit, epic, release…).
    Other,
    /// A Taskwarrior task with no forge behind it.
    Task,
}

impl ItemKind {
    pub fn badge(self) -> &'static str {
        match self {
            ItemKind::Issue => "ISS",
            ItemKind::MergeRequest => "MR",
            ItemKind::Other => "•",
            ItemKind::Task => "TSK",
        }
    }

    pub fn tag(self) -> &'static str {
        match self {
            ItemKind::Issue => "issue",
            ItemKind::MergeRequest => "mr",
            ItemKind::Other => "other",
            ItemKind::Task => "task",
        }
    }
}

/// Why an item is on my list. An MR can be both mine and assigned to me, so items hold a set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    Author,
    Assignee,
    Reviewer,
}

/// The forge-side identifiers needed to act on an item.
///
/// `project` is whatever the forge uses to address a project: GitLab's numeric id or GitHub's
/// `owner/repo`. Forges only ever read back the `RemoteId`s they produced themselves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteId {
    pub project: String,
    pub number: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TodoReason {
    ReviewRequested,
    Assigned,
    Mentioned,
    DirectlyAddressed,
    BuildFailed,
    Unmergeable,
    ApprovalRequired,
    MarkedByMe,
    Other(String),
}

impl TodoReason {
    pub fn describe(&self) -> String {
        match self {
            TodoReason::ReviewRequested => "review requested".into(),
            TodoReason::Assigned => "assigned to you".into(),
            TodoReason::Mentioned => "you were mentioned".into(),
            TodoReason::DirectlyAddressed => "you were addressed directly".into(),
            TodoReason::BuildFailed => "pipeline failed".into(),
            TodoReason::Unmergeable => "can no longer be merged".into(),
            TodoReason::ApprovalRequired => "your approval is required".into(),
            TodoReason::MarkedByMe => "you added this TODO".into(),
            TodoReason::Other(s) => s.replace('_', " "),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodoInfo {
    /// GitLab todo id or GitHub notification thread id.
    pub id: String,
    pub reason: TodoReason,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PipelineState {
    Pending,
    Running,
    Success,
    Failed,
    Canceled,
    Skipped,
    Manual,
    Other(String),
}

impl PipelineState {
    pub fn parse(s: &str) -> Self {
        match s {
            "created"
            | "waiting_for_resource"
            | "preparing"
            | "pending"
            | "scheduled"
            | "queued" => PipelineState::Pending,
            "running" | "in_progress" => PipelineState::Running,
            "success" => PipelineState::Success,
            "failed" | "failure" | "timed_out" => PipelineState::Failed,
            "canceled" | "cancelled" => PipelineState::Canceled,
            "skipped" => PipelineState::Skipped,
            "manual" | "action_required" => PipelineState::Manual,
            other => PipelineState::Other(other.to_string()),
        }
    }

    pub fn label(&self) -> &str {
        match self {
            PipelineState::Pending => "pending",
            PipelineState::Running => "running",
            PipelineState::Success => "passed",
            PipelineState::Failed => "failed",
            PipelineState::Canceled => "canceled",
            PipelineState::Skipped => "skipped",
            PipelineState::Manual => "manual",
            PipelineState::Other(s) => s,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeState {
    Mergeable,
    NeedsRebase,
    Checking,
    /// Blocked for a reason the forge reported, e.g. "not_approved" or "draft".
    Blocked(String),
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MrStatus {
    pub draft: bool,
    pub source_branch: String,
    pub pipeline: Option<PipelineState>,
    pub merge: MergeState,
    pub conflicts: bool,
    pub unresolved_threads: bool,
    pub changes_requested: bool,
    pub approved_by: Vec<String>,
    pub approved_by_me: bool,
    /// `None` when the forge can't tell (GitHub, GitLab Free).
    pub approvals_left: Option<u32>,
}

impl Default for MrStatus {
    fn default() -> Self {
        MrStatus {
            draft: false,
            source_branch: String::new(),
            pipeline: None,
            merge: MergeState::Unknown,
            conflicts: false,
            unresolved_threads: false,
            changes_requested: false,
            approved_by: Vec::new(),
            approved_by_me: false,
            approvals_left: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct WorkItem {
    /// The config name of the forge that produced this item; actions are routed back to it.
    pub forge: String,
    pub kind: ItemKind,
    pub roles: Vec<Role>,
    pub todo: Option<TodoInfo>,
    pub remote: RemoteId,
    /// Short human reference, e.g. `infra!412` or `forgelink#3`.
    pub reference: String,
    /// Full project path, e.g. `epic-hosting/services/infra`.
    pub project: String,
    pub title: String,
    pub url: String,
    pub author: String,
    /// Normalised to `open`, `closed` or `merged`.
    pub state: String,
    pub labels: Vec<String>,
    pub updated_at: DateTime<Utc>,
    pub mr: Option<MrStatus>,
    /// URL of the epic this item belongs to, matching `Epic::url`.
    pub epic: Option<String>,
    /// Before this date the item is waiting: hidden in the list, and `wait`ing in Taskwarrior.
    pub start_date: Option<NaiveDate>,
    pub due_date: Option<NaiveDate>,
}

impl WorkItem {
    /// The URL is the identity of an item: it is unique across forges and stable across fetches.
    pub fn key(&self) -> &str {
        &self.url
    }

    pub fn repo_name(&self) -> &str {
        self.project.rsplit('/').next().unwrap_or(&self.project)
    }

    pub fn is_open(&self) -> bool {
        self.state == "open"
    }

    pub fn has_role(&self, role: Role) -> bool {
        self.roles.contains(&role)
    }

    /// Mine to drive forward, as opposed to someone else's that I review.
    pub fn is_mine(&self) -> bool {
        self.has_role(Role::Author) || self.has_role(Role::Assignee)
    }

    /// For plain Taskwarrior tasks, whose URL is `task:<uuid>`.
    pub fn task_uuid(&self) -> Option<uuid::Uuid> {
        if self.kind != ItemKind::Task {
            return None;
        }
        self.url.strip_prefix(TASK_URL)?.parse().ok()
    }

    /// Not to be worked on yet. A pending TODO overrides that: someone wants an answer now.
    pub fn is_waiting(&self, today: NaiveDate) -> bool {
        self.todo.is_none() && self.start_date.is_some_and(|d| d > today)
    }

    /// The Taskwarrior description of a forge item's task, which the Timewarrior hook also adds
    /// as a tag.
    pub fn task_description(&self) -> String {
        format!("{} {}", self.reference, self.title)
    }

    /// The Timewarrior tag that marks time spent on this item. For forge items it is the
    /// reference, which survives a title change on the forge and is short enough to type in
    /// `timew track`. Plain tasks use their description, because their reference (`task 4`)
    /// shifts as other tasks complete.
    pub fn timew_tag(&self) -> &str {
        match self.kind {
            ItemKind::Task => &self.title,
            _ => &self.reference,
        }
    }
}

/// A container of issues one level up: a GitLab epic. Kept apart from `WorkItem` because it is
/// not something you work on directly – no tracking, no next step – but a way to see where your
/// items fit and how far along the whole thing is.
#[derive(Debug, Clone)]
pub struct Epic {
    pub forge: String,
    /// Short reference, e.g. `epic-hosting&3024`.
    pub reference: String,
    pub title: String,
    pub url: String,
    pub author: String,
    /// Normalised like `WorkItem::state`: `open` or `closed`.
    pub state: String,
    pub labels: Vec<String>,
    pub start_date: Option<NaiveDate>,
    pub due_date: Option<NaiveDate>,
    pub updated_at: DateTime<Utc>,
    /// I opened it, as opposed to only having work inside it.
    pub authored: bool,
    /// Child issues, closed and in total. `None` when they couldn't be fetched.
    pub progress: Option<(usize, usize)>,
}

/// One comment on an issue or MR, as shown in the detail pane.
#[derive(Debug, Clone)]
pub struct Comment {
    pub author: String,
    pub body: String,
    pub created_at: DateTime<Utc>,
}

/// Collapse items that point at the same URL.
///
/// The same MR shows up as "authored", "assigned" and as a TODO; we want one row that knows all
/// three. Order of first appearance is kept.
pub fn merge_duplicates(items: Vec<WorkItem>) -> Vec<WorkItem> {
    let mut out: Vec<WorkItem> = Vec::with_capacity(items.len());
    for item in items {
        match out.iter_mut().find(|existing| existing.url == item.url) {
            Some(existing) => {
                for role in item.roles {
                    if !existing.roles.contains(&role) {
                        existing.roles.push(role);
                    }
                }
                if existing.todo.is_none() {
                    existing.todo = item.todo;
                }
                // A TODO stub has no MR status, a list entry does: keep the richer one.
                if existing.mr.is_none() {
                    existing.mr = item.mr;
                }
                if existing.epic.is_none() {
                    existing.epic = item.epic;
                }
                if existing.due_date.is_none() {
                    existing.due_date = item.due_date;
                }
                if existing.start_date.is_none() {
                    existing.start_date = item.start_date;
                }
                if existing.kind == ItemKind::Other {
                    existing.kind = item.kind;
                }
            }
            None => out.push(item),
        }
    }
    out
}

/// Split a GitLab-style full reference (`group/sub/proj!12`) into project path and short ref.
pub fn split_reference(full: &str) -> (String, String) {
    match full.rfind(['!', '#']) {
        Some(i) => {
            let project = &full[..i];
            let repo = project.rsplit('/').next().unwrap_or(project);
            (project.to_string(), format!("{repo}{}", &full[i..]))
        }
        None => (full.to_string(), full.to_string()),
    }
}

#[cfg(test)]
pub(crate) fn sample(url: &str) -> WorkItem {
    WorkItem {
        forge: "test".into(),
        kind: ItemKind::MergeRequest,
        roles: vec![],
        todo: None,
        remote: RemoteId {
            project: "1".into(),
            number: 1,
        },
        reference: "proj!1".into(),
        project: "group/proj".into(),
        title: "Title".into(),
        url: url.into(),
        author: "me".into(),
        state: "open".into(),
        labels: vec![],
        updated_at: Utc::now(),
        mr: None,
        epic: None,
        start_date: None,
        due_date: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_until_the_start_date_unless_there_is_a_todo() {
        let today: NaiveDate = "2026-11-24".parse().unwrap();
        let mut item = sample("u");
        assert!(!item.is_waiting(today));
        item.start_date = Some(today);
        assert!(!item.is_waiting(today), "starts today, so not waiting");
        item.start_date = today.succ_opt();
        assert!(item.is_waiting(today));
        item.todo = Some(TodoInfo {
            id: "1".into(),
            reason: TodoReason::Mentioned,
        });
        assert!(!item.is_waiting(today));
    }

    #[test]
    fn merges_roles_and_todos_by_url() {
        let mut authored = sample("u1");
        authored.roles = vec![Role::Author];
        authored.mr = Some(MrStatus::default());
        let mut assigned = sample("u1");
        assigned.roles = vec![Role::Assignee, Role::Author];
        let mut todo = sample("u1");
        todo.todo = Some(TodoInfo {
            id: "9".into(),
            reason: TodoReason::Mentioned,
        });
        let other = sample("u2");

        let merged = merge_duplicates(vec![authored, assigned, todo, other]);

        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].roles, vec![Role::Author, Role::Assignee]);
        assert_eq!(merged[0].todo.as_ref().unwrap().id, "9");
        assert!(merged[0].mr.is_some());
    }

    #[test]
    fn splits_references() {
        assert_eq!(
            split_reference("epic-hosting/services/infra!412"),
            ("epic-hosting/services/infra".into(), "infra!412".into())
        );
        assert_eq!(split_reference("a/b#3"), ("a/b".into(), "b#3".into()));
    }
}

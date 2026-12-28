//! The forge-agnostic domain model.
//!
//! Every forge converts its own API shapes into a `WorkItem`, so nothing outside `forge/` ever
//! sees a GitLab or GitHub type. Adding a forge means producing these, nothing more.

use chrono::{DateTime, Duration, NaiveDate, Utc};

/// Plain tasks have no web page, so their key is made up: `task:<uuid>`.
pub const TASK_URL: &str = "task:";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ItemKind {
    Issue,
    MergeRequest,
    /// A Taskwarrior task with no forge behind it.
    Task,
}

impl ItemKind {
    pub fn badge(self) -> &'static str {
        match self {
            ItemKind::Issue => "ISS",
            ItemKind::MergeRequest => "MR",
            ItemKind::Task => "TSK",
        }
    }

    pub fn tag(self) -> &'static str {
        match self {
            ItemKind::Issue => "issue",
            ItemKind::MergeRequest => "mr",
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
    /// The deadline. Also the do-date when nothing is scheduled; see `do_date`.
    pub due_date: Option<NaiveDate>,
    pub planning: Planning,
}

/// How I mean to do an item, as Taskwarrior holds it. Forges never fill this in, and only
/// tasks – chunks of an issue, or plain tasks – carry it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Planning {
    /// The day I mean to do it: Taskwarrior's `scheduled`.
    pub scheduled: Option<NaiveDate>,
    /// How long it should take. `None` means the configured default.
    pub estimate: Option<Duration>,
    /// Position within its day, lowest first. `None` sorts after every ordered task.
    pub order: Option<f64>,
    /// Key of the issue or MR this task is a chunk of, from the `forgeparent` UDA.
    pub parent: Option<String>,
    /// The day it was finished, for a completed task. Such tasks only show as done on the plan.
    pub completed: Option<NaiveDate>,
    /// The day it was started (`task start`), while it's active. Tracking time starts it too;
    /// with time tracking off, `s` does only this.
    pub started: Option<NaiveDate>,
    /// The day its forge project plans to start it (GitHub Projects' `Start date`). `P` puts
    /// it on the plan that day. Unlike `WorkItem::start_date`, it never hides the item.
    pub project_start: Option<NaiveDate>,
    /// Documentation and the like, added with `L`, oldest first.
    pub links: Vec<Link>,
    /// The area's own fields (a book's pages, a painting's medium, …), edited with `f`.
    pub fields: crate::fields::AreaData,
    /// Where it stands in tend: inbox, list item or task, its type and its action's state.
    pub tend: crate::tendlink::Info,
    /// For a finished task: the note written as it was finished (an annotation made within two
    /// minutes of its end), which the Diary shows next to it.
    pub closing_note: Option<String>,
}

/// A link saved on a task, kept as a Taskwarrior annotation `link: <url> <title>`. The prefix
/// tells it apart from an ordinary note that happens to contain a URL.
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub url: String,
    pub title: Option<String>,
}

impl Link {
    const PREFIX: &str = "link: ";

    /// What `L` was given: the URL first, then an optional title.
    pub fn from_input(input: &str) -> Option<Link> {
        let input = input.trim();
        let (url, title) = input.split_once(char::is_whitespace).unwrap_or((input, ""));
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            return None;
        }
        let title = title.trim();
        Some(Link {
            url: url.to_string(),
            title: (!title.is_empty()).then(|| title.to_string()),
        })
    }

    /// The link an annotation holds, if it's one `L` wrote.
    pub fn from_annotation(text: &str) -> Option<Link> {
        Link::from_input(text.strip_prefix(Link::PREFIX)?)
    }

    pub fn annotation(&self) -> String {
        match &self.title {
            Some(title) => format!("{}{} {title}", Link::PREFIX, self.url),
            None => format!("{}{}", Link::PREFIX, self.url),
        }
    }

    pub fn label(&self) -> &str {
        self.title.as_deref().unwrap_or(&self.url)
    }
}

impl WorkItem {
    /// The URL is the identity of an item: it is unique across forges and stable across fetches.
    pub fn key(&self) -> &str {
        &self.url
    }

    /// Whether it belongs on the plan and the items list: not an inbox note or list item,
    /// unless it's been put on a day. See `tendlink::Info::on_plan`.
    pub fn on_plan(&self) -> bool {
        self.planning.tend.on_plan(self.planning.scheduled.is_some())
    }

    /// The area of my life this belongs to: `reading` for `life.reading.dune`, `coding` for
    /// forge items and every other project. See `area::of`.
    pub fn area(&self) -> &str {
        crate::area::of(&self.project)
    }

    pub fn repo_name(&self) -> &str {
        self.project.rsplit('/').next().unwrap_or(&self.project)
    }

    /// A finished task, kept only so the plan can show what got done.
    pub fn is_done(&self) -> bool {
        self.planning.completed.is_some()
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

    /// Not to be worked on yet: its start date is still ahead.
    pub fn is_waiting(&self, today: NaiveDate) -> bool {
        self.start_date.is_some_and(|d| d > today)
    }

    /// The day I mean to work on it: `scheduled`, falling back to `due` when nothing is
    /// scheduled. Moving an item always writes `scheduled`, so `due` stays the deadline.
    pub fn do_date(&self) -> Option<NaiveDate> {
        self.planning.scheduled.or(self.due_date)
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
/// not something you work on directly – no tracking – but a way to see where your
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
/// The same MR shows up as "authored", "assigned" and "reviewing"; we want one row that knows
/// every role. Order of first appearance is kept.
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
                // Keep the richer one if only one list carried the MR status.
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
                if existing.planning == Planning::default() {
                    existing.planning = item.planning;
                } else {
                    // Two partial copies (a search hit and a sub-issue) each know something.
                    let p = &mut existing.planning;
                    p.parent = p.parent.take().or(item.planning.parent);
                    p.completed = p.completed.or(item.planning.completed);
                    p.started = p.started.or(item.planning.started);
                    p.project_start = p.project_start.or(item.planning.project_start);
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
        planning: Planning::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_round_trip_through_annotations() {
        let link = Link::from_input("  https://docs.rs/ratatui  Ratatui docs ").unwrap();
        assert_eq!(link.url, "https://docs.rs/ratatui");
        assert_eq!(link.label(), "Ratatui docs");
        assert_eq!(
            link.annotation(),
            "link: https://docs.rs/ratatui Ratatui docs"
        );
        assert_eq!(Link::from_annotation(&link.annotation()), Some(link));

        let bare = Link::from_input("http://wiki/x").unwrap();
        assert_eq!(
            (bare.title.as_deref(), bare.label()),
            (None, "http://wiki/x")
        );
        assert_eq!(Link::from_annotation(&bare.annotation()), Some(bare));

        assert_eq!(Link::from_input("docs.rs/ratatui"), None, "needs a scheme");
        assert_eq!(Link::from_input(""), None);
        assert_eq!(
            Link::from_annotation("read https://docs.rs later"),
            None,
            "a note with a URL isn't a link"
        );
    }

    #[test]
    fn waits_until_the_start_date() {
        let today: NaiveDate = "2026-11-24".parse().unwrap();
        let mut item = sample("u");
        assert!(!item.is_waiting(today));
        item.start_date = Some(today);
        assert!(!item.is_waiting(today), "starts today, so not waiting");
        item.start_date = today.succ_opt();
        assert!(item.is_waiting(today));
    }

    #[test]
    fn the_do_date_is_scheduled_falling_back_to_due() {
        let date = |s: &str| Some(s.parse::<NaiveDate>().unwrap());
        let mut item = sample("task:x");
        assert_eq!(item.do_date(), None);
        item.due_date = date("2026-12-18");
        assert_eq!(
            item.do_date(),
            date("2026-12-18"),
            "nothing scheduled, so due"
        );
        item.planning.scheduled = date("2026-12-16");
        assert_eq!(item.do_date(), date("2026-12-16"), "scheduled wins");
    }

    #[test]
    fn merges_roles_by_url() {
        let mut authored = sample("u1");
        authored.roles = vec![Role::Author];
        authored.mr = Some(MrStatus::default());
        let mut assigned = sample("u1");
        assigned.roles = vec![Role::Assignee, Role::Author];
        let mut reviewing = sample("u1");
        reviewing.roles = vec![Role::Reviewer];
        let other = sample("u2");

        let merged = merge_duplicates(vec![authored, assigned, reviewing, other]);

        assert_eq!(merged.len(), 2);
        assert_eq!(
            merged[0].roles,
            vec![Role::Author, Role::Assignee, Role::Reviewer]
        );
        assert!(merged[0].mr.is_some());
    }

    #[test]
    fn merging_two_partial_plannings_keeps_what_each_knows() {
        let mut search = sample("u1");
        let day = |s: &str| s.parse::<NaiveDate>().ok();
        search.planning.completed = day("2026-12-22");
        let mut chunk = sample("u1");
        chunk.planning.parent = Some("parent".into());
        chunk.planning.project_start = day("2027-02-02");

        let merged = merge_duplicates(vec![search, chunk]);

        assert_eq!(merged[0].planning.parent.as_deref(), Some("parent"));
        assert_eq!(merged[0].planning.completed, day("2026-12-22"));
        assert_eq!(merged[0].planning.project_start, day("2027-02-02"));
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

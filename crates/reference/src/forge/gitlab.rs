//! GitLab REST v4. https://docs.gitlab.com/api/rest/
//!
//! One page of 100 per list is fetched; if you are assigned more than 100 open issues, the
//! TUI is the least of your problems.

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, Utc};
use futures::{StreamExt, stream};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::sync::OnceCell;

use super::http::{self, TokenSource, base_url, client};
use super::{COMMENTS, Forge, ForgeAction};
use crate::config::ForgeConfig;
use crate::model::*;

pub struct GitLab {
    name: String,
    web: String,
    api: String,
    http: reqwest::Client,
    token: TokenSource,
    me: OnceCell<User>,
    epic_groups: Vec<String>,
}

#[derive(Deserialize, Clone)]
struct User {
    id: u64,
    username: String,
}

#[derive(Deserialize)]
struct References {
    full: String,
}

#[derive(Deserialize)]
struct Issue {
    iid: u64,
    project_id: u64,
    title: String,
    web_url: String,
    state: String,
    #[serde(default)]
    labels: Vec<String>,
    updated_at: DateTime<Utc>,
    author: User,
    references: References,
    /// Premium only; absent or null otherwise.
    #[serde(default)]
    epic: Option<EpicLink>,
    /// Newer than the due date: GitLab 18 brought it over from work items.
    #[serde(default)]
    start_date: Option<NaiveDate>,
    due_date: Option<NaiveDate>,
}

#[derive(Deserialize)]
struct EpicLink {
    iid: u64,
    group_id: u64,
    /// Relative, unlike every other URL in the API: `/groups/g/-/epics/3`.
    url: String,
}

/// Named so it doesn't clash with `model::Epic`, which is what it becomes.
#[derive(Deserialize)]
struct GroupEpic {
    iid: u64,
    group_id: u64,
    title: String,
    web_url: String,
    state: String,
    #[serde(default)]
    labels: Vec<String>,
    author: User,
    start_date: Option<NaiveDate>,
    due_date: Option<NaiveDate>,
    updated_at: DateTime<Utc>,
    references: References,
}

#[derive(Deserialize)]
struct ChildIssue {
    state: String,
}

#[derive(Deserialize)]
struct MergeRequest {
    iid: u64,
    project_id: u64,
    title: String,
    web_url: String,
    state: String,
    #[serde(default)]
    labels: Vec<String>,
    updated_at: DateTime<Utc>,
    author: User,
    references: References,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    has_conflicts: bool,
    #[serde(default = "yes")]
    blocking_discussions_resolved: bool,
    detailed_merge_status: Option<String>,
    source_branch: String,
    /// Only present on the single-MR endpoint, which is why MRs are enriched one by one.
    head_pipeline: Option<Pipeline>,
}

fn yes() -> bool {
    true
}

#[derive(Deserialize)]
struct Pipeline {
    status: String,
}

#[derive(Deserialize)]
struct Approvals {
    #[serde(default)]
    approved_by: Vec<ApprovedBy>,
    approvals_left: Option<u32>,
    #[serde(default)]
    user_has_approved: bool,
}

#[derive(Deserialize)]
struct ApprovedBy {
    user: User,
}

#[derive(Deserialize)]
struct Note {
    body: String,
    created_at: DateTime<Utc>,
    author: User,
    /// "added 3 commits", "changed the description"… – noise for our purposes.
    #[serde(default)]
    system: bool,
}

#[derive(Deserialize)]
struct Todo {
    id: u64,
    action_name: String,
    target_type: String,
    target_url: String,
    #[serde(default)]
    body: String,
    updated_at: DateTime<Utc>,
    author: User,
    #[serde(default)]
    target: Value,
}

impl GitLab {
    pub fn new(cfg: &ForgeConfig) -> Result<Self> {
        let host = cfg.host.as_deref().unwrap_or("gitlab.com");
        Ok(GitLab {
            name: cfg.name.clone(),
            web: base_url(host),
            api: format!("{}/api/v4", base_url(host)),
            http: client()?,
            token: TokenSource::new(&cfg.token_cmd),
            me: OnceCell::new(),
            epic_groups: cfg.epic_groups.clone(),
        })
    }

    /// GitLab takes both personal access tokens and OAuth tokens as `Bearer`; the
    /// `PRIVATE-TOKEN` header only works for the former.
    async fn send(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<reqwest::Response> {
        let url = format!("{}{path}", self.api);
        http::send(&self.token, |token| {
            let req = self.http.request(method.clone(), &url).bearer_auth(token);
            match body {
                Some(body) => req.json(body),
                None => req,
            }
        })
        .await
    }

    async fn get<T: DeserializeOwned>(&self, path: impl Into<String> + Send) -> Result<T> {
        let path = path.into();
        self.send(reqwest::Method::GET, &path, None)
            .await?
            .json()
            .await
            .with_context(|| format!("decoding {path}"))
    }

    async fn me(&self) -> Result<&User> {
        self.me.get_or_try_init(|| self.get("/user")).await
    }

    /// Make an epic link match `Epic::url`, which is absolute.
    fn absolute(&self, url: &str) -> String {
        if url.starts_with('/') {
            format!("{}{url}", self.web)
        } else {
            url.to_string()
        }
    }

    fn issue_item(&self, issue: Issue, role: Option<Role>) -> WorkItem {
        let (project, reference) = split_reference(&issue.references.full);
        WorkItem {
            forge: self.name.clone(),
            kind: ItemKind::Issue,
            roles: role.into_iter().collect(),
            todo: None,
            remote: RemoteId {
                project: issue.project_id.to_string(),
                number: issue.iid,
            },
            reference,
            project,
            title: issue.title,
            url: issue.web_url,
            author: issue.author.username,
            state: normalise_state(&issue.state),
            labels: issue.labels,
            updated_at: issue.updated_at,
            mr: None,
            epic: issue.epic.map(|e| self.absolute(&e.url)),
            start_date: issue.start_date,
            due_date: issue.due_date,
        }
    }

    fn mr_item(&self, mr: MergeRequest, role: Role) -> WorkItem {
        let (project, reference) = split_reference(&mr.references.full);
        let merge = match mr.detailed_merge_status.as_deref() {
            Some("mergeable") => MergeState::Mergeable,
            Some("need_rebase") => MergeState::NeedsRebase,
            Some("checking" | "unchecked" | "preparing" | "approvals_syncing") => {
                MergeState::Checking
            }
            Some(other) => MergeState::Blocked(other.to_string()),
            None => MergeState::Unknown,
        };
        let status = MrStatus {
            draft: mr.draft,
            source_branch: mr.source_branch,
            pipeline: mr.head_pipeline.map(|p| PipelineState::parse(&p.status)),
            changes_requested: mr.detailed_merge_status.as_deref() == Some("requested_changes"),
            merge,
            conflicts: mr.has_conflicts,
            unresolved_threads: !mr.blocking_discussions_resolved,
            ..Default::default()
        };
        WorkItem {
            forge: self.name.clone(),
            kind: ItemKind::MergeRequest,
            roles: vec![role],
            todo: None,
            remote: RemoteId {
                project: mr.project_id.to_string(),
                number: mr.iid,
            },
            reference,
            project,
            title: mr.title,
            url: mr.web_url,
            author: mr.author.username,
            state: normalise_state(&mr.state),
            labels: mr.labels,
            updated_at: mr.updated_at,
            mr: Some(status),
            // The MR API doesn't say; an MR's epic is its issue's, which we don't follow.
            epic: None,
            start_date: None,
            due_date: None,
        }
    }

    /// Fetch the pipeline and approvals the list endpoint leaves out.
    async fn enrich(&self, mut item: WorkItem) -> WorkItem {
        let base = format!(
            "/projects/{}/merge_requests/{}",
            item.remote.project, item.remote.number
        );
        let (full, approvals) = futures::join!(
            self.get::<MergeRequest>(base.clone()),
            self.get::<Approvals>(format!("{base}/approvals")),
        );
        let role = item.roles.first().copied().unwrap_or(Role::Reviewer);
        if let Ok(full) = full {
            let roles = std::mem::take(&mut item.roles);
            item = WorkItem {
                roles,
                ..self.mr_item(full, role)
            };
        }
        if let (Ok(a), Some(mr)) = (approvals, item.mr.as_mut()) {
            mr.approved_by = a.approved_by.into_iter().map(|a| a.user.username).collect();
            mr.approvals_left = a.approvals_left;
            mr.approved_by_me = a.user_has_approved;
        }
        item
    }

    fn todo_item(&self, todo: Todo) -> WorkItem {
        let t = &todo.target;
        let kind = match todo.target_type.as_str() {
            "Issue" | "WorkItem" => ItemKind::Issue,
            "MergeRequest" => ItemKind::MergeRequest,
            _ => ItemKind::Other,
        };
        let full = t["references"]["full"].as_str().unwrap_or_default();
        let (project, reference) = if full.is_empty() {
            (String::new(), todo.target_type.clone())
        } else {
            split_reference(full)
        };
        let title = t["title"].as_str().map(str::to_string).unwrap_or(todo.body);
        WorkItem {
            forge: self.name.clone(),
            kind,
            roles: vec![],
            todo: Some(TodoInfo {
                id: todo.id.to_string(),
                reason: todo_reason(&todo.action_name),
            }),
            remote: RemoteId {
                project: t["project_id"]
                    .as_u64()
                    .map(|id| id.to_string())
                    .unwrap_or_default(),
                number: t["iid"].as_u64().unwrap_or_default(),
            },
            reference,
            project,
            title,
            url: todo.target_url,
            author: todo.author.username,
            state: normalise_state(t["state"].as_str().unwrap_or("opened")),
            labels: vec![],
            updated_at: todo.updated_at,
            mr: None,
            epic: t["epic"]["url"].as_str().map(|u| self.absolute(u)),
            start_date: t["start_date"].as_str().and_then(|d| d.parse().ok()),
            due_date: t["due_date"].as_str().and_then(|d| d.parse().ok()),
        }
    }

    /// Closed and total child issues. Only the first 100 count, which is plenty for an epic
    /// anyone can still reason about.
    async fn progress(&self, group: u64, iid: u64) -> Option<(usize, usize)> {
        let children: Vec<ChildIssue> = self
            .get(format!("/groups/{group}/epics/{iid}/issues?per_page=100"))
            .await
            .ok()?;
        let closed = children.iter().filter(|c| c.state == "closed").count();
        Some((closed, children.len()))
    }

    async fn post(&self, path: &str, method: reqwest::Method, body: Option<Value>) -> Result<()> {
        self.send(method, path, body.as_ref()).await.map(drop)
    }
}

fn normalise_state(state: &str) -> String {
    match state {
        "opened" | "open" | "reopened" => "open",
        other => other,
    }
    .to_string()
}

fn todo_reason(action: &str) -> TodoReason {
    match action {
        "review_requested" => TodoReason::ReviewRequested,
        "assigned" => TodoReason::Assigned,
        "mentioned" => TodoReason::Mentioned,
        "directly_addressed" => TodoReason::DirectlyAddressed,
        "build_failed" => TodoReason::BuildFailed,
        "unmergeable" => TodoReason::Unmergeable,
        "approval_required" => TodoReason::ApprovalRequired,
        "marked" => TodoReason::MarkedByMe,
        other => TodoReason::Other(other.to_string()),
    }
}

#[async_trait]
impl Forge for GitLab {
    fn name(&self) -> &str {
        &self.name
    }

    async fn fetch(&self) -> Result<Vec<WorkItem>> {
        let me = self.me().await?.clone();
        const OPEN: &str = "state=opened&per_page=100";
        let (issues, authored, assigned, reviewing, todos) = tokio::try_join!(
            self.get::<Vec<Issue>>(format!("/issues?scope=assigned_to_me&{OPEN}")),
            self.get::<Vec<MergeRequest>>(format!("/merge_requests?scope=created_by_me&{OPEN}")),
            self.get::<Vec<MergeRequest>>(format!("/merge_requests?scope=assigned_to_me&{OPEN}")),
            self.get::<Vec<MergeRequest>>(format!(
                "/merge_requests?scope=all&reviewer_id={}&{OPEN}",
                me.id
            )),
            self.get::<Vec<Todo>>("/todos?state=pending&per_page=100"),
        )?;

        let mrs = authored
            .into_iter()
            .map(|mr| self.mr_item(mr, Role::Author))
            .chain(
                assigned
                    .into_iter()
                    .map(|mr| self.mr_item(mr, Role::Assignee)),
            )
            .chain(
                reviewing
                    .into_iter()
                    .map(|mr| self.mr_item(mr, Role::Reviewer)),
            );
        // Merge before enriching so each MR is fetched once, however many lists it was on.
        let mrs = merge_duplicates(mrs.collect());
        let mrs: Vec<WorkItem> = stream::iter(mrs)
            .map(|mr| self.enrich(mr))
            .buffered(8)
            .collect()
            .await;

        let mut items = mrs;
        items.extend(
            issues
                .into_iter()
                .map(|i| self.issue_item(i, Some(Role::Assignee))),
        );
        items.extend(todos.into_iter().map(|t| self.todo_item(t)));
        Ok(items)
    }

    async fn perform(&self, item: &WorkItem, action: &ForgeAction) -> Result<String> {
        use reqwest::Method;
        let kind = match item.kind {
            ItemKind::Issue => "issues",
            ItemKind::MergeRequest => "merge_requests",
            ItemKind::Other | ItemKind::Task => "",
        };
        let base = format!(
            "/projects/{}/{kind}/{}",
            item.remote.project, item.remote.number
        );
        let is_mr = item.kind == ItemKind::MergeRequest;
        match action {
            ForgeAction::MarkTodoDone => {
                let Some(todo) = &item.todo else {
                    bail!("{} has no pending TODO", item.reference)
                };
                self.post(
                    &format!("/todos/{}/mark_as_done", todo.id),
                    Method::POST,
                    None,
                )
                .await?
            }
            ForgeAction::Comment(_) if kind.is_empty() => {
                bail!("can only comment on issues and MRs")
            }
            ForgeAction::Comment(body) => {
                self.post(
                    &format!("{base}/notes"),
                    Method::POST,
                    Some(json!({ "body": body })),
                )
                .await?
            }
            ForgeAction::Approve if is_mr => {
                self.post(&format!("{base}/approve"), Method::POST, None)
                    .await?
            }
            ForgeAction::Unapprove if is_mr => {
                self.post(&format!("{base}/unapprove"), Method::POST, None)
                    .await?
            }
            ForgeAction::Merge if is_mr => {
                self.post(&format!("{base}/merge"), Method::PUT, None)
                    .await?
            }
            _ => bail!("{} is not a merge request", item.reference),
        }
        Ok(format!("{} {}", action.verb(), item.reference))
    }

    async fn epics(&self) -> Result<Vec<Epic>> {
        let me = self.me().await?.clone();
        let issues: Vec<Issue> = self
            .get("/issues?scope=assigned_to_me&state=opened&per_page=100")
            .await?;
        let mut links: Vec<(u64, u64)> = issues
            .iter()
            .filter_map(|i| i.epic.as_ref().map(|e| (e.group_id, e.iid)))
            .collect();
        links.sort_unstable();
        links.dedup();
        // One that can't be read (moved, or in a group I lost access to) shouldn't hide the rest.
        let fetched: Vec<Result<GroupEpic>> = stream::iter(links)
            .map(|(group, iid)| self.get(format!("/groups/{group}/epics/{iid}")))
            .buffered(8)
            .collect()
            .await;
        let mut epics: Vec<GroupEpic> = fetched.into_iter().filter_map(Result::ok).collect();

        // REST has no instance-wide epic search, so look for ones I opened in the top-level
        // groups my work already lives in, plus any the config names. Subgroups are included.
        let mut groups: Vec<String> = epics
            .iter()
            .filter_map(|e| e.references.full.split(['/', '&']).next())
            .map(str::to_string)
            .chain(self.epic_groups.iter().cloned())
            .collect();
        groups.sort_unstable();
        groups.dedup();
        for group in groups {
            let authored: Vec<GroupEpic> = self
                .get(format!(
                    "/groups/{}/epics?author_id={}&state=opened&per_page=100",
                    urlencoding::encode(&group),
                    me.id
                ))
                .await
                .with_context(|| format!("epics in {group}"))?;
            epics.extend(authored);
        }
        let mut seen = std::collections::HashSet::new();
        epics.retain(|e| seen.insert(e.web_url.clone()));

        // Owned ids rather than `&GroupEpic`: borrowing into these futures trips the
        // higher-ranked lifetime check on the `Send` future `async_trait` builds.
        let ids: Vec<(u64, u64)> = epics.iter().map(|e| (e.group_id, e.iid)).collect();
        let progress: Vec<_> = stream::iter(ids)
            .map(|(group, iid)| self.progress(group, iid))
            .buffered(8)
            .collect()
            .await;
        Ok(epics
            .into_iter()
            .zip(progress)
            .map(|(e, progress)| Epic {
                forge: self.name.clone(),
                reference: e.references.full,
                title: e.title,
                url: e.web_url,
                authored: e.author.username == me.username,
                author: e.author.username,
                state: normalise_state(&e.state),
                labels: e.labels,
                start_date: e.start_date,
                due_date: e.due_date,
                updated_at: e.updated_at,
                progress,
            })
            .collect())
    }

    async fn comments(&self, item: &WorkItem) -> Result<Vec<Comment>> {
        let kind = match item.kind {
            ItemKind::Issue => "issues",
            ItemKind::MergeRequest => "merge_requests",
            ItemKind::Other | ItemKind::Task => return Ok(vec![]),
        };
        if item.remote.project.is_empty() {
            return Ok(vec![]);
        }
        // Newest first, so one page holds the latest ones even on long threads. System notes
        // can crowd out real comments on busy MRs, hence fetching more than we show.
        let notes: Vec<Note> = self
            .get(format!(
                "/projects/{}/{kind}/{}/notes?sort=desc&order_by=created_at&per_page=50",
                item.remote.project, item.remote.number
            ))
            .await?;
        let mut comments: Vec<Comment> = notes
            .into_iter()
            .filter(|n| !n.system)
            .take(COMMENTS)
            .map(|n| Comment {
                author: n.author.username,
                body: n.body,
                created_at: n.created_at,
            })
            .collect();
        comments.reverse();
        Ok(comments)
    }
}

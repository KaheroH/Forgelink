//! GitHub REST. https://docs.github.com/en/rest
//!
//! Lists come from the search API, which covers every repo I can see. Set `host` for GitHub
//! Enterprise; it defaults to github.com.
//!
//! An issue's sub-issues are its chunks: each listed issue with any (`sub_issues_summary`) has
//! them fetched, open and closed, assigned to me or not, with the issue as their parent.

use anyhow::{Result, bail};
use async_trait::async_trait;
use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, Utc};
use futures::{StreamExt, stream};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::json;
use tokio::sync::OnceCell;
use tracing::{debug, info, instrument, warn};

use super::http::{Api, base_url};
use super::{COMMENTS, Forge, ForgeAction};
use crate::config::ForgeConfig;
use crate::model::*;

pub struct GitHub {
    name: String,
    /// Where GraphQL is, relative to the REST base: `/graphql` on github.com, and
    /// `/api/graphql` beside `/api/v3` on GitHub Enterprise (`..` is resolved by the URL parser).
    graphql: &'static str,
    /// Set once a missing Project scope has been warned about, so each refresh doesn't repeat it.
    dates_warned: std::sync::atomic::AtomicBool,
    api: Api,
    me: OnceCell<String>,
}

const HEADERS: &[(&str, &str)] = &[
    ("Accept", "application/vnd.github+json"),
    ("X-GitHub-Api-Version", "2022-11-28"),
];

#[derive(Deserialize)]
struct User {
    login: String,
}

#[derive(Deserialize)]
struct Label {
    name: String,
}

#[derive(Deserialize)]
struct SearchResult {
    items: Vec<SearchItem>,
}

#[derive(Deserialize)]
struct SearchItem {
    number: u64,
    title: String,
    html_url: String,
    state: String,
    #[serde(default)]
    labels: Vec<Label>,
    updated_at: DateTime<Utc>,
    user: User,
    /// `https://api.github.com/repos/{owner}/{repo}`
    repository_url: String,
    /// Present (with junk we don't need) only when the item is a PR.
    pull_request: Option<serde_json::Value>,
    #[serde(default)]
    assignees: Vec<User>,
    closed_at: Option<DateTime<Utc>>,
    /// Issues only; absent on older GitHub Enterprise.
    sub_issues_summary: Option<SubIssues>,
}

/// The Project fields `P` plans from. These are the names GitHub's roadmap template uses.
const START_FIELD: &str = "Start date";
const DUE_FIELD: &str = "Target date";

/// What `start_work` reads: each Project item's status, and the field ids to change it.
const START_QUERY: &str = "query($owner: String!, $name: String!, $number: Int!) { repository(owner: $owner, name: $name) { issue(number: $number) { projectItems(first: 10) { ...status } parent { number repository { name } projectItems(first: 10) { ...status } } } } } fragment status on ProjectV2ItemConnection { nodes { id status: fieldValueByName(name: \"Status\") { ... on ProjectV2ItemFieldSingleSelectValue { name } } project { id title statusField: field(name: \"Status\") { ... on ProjectV2SingleSelectField { id options { id name } } } startField: field(name: \"Start date\") { ... on ProjectV2Field { id } } } } }";

const SET_FIELD: &str = "mutation($project: ID!, $item: ID!, $field: ID!, $value: ProjectV2FieldValue!) { updateProjectV2ItemFieldValue(input: { projectId: $project, itemId: $item, fieldId: $field, value: $value }) { projectV2Item { id } } }";

#[derive(Debug, PartialEq)]
enum Moved {
    NotOnProject,
    Already,
    Changed,
}

const DATES_FRAGMENT: &str = "fragment dates on Issue { projectItems(first: 10) { nodes { fieldValues(first: 30) { nodes { ... on ProjectV2ItemFieldDateValue { date field { ... on ProjectV2FieldCommon { name } } } } } } } }";

#[derive(Deserialize)]
struct GraphQl {
    data: Option<serde_json::Map<String, serde_json::Value>>,
    errors: Option<Vec<GraphQlError>>,
}

#[derive(Deserialize)]
struct GraphQlError {
    message: String,
}

#[derive(Debug, Default, PartialEq)]
struct ProjectDates {
    start: Option<NaiveDate>,
    target: Option<NaiveDate>,
}

impl ProjectDates {
    /// The first Project that sets each field wins, for an issue on more than one.
    fn from_issue(issue: &serde_json::Value) -> Self {
        let mut dates = ProjectDates::default();
        let values = issue["projectItems"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|item| {
                item["fieldValues"]["nodes"]
                    .as_array()
                    .into_iter()
                    .flatten()
            });
        for v in values {
            let (Some(name), Some(date)) = (v["field"]["name"].as_str(), v["date"].as_str()) else {
                continue;
            };
            let Ok(date) = date.parse::<NaiveDate>() else {
                continue;
            };
            match name {
                START_FIELD => dates.start = dates.start.or(Some(date)),
                DUE_FIELD => dates.target = dates.target.or(Some(date)),
                _ => {}
            }
        }
        dates
    }
}

#[derive(Deserialize, Clone, Copy)]
struct SubIssues {
    total: u32,
    completed: u32,
}

#[derive(Deserialize)]
struct Pull {
    #[serde(default)]
    draft: bool,
    merged: Option<bool>,
    mergeable_state: Option<String>,
    head: Head,
}

#[derive(Deserialize)]
struct Head {
    sha: String,
    #[serde(rename = "ref")]
    branch: String,
}

#[derive(Deserialize)]
struct CheckRuns {
    check_runs: Vec<CheckRun>,
}

#[derive(Deserialize)]
struct CheckRun {
    status: String,
    conclusion: Option<String>,
}

#[derive(Deserialize)]
struct Review {
    user: Option<User>,
    state: String,
}

#[derive(Deserialize)]
struct IssueComment {
    body: Option<String>,
    created_at: DateTime<Utc>,
    user: Option<User>,
}

impl GitHub {
    pub fn new(cfg: &ForgeConfig) -> Result<Self> {
        // Item links come from the API's own `html_url`, so only the API base is needed.
        let (api, graphql) = match cfg.host.as_deref() {
            None | Some("github.com") => ("https://api.github.com".into(), "/graphql"),
            Some(host) => (format!("{}/api/v3", base_url(host)), "/../graphql"),
        };
        Ok(GitHub {
            name: cfg.name.clone(),
            graphql,
            dates_warned: Default::default(),
            api: Api::new(api, &cfg.token_cmd, HEADERS, "github")?,
            me: OnceCell::new(),
        })
    }

    async fn get<T: DeserializeOwned>(&self, path: impl Into<String> + Send) -> Result<T> {
        self.api.get(path).await
    }

    async fn me(&self) -> Result<&str> {
        let login = self.me.get_or_try_init(|| async {
            Ok::<_, anyhow::Error>(self.get::<User>("/user").await?.login)
        });
        Ok(login.await?.as_str())
    }

    async fn search(
        &self,
        query: String,
        role: Role,
    ) -> Result<Vec<(WorkItem, Option<SubIssues>)>> {
        let q = urlencoding::encode(&query);
        let result: SearchResult = self
            .get(format!("/search/issues?q={q}&per_page=100"))
            .await?;
        Ok(result
            .items
            .into_iter()
            .map(|i| {
                let subs = i.sub_issues_summary;
                (self.search_item(i, vec![role]), subs)
            })
            .collect())
    }

    /// Every sub-issue of `parent`, open and closed, as its chunks. A failure leaves the parent
    /// without them rather than failing the whole fetch.
    #[instrument(skip_all, fields(parent = %parent.reference, total = summary.total, completed = summary.completed, peer = "github"))]
    async fn sub_issues(&self, parent: WorkItem, summary: SubIssues, me: &str) -> Vec<WorkItem> {
        let path = format!(
            "/repos/{}/issues/{}/sub_issues?per_page=100",
            parent.remote.project, parent.remote.number
        );
        let subs: Vec<SearchItem> = match self.get(path).await {
            Ok(subs) => subs,
            Err(e) => {
                warn!(error = %format!("{e:#}"), "left the issue without its sub-issue chunks because they couldn't be fetched");
                return vec![];
            }
        };
        let items: Vec<WorkItem> = subs
            .into_iter()
            .map(|s| {
                // Assigned to someone else, it's still a chunk of my issue, but not my role.
                let roles = match s.assignees.iter().any(|u| u.login == me) {
                    true => vec![Role::Assignee],
                    false => vec![],
                };
                let mut item = self.search_item(s, roles);
                item.planning.parent = Some(parent.url.clone());
                item
            })
            .collect();
        let done = items.iter().filter(|i| i.is_done()).count();
        debug!(
            fetched = items.len(),
            done, "sub-issues fetched as chunks of their parent"
        );
        items
    }

    /// Each issue's Project `Start date` and `Target date`, keyed by `(owner/repo, number)`.
    /// One GraphQL request per 100 issues, each issue under an alias. Needs `read:project`.
    #[instrument(skip_all, fields(issues = issues.len(), peer = "github"), err)]
    async fn project_dates(
        &self,
        issues: &[(String, u64)],
    ) -> Result<HashMap<(String, u64), ProjectDates>> {
        let mut out = HashMap::new();
        for batch in issues.chunks(100) {
            let mut query = String::from("query {");
            for (i, (repo, number)) in batch.iter().enumerate() {
                let (owner, name) = repo.split_once('/').unwrap_or((repo, ""));
                query.push_str(&format!(
                    " i{i}: repository(owner: {owner:?}, name: {name:?}) {{ issue(number: {number}) {{ ...dates }} }}"
                ));
            }
            query.push_str(&format!(" }} {DATES_FRAGMENT}"));
            let data = self.graphql(json!({ "query": query })).await?;
            for (i, key) in batch.iter().enumerate() {
                let issue = data
                    .get(&format!("i{i}"))
                    .and_then(|repo| repo.get("issue"))
                    .filter(|v| !v.is_null());
                if let Some(issue) = issue {
                    out.insert(key.clone(), ProjectDates::from_issue(issue));
                }
            }
        }
        let dated = out
            .values()
            .filter(|d| d.start.is_some() || d.target.is_some())
            .count();
        debug!(dated, "read Project dates");
        Ok(out)
    }

    /// One GraphQL request. Fails when GitHub returns no data at all (a missing scope, say);
    /// partial errors next to data are logged and the data is used.
    async fn graphql(
        &self,
        body: serde_json::Value,
    ) -> Result<serde_json::Map<String, serde_json::Value>> {
        let resp: GraphQl = self
            .api
            .send(reqwest::Method::POST, self.graphql, Some(&body))
            .await?
            .json()
            .await?;
        if let Some(errors) = &resp.errors {
            let first = errors.first().map_or("", |e| e.message.as_str());
            if resp.data.is_none() {
                bail!("GraphQL refused the query: {first}");
            }
            debug!(
                errors = errors.len(),
                first, "GraphQL answered with some errors; using what came back"
            );
        }
        Ok(resp.data.unwrap_or_default())
    }

    /// `s`: the issue goes to In Progress on every Project it's on, with today as its Start
    /// date. A parent still in Todo follows, since one of its steps has begun. Needs the
    /// `project` scope.
    #[instrument(skip_all, fields(item = %item.reference, peer = "github"), err)]
    async fn start_work(&self, item: &WorkItem) -> Result<String> {
        let (owner, name) = item
            .remote
            .project
            .split_once('/')
            .unwrap_or((&item.remote.project, ""));
        let data = self
            .graphql(json!({
                "query": START_QUERY,
                "variables": { "owner": owner, "name": name, "number": item.remote.number },
            }))
            .await?;
        let issue = &data["repository"]["issue"];
        let today = chrono::Local::now().date_naive();
        let mine = self
            .move_to_in_progress(
                &issue["projectItems"]["nodes"],
                today,
                &item.reference,
                false,
            )
            .await?;
        if mine == Moved::NotOnProject {
            bail!(
                "{} isn't on a GitHub Project, so it has no status to change",
                item.reference
            );
        }
        let mut message = match mine {
            Moved::Already => format!("{} is already In Progress", item.reference),
            _ => format!(
                "{} is In Progress, started {}",
                item.reference,
                today.format("%a %d %b")
            ),
        };
        let parent = &issue["parent"];
        if !parent.is_null() {
            let reference = format!(
                "{}#{}",
                parent["repository"]["name"].as_str().unwrap_or_default(),
                parent["number"]
            );
            if self
                .move_to_in_progress(&parent["projectItems"]["nodes"], today, &reference, true)
                .await?
                == Moved::Changed
            {
                message.push_str(&format!(" · {reference} too"));
            }
        }
        Ok(message)
    }

    /// Sets each Project item's Status to In Progress and its Start date to `today`. With
    /// `only_from_todo`, an item whose Status isn't Todo is left alone (a parent already going).
    async fn move_to_in_progress(
        &self,
        items: &serde_json::Value,
        today: NaiveDate,
        reference: &str,
        only_from_todo: bool,
    ) -> Result<Moved> {
        let items = items.as_array().map(Vec::as_slice).unwrap_or_default();
        if items.is_empty() {
            return Ok(Moved::NotOnProject);
        }
        let mut result = Moved::Already;
        for it in items {
            let project = &it["project"];
            let status = it["status"]["name"].as_str().unwrap_or_default();
            let title = project["title"].as_str().unwrap_or_default();
            if status == "In Progress" || (only_from_todo && status != "Todo") {
                debug!(
                    reference,
                    project = title,
                    status,
                    "left the Project status as is"
                );
                continue;
            }
            let option = project["statusField"]["options"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|o| o["name"] == "In Progress")
                .and_then(|o| o["id"].as_str())
                .ok_or_else(|| anyhow::anyhow!("{title} has no In Progress status"))?;
            let set = |field: &serde_json::Value, value: serde_json::Value| {
                json!({
                    "query": SET_FIELD,
                    "variables": {
                        "project": project["id"], "item": it["id"], "field": field, "value": value,
                    },
                })
            };
            self.graphql(set(
                &project["statusField"]["id"],
                json!({ "singleSelectOptionId": option }),
            ))
            .await?;
            if !project["startField"]["id"].is_null() {
                self.graphql(set(
                    &project["startField"]["id"],
                    json!({ "date": today.to_string() }),
                ))
                .await?;
            }
            info!(reference, project = title, from = status, %today, "moved to In Progress and set its Start date");
            result = Moved::Changed;
        }
        Ok(result)
    }

    /// Fills in each issue's Project start and, from `Target date`, its due date. Without
    /// Project access the items stay as they were and the fetch goes on.
    async fn apply_project_dates(&self, items: &mut [WorkItem]) {
        use std::sync::atomic::Ordering;
        let keys: Vec<(String, u64)> = items
            .iter()
            .filter(|i| i.kind == ItemKind::Issue)
            .map(|i| (i.remote.project.clone(), i.remote.number))
            .collect();
        if keys.is_empty() {
            return;
        }
        let dates = match self.project_dates(&keys).await {
            Ok(dates) => dates,
            Err(e) => {
                if !self.dates_warned.swap(true, Ordering::Relaxed) {
                    warn!(error = %format!("{e:#}"), "left GitHub issues without Project dates because they couldn't be read; `gh auth refresh -s read:project` grants the scope");
                }
                return;
            }
        };
        for item in items.iter_mut().filter(|i| i.kind == ItemKind::Issue) {
            let Some(d) = dates.get(&(item.remote.project.clone(), item.remote.number)) else {
                continue;
            };
            item.planning.project_start = d.start;
            if d.target.is_some() {
                item.due_date = d.target;
            }
        }
    }

    fn search_item(&self, item: SearchItem, roles: Vec<Role>) -> WorkItem {
        let repo = item
            .repository_url
            .rsplitn(3, '/')
            .take(2)
            .collect::<Vec<_>>();
        let full_name = format!(
            "{}/{}",
            repo.get(1).unwrap_or(&""),
            repo.first().unwrap_or(&"")
        );
        let is_pr = item.pull_request.is_some();
        // Closed counts as done on the day it closed, like a finished chunk task.
        let completed = item
            .closed_at
            .filter(|_| item.state == "closed")
            .map(|t| t.with_timezone(&chrono::Local).date_naive());
        let sigil = if is_pr { '!' } else { '#' };
        WorkItem {
            forge: self.name.clone(),
            kind: if is_pr {
                ItemKind::MergeRequest
            } else {
                ItemKind::Issue
            },
            roles,
            reference: format!("{}{sigil}{}", repo.first().unwrap_or(&""), item.number),
            remote: RemoteId {
                project: full_name.clone(),
                number: item.number,
            },
            project: full_name,
            title: item.title,
            url: item.html_url,
            author: item.user.login,
            state: item.state,
            labels: item.labels.into_iter().map(|l| l.name).collect(),
            updated_at: item.updated_at,
            mr: is_pr.then(MrStatus::default),
            epic: None,
            start_date: None,
            due_date: None,
            planning: Planning {
                completed,
                ..Planning::default()
            },
        }
    }

    async fn enrich(&self, mut item: WorkItem, me: &str) -> WorkItem {
        if item.kind != ItemKind::MergeRequest {
            return item;
        }
        let base = format!(
            "/repos/{}/pulls/{}",
            item.remote.project, item.remote.number
        );
        let (pull, reviews) = futures::join!(
            self.get::<Pull>(base.clone()),
            self.get::<Vec<Review>>(format!("{base}/reviews"))
        );
        let mut mr = item.mr.take().unwrap_or_default();

        if let Ok(pull) = pull {
            mr.draft = pull.draft;
            mr.source_branch = pull.head.branch;
            if pull.merged == Some(true) {
                item.state = "merged".into();
            }
            match pull.mergeable_state.as_deref() {
                Some("clean" | "unstable" | "has_hooks") => mr.merge = MergeState::Mergeable,
                Some("dirty") => {
                    mr.conflicts = true;
                    mr.merge = MergeState::Blocked("conflicts".into());
                }
                Some("behind") => mr.merge = MergeState::NeedsRebase,
                Some("unknown") | None => mr.merge = MergeState::Checking,
                Some(other) => mr.merge = MergeState::Blocked(other.into()),
            }
            let checks: Result<CheckRuns> = self
                .get(format!(
                    "/repos/{}/commits/{}/check-runs",
                    item.remote.project, pull.head.sha
                ))
                .await;
            mr.pipeline = checks.ok().and_then(|c| summarise_checks(&c.check_runs));
        }

        if let Ok(reviews) = reviews {
            // Reviews come oldest first; the latest non-comment review per user is their verdict.
            let mut verdicts: Vec<(String, String)> = Vec::new();
            for review in reviews {
                let Some(user) = review.user else { continue };
                if review.state == "COMMENTED" {
                    continue;
                }
                verdicts.retain(|(u, _)| *u != user.login);
                verdicts.push((user.login, review.state));
            }
            mr.approved_by = verdicts
                .iter()
                .filter(|(_, s)| s == "APPROVED")
                .map(|(u, _)| u.clone())
                .collect();
            mr.approved_by_me = mr.approved_by.iter().any(|u| u == me);
            mr.changes_requested = verdicts.iter().any(|(_, s)| s == "CHANGES_REQUESTED");
        }

        item.mr = Some(mr);
        item
    }

    async fn write(
        &self,
        method: reqwest::Method,
        path: &str,
        body: serde_json::Value,
    ) -> Result<()> {
        self.api.send(method, path, Some(&body)).await.map(drop)
    }
}

fn summarise_checks(runs: &[CheckRun]) -> Option<PipelineState> {
    if runs.is_empty() {
        return None;
    }
    let failed = runs.iter().any(|r| {
        matches!(
            r.conclusion.as_deref(),
            Some("failure" | "timed_out" | "cancelled" | "action_required")
        )
    });
    Some(if failed {
        PipelineState::Failed
    } else if runs.iter().any(|r| r.status != "completed") {
        PipelineState::Running
    } else {
        PipelineState::Success
    })
}

#[async_trait]
impl Forge for GitHub {
    fn name(&self) -> &str {
        &self.name
    }

    #[instrument(skip_all, fields(forge = self.name()), err)]
    async fn fetch(&self) -> Result<Vec<WorkItem>> {
        let me = self.me().await?.to_string();
        let (issues, authored, assigned, reviewing) = tokio::try_join!(
            self.search(
                format!("is:open is:issue archived:false assignee:{me}"),
                Role::Assignee
            ),
            self.search(
                format!("is:open is:pr archived:false author:{me}"),
                Role::Author
            ),
            self.search(
                format!("is:open is:pr archived:false assignee:{me}"),
                Role::Assignee
            ),
            self.search(
                format!("is:open is:pr archived:false review-requested:{me}"),
                Role::Reviewer
            ),
        )?;

        let mut items = merge_duplicates(
            authored
                .into_iter()
                .chain(assigned)
                .chain(reviewing)
                .map(|(item, _)| item)
                .collect(),
        );
        items = stream::iter(items)
            .map(|i| self.enrich(i, &me))
            .buffered(8)
            .collect()
            .await;
        let parents: Vec<(WorkItem, SubIssues)> = issues
            .iter()
            .filter_map(|(item, subs)| subs.filter(|s| s.total > 0).map(|s| (item.clone(), s)))
            .collect();
        debug!(
            parents = parents.len(),
            "fetching sub-issues of the issues that have them"
        );
        let chunks: Vec<WorkItem> = stream::iter(parents)
            .map(|(parent, summary)| self.sub_issues(parent, summary, &me))
            .buffered(8)
            .collect::<Vec<_>>()
            .await
            .into_iter()
            .flatten()
            .collect();
        // Issues first: a sub-issue that's also assigned to me takes its parent from the chunk
        // copy when the two merge, since the search copy's planning is empty.
        items.extend(issues.into_iter().map(|(item, _)| item));
        items.extend(chunks);
        let mut items = merge_duplicates(items);
        self.apply_project_dates(&mut items).await;
        Ok(items)
    }

    #[instrument(skip_all, fields(forge = self.name(), item = %item.reference, action = action.verb()), err)]
    async fn perform(&self, item: &WorkItem, action: &ForgeAction) -> Result<String> {
        use reqwest::Method;
        let repo = &item.remote.project;
        let n = item.remote.number;
        let is_pr = item.kind == ItemKind::MergeRequest;
        match action {
            ForgeAction::MarkDone { .. } => bail!(
                "only tasks are marked done – close {} on GitHub",
                item.reference
            ),
            ForgeAction::StartWork if is_pr => bail!(
                "{} is a PR; only issues have a Project status here",
                item.reference
            ),
            ForgeAction::StartWork => return self.start_work(item).await,
            ForgeAction::Comment(_) if n == 0 => bail!("can only comment on issues and PRs"),
            ForgeAction::Comment(body) => {
                self.write(
                    Method::POST,
                    &format!("/repos/{repo}/issues/{n}/comments"),
                    json!({ "body": body }),
                )
                .await?
            }
            ForgeAction::Approve if is_pr => {
                self.write(
                    Method::POST,
                    &format!("/repos/{repo}/pulls/{n}/reviews"),
                    json!({ "event": "APPROVE" }),
                )
                .await?
            }
            ForgeAction::Unapprove => {
                bail!("GitHub can't unapprove; dismiss the review on the web")
            }
            ForgeAction::Merge if is_pr => {
                self.write(
                    Method::PUT,
                    &format!("/repos/{repo}/pulls/{n}/merge"),
                    json!({}),
                )
                .await?
            }
            _ => bail!("{} is not a pull request", item.reference),
        }
        Ok(format!("{} {}", action.verb(), item.reference))
    }

    /// The conversation tab only: PRs are issues to this endpoint, so it covers both, but inline
    /// review comments live elsewhere (`/pulls/{n}/comments`) and aren't shown.
    #[instrument(skip_all, fields(forge = self.name(), item = %item.reference), err)]
    async fn comments(&self, item: &WorkItem) -> Result<Vec<Comment>> {
        if item.remote.number == 0 {
            return Ok(vec![]);
        }
        // This endpoint only sorts oldest first, so take the tail of the first 100.
        let all: Vec<IssueComment> = self
            .get(format!(
                "/repos/{}/issues/{}/comments?per_page=100",
                item.remote.project, item.remote.number
            ))
            .await?;
        let skip = all.len().saturating_sub(COMMENTS);
        Ok(all
            .into_iter()
            .skip(skip)
            .map(|c| Comment {
                author: c.user.map(|u| u.login).unwrap_or_else(|| "ghost".into()),
                body: c.body.unwrap_or_default(),
                created_at: c.created_at,
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_dates_take_start_and_target_from_the_first_project_that_sets_them() {
        let issue = json!({ "projectItems": { "nodes": [
            { "fieldValues": { "nodes": [
                {},
                { "date": "2027-02-02", "field": { "name": "Start date" } },
                { "date": "2026-12-01", "field": { "name": "Something else" } },
            ] } },
            { "fieldValues": { "nodes": [
                { "date": "2027-03-01", "field": { "name": "Start date" } },
                { "date": "2027-02-05", "field": { "name": "Target date" } },
            ] } },
        ] } });
        assert_eq!(
            ProjectDates::from_issue(&issue),
            ProjectDates {
                start: Some("2027-02-02".parse().unwrap()),
                target: Some("2027-02-05".parse().unwrap()),
            }
        );
        assert_eq!(
            ProjectDates::from_issue(&json!({})),
            ProjectDates::default()
        );
    }
}

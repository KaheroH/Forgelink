//! GitHub REST. https://docs.github.com/en/rest
//!
//! Lists come from the search API, which covers every repo I can see, and TODOs are
//! notifications. Set `host` for GitHub Enterprise; it defaults to github.com.

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::{StreamExt, stream};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::json;
use tokio::sync::OnceCell;

use super::http::{self, TokenSource, base_url, client};
use super::{COMMENTS, Forge, ForgeAction};
use crate::config::ForgeConfig;
use crate::model::*;

pub struct GitHub {
    name: String,
    api: String,
    web: String,
    http: reqwest::Client,
    token: TokenSource,
    me: OnceCell<String>,
}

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

#[derive(Deserialize)]
struct Notification {
    id: String,
    reason: String,
    updated_at: DateTime<Utc>,
    subject: Subject,
    repository: Repository,
}

#[derive(Deserialize)]
struct Subject {
    title: String,
    /// API URL of the issue/PR, or null for things like check suites.
    url: Option<String>,
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
struct Repository {
    full_name: String,
    html_url: String,
}

impl GitHub {
    pub fn new(cfg: &ForgeConfig) -> Result<Self> {
        let (api, web) = match cfg.host.as_deref() {
            None | Some("github.com") => {
                ("https://api.github.com".into(), "https://github.com".into())
            }
            Some(host) => (format!("{}/api/v3", base_url(host)), base_url(host)),
        };
        Ok(GitHub {
            name: cfg.name.clone(),
            api,
            web,
            http: client()?,
            token: TokenSource::new(&cfg.token_cmd),
            me: OnceCell::new(),
        })
    }

    async fn send(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<reqwest::Response> {
        let url = format!("{}{path}", self.api);
        http::send(&self.token, |token| {
            let req = self
                .http
                .request(method.clone(), &url)
                .bearer_auth(token)
                .header("Accept", "application/vnd.github+json")
                .header("X-GitHub-Api-Version", "2022-11-28");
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

    async fn me(&self) -> Result<&str> {
        let login = self.me.get_or_try_init(|| async {
            Ok::<_, anyhow::Error>(self.get::<User>("/user").await?.login)
        });
        Ok(login.await?.as_str())
    }

    async fn search(&self, query: String, role: Role) -> Result<Vec<WorkItem>> {
        let q = urlencoding::encode(&query);
        let result: SearchResult = self
            .get(format!("/search/issues?q={q}&per_page=100"))
            .await?;
        Ok(result
            .items
            .into_iter()
            .map(|i| self.search_item(i, role))
            .collect())
    }

    fn search_item(&self, item: SearchItem, role: Role) -> WorkItem {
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
        let sigil = if is_pr { '!' } else { '#' };
        WorkItem {
            forge: self.name.clone(),
            kind: if is_pr {
                ItemKind::MergeRequest
            } else {
                ItemKind::Issue
            },
            roles: vec![role],
            todo: None,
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

    fn notification_item(&self, n: Notification) -> WorkItem {
        // API URL → web URL: .../repos/o/r/pulls/12 → https://github.com/o/r/pull/12
        let url = n
            .subject
            .url
            .as_deref()
            .and_then(|u| u.split_once("/repos/"))
            .map(|(_, path)| format!("{}/{}", self.web, path.replacen("/pulls/", "/pull/", 1)))
            .unwrap_or_else(|| n.repository.html_url.clone());
        let number = url
            .rsplit('/')
            .next()
            .and_then(|n| n.parse().ok())
            .unwrap_or_default();
        let (kind, sigil) = match n.subject.kind.as_str() {
            "PullRequest" => (ItemKind::MergeRequest, "!"),
            "Issue" => (ItemKind::Issue, "#"),
            _ => (ItemKind::Other, ""),
        };
        let repo = n
            .repository
            .full_name
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_string();
        let reference = if number > 0 {
            format!("{repo}{sigil}{number}")
        } else {
            format!("{repo} {}", n.subject.kind)
        };
        WorkItem {
            forge: self.name.clone(),
            kind,
            roles: vec![],
            todo: Some(TodoInfo {
                id: n.id,
                reason: notification_reason(&n.reason),
            }),
            remote: RemoteId {
                project: n.repository.full_name.clone(),
                number,
            },
            reference,
            project: n.repository.full_name,
            title: n.subject.title,
            url,
            author: String::new(),
            state: "open".into(),
            labels: vec![],
            updated_at: n.updated_at,
            mr: None,
            epic: None,
            start_date: None,
            due_date: None,
        }
    }

    async fn write(
        &self,
        method: reqwest::Method,
        path: &str,
        body: serde_json::Value,
    ) -> Result<()> {
        self.send(method, path, Some(&body)).await.map(drop)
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

fn notification_reason(reason: &str) -> TodoReason {
    match reason {
        "review_requested" => TodoReason::ReviewRequested,
        "assign" => TodoReason::Assigned,
        "mention" | "team_mention" => TodoReason::Mentioned,
        "author" | "comment" => TodoReason::DirectlyAddressed,
        "approval_requested" => TodoReason::ApprovalRequired,
        other => TodoReason::Other(other.to_string()),
    }
}

#[async_trait]
impl Forge for GitHub {
    fn name(&self) -> &str {
        &self.name
    }

    async fn fetch(&self) -> Result<Vec<WorkItem>> {
        let me = self.me().await?.to_string();
        let (issues, authored, assigned, reviewing, notifications) = tokio::try_join!(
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
            self.get::<Vec<Notification>>("/notifications?per_page=100"),
        )?;

        let mut items = merge_duplicates(
            authored
                .into_iter()
                .chain(assigned)
                .chain(reviewing)
                .collect(),
        );
        items = stream::iter(items)
            .map(|i| self.enrich(i, &me))
            .buffered(8)
            .collect()
            .await;
        items.extend(issues);
        items.extend(notifications.into_iter().map(|n| self.notification_item(n)));
        Ok(items)
    }

    async fn perform(&self, item: &WorkItem, action: &ForgeAction) -> Result<String> {
        use reqwest::Method;
        let repo = &item.remote.project;
        let n = item.remote.number;
        let is_pr = item.kind == ItemKind::MergeRequest;
        match action {
            ForgeAction::MarkTodoDone => {
                let Some(todo) = &item.todo else {
                    bail!("{} has no unread notification", item.reference)
                };
                // DELETE marks the thread as done (not merely read).
                self.send(
                    Method::DELETE,
                    &format!("/notifications/threads/{}", todo.id),
                    None,
                )
                .await?;
            }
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
    async fn comments(&self, item: &WorkItem) -> Result<Vec<Comment>> {
        if item.kind == ItemKind::Other || item.remote.number == 0 {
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

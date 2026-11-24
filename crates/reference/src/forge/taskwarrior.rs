//! Taskwarrior as a source of items: every pending task forgelink didn't create.
//!
//! It isn't a forge, but treating it as one means refreshing, routing actions and the Forges
//! pane all work unchanged. That is the point of the trait: the app only knows `Forge`.

use anyhow::{Result, bail};
use async_trait::async_trait;
use chrono::Utc;

use super::{Forge, ForgeAction};
use crate::config::TaskConfig;
use crate::model::*;
use crate::tracker::taskwarrior::{Task, Taskwarrior};
use crate::tracker::timewarrior::parse_stamp;

/// The source's name in the Forges pane, and what its items are routed back by.
pub const NAME: &str = "taskwarrior";

pub struct TaskSource {
    tw: Taskwarrior,
}

impl TaskSource {
    pub fn new(cfg: &TaskConfig) -> Self {
        TaskSource {
            tw: Taskwarrior {
                tag: cfg.tag.clone(),
            },
        }
    }

    fn uuid(item: &WorkItem) -> Result<uuid::Uuid> {
        match item.task_uuid() {
            Some(uuid) => Ok(uuid),
            None => bail!("{} isn't a Taskwarrior task", item.reference),
        }
    }
}

/// Priority goes in as a pseudo-label in Taskwarrior's own syntax, `priority:H`, so the
/// `[priority]` table ranks it next to forge labels and `/` can filter on it.
pub fn task_item(task: Task) -> WorkItem {
    let local_date = |stamp: &Option<String>| {
        stamp
            .as_deref()
            .and_then(|s| parse_stamp(s).ok())
            .map(|t| t.date_naive())
    };
    let mut labels = task.tags.clone();
    labels.extend(task.priority.as_ref().map(|p| format!("priority:{p}")));
    let reference = match task.id {
        Some(id) if id > 0 => format!("task {id}"),
        _ => format!("task {}", &task.uuid.to_string()[..8]),
    };
    WorkItem {
        forge: NAME.into(),
        kind: ItemKind::Task,
        roles: vec![Role::Assignee],
        todo: None,
        remote: RemoteId {
            project: String::new(),
            number: 0,
        },
        reference,
        project: task.project.clone().unwrap_or_default(),
        title: task.description.clone(),
        url: format!("{TASK_URL}{}", task.uuid),
        author: String::new(),
        state: "open".into(),
        labels,
        updated_at: task
            .modified
            .as_deref()
            .and_then(|s| parse_stamp(s).ok())
            .map_or_else(Utc::now, |t| t.to_utc()),
        mr: None,
        epic: None,
        start_date: local_date(&task.wait),
        due_date: local_date(&task.due),
    }
}

#[async_trait]
impl Forge for TaskSource {
    fn name(&self) -> &str {
        NAME
    }

    async fn fetch(&self) -> Result<Vec<WorkItem>> {
        Ok(self.tw.plain().await?.into_iter().map(task_item).collect())
    }

    async fn perform(&self, item: &WorkItem, action: &ForgeAction) -> Result<String> {
        let uuid = Self::uuid(item)?;
        match action {
            // `App::perform` stops tracking first if this is the active task.
            ForgeAction::MarkTodoDone => {
                self.tw.done(uuid).await?;
                Ok(format!("Done: {}", item.title))
            }
            // A comment on a task is an annotation: the same note, minus the forge.
            ForgeAction::Comment(body) => {
                self.tw.annotate(uuid, body).await?;
                Ok(format!("Annotated {}", item.reference))
            }
            ForgeAction::Approve | ForgeAction::Unapprove | ForgeAction::Merge => {
                bail!(
                    "{} is a Taskwarrior task, not a merge request",
                    item.reference
                )
            }
        }
    }

    /// Annotations, the nearest thing a task has to a discussion.
    async fn comments(&self, item: &WorkItem) -> Result<Vec<Comment>> {
        let Some(task) = self
            .tw
            .export(&[&Self::uuid(item)?.to_string()])
            .await?
            .pop()
        else {
            return Ok(vec![]);
        };
        let skip = task.annotations.len().saturating_sub(super::COMMENTS);
        Ok(task
            .annotations
            .into_iter()
            .skip(skip)
            .filter_map(|a| {
                Some(Comment {
                    author: "you".into(),
                    created_at: parse_stamp(&a.entry).ok()?.to_utc(),
                    body: a.description,
                })
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_becomes_an_item_keyed_by_uuid() {
        let task: Task = serde_json::from_str(
            r#"{"uuid":"0b0e6a59-61d4-4d4a-9a3c-1f2b7c0e9d11","id":4,"description":"Renew passport",
                "status":"pending","project":"home","tags":["errand"],"priority":"H",
                "wait":"20261210T060000Z","due":"20261231T060000Z"}"#,
        )
        .unwrap();
        let item = task_item(task);
        assert_eq!(item.reference, "task 4");
        assert_eq!(
            item.task_uuid().unwrap().to_string(),
            "0b0e6a59-61d4-4d4a-9a3c-1f2b7c0e9d11"
        );
        assert_eq!(item.labels, ["errand", "priority:H"]);
        assert!(item.start_date.is_some() && item.due_date.is_some());
    }
}

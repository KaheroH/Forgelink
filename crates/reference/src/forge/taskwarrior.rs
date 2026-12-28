//! Taskwarrior as a source of items: every pending task forgelink didn't create.
//!
//! It isn't a forge, but treating it as one means refreshing, routing actions and the Forges
//! pane all work unchanged. That is the point of the trait: the app only knows `Forge`.

use anyhow::{Result, bail};
use async_trait::async_trait;
use chrono::Utc;
use tracing::instrument;

use super::{Forge, ForgeAction};
use crate::config::TaskConfig;
use crate::model::*;
use crate::tracker::taskwarrior::{Task, Taskwarrior, parse_duration};
use crate::tracker::timewarrior::parse_stamp;

/// The source's name in the Forges pane, and what its items are routed back by.
pub const NAME: &str = "taskwarrior";

pub struct TaskSource {
    tw: Taskwarrior,
    /// Days of finished tasks to fetch alongside the open ones.
    history_days: u32,
}

impl TaskSource {
    pub fn new(cfg: &TaskConfig, history_days: u32) -> Self {
        TaskSource {
            tw: Taskwarrior::new(&cfg.tag),
            history_days,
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
    let completed = (task.status == "completed")
        .then(|| local_date(&task.end))
        .flatten();
    let estimate = task.estimate.as_deref().and_then(|raw| {
        let parsed = parse_duration(raw);
        if parsed.is_none() {
            tracing::warn!(
                uuid = %task.uuid,
                estimate = raw,
                "estimate isn't an ISO 8601 duration, so the default applies instead"
            );
        }
        parsed
    });
    let area = crate::area::of(task.project.as_deref().unwrap_or_default());
    let (fields, invalid) = crate::fields::AreaData::from_uda(area, &task.uda);
    for bad in invalid {
        tracing::warn!(
            uuid = %task.uuid,
            area,
            key = bad.key,
            value = %bad.value,
            "field isn't a whole number, so it's left out until fixed"
        );
    }
    let reference = match task.id {
        Some(id) if id > 0 => format!("task {id}"),
        _ => format!("task {}", &task.uuid.to_string()[..8]),
    };
    WorkItem {
        forge: NAME.into(),
        kind: ItemKind::Task,
        roles: vec![Role::Assignee],
        remote: RemoteId {
            project: String::new(),
            number: 0,
        },
        reference,
        project: task.project.clone().unwrap_or_default(),
        title: task.description.clone(),
        url: format!("{TASK_URL}{}", task.uuid),
        author: String::new(),
        state: if completed.is_some() {
            "closed"
        } else {
            "open"
        }
        .into(),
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
        planning: Planning {
            scheduled: local_date(&task.scheduled),
            estimate,
            order: task.planorder,
            parent: task.forgeparent.clone().filter(|p| !p.is_empty()),
            completed,
            started: local_date(&task.start).filter(|_| completed.is_none()),
            project_start: None,
            links: task
                .annotations
                .iter()
                .filter_map(|a| Link::from_annotation(&a.description))
                .collect(),
            fields,
            tend: crate::tendlink::Info::from_uda(&task.tend),
            closing_note: closing_note(&task),
        },
    }
}

/// The newest annotation made within two minutes of the task's end, leaving out links and the
/// dispatcher's own `tend …` lines: the note `d` saves just before `task done`.
fn closing_note(task: &Task) -> Option<String> {
    let notes: Vec<(&str, &str)> = task.annotations.iter().map(|a| (a.entry.as_str(), a.description.as_str())).collect();
    closing_note_at(task.end.as_deref()?, &notes).map(|i| task.annotations[i].description.clone())
}

/// Which of `(entry, description)` annotations is the closing note of a task that ended at
/// `end`, by the rule above. Shared with the Diary's `c`, which rewrites that annotation.
pub fn closing_note_at(end: &str, notes: &[(&str, &str)]) -> Option<usize> {
    let end = parse_stamp(end).ok()?;
    let from = end - chrono::Duration::minutes(2);
    notes
        .iter()
        .enumerate()
        .filter(|(_, (_, text))| Link::from_annotation(text).is_none() && !text.starts_with("tend "))
        .rfind(|(_, (entry, _))| parse_stamp(entry).is_ok_and(|t| t >= from))
        .map(|(i, _)| i)
}

#[async_trait]
impl Forge for TaskSource {
    fn name(&self) -> &str {
        NAME
    }

    #[instrument(skip_all, fields(forge = self.name()), err)]
    async fn fetch(&self) -> Result<Vec<WorkItem>> {
        let since =
            chrono::Local::now().date_naive() - chrono::Duration::days(self.history_days.into());
        let (open, done) = tokio::try_join!(self.tw.plain(), self.tw.completed_since(since))?;
        tracing::debug!(
            open = open.len(),
            done = done.len(),
            %since,
            "fetched open tasks and the ones finished since"
        );
        Ok(open.into_iter().chain(done).map(task_item).collect())
    }

    #[instrument(skip_all, fields(forge = self.name(), item = %item.reference, action = action.verb()), err)]
    async fn perform(&self, item: &WorkItem, action: &ForgeAction) -> Result<String> {
        let uuid = Self::uuid(item)?;
        match action {
            // `App::perform` stops tracking first if this is the active task.
            // The note goes on first, in the same job, so two `task` calls never race on it.
            ForgeAction::MarkDone { note } => {
                if let Some(note) = note {
                    self.tw.annotate(uuid, note).await?;
                }
                self.tw.done(uuid).await?;
                Ok(match note {
                    Some(_) => format!("Done, with a note: {}", item.title),
                    None => format!("Done: {}", item.title),
                })
            }
            // Only reached with time tracking off (that's when `s` means this), so no interval
            // starts unless the Timewarrior hook is installed.
            ForgeAction::StartWork => {
                self.tw.start(uuid).await?;
                Ok(format!("Started {}", item.reference))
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
    #[instrument(skip_all, fields(forge = self.name(), item = %item.reference), err)]
    async fn comments(&self, item: &WorkItem) -> Result<Vec<Comment>> {
        let Some(task) = self
            .tw
            .export(&[&Self::uuid(item)?.to_string()])
            .await?
            .pop()
        else {
            return Ok(vec![]);
        };
        // Links show in their own section, so they aren't comments too.
        let notes: Vec<_> = task
            .annotations
            .into_iter()
            .filter(|a| Link::from_annotation(&a.description).is_none())
            .collect();
        let skip = notes.len().saturating_sub(super::COMMENTS);
        Ok(notes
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
    fn the_closing_note_is_the_newest_plain_one_near_the_end() {
        let end = "20261226T020353Z";
        let notes = [
            ("20261225T213435Z", "an early note"),
            ("20261226T020300Z", "the note"),
            ("20261226T020350Z", "tend ready: in Jellyfin"),
            ("20261226T020352Z", "link: https://example.org docs"),
        ];
        assert_eq!(closing_note_at(end, &notes), Some(1));
        assert_eq!(closing_note_at(end, &notes[..1]), None);
        assert_eq!(closing_note_at("not a stamp", &notes), None);
    }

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
        assert_eq!(item.planning, Planning::default());
        assert!(item.is_open());
    }

    #[test]
    fn a_completed_task_is_done_on_the_day_it_ended() {
        let task: Task = serde_json::from_str(
            r#"{"uuid":"0b0e6a59-61d4-4d4a-9a3c-1f2b7c0e9d11","description":"write tests",
                "status":"completed","scheduled":"20261214T060000Z","end":"20261215T200000Z"}"#,
        )
        .unwrap();
        let item = task_item(task);
        assert!(item.is_done() && !item.is_open());
        let end = parse_stamp("20261215T200000Z").unwrap().date_naive();
        assert_eq!(item.planning.completed, Some(end));
    }

    #[test]
    fn a_chunk_carries_its_plan() {
        let task: Task = serde_json::from_str(
            r#"{"uuid":"0b0e6a59-61d4-4d4a-9a3c-1f2b7c0e9d11","description":"write tests",
                "status":"pending","scheduled":"20261216T060000Z","estimate":"PT1H30M",
                "planorder":20,"forgeparent":"https://code.example.com/g/p/-/issues/12"}"#,
        )
        .unwrap();
        let item = task_item(task);
        assert_eq!(item.planning.scheduled, Some("2026-12-16".parse().unwrap()));
        assert_eq!(item.planning.estimate, Some(chrono::Duration::minutes(90)));
        assert_eq!(item.planning.order, Some(20.0));
        assert_eq!(
            item.planning.parent.as_deref(),
            Some("https://code.example.com/g/p/-/issues/12")
        );
    }
}

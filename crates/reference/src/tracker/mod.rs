//! Time tracking: Taskwarrior holds what I worked on, Timewarrior holds when.
//!
//! With the `on-modify.timewarrior` hook installed, `task start`/`task stop` already drive
//! Timewarrior, so `Hook` mode only talks to Taskwarrior. `Direct` mode does both by hand.

pub mod taskwarrior;
pub mod timewarrior;

use anyhow::Result;
use chrono::{DateTime, Local, NaiveDate};

use crate::config::{TaskConfig, TimeMode};
use crate::model::WorkItem;
use taskwarrior::Taskwarrior;
use timewarrior::{Interval, parse_stamp};

#[derive(Debug, Clone)]
pub struct Active {
    pub description: String,
    /// The key of the item it belongs to – its forge URL, or `task:<uuid>` for a plain task – so
    /// the UI can highlight it. Always set; an `Option` only because old tasks may lack a uuid.
    pub url: Option<String>,
    pub since: DateTime<Local>,
}

/// Cheap, frequently refreshed state for the footer and detail pane.
#[derive(Debug, Clone, Default)]
pub struct Status {
    pub active: Option<Active>,
    pub today: Vec<Interval>,
}

impl Status {
    /// Time tracked today against a task description, which is one of the interval's tags.
    pub fn today_for(&self, description: &str) -> chrono::Duration {
        self.today
            .iter()
            .filter(|i| i.tags.iter().any(|t| t == description))
            .map(Interval::duration)
            .sum()
    }
}

#[derive(Debug, Clone)]
pub struct Note {
    pub at: DateTime<Local>,
    pub task: String,
    pub text: String,
}

/// Everything I did on one day: Timewarrior intervals plus the notes I annotated tasks with.
#[derive(Debug, Clone)]
pub struct DayLog {
    pub intervals: Vec<Interval>,
    pub notes: Vec<Note>,
}

pub struct Tracker {
    tw: Taskwarrior,
    mode: TimeMode,
}

impl Tracker {
    pub async fn new(cfg: &TaskConfig) -> Self {
        let tw = Taskwarrior {
            tag: cfg.tag.clone(),
        };
        let mode = match cfg.time {
            TimeMode::Auto => match tw.hooks_dir().await {
                Ok(dir) if dir.join("on-modify.timewarrior").exists() => TimeMode::Hook,
                _ => TimeMode::Direct,
            },
            mode => mode,
        };
        Tracker { tw, mode }
    }

    pub fn mode(&self) -> TimeMode {
        self.mode
    }

    pub async fn status(&self) -> Result<Status> {
        let active = self.tw.active().await?.into_iter().next().and_then(|t| {
            Some(Active {
                since: parse_stamp(t.start.as_deref()?).ok()?,
                url: t
                    .forgeurl
                    .or_else(|| Some(format!("{}{}", crate::model::TASK_URL, t.uuid))),
                description: t.description,
            })
        });
        let today = timewarrior::day(Local::now().date_naive()).await?;
        Ok(Status { active, today })
    }

    pub async fn day_log(&self, date: NaiveDate) -> Result<DayLog> {
        let intervals = timewarrior::day(date).await?;
        let mut notes: Vec<Note> = self
            .tw
            .ours()
            .await?
            .into_iter()
            .flat_map(|task| {
                task.annotations.into_iter().filter_map(move |a| {
                    let at = parse_stamp(&a.entry).ok()?;
                    (at.date_naive() == date).then(|| Note {
                        at,
                        task: task.description.clone(),
                        text: a.description,
                    })
                })
            })
            .collect();
        notes.sort_by_key(|n| n.at);
        Ok(DayLog { intervals, notes })
    }

    /// Copy start and due dates from the forge onto tasks that already exist. Tasks are still
    /// only created on demand; this keeps the ones that were in step when dates change.
    /// Returns how many tasks changed.
    pub async fn sync_dates(&self, items: &[WorkItem]) -> Result<usize> {
        let today = Local::now().date_naive();
        let mut changed = 0;
        for task in self.tw.open().await? {
            let Some(item) = items
                .iter()
                .find(|i| task.forgeurl.as_deref() == Some(i.url.as_str()))
            else {
                continue;
            };
            let changes = taskwarrior::date_changes(&task, item, today);
            if !changes.is_empty() {
                self.tw.modify(task.uuid, &changes).await?;
                changed += 1;
            }
        }
        Ok(changed)
    }

    /// Start tracking `item`, or stop if it is what's already being tracked.
    pub async fn toggle(&self, item: &WorkItem) -> Result<String> {
        let active = self.tw.active().await?;
        if active.iter().any(|t| {
            t.forgeurl.as_deref() == Some(item.url.as_str()) || item.task_uuid() == Some(t.uuid)
        }) {
            self.stop().await?;
            return Ok(format!("Stopped tracking {}", item.reference));
        }
        let task = self.tw.find_or_create(item).await?;
        // Timewarrior tracks one thing at a time; keep Taskwarrior's idea of "active" in step.
        for other in active {
            self.tw.stop(other.uuid).await?;
        }
        self.tw.start(task.uuid).await?;
        if self.mode == TimeMode::Direct {
            let mut tags = vec![task.description.clone()];
            tags.extend(task.project.clone());
            tags.extend(task.tags.clone());
            timewarrior::start(&tags).await?;
        }
        Ok(format!("Tracking {}", item.reference))
    }

    pub async fn stop(&self) -> Result<String> {
        let active = self.tw.active().await?;
        for task in &active {
            self.tw.stop(task.uuid).await?;
        }
        if self.mode == TimeMode::Direct {
            // Fails when nothing is running, which is fine.
            let _ = timewarrior::stop().await;
        }
        Ok(match active.first() {
            Some(t) => format!("Stopped {}", t.description),
            None => "Nothing was being tracked".into(),
        })
    }

    /// Note what I did: always on the task, and on the running interval if it's this item.
    pub async fn annotate(&self, item: &WorkItem, text: &str) -> Result<String> {
        let task = self.tw.find_or_create(item).await?;
        self.tw.annotate(task.uuid, text).await?;
        if task.start.is_some() || self.tw.active().await?.iter().any(|t| t.uuid == task.uuid) {
            timewarrior::annotate_active(text).await?;
        }
        Ok(format!("Noted on {}", item.reference))
    }
}

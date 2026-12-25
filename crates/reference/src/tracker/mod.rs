//! Time tracking: Taskwarrior holds what I worked on, Timewarrior holds when.
//!
//! Timewarrior is the source of truth for time. What's running is its open interval and
//! today's totals are its intervals, so editing them with `timew` (move, retag, delete, track)
//! is what the TUI shows. An interval belongs to an item when it carries the item's
//! `timew_tag`, which forgelink adds whenever it starts one.
//!
//! With the `on-modify.timewarrior` hook installed, `task start`/`task stop` already drive
//! Timewarrior, so `Hook` mode only talks to Taskwarrior. `Direct` mode does both by hand.

pub mod taskwarrior;
pub mod timewarrior;

use anyhow::{Result, bail};
use chrono::{Local, NaiveDate};
use tracing::{debug, info, instrument};

use crate::config::{TaskConfig, TimeMode};
use crate::model::{ItemKind, TASK_URL, WorkItem};
use taskwarrior::Taskwarrior;
use timewarrior::{Interval, parse_stamp};

/// Which of `items` the running `interval` is for. A row its tags name exactly wins over one
/// that only matches loosely: a chunk's interval is tagged `infra#12 write tests`, its own
/// description, and that also reads as an old-style interval for issue `infra#12`.
pub fn owner<'a, T>(
    interval: &Interval,
    items: &'a [T],
    item: impl Fn(&T) -> &WorkItem,
) -> Option<&'a T> {
    let exact = |i: &&T| interval.tags.iter().any(|t| t == item(i).timew_tag());
    items
        .iter()
        .find(exact)
        .or_else(|| items.iter().find(|i| belongs_to(interval, item(i))))
}

/// Whether `interval` was time spent on `item`. Either it carries the item's tag, or it is
/// from before forgelink added one and its description tag starts with the item's reference.
pub fn belongs_to(interval: &Interval, item: &WorkItem) -> bool {
    let tag = item.timew_tag();
    interval.tags.iter().any(|t| {
        t == tag
            || (item.kind != ItemKind::Task
                && t.strip_prefix(tag)
                    .is_some_and(|rest| rest.starts_with(' ')))
    })
}

/// Cheap, frequently refreshed state for the footer and detail pane.
#[derive(Debug, Clone, Default)]
pub struct Status {
    /// The open Timewarrior interval, whether forgelink started it or not.
    pub running: Option<Interval>,
    /// Key of Taskwarrior's active task. Used to tell which item `running` belongs to only when
    /// none of its tags name one.
    pub active_task: Option<String>,
    pub today: Vec<Interval>,
}

impl Status {
    /// Time tracked on `item` today.
    pub fn today_for(&self, item: &WorkItem) -> chrono::Duration {
        self.today
            .iter()
            .filter(|i| belongs_to(i, item))
            .map(Interval::duration)
            .sum()
    }
}

#[derive(Debug, Clone)]
pub struct Note {
    pub at: chrono::DateTime<Local>,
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
    #[instrument(skip_all)]
    pub async fn new(cfg: &TaskConfig) -> Self {
        let tw = Taskwarrior::unjournaled(&cfg.tag);
        let mode = match cfg.time {
            TimeMode::Auto => match tw.hooks_dir().await {
                Ok(dir) if dir.join("on-modify.timewarrior").exists() => {
                    info!(hooks = %dir.display(), "chose hook mode because on-modify.timewarrior is installed");
                    TimeMode::Hook
                }
                Ok(dir) => {
                    info!(hooks = %dir.display(), "chose direct mode because on-modify.timewarrior is missing");
                    TimeMode::Direct
                }
                Err(e) => {
                    info!(error = %format!("{e:#}"), "chose direct mode because the hooks directory is unknown");
                    TimeMode::Direct
                }
            },
            mode => {
                info!(?mode, "time mode set in config");
                mode
            }
        };
        Tracker { tw, mode }
    }

    pub fn mode(&self) -> TimeMode {
        self.mode
    }

    #[instrument(skip(self), err)]
    pub async fn status(&self) -> Result<Status> {
        if self.mode == TimeMode::Off {
            debug!("no tracking status to read because [taskwarrior] time is off");
            return Ok(Status {
                running: None,
                active_task: None,
                today: vec![],
            });
        }
        let (running, active, today) = tokio::try_join!(
            timewarrior::active(),
            self.tw.active(),
            timewarrior::day(Local::now().date_naive()),
        )?;
        let active_task = active.into_iter().next().map(|t| {
            t.forgeurl
                .unwrap_or_else(|| format!("{TASK_URL}{}", t.uuid))
        });
        debug!(
            running = running.as_ref().map(Interval::title),
            active_task = active_task.as_deref(),
            intervals_today = today.len(),
            "read tracking status"
        );
        Ok(Status {
            running,
            active_task,
            today,
        })
    }

    #[instrument(skip(self), err)]
    pub async fn day_log(&self, date: NaiveDate) -> Result<DayLog> {
        let (intervals, ours) = if self.mode == TimeMode::Off {
            // Notes only: they're Taskwarrior annotations, and timew isn't run.
            (vec![], self.tw.ours().await?)
        } else {
            tokio::try_join!(timewarrior::day(date), self.tw.ours())?
        };
        let mut notes: Vec<Note> = ours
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
        debug!(
            intervals = intervals.len(),
            notes = notes.len(),
            "read day log"
        );
        Ok(DayLog { intervals, notes })
    }

    /// Copy start and due dates from the forge onto tasks that already exist. Tasks are still
    /// only created on demand; this keeps the ones that were in step when dates change.
    /// Returns how many tasks changed.
    #[instrument(skip_all, fields(items = items.len()), ret, err)]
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
                info!(item = %item.reference, ?changes, "copying forge dates onto task");
                self.tw.modify(task.uuid, &changes).await?;
                changed += 1;
            }
        }
        Ok(changed)
    }

    /// Start tracking `item`, or stop if `tracked` says it's what's already running.
    #[instrument(skip(self, item), fields(item = %item.reference), err)]
    pub async fn toggle(&self, item: &WorkItem, tracked: bool) -> Result<String> {
        if self.mode == TimeMode::Off {
            bail!("time tracking is off ([taskwarrior] time = \"off\")");
        }
        if tracked {
            info!("stopping because the item is what's running");
            self.stop().await?;
            return Ok(format!("Stopped tracking {}", item.reference));
        }
        let task = self.tw.find_or_create(item).await?;
        // Timewarrior tracks one thing at a time; keep Taskwarrior's idea of "active" in step.
        for other in self.tw.active().await? {
            debug!(task = %other.description, "stopping the previously active task");
            self.tw.stop(other.uuid).await?;
        }
        self.tw.start(task.uuid).await?;
        let tag = item.timew_tag();
        if self.mode == TimeMode::Direct {
            let mut tags = vec![task.description.clone(), tag.to_string()];
            tags.extend(task.project.clone());
            tags.extend(task.tags.clone());
            timewarrior::start(&tags).await?;
        }
        // The hook tags intervals with the description, project and tags. The item's own tag is
        // what keeps the time counted when the title changes, so make sure it's there too.
        match timewarrior::active().await? {
            Some(running) if !running.has_tag(tag) => {
                debug!(tag, "adding the item's tag to the running interval");
                timewarrior::tag_active(&[tag]).await?;
            }
            Some(_) => {}
            None => info!("no interval is running after task start; is the hook disabled?"),
        }
        Ok(format!("Tracking {}", item.reference))
    }

    /// Stop the clock, whichever way it was started.
    #[instrument(skip(self), err)]
    pub async fn stop(&self) -> Result<String> {
        if self.mode == TimeMode::Off {
            bail!("time tracking is off ([taskwarrior] time = \"off\")");
        }
        let active = self.tw.active().await?;
        for task in &active {
            self.tw.stop(task.uuid).await?;
        }
        // In hook mode `task stop` has closed the interval already; one started with `timew`
        // directly, or in direct mode, is still open.
        let running = timewarrior::active().await?;
        if let Some(interval) = &running {
            debug!(
                interval = interval.title(),
                "closing the interval task stop left open"
            );
            timewarrior::stop().await?;
        }
        Ok(match (active.first(), running) {
            (Some(t), _) => format!("Stopped {}", t.description),
            (None, Some(i)) => format!("Stopped {}", i.title()),
            (None, None) => "Nothing was being tracked".into(),
        })
    }

    /// Note what I did: always on the task, and on the running interval if it's this item.
    #[instrument(skip(self, item, text), fields(item = %item.reference, chars = text.len()), err)]
    pub async fn annotate(&self, item: &WorkItem, text: &str, tracked: bool) -> Result<String> {
        let task = self.tw.find_or_create(item).await?;
        self.tw.annotate(task.uuid, text).await?;
        if tracked && self.mode != TimeMode::Off {
            timewarrior::annotate_active(text).await?;
        }
        Ok(format!("Noted on {}", item.reference))
    }

    /// Resolve a Taskwarrior date expression (`fri`, `eow`, `2026-12-15`) to a day.
    pub async fn date(&self, expr: &str) -> Result<NaiveDate> {
        self.tw.resolve_date(expr).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::sample;

    fn interval(tags: &[&str]) -> Interval {
        Interval {
            start: Local::now() - chrono::Duration::minutes(30),
            end: Some(Local::now()),
            tags: tags.iter().map(|t| t.to_string()).collect(),
            annotation: None,
        }
    }

    #[test]
    fn intervals_match_by_reference_even_after_a_title_change() {
        let mut item = sample("u");
        item.reference = "infra!412".into();
        item.title = "Renamed on the forge".into();
        assert!(belongs_to(&interval(&["forgelink", "infra!412"]), &item));
        assert!(
            belongs_to(&interval(&["infra!412 Fix ingress"]), &item),
            "an old interval, tagged only with the description it had then"
        );
        assert!(!belongs_to(&interval(&["infra!4123 Other"]), &item));
        assert!(!belongs_to(&interval(&["infra!41"]), &item));
    }

    #[test]
    fn a_chunk_owns_its_interval_over_its_issue() {
        let mut issue = sample("https://x/issues/12");
        issue.reference = "infra#12".into();
        let mut chunk = sample("task:0b0e6a59-61d4-4d4a-9a3c-1f2b7c0e9d11");
        chunk.kind = ItemKind::Task;
        chunk.title = "infra#12 write tests".into();
        let running = interval(&["forgelink", "infra#12 write tests"]);
        // The issue sorts first, and still loses.
        let items = vec![issue.clone(), chunk.clone()];
        assert_eq!(
            owner(&running, &items, |i| i).map(|i| &i.url),
            Some(&chunk.url)
        );
        // Tracking the issue itself is still the issue's.
        let on_issue = interval(&["forgelink", "infra#12"]);
        assert_eq!(
            owner(&on_issue, &items, |i| i).map(|i| &i.url),
            Some(&issue.url)
        );
        // And an old interval with no chunk around still counts for the issue.
        assert_eq!(
            owner(&running, &items[..1], |i| i).map(|i| &i.url),
            Some(&issue.url)
        );
    }

    #[test]
    fn plain_tasks_match_by_description() {
        let mut item = sample("task:0b0e6a59-61d4-4d4a-9a3c-1f2b7c0e9d11");
        item.kind = ItemKind::Task;
        item.reference = "task 4".into();
        item.title = "Renew passport".into();
        assert!(belongs_to(&interval(&["Renew passport"]), &item));
        assert!(!belongs_to(&interval(&["task 4"]), &item));
    }
}

//! Taskwarrior through its CLI.
//!
//! Tasks are found by a `forgeurl` UDA. Rather than asking you to define it in `.taskrc`, every
//! call passes the definition as `rc.` overrides, so there is no setup step.

use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use chrono::{Local, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::{io::AsyncWriteExt, process::Command};
use tracing::{debug, instrument};
use uuid::Uuid;

use crate::model::WorkItem;

const OVERRIDES: &[&str] = &[
    "rc.confirmation=off",
    "rc.verbose=nothing",
    "rc.uda.forgeurl.type=string",
    "rc.uda.forgeurl.label=Forge URL",
];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Task {
    pub uuid: Uuid,
    /// The short working-set id; changes as tasks are completed, so never stored.
    #[serde(default, skip_serializing)]
    pub id: Option<u64>,
    pub description: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    /// Taskwarrior's compact UTC format, `20261124T153000Z`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    #[serde(default, skip_serializing)]
    pub modified: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait: Option<String>,
    #[serde(default, skip_serializing)]
    pub annotations: Vec<Annotation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forgeurl: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Annotation {
    pub entry: String,
    pub description: String,
}

/// Taskwarrior's compact UTC stamp for a local time of day on `date`.
fn stamp(date: NaiveDate, time: NaiveTime) -> Option<String> {
    let local = date.and_time(time).and_local_timezone(Local).earliest()?;
    Some(
        local
            .with_timezone(&Utc)
            .format("%Y%m%dT%H%M%SZ")
            .to_string(),
    )
}

/// The end of the due day, so the task turns overdue when the day is over rather than as it
/// begins (which is what a bare `due:2026-12-31` would mean).
pub fn due_stamp(item: &WorkItem) -> Option<String> {
    stamp(item.due_date?, NaiveTime::from_hms_opt(23, 59, 59)?)
}

/// The start of the start day, and only while it's ahead: a past `wait` does nothing.
pub fn wait_stamp(item: &WorkItem, today: NaiveDate) -> Option<String> {
    let start = item.start_date.filter(|d| *d > today)?;
    stamp(start, NaiveTime::MIN)
}

/// `modify` arguments that bring a task's dates in line with its item. The forge wins when it
/// has a date. When it has none the task is left alone, so dates you set yourself survive.
pub fn date_changes(task: &Task, item: &WorkItem, today: NaiveDate) -> Vec<String> {
    let mut changes = vec![];
    if let Some(due) = due_stamp(item).filter(|d| task.due.as_ref() != Some(d)) {
        changes.push(format!("due:{due}"));
    }
    if let Some(wait) = wait_stamp(item, today).filter(|w| task.wait.as_ref() != Some(w)) {
        changes.push(format!("wait:{wait}"));
    }
    changes
}

/// Matches waiting tasks too. Since Taskwarrior 3 those drop out of `status:pending`, even
/// though `export` reports them as pending.
const OPEN: &[&str] = &["(", "status:pending", "or", "status:waiting", ")"];

/// `first` narrowed to open tasks.
fn open_with(first: &str) -> Vec<&str> {
    std::iter::once(first).chain(OPEN.iter().copied()).collect()
}

/// The day `task calc` printed (`2026-12-11T00:00:00`). It echoes anything it can't parse
/// as a date, durations included, so those come back as errors here.
fn parse_calc(expr: &str, out: &str) -> Result<NaiveDate> {
    NaiveDateTime::parse_from_str(out.trim(), "%Y-%m-%dT%H:%M:%S")
        .map(|t| t.date())
        .map_err(|_| anyhow!("Taskwarrior doesn't read `{expr}` as a date"))
}

pub struct Taskwarrior {
    tag: String,
}

impl Taskwarrior {
    pub fn new(tag: &str) -> Self {
        Taskwarrior { tag: tag.into() }
    }

    #[instrument(level = "debug", skip(self, stdin), fields(stdin_bytes = stdin.map(<[u8]>::len)), err)]
    async fn run(&self, args: &[&str], stdin: Option<&[u8]>) -> Result<String> {
        let started = Instant::now();
        let mut cmd = Command::new("task");
        crate::trace::tag(&mut cmd);
        cmd.args(OVERRIDES).args(args).kill_on_drop(true);
        cmd.stdin(if stdin.is_some() {
            std::process::Stdio::piped()
        } else {
            std::process::Stdio::null()
        });
        cmd.stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut child = cmd
            .spawn()
            .context("running `task` – is Taskwarrior installed?")?;
        if let Some(input) = stdin {
            let mut pipe = child.stdin.take().expect("stdin was piped");
            pipe.write_all(input).await?;
        }
        let out = child.wait_with_output().await?;
        debug!(
            status = out.status.code(),
            ms = started.elapsed().as_millis() as u64,
            stdout_bytes = out.stdout.len(),
            "task finished"
        );
        if !out.status.success() {
            bail!(
                "task {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    pub async fn export(&self, filter: &[&str]) -> Result<Vec<Task>> {
        let mut args = filter.to_vec();
        args.push("export");
        let json = self.run(&args, None).await?;
        let tasks: Vec<Task> = serde_json::from_str(&json).context("parsing `task export`")?;
        debug!(?filter, tasks = tasks.len(), "exported tasks");
        Ok(tasks)
    }

    /// All tasks forgelink created, in any state.
    pub async fn ours(&self) -> Result<Vec<Task>> {
        self.export(&[&format!("+{}", self.tag)]).await
    }

    pub async fn active(&self) -> Result<Vec<Task>> {
        self.export(&["+ACTIVE"]).await
    }

    pub async fn find(&self, item: &WorkItem) -> Result<Option<Task>> {
        // A plain task is its own task; only forge items are looked up by their URL.
        if let Some(uuid) = item.task_uuid() {
            return Ok(self.export(&[&uuid.to_string()]).await?.into_iter().next());
        }
        Ok(self
            .open()
            .await?
            .into_iter()
            .find(|t| t.forgeurl.as_deref() == Some(item.url.as_str())))
    }

    /// Pending and waiting tasks that forgelink didn't create: the rest of my to-do list.
    pub async fn plain(&self) -> Result<Vec<Task>> {
        self.export(&open_with("forgeurl:")).await
    }

    pub async fn done(&self, uuid: Uuid) -> Result<()> {
        self.run(&[&uuid.to_string(), "done"], None).await.map(drop)
    }

    /// Our pending and waiting tasks.
    pub async fn open(&self) -> Result<Vec<Task>> {
        self.export(&open_with(&format!("+{}", self.tag))).await
    }

    pub async fn modify(&self, uuid: Uuid, changes: &[String]) -> Result<()> {
        let uuid = uuid.to_string();
        let args: Vec<&str> = [uuid.as_str(), "modify"]
            .into_iter()
            .chain(changes.iter().map(String::as_str))
            .collect();
        self.run(&args, None).await.map(drop)
    }

    #[instrument(skip_all, fields(item = %item.reference), err)]
    pub async fn find_or_create(&self, item: &WorkItem) -> Result<Task> {
        if let Some(task) = self.find(item).await? {
            debug!(uuid = %task.uuid, "found the item's task");
            return Ok(task);
        }
        if item.task_uuid().is_some() {
            bail!("{} is no longer in Taskwarrior", item.reference);
        }
        // `task import` instead of `task add`: a title containing `project:x` or `+tag` would
        // otherwise be parsed as attributes.
        let task = Task {
            uuid: Uuid::new_v4(),
            description: item.task_description(),
            status: "pending".into(),
            project: Some(item.repo_name().to_string()),
            tags: vec![self.tag.clone(), item.kind.tag().to_string()],
            due: due_stamp(item),
            wait: wait_stamp(item, Local::now().date_naive()),
            forgeurl: Some(item.url.clone()),
            ..Task::default()
        };
        self.run(
            &["import", "-"],
            Some(serde_json::to_string(&task)?.as_bytes()),
        )
        .await?;
        debug!(uuid = %task.uuid, "created a task because the item had none");
        Ok(task)
    }

    pub async fn start(&self, uuid: Uuid) -> Result<()> {
        self.run(&[&uuid.to_string(), "start"], None)
            .await
            .map(drop)
    }

    pub async fn stop(&self, uuid: Uuid) -> Result<()> {
        self.run(&[&uuid.to_string(), "stop"], None).await.map(drop)
    }

    pub async fn annotate(&self, uuid: Uuid, text: &str) -> Result<()> {
        // `--` stops Taskwarrior from parsing the note for attributes.
        self.run(&[&uuid.to_string(), "annotate", "--", text], None)
            .await
            .map(drop)
    }

    /// A Taskwarrior date expression as a day. A bare offset (`+3d`) is a duration to
    /// Taskwarrior, so it is read as counting from today.
    #[instrument(skip(self), ret, err)]
    pub async fn calc_date(&self, expr: &str) -> Result<NaiveDate> {
        let expr = expr.trim();
        let full = match expr.starts_with('+') {
            true => format!("today{expr}"),
            false => expr.to_string(),
        };
        parse_calc(expr, &self.run(&["calc", &full], None).await?)
    }

    /// Where hooks live, so we can tell whether the Timewarrior hook is installed.
    pub async fn hooks_dir(&self) -> Result<std::path::PathBuf> {
        let hooks = self.run(&["_get", "rc.hooks.location"], None).await?;
        if !hooks.trim().is_empty() {
            return Ok(expand(hooks.trim()));
        }
        let data = self.run(&["_get", "rc.data.location"], None).await?;
        Ok(expand(data.trim()).join("hooks"))
    }
}

fn expand(path: &str) -> std::path::PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => dirs::home_dir().unwrap_or_default().join(rest),
        None => path.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::sample;

    fn task() -> Task {
        Task {
            description: "d".into(),
            status: "pending".into(),
            ..Task::default()
        }
    }

    #[test]
    fn copies_forge_dates_and_leaves_missing_ones_alone() {
        let today: NaiveDate = "2026-11-24".parse().unwrap();
        let mut item = sample("u");
        let mut t = task();
        t.due = Some("20990101T000000Z".into());
        assert!(
            date_changes(&t, &item, today).is_empty(),
            "no forge dates, so a hand-set due stays"
        );

        item.due_date = Some("2026-12-31".parse().unwrap());
        item.start_date = Some("2026-12-01".parse().unwrap());
        let changes = date_changes(&t, &item, today);
        assert_eq!(changes.len(), 2);
        assert!(changes[0].starts_with("due:2026123") || changes[0].starts_with("due:20270101"));

        t.due = due_stamp(&item);
        t.wait = wait_stamp(&item, today);
        assert!(date_changes(&t, &item, today).is_empty(), "already in step");
    }

    #[test]
    fn calc_output_is_a_date_or_an_error() {
        assert_eq!(
            parse_calc("fri", "2026-12-11T00:00:00\n").unwrap(),
            "2026-12-11".parse::<NaiveDate>().unwrap()
        );
        assert!(parse_calc("3d", "P3D").is_err(), "a duration, not a date");
        assert!(parse_calc("nonsense", "nonsense").is_err());
    }

    #[test]
    fn a_start_date_that_has_passed_sets_no_wait() {
        let mut item = sample("u");
        item.start_date = Some("2026-11-01".parse().unwrap());
        assert_eq!(wait_stamp(&item, "2026-11-24".parse().unwrap()), None);
    }
}

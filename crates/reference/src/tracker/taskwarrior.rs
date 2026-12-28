//! Taskwarrior through its CLI.
//!
//! Tasks are found by a `forgeurl` UDA, and planning lives in three more: `estimate`, `planorder`
//! and `forgeparent`. Life areas add their own fields (`fields::Uda`). Rather than asking you to
//! define them in `.taskrc`, every call passes the definitions as `rc.` overrides, so there is no
//! setup step.

use std::time::Instant;

use anyhow::{Context, Result, bail};
use chrono::{Local, NaiveDate, NaiveTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::{io::AsyncWriteExt, process::Command};
use tracing::{debug, instrument, warn};
use uuid::Uuid;

use crate::model::WorkItem;

const OVERRIDES: &[&str] = &[
    "rc.confirmation=off",
    "rc.verbose=nothing",
    "rc.uda.forgeurl.type=string",
    "rc.uda.forgeurl.label=Forge URL",
    "rc.uda.estimate.type=duration",
    "rc.uda.estimate.label=Estimate",
    "rc.uda.planorder.type=numeric",
    "rc.uda.planorder.label=Plan order",
    "rc.uda.forgeparent.type=string",
    "rc.uda.forgeparent.label=Forge parent",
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
    /// When it was completed or deleted.
    #[serde(default, skip_serializing)]
    pub end: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait: Option<String>,
    /// The do-date, in the same compact format as `due`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled: Option<String>,
    /// An ISO 8601 duration such as `PT1H30M`; see `parse_duration`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimate: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planorder: Option<f64>,
    /// URL of the issue or MR this task is a chunk of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forgeparent: Option<String>,
    #[serde(default, skip_serializing)]
    pub annotations: Vec<Annotation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forgeurl: Option<String>,
    /// Per-area fields (`author`, `page`, `medium`, …); see `fields`.
    #[serde(flatten)]
    pub uda: crate::fields::Uda,
    /// tend's UDAs (`tend_type`, `tend_stage`, …); see `tendlink`.
    #[serde(flatten)]
    pub tend: crate::tendlink::Uda,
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

/// Local midnight at the start of `date`, which is how a bare `scheduled:2026-12-18` is stored.
/// Falls back to the plain date on the rare day midnight doesn't exist (a DST jump at 00:00).
fn day_stamp(date: NaiveDate) -> String {
    stamp(date, NaiveTime::MIN).unwrap_or_else(|| date.to_string())
}

/// An estimate the way `task export` writes it, which `modify` and `import` also accept.
pub fn iso_duration(d: chrono::Duration) -> String {
    let minutes = d.num_minutes().max(1);
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("PT{m}M"),
        (h, 0) => format!("PT{h}H"),
        (h, m) => format!("PT{h}H{m}M"),
    }
}

/// Read `task calc` output for a date expression. Dates come back as a local
/// `2026-12-18T00:00:00`; anything else – `P3D` for `+3d`, or the input echoed back for nonsense –
/// isn't a date.
pub fn parse_calc(out: &str) -> Option<NaiveDate> {
    let out = out.trim();
    if out.len() < 10 || !matches!(out.as_bytes().get(10), None | Some(b'T')) {
        return None;
    }
    out[..10].parse().ok()
}

/// A change to a task's plan. A `None` field is left alone; `Some(None)` clears it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlanEdit {
    pub scheduled: Option<Option<NaiveDate>>,
    pub estimate: Option<Option<chrono::Duration>>,
    pub order: Option<Option<f64>>,
    pub description: Option<String>,
}

impl PlanEdit {
    pub fn is_empty(&self) -> bool {
        *self == PlanEdit::default()
    }

    /// `modify` arguments. The description goes last, after `--`, so nothing in it is read as an
    /// attribute.
    pub fn args(&self) -> Vec<String> {
        let mut args = vec![];
        if let Some(scheduled) = self.scheduled {
            args.push(format!(
                "scheduled:{}",
                scheduled.map(day_stamp).unwrap_or_default()
            ));
        }
        if let Some(estimate) = self.estimate {
            args.push(format!(
                "estimate:{}",
                estimate.map(iso_duration).unwrap_or_default()
            ));
        }
        if let Some(order) = self.order {
            args.push(format!(
                "planorder:{}",
                order.map(|o| o.to_string()).unwrap_or_default()
            ));
        }
        if let Some(description) = &self.description {
            args.push("--".into());
            args.push(description.clone());
        }
        args
    }
}

/// A task forgelink creates: a chunk of an issue, or a plain task.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NewTask {
    pub description: String,
    pub project: Option<String>,
    pub scheduled: Option<NaiveDate>,
    pub estimate: Option<chrono::Duration>,
    pub order: Option<f64>,
    /// URL of the issue or MR it's a chunk of.
    pub parent: Option<String>,
}

/// A media entry or session logged ad hoc (`J`), written whole in one import: finished ones
/// with their end, feelings, time and closing note, stamped at the end like `d` leaves them.
#[derive(Debug, Clone, PartialEq)]
pub struct Logged {
    pub uuid: Uuid,
    pub description: String,
    pub project: Option<String>,
    pub ty: Option<String>,
    pub stage: Option<tend::Stage>,
    /// The entry a session belongs to (`task:<uuid>`).
    pub parent: Option<String>,
    /// When it was finished; `None` leaves it pending.
    pub end: Option<chrono::DateTime<Utc>>,
    pub span: Option<(u32, u32)>,
    pub minutes: Option<u32>,
    pub feelings: Vec<String>,
    pub note: Option<String>,
    /// Numeric fields to set (`page`, `episode`).
    pub fields: Vec<(&'static str, u32)>,
    /// Text fields to set (`developer`, `author`).
    pub text: Vec<(&'static str, String)>,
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

/// Read a `duration` UDA as `task export` writes it: ISO 8601, e.g. `PT2H`, `PT1H30M`, `P1D`.
/// Months and years are refused, since their length depends on the date. A day is 24 hours,
/// which is what Taskwarrior means by one.
pub fn parse_duration(iso: &str) -> Option<chrono::Duration> {
    let rest = iso.strip_prefix('P')?;
    let (date, time) = rest.split_once('T').unwrap_or((rest, ""));
    let mut seconds: i64 = 0;
    for (part, units) in [
        (date, &[('W', 604_800), ('D', 86_400)][..]),
        (time, &[('H', 3_600), ('M', 60), ('S', 1)][..]),
    ] {
        let mut number = String::new();
        for c in part.chars() {
            if c.is_ascii_digit() {
                number.push(c);
                continue;
            }
            let (_, scale) = units.iter().find(|(unit, _)| *unit == c)?;
            seconds += number.parse::<i64>().ok()? * scale;
            number.clear();
        }
        if !number.is_empty() {
            return None;
        }
    }
    (rest != "T" && !rest.is_empty()).then(|| chrono::Duration::seconds(seconds))
}

/// Matches waiting tasks too. Since Taskwarrior 3 those drop out of `status:pending`, even
/// though `export` reports them as pending.
const OPEN: &[&str] = &["(", "status:pending", "or", "status:waiting", ")"];

/// `first` narrowed to open tasks.
fn open_with(first: &str) -> Vec<&str> {
    std::iter::once(first).chain(OPEN.iter().copied()).collect()
}

pub struct Taskwarrior {
    tag: String,
    /// Whether writes go in the undo journal. Time tracking's client doesn't: undoing a
    /// `task start` there would leave Timewarrior's interval running.
    journal: bool,
}

impl Taskwarrior {
    pub fn new(tag: &str) -> Self {
        Taskwarrior {
            tag: tag.into(),
            journal: true,
        }
    }

    /// A client whose writes `u` can't take back.
    pub fn unjournaled(tag: &str) -> Self {
        Taskwarrior {
            tag: tag.into(),
            journal: false,
        }
    }

    /// The task's full export, as `import` takes it back.
    async fn raw(&self, uuid: Uuid) -> Result<Option<serde_json::Value>> {
        let json = self.run(&[&uuid.to_string(), "export"], None).await?;
        let tasks: Vec<serde_json::Value> =
            serde_json::from_str(&json).context("parsing `task export`")?;
        Ok(tasks.into_iter().next().map(crate::undo::normalise))
    }

    /// Run a write on one task, journaling its state around it. `created` skips the
    /// before-export: the task doesn't exist yet.
    async fn journaled(
        &self,
        uuid: Uuid,
        created: bool,
        write: impl Future<Output = Result<String>>,
    ) -> Result<()> {
        if !self.journal || !crate::undo::recording() {
            return write.await.map(drop);
        }
        let before = match created {
            true => None,
            false => self.raw(uuid).await?,
        };
        write.await?;
        match self.raw(uuid).await? {
            Some(after) => crate::undo::record(uuid, before, after),
            None => warn!(%uuid, "the task vanished after a write, so the write can't be undone"),
        }
        Ok(())
    }

    /// Take a step back: each task returns to its state before the step, or is deleted if the
    /// step created it. Refused, with nothing changed, if any task has changed since.
    #[instrument(skip_all, fields(label = %step.label(), tasks = step.changes.len()), ret, err)]
    pub async fn undo_step(&self, step: &crate::undo::Step) -> Result<crate::undo::Applied> {
        if let Some(changed) = self.changed_since(step, |c| Some(&c.after)).await? {
            return Ok(crate::undo::Applied::Changed(changed));
        }
        for change in step.changes.iter().rev() {
            match &change.before {
                Some(before) => self.import_raw(before).await?,
                None => {
                    self.run(&[&change.uuid.to_string(), "delete"], None)
                        .await?;
                }
            }
            debug!(uuid = %change.uuid, created = change.before.is_none(), "restored the task's earlier state");
        }
        Ok(crate::undo::Applied::Done)
    }

    /// Re-apply an undone step: each task takes its state after the step.
    #[instrument(skip_all, fields(label = %step.label(), tasks = step.changes.len()), ret, err)]
    pub async fn redo_step(&self, step: &crate::undo::Step) -> Result<crate::undo::Applied> {
        if let Some(changed) = self.changed_since(step, |c| c.before.as_ref()).await? {
            return Ok(crate::undo::Applied::Changed(changed));
        }
        for change in &step.changes {
            self.import_raw(&change.after).await?;
        }
        Ok(crate::undo::Applied::Done)
    }

    /// The description of the first task in the step that's no longer as `expected` says (a
    /// task with no expected state must be deleted, as an undone creation leaves it).
    async fn changed_since(
        &self,
        step: &crate::undo::Step,
        expected: impl Fn(&crate::undo::Change) -> Option<&serde_json::Value>,
    ) -> Result<Option<String>> {
        for change in &step.changes {
            let now = self.raw(change.uuid).await?;
            let same = match (expected(change), &now) {
                (Some(want), Some(now)) => crate::undo::unchanged(now, want),
                (None, Some(now)) => now["status"] == "deleted",
                (_, None) => false,
            };
            if !same {
                let differs = match (expected(change), &now) {
                    (Some(want), Some(now)) => crate::undo::differences(now, want),
                    (None, Some(now)) => vec![format!("status: \"deleted\" → {}", now["status"])],
                    (_, None) => vec!["the task is gone".into()],
                };
                warn!(uuid = %change.uuid, description = %change.description, ?differs, "refused because the task changed after the step (another write, or a sync)");
                return Ok(Some(change.description.clone()));
            }
        }
        Ok(None)
    }

    /// Rewrite what was logged when a finished chunk or entry was finished: its feelings, its
    /// time (`None` clears it) and its closing note. The note is replaced in place, keeping its
    /// timestamp, since the Diary finds it by being within two minutes of `end`; a new note gets
    /// `end` as its time. One import, so undo sees one change.
    #[instrument(skip(self, note), fields(feelings = feelings.len(), note = note.is_some()), err)]
    pub async fn relog(&self, uuid: Uuid, feelings: &[String], minutes: Option<u32>, note: Option<&str>) -> Result<()> {
        let mut task = self.raw(uuid).await?.with_context(|| format!("task {uuid} not found"))?;
        let map = task.as_object_mut().context("task export isn't an object")?;
        let end = map.get("end").and_then(|e| e.as_str()).map(str::to_string);
        match feelings.is_empty() {
            true => drop(map.remove("feelings")),
            false => drop(map.insert("feelings".into(), feelings.join(",").into())),
        }
        match minutes {
            None => drop(map.remove(tend::uda::MINUTES)),
            Some(m) => drop(map.insert(tend::uda::MINUTES.into(), m.into())),
        }
        let mut notes: Vec<serde_json::Value> =
            map.get("annotations").and_then(|a| a.as_array()).cloned().unwrap_or_default();
        let pairs: Vec<(String, String)> = notes
            .iter()
            .map(|a| (a["entry"].as_str().unwrap_or("").to_string(), a["description"].as_str().unwrap_or("").to_string()))
            .collect();
        let refs: Vec<(&str, &str)> = pairs.iter().map(|(e, d)| (e.as_str(), d.as_str())).collect();
        let at = end.as_deref().and_then(|e| crate::forge::taskwarrior::closing_note_at(e, &refs));
        let decision = match (at, note, &end) {
            (Some(i), Some(text), _) => {
                notes[i]["description"] = text.into();
                "replaced the closing note in place"
            }
            (Some(i), None, _) => {
                notes.remove(i);
                "removed the closing note"
            }
            (None, Some(text), Some(end)) => {
                notes.push(serde_json::json!({ "entry": end, "description": text }));
                "added a closing note stamped with the task's end"
            }
            (None, Some(_), None) => "the task has no end, so the note is left out",
            (None, None, _) => "no note before or after",
        };
        debug!(%uuid, decision, "relogging a finished task");
        match notes.is_empty() {
            true => drop(map.remove("annotations")),
            false => drop(map.insert("annotations".into(), notes.into())),
        }
        self.journaled(uuid, false, async { self.import_raw(&task).await.map(|()| String::new()) }).await
    }

    async fn import_raw(&self, task: &serde_json::Value) -> Result<()> {
        self.run(
            &["import", "-"],
            Some(serde_json::to_string(task)?.as_bytes()),
        )
        .await
        .map(drop)
    }

    /// The `rc.` overrides are left out of the logged args: they are the same on every call.
    #[instrument(
        name = "task",
        level = "debug",
        skip(self, stdin),
        fields(peer = "task", stdin_bytes = stdin.map_or(0, <[u8]>::len)),
        err
    )]
    async fn run(&self, args: &[&str], stdin: Option<&[u8]>) -> Result<String> {
        let started = Instant::now();
        let mut cmd = Command::new("task");
        crate::trace::tag(&mut cmd);
        cmd.args(OVERRIDES)
            .args(crate::fields::Uda::OVERRIDES)
            .args(crate::tendlink::OVERRIDES.iter())
            .args(args)
            .kill_on_drop(true);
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

    /// Plain tasks finished on or after `since`, to show as done on the plan, plus every
    /// finished chunk however old, so an issue's `3/5 chunks` counts all of them, and every
    /// finished tend list entry (`tend_stage` set), which the Diary and Stats go back through.
    pub async fn completed_since(&self, since: NaiveDate) -> Result<Vec<Task>> {
        let after = format!("end.after:{since}");
        self.export(&[
            "forgeurl:",
            "status:completed",
            "(",
            &after,
            "or",
            "forgeparent.any:",
            "or",
            "tend_stage.any:",
            ")",
        ])
        .await
    }

    pub async fn done(&self, uuid: Uuid) -> Result<()> {
        let id = uuid.to_string();
        self.journaled(uuid, false, self.run(&[&id, "done"], None))
            .await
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
        self.journaled(Uuid::parse_str(&uuid)?, false, self.run(&args, None))
            .await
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
        let json = serde_json::to_string(&task)?;
        self.journaled(
            task.uuid,
            true,
            self.run(&["import", "-"], Some(json.as_bytes())),
        )
        .await?;
        debug!(uuid = %task.uuid, "created a task because the item had none");
        Ok(task)
    }

    /// Apply a plan change. An empty one runs nothing.
    pub async fn edit(&self, uuid: Uuid, edit: &PlanEdit) -> Result<()> {
        if edit.is_empty() {
            return Ok(());
        }
        self.modify(uuid, &edit.args()).await
    }

    /// Delete a task. Taskwarrior keeps it with status `deleted`, so it can be brought back.
    pub async fn delete(&self, uuid: Uuid) -> Result<()> {
        let id = uuid.to_string();
        self.journaled(uuid, false, self.run(&[&id, "delete"], None))
            .await
    }

    /// What day a date expression (`fri`, `eow`, `today+3d`) means, asked of Taskwarrior itself
    /// so it means the same as on the command line. A bare offset (`+3d`) is a duration to
    /// Taskwarrior, so it's read as counting from today.
    #[instrument(skip(self), ret, err)]
    pub async fn resolve_date(&self, expr: &str) -> Result<NaiveDate> {
        let expr = expr.trim();
        let full = match expr.starts_with('+') {
            true => format!("today{expr}"),
            false => expr.to_string(),
        };
        let out = self.run(&["calc", &full], None).await?;
        parse_calc(&out).with_context(|| {
            format!("`{expr}` isn't a date Taskwarrior understands (try fri, eow or +3d)")
        })
    }

    /// Create a task, tagged as ours. Through `import`, like `find_or_create`, so the
    /// description is never parsed for attributes.
    pub async fn create(&self, new: &NewTask) -> Result<Uuid> {
        let task = Task {
            uuid: Uuid::new_v4(),
            description: new.description.clone(),
            status: "pending".into(),
            project: new.project.clone(),
            tags: vec![self.tag.clone()],
            scheduled: new.scheduled.map(day_stamp),
            estimate: new.estimate.map(iso_duration),
            planorder: new.order,
            forgeparent: new.parent.clone(),
            ..Task::default()
        };
        let json = serde_json::to_string(&task)?;
        self.journaled(
            task.uuid,
            true,
            self.run(&["import", "-"], Some(json.as_bytes())),
        )
        .await?;
        Ok(task.uuid)
    }

    /// A chunk of a media entry covering `span` (pages or episodes), or an open session rolling
    /// on `days`, in one import, so undo sees one created task.
    pub async fn create_media(&self, new: &NewTask, span: Option<(u32, u32)>, days: Option<String>) -> Result<Uuid> {
        let task = Task {
            uuid: Uuid::new_v4(),
            description: new.description.clone(),
            status: "pending".into(),
            project: new.project.clone(),
            tags: vec![self.tag.clone()],
            scheduled: new.scheduled.map(day_stamp),
            estimate: new.estimate.map(iso_duration),
            planorder: new.order,
            forgeparent: new.parent.clone(),
            tend: crate::tendlink::Uda {
                tend_from: span.map(|s| s.0.into()),
                tend_to: span.map(|s| s.1.into()),
                tend_days: days,
                ..Default::default()
            },
            ..Task::default()
        };
        let json = serde_json::to_string(&task)?;
        self.journaled(
            task.uuid,
            true,
            self.run(&["import", "-"], Some(json.as_bytes())),
        )
        .await?;
        Ok(task.uuid)
    }

    /// A new entry in progress repeating the finished `old`: its title, project, tags, type,
    /// ref and media fields, less what `tend::lifecycle::carried` leaves behind (progress,
    /// feelings, the action's state), with `tend_previous` naming `old`. One import.
    #[instrument(skip(self), err)]
    pub async fn again(&self, old: Uuid, trace: &str) -> Result<Uuid> {
        let raw = self.raw(old).await?.with_context(|| format!("{old} is no longer in Taskwarrior"))?;
        let from = raw.as_object().context("task export isn't an object")?;
        let keep = |k: &str| {
            matches!(k, "description" | "project" | "tags" | tend::uda::TYPE | tend::uda::REF) || tend::uda::MEDIA.iter().any(|(n, _, _)| *n == k)
        };
        let mut task: serde_json::Map<String, serde_json::Value> =
            from.iter().filter(|(k, _)| keep(k) && tend::lifecycle::carried(k)).map(|(k, v)| (k.clone(), v.clone())).collect();
        let uuid = Uuid::new_v4();
        task.insert("uuid".into(), uuid.to_string().into());
        task.insert("status".into(), "pending".into());
        task.insert(tend::uda::STAGE.into(), tend::Stage::Task.as_str().into());
        task.insert(tend::uda::PREVIOUS.into(), format!("{}{old}", crate::model::TASK_URL).into());
        task.insert(tend::uda::TRACE.into(), trace.into());
        debug!(%uuid, %old, fields = task.len(), "again: importing the new entry");
        let json = serde_json::to_string(&serde_json::Value::Object(task))?;
        self.journaled(uuid, true, self.run(&["import", "-"], Some(json.as_bytes()))).await?;
        Ok(uuid)
    }

    /// Create a task logged ad hoc, finished or not, in one import, so undo sees one created
    /// task. A finished one's `entry` is its `end`, so a day in the past reads as that day.
    #[instrument(skip(self, l), fields(uuid = %l.uuid, finished = l.end.is_some(), stage = ?l.stage, session = l.parent.is_some()), err)]
    pub async fn create_logged(&self, l: &Logged) -> Result<Uuid> {
        let mut task = serde_json::json!({
            "uuid": l.uuid.to_string(),
            "description": l.description,
            "status": if l.end.is_some() { "completed" } else { "pending" },
            "tags": [self.tag],
        });
        let map = task.as_object_mut().expect("built as an object");
        let mut put = |k: &str, v: serde_json::Value| drop(map.insert(k.to_string(), v));
        if let Some(p) = &l.project {
            put("project", p.as_str().into());
        }
        if let Some(t) = &l.ty {
            put(tend::uda::TYPE, t.as_str().into());
        }
        if let Some(s) = l.stage {
            put(tend::uda::STAGE, s.as_str().into());
        }
        if let Some(p) = &l.parent {
            put("forgeparent", p.as_str().into());
        }
        if let Some((from, to)) = l.span {
            put(tend::uda::FROM, from.into());
            put(tend::uda::TO, to.into());
        }
        if let Some(m) = l.minutes {
            put(tend::uda::MINUTES, m.into());
        }
        if !l.feelings.is_empty() {
            put(tend::uda::FEELINGS, l.feelings.join(",").into());
        }
        for (k, v) in &l.fields {
            put(k, (*v).into());
        }
        for (k, v) in &l.text {
            put(k, v.as_str().into());
        }
        if let Some(end) = l.end {
            let at = end.format("%Y%m%dT%H%M%SZ").to_string();
            put("entry", at.as_str().into());
            put("end", at.as_str().into());
            if let Some(note) = &l.note {
                put("annotations", serde_json::json!([{ "entry": at, "description": note }]));
            }
        }
        debug!(uuid = %l.uuid, "importing a task logged ad hoc");
        self.journaled(l.uuid, true, async { self.import_raw(&task).await.map(|()| String::new()) }).await?;
        Ok(l.uuid)
    }

    pub async fn start(&self, uuid: Uuid) -> Result<()> {
        let id = uuid.to_string();
        self.journaled(uuid, false, self.run(&[&id, "start"], None))
            .await
    }

    pub async fn stop(&self, uuid: Uuid) -> Result<()> {
        let id = uuid.to_string();
        self.journaled(uuid, false, self.run(&[&id, "stop"], None))
            .await
    }

    pub async fn annotate(&self, uuid: Uuid, text: &str) -> Result<()> {
        // `--` stops Taskwarrior from parsing the note for attributes.
        let id = uuid.to_string();
        self.journaled(uuid, false, self.run(&[&id, "annotate", "--", text], None))
            .await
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

/// Point `task` and `timew` at a throwaway database for the rest of the test process, so the
/// live tests can never touch real data. Every live test calls this first; they share it.
#[cfg(test)]
pub(crate) fn sandbox() {
    static DIR: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let rc = dir.path().join("taskrc");
        let timew = dir.path().join("timew");
        std::fs::create_dir(&timew).unwrap();
        std::fs::write(
            &rc,
            format!(
                "data.location={}\nnews.version=9.9.9\n",
                dir.path().display()
            ),
        )
        .unwrap();
        // SAFETY: set once, before any live test spawns `task` or `timew`.
        unsafe {
            std::env::set_var("TASKRC", &rc);
            std::env::set_var("TASKDATA", dir.path());
            std::env::set_var("TIMEWARRIORDB", &timew);
        }
        dir
    });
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
    fn forge_dates_never_touch_the_do_date() {
        let today: NaiveDate = "2026-11-24".parse().unwrap();
        let mut item = sample("u");
        item.due_date = Some("2026-12-31".parse().unwrap());
        item.start_date = Some("2026-12-01".parse().unwrap());
        let mut t = task();
        t.scheduled = Some("20261126T060000Z".into());
        let changes = date_changes(&t, &item, today);
        assert!(!changes.is_empty(), "due and wait still sync");
        assert!(
            changes.iter().all(|c| !c.starts_with("scheduled")),
            "the plan is mine, the forge only owns the deadline: {changes:?}"
        );
    }

    #[test]
    fn plan_edits_become_modify_arguments() {
        let edit = PlanEdit {
            scheduled: Some(Some("2026-12-18".parse().unwrap())),
            estimate: Some(Some(chrono::Duration::minutes(90))),
            order: Some(Some(12.5)),
            description: Some("rename project:x".into()),
        };
        let args = edit.args();
        assert!(
            args[0].starts_with("scheduled:20261218T")
                || args[0].starts_with("scheduled:20261217T")
        );
        assert_eq!(
            args[1..],
            [
                "estimate:PT1H30M",
                "planorder:12.5",
                "--",
                "rename project:x"
            ]
        );

        let clear = PlanEdit {
            scheduled: Some(None),
            estimate: Some(None),
            order: Some(None),
            description: None,
        };
        assert_eq!(clear.args(), ["scheduled:", "estimate:", "planorder:"]);
        assert!(PlanEdit::default().args().is_empty() && PlanEdit::default().is_empty());
    }

    #[test]
    fn iso_durations_read_back() {
        for minutes in [45, 60, 90, 600] {
            let d = chrono::Duration::minutes(minutes);
            assert_eq!(parse_duration(&iso_duration(d)), Some(d));
        }
    }

    #[test]
    fn only_dates_count_from_task_calc() {
        let day: NaiveDate = "2026-12-18".parse().unwrap();
        assert_eq!(parse_calc("2026-12-18T00:00:00\n"), Some(day));
        assert_eq!(parse_calc("2026-12-18"), Some(day));
        assert_eq!(parse_calc("P3D\n"), None, "+3d is a duration");
        assert_eq!(parse_calc("nonsense"), None);
        assert_eq!(parse_calc("2026-12-18junk"), None);
    }

    /// Runs the real `task` against a throwaway database:
    /// `cargo test -p forgelink-reference -- --ignored`.
    #[tokio::test]
    #[ignore = "needs Taskwarrior installed"]
    async fn taskwarrior_round_trip() {
        sandbox();
        let tw = Taskwarrior::new("forgelink");
        let day: NaiveDate = "2026-12-17".parse().unwrap();
        let uuid = tw
            .create(&NewTask {
                description: "write tests +x project:y".into(),
                project: Some("infra".into()),
                scheduled: Some(day),
                estimate: Some(chrono::Duration::minutes(90)),
                order: Some(10.0),
                parent: Some("https://x/issues/12".into()),
            })
            .await
            .unwrap();
        let item = crate::forge::taskwarrior::task_item(
            tw.export(&[&uuid.to_string()])
                .await
                .unwrap()
                .pop()
                .unwrap(),
        );
        assert_eq!(
            item.title, "write tests +x project:y",
            "not parsed for attributes"
        );
        assert_eq!(item.project, "infra");
        assert_eq!(item.planning.scheduled, Some(day));
        assert_eq!(item.planning.estimate, Some(chrono::Duration::minutes(90)));
        assert_eq!(item.planning.order, Some(10.0));
        assert_eq!(item.planning.parent.as_deref(), Some("https://x/issues/12"));
        assert_eq!(item.planning.started, None, "not started yet");
        tw.start(uuid).await.unwrap();
        let started = crate::forge::taskwarrior::task_item(tw.export(&[&uuid.to_string()]).await.unwrap().pop().unwrap());
        assert_eq!(started.planning.started, Some(chrono::Local::now().date_naive()), "task start sets it");

        let later: NaiveDate = "2026-12-21".parse().unwrap();
        tw.edit(
            uuid,
            &PlanEdit {
                scheduled: Some(Some(later)),
                estimate: Some(None),
                order: Some(Some(-2.5)),
                description: Some("write more tests project:z".into()),
            },
        )
        .await
        .unwrap();
        let item = crate::forge::taskwarrior::task_item(
            tw.export(&[&uuid.to_string()])
                .await
                .unwrap()
                .pop()
                .unwrap(),
        );
        assert_eq!(item.title, "write more tests project:z");
        assert_eq!(
            item.project, "infra",
            "the description's project:z stayed text"
        );
        assert_eq!(item.planning.scheduled, Some(later));
        assert_eq!(item.planning.estimate, None);
        assert_eq!(item.planning.order, Some(-2.5));

        assert!(tw.resolve_date("2026-12-18").await.is_ok());
        assert!(tw.resolve_date("fri").await.is_ok());
        let today = chrono::Local::now().date_naive();
        assert_eq!(
            tw.resolve_date("+3d").await.unwrap(),
            today + chrono::Duration::days(3),
            "a bare offset counts from today"
        );
        assert!(tw.resolve_date("nonsense").await.is_err());

        // Finished long ago (as far as `since` is concerned): only the chunk still comes back.
        let plain = tw
            .create(&NewTask {
                description: "plain".into(),
                ..NewTask::default()
            })
            .await
            .unwrap();
        tw.done(plain).await.unwrap();
        let chunk = tw
            .create(&NewTask {
                description: "old chunk".into(),
                parent: Some("https://x/issues/12".into()),
                ..NewTask::default()
            })
            .await
            .unwrap();
        tw.done(chunk).await.unwrap();
        let tomorrow = chrono::Local::now().date_naive() + chrono::Duration::days(1);
        let old: Vec<Uuid> = tw
            .completed_since(tomorrow)
            .await
            .unwrap()
            .iter()
            .map(|t| t.uuid)
            .collect();
        assert!(old.contains(&chunk), "finished chunks always come back");
        assert!(
            !old.contains(&plain),
            "finished plain tasks only within the window"
        );
        let today = chrono::Local::now().date_naive() - chrono::Duration::days(1);
        assert!(
            tw.completed_since(today)
                .await
                .unwrap()
                .iter()
                .any(|t| t.uuid == plain)
        );

        tw.delete(uuid).await.unwrap();
        let task = tw
            .export(&[&uuid.to_string()])
            .await
            .unwrap()
            .pop()
            .unwrap();
        assert_eq!(task.status, "deleted");
    }

    #[test]
    fn parses_taskwarrior_durations() {
        let h = chrono::Duration::hours;
        assert_eq!(parse_duration("PT2H"), Some(h(2)));
        assert_eq!(
            parse_duration("PT1H30M"),
            Some(h(1) + chrono::Duration::minutes(30))
        );
        assert_eq!(parse_duration("P1DT2H"), Some(h(26)));
        assert_eq!(parse_duration("P1W"), Some(h(168)));
        assert_eq!(parse_duration("PT45S"), Some(chrono::Duration::seconds(45)));
        for bad in ["", "P", "PT", "2h", "P1M", "PT1H3", "PTXH"] {
            assert_eq!(parse_duration(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_start_date_that_has_passed_sets_no_wait() {
        let mut item = sample("u");
        item.start_date = Some("2026-11-01".parse().unwrap());
        assert_eq!(wait_stamp(&item, "2026-11-24".parse().unwrap()), None);
    }
}

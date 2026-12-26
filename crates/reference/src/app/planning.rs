//! Plan changes: moving tasks between days and within one, estimates, breakdowns.
//!
//! Each operation changes the rows on screen straight away, then queues its Taskwarrior writes
//! with `plan_write`. Writes run one at a time, in order, and once the queue drains Taskwarrior is
//! fetched again – which confirms the change, or takes it back if a write failed.

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Context, Result};
use chrono::{Local, NaiveDate};
use tracing::{Span, debug, info};
use uuid::Uuid;

use super::{App, Job, Msg};
use crate::forge;
use crate::model::{Link, WorkItem};
use crate::plan::editor::{Changes, DateSpec, chunk_description, parse_estimate};
use crate::plan::{self, Plan, is_weekend};
use crate::tracker::taskwarrior::{NewTask, PlanEdit, Taskwarrior};

/// Where the plan panes' day goes.
#[derive(Debug, Clone, Copy)]
pub enum DayMove {
    /// Working days, skipping empty weekends.
    Step(i64),
    Today,
    On(NaiveDate),
}

/// One write a move makes.
#[derive(Debug)]
enum Step {
    Edit(Uuid, PlanEdit),
    /// A forge item put on a day becomes a chunk of its own.
    Create(NewTask),
}

fn today() -> NaiveDate {
    Local::now().date_naive()
}

/// `Thu 17 Dec`
fn day_name(day: NaiveDate) -> String {
    day.format("%a %d %b").to_string()
}

fn plural(n: usize, what: &str) -> String {
    if n == 1 {
        format!("1 {what}")
    } else {
        format!("{n} {what}s")
    }
}

async fn resolve(tw: &Taskwarrior, date: &DateSpec) -> Result<NaiveDate> {
    match date {
        DateSpec::Day(day) => Ok(*day),
        DateSpec::Expr(expr) => tw.resolve_date(expr).await,
    }
}

/// A chunk standing in for a whole forge item: a review, or an issue not yet broken down.
fn chunk_of(item: &WorkItem, scheduled: Option<NaiveDate>, order: Option<f64>) -> NewTask {
    NewTask {
        description: chunk_description(&item.reference, &item.title),
        project: Some(item.repo_name().to_string()),
        scheduled,
        estimate: None,
        order,
        parent: Some(item.url.clone()),
    }
}

impl App {
    /// Queue a write behind any already waiting.
    pub(super) fn plan_write(
        &mut self,
        job: impl Future<Output = Result<String>> + Send + 'static,
    ) {
        self.writes_pending += 1;
        // The trace ID goes with the job, so the `task` calls it makes are tagged with it.
        let job = crate::trace::scoped(crate::trace::current(), job);
        let job: Job = Box::pin(async move { Msg::Planned(job.await) });
        if self.writes.send((Span::current(), job)).is_err() {
            self.writes_pending -= 1;
            self.state
                .notify("The write queue has stopped – restart forgelink", true);
        }
    }

    /// Change an item on screen ahead of Taskwarrior, in the rows and in the source they're
    /// rebuilt from, so another forge's refresh can't put the old value back.
    pub(super) fn patch(&mut self, key: &str, change: impl Fn(&mut WorkItem)) {
        let source = self
            .state
            .forges
            .iter_mut()
            .filter(|f| f.name == forge::taskwarrior::NAME)
            .flat_map(|f| f.items.iter_mut());
        let rows = self.state.rows.iter_mut().map(|r| &mut r.item);
        for item in source.chain(rows).filter(|i| i.key() == key) {
            change(item);
        }
    }

    pub(super) fn item(&self, key: &str) -> Option<&WorkItem> {
        self.state
            .rows
            .iter()
            .find(|r| r.item.key() == key)
            .map(|r| &r.item)
    }

    /// `P`: put sub-issues on the plan on their Project start date, as chunks. On an issue
    /// with sub-issues that means each open one; on a sub-issue, just that one. One already
    /// planned (it has a scheduled chunk) is left where it is, and one without a Project start
    /// has nowhere to go; the status line counts both.
    #[tracing::instrument(skip(self))]
    pub fn plan_from_project(&mut self) {
        let Some(item) = self.selected_item() else {
            return;
        };
        let rows = &self.state.rows;
        let subs: Vec<&WorkItem> = rows
            .iter()
            .map(|r| &r.item)
            .filter(|i| i.planning.parent.as_deref() == Some(item.key()))
            .filter(|i| i.task_uuid().is_none() && !i.is_done())
            .collect();
        let targets: Vec<&WorkItem> = if !subs.is_empty() {
            subs
        } else if item.planning.parent.is_some() && item.task_uuid().is_none() {
            rows.iter()
                .map(|r| &r.item)
                .filter(|i| i.key() == item.key())
                .collect()
        } else {
            info!(item = %item.reference, "nothing to plan from Project dates because the item has no open sub-issues and isn't one");
            self.state.notify(
                format!("{} has no open sub-issues to plan", item.reference),
                true,
            );
            return;
        };
        // A sub-issue counts as planned once any of its open chunk tasks is on a day.
        let planned = |key: &str| {
            rows.iter().any(|r| {
                r.item.planning.parent.as_deref() == Some(key)
                    && r.item.task_uuid().is_some()
                    && !r.item.is_done()
                    && r.item.planning.scheduled.is_some()
            })
        };
        let mut by_day: std::collections::BTreeMap<NaiveDate, Vec<String>> = Default::default();
        let (mut already, mut undated) = (0, 0);
        for t in &targets {
            match t.planning.project_start {
                _ if planned(t.key()) => {
                    debug!(item = %t.reference, "left as is because it's already planned");
                    already += 1;
                }
                None => {
                    debug!(item = %t.reference, "skipped because it has no Project start date");
                    undated += 1;
                }
                Some(day) => by_day.entry(day).or_default().push(t.key().to_string()),
            }
        }
        let placed: usize = by_day.values().map(Vec::len).sum();
        info!(
            item = %item.reference,
            targets = targets.len(),
            placed,
            already,
            undated,
            days = by_day.len(),
            "planning sub-issues on their Project start dates"
        );
        let range = match (by_day.keys().next(), by_day.keys().last()) {
            (Some(a), Some(b)) if a != b => format!(" on {}–{}", day_name(*a), day_name(*b)),
            (Some(a), _) => format!(" on {}", day_name(*a)),
            _ => String::new(),
        };
        let mut message = format!("Planned {}{range}", plural(placed, "sub-issue"));
        if already > 0 {
            message.push_str(&format!(" · {already} already planned, left as is"));
        }
        if undated > 0 {
            message.push_str(&format!(" · {undated} without a Project start"));
        }
        // One write for every day, so the status line ends on this summary rather than on
        // whichever day's write finished last.
        let mut steps = vec![];
        for (day, keys) in by_day {
            steps.extend(self.move_steps(&keys, Some(day), None).0);
        }
        if steps.is_empty() {
            self.state.notify(message, true);
        } else {
            self.write_steps(steps, message);
        }
    }

    /// Put `keys` on `day` at position `at` among its tasks (the end when `None`), or take them
    /// off the plan when `day` is `None`. Forge items put on a day become chunks.
    pub fn move_to(&mut self, keys: &[String], day: Option<NaiveDate>, at: Option<usize>) {
        let (steps, moved) = self.move_steps(keys, day, at);
        if moved == 0 {
            self.state.notify("Nothing there to move", true);
            return;
        }
        let done = match day {
            Some(day) => format!("Moved {} to {}", plural(moved, "task"), day_name(day)),
            None => format!("Unscheduled {}", plural(moved, "task")),
        };
        self.write_steps(steps, done);
    }

    /// What moving `keys` writes, with the rows already patched to match, and how many of
    /// the steps are the moves themselves (the rest renumber the day's other tasks).
    fn move_steps(
        &mut self,
        keys: &[String],
        day: Option<NaiveDate>,
        at: Option<usize>,
    ) -> (Vec<(String, Step)>, usize) {
        let orders: HashMap<String, f64> = match day {
            Some(day) => {
                let plan = Plan::build(&self.state.rows, today(), &self.state.plan);
                let moving: Vec<&str> = keys.iter().map(String::as_str).collect();
                let others: Vec<(&str, Option<f64>)> =
                    plan::orders(plan.day(day).map_or(&[], |d| &d.entries))
                        .into_iter()
                        .filter(|(key, _)| !moving.contains(key))
                        .collect();
                plan::place(&others, at.unwrap_or(others.len()), &moving)
                    .into_iter()
                    .map(|(key, order)| (key.to_string(), order))
                    .collect()
            }
            None => HashMap::new(),
        };

        let mut steps = vec![];
        for key in keys {
            let Some(item) = self.item(key) else {
                debug!(%key, "skipping a key that's no longer on the list");
                continue;
            };
            match (item.task_uuid(), day) {
                (Some(uuid), _) => steps.push((
                    key.clone(),
                    Step::Edit(
                        uuid,
                        PlanEdit {
                            scheduled: Some(day),
                            order: Some(orders.get(key).copied()),
                            ..PlanEdit::default()
                        },
                    ),
                )),
                (None, Some(day)) => {
                    debug!(%key, %day, "a forge item put on a day, so it gets a chunk of its own");
                    steps.push((
                        key.clone(),
                        Step::Create(chunk_of(item, Some(day), orders.get(key).copied())),
                    ));
                }
                (None, None) => debug!(%key, "a forge item is never on the plan itself"),
            }
        }
        let moved = steps.len();
        // Tasks already on the day that `place` had to renumber to make room.
        for (key, order) in &orders {
            if keys.contains(key) {
                continue;
            }
            if let Some(uuid) = self.item(key).and_then(WorkItem::task_uuid) {
                steps.push((
                    key.clone(),
                    Step::Edit(
                        uuid,
                        PlanEdit {
                            order: Some(Some(*order)),
                            ..PlanEdit::default()
                        },
                    ),
                ));
            }
        }
        if moved == 0 {
            return (vec![], 0);
        }
        debug!(
            moved,
            renumbered = steps.len() - moved,
            day = ?day,
            "moving"
        );

        for (key, step) in &steps {
            if let Step::Edit(_, edit) = step {
                let (scheduled, order) = (edit.scheduled, edit.order);
                self.patch(key, |item| {
                    if let Some(scheduled) = scheduled {
                        item.planning.scheduled = scheduled;
                    }
                    if let Some(order) = order {
                        item.planning.order = order;
                    }
                });
            }
        }
        (steps, moved)
    }

    /// Queue `steps` as one write, reporting `done` once they've all gone through.
    fn write_steps(&mut self, steps: Vec<(String, Step)>, done: String) {
        let tw = self.tw.clone();
        self.plan_write(async move {
            for (key, step) in steps {
                match step {
                    Step::Edit(uuid, edit) => tw.edit(uuid, &edit).await,
                    Step::Create(new) => tw.create(&new).await.map(drop),
                }
                .with_context(|| format!("moving {key}"))?;
            }
            Ok(done)
        });
    }

    /// Move a task `days` working days. Tasks that are carried over or unscheduled count from
    /// today, so one step later is tomorrow rather than some day already gone.
    pub fn shift(&mut self, key: &str, days: i64) {
        let Some(item) = self.item(key) else {
            self.state.notify("Nothing selected", true);
            return;
        };
        let today = today();
        let from = item.do_date().map_or(today, |d| d.max(today));
        let to = plan::shift(from, days);
        debug!(%key, %from, %to, days, "shifting, and the plan follows the task");
        // Following keeps the cursor on what moved, so pressing the key again moves the same
        // task further instead of whichever one slid into its place.
        self.state.plan_day = to;
        self.move_to(&[key.to_string()], Some(to), None);
    }

    /// Move a task `delta` places up (negative) or down within its day.
    pub fn reorder(&mut self, key: &str, delta: isize) {
        let today = today();
        let changes: Vec<(String, f64)> = {
            let Some(day) = self.item(key).and_then(WorkItem::do_date) else {
                self.state.notify(
                    "Only tasks on a day have an order – schedule it first",
                    true,
                );
                return;
            };
            if day < today {
                self.state.notify(
                    "Carried-over tasks keep their order – move it onto a day first",
                    true,
                );
                return;
            }
            let plan = Plan::build(&self.state.rows, today, &self.state.plan);
            let orders = plan::orders(plan.day(day).map_or(&[], |d| &d.entries));
            let Some(from) = orders.iter().position(|(k, _)| *k == key) else {
                return;
            };
            let to = (from as isize + delta).clamp(0, orders.len() as isize - 1) as usize;
            debug!(%key, %day, from, to, "reordering");
            plan::reorder(&orders, from, to)
                .into_iter()
                .map(|(k, order)| (k.to_string(), order))
                .collect()
        };
        if changes.is_empty() {
            return;
        }
        let mut edits = vec![];
        for (key, order) in changes {
            self.patch(&key, |item| item.planning.order = Some(order));
            if let Some(uuid) = self.item(&key).and_then(WorkItem::task_uuid) {
                edits.push((uuid, order));
            }
        }
        let tw = self.tw.clone();
        self.plan_write(async move {
            for (uuid, order) in edits {
                tw.edit(
                    uuid,
                    &PlanEdit {
                        order: Some(Some(order)),
                        ..PlanEdit::default()
                    },
                )
                .await
                .context("reordering")?;
            }
            Ok("Reordered".into())
        });
    }

    /// Pick a task up, or put it back if it's already held.
    pub fn toggle_grab(&mut self, key: &str) {
        match self.state.grabbed.iter().position(|k| k == key) {
            Some(i) => {
                self.state.grabbed.remove(i);
            }
            None => self.state.grabbed.push(key.to_string()),
        }
        let held = self.state.grabbed.len();
        debug!(held, "grab toggled");
        let drop = self.state.keys.label(crate::keys::Action::Drop);
        match held {
            0 => self.state.notify("Holding nothing", false),
            n => self.state.notify(
                format!("Holding {} – {drop} drops them on a day", plural(n, "item")),
                false,
            ),
        }
    }

    /// `x` after `V`: hold every row from `anchor` to the selection in `order` (the focused
    /// pane's rows, top to bottom), adding to what's already held.
    pub fn grab_range(&mut self, anchor: &str, order: &[String]) {
        let at = |k: &str| order.iter().position(|o| o == k);
        let (Some(a), Some(b)) = (at(anchor), self.state.selected.as_deref().and_then(at)) else {
            debug!(order = order.len(), "range ends aren't both in the focused pane, so nothing grabbed");
            return self.state.notify("The range has to start and end in this pane", true);
        };
        let (a, b) = (a.min(b), a.max(b));
        let mut added = 0;
        for key in &order[a..=b] {
            if !self.state.grabbed.contains(key) {
                self.state.grabbed.push(key.clone());
                added += 1;
            }
        }
        let drop = self.state.keys.label(crate::keys::Action::Drop);
        debug!(added, held = self.state.grabbed.len(), "range grabbed");
        self.state.notify(
            format!("Holding {} ({added} from the range) – {drop} drops them on a day", plural(self.state.grabbed.len(), "item")),
            false,
        );
    }

    /// Step the plan panes' day. Weekends are skipped unless something is planned or was done on
    /// them, the same rule the week strip uses.
    pub fn move_plan_day(&mut self, to: DayMove) {
        let from = self.state.plan_day;
        let day = match to {
            DayMove::Today => today(),
            DayMove::On(day) => day,
            DayMove::Step(n) => {
                let plan = Plan::build(&self.state.rows, today(), &self.state.plan);
                let busy =
                    |d: NaiveDate| plan.entries(d).next().is_some() || !plan.done(d).is_empty();
                let step = chrono::Duration::days(n.signum());
                let mut day = from;
                for _ in 0..n.unsigned_abs() {
                    day += step;
                    while is_weekend(day) && !busy(day) {
                        day += step;
                    }
                }
                day
            }
        };
        debug!(%from, %day, ?to, "plan day");
        self.state.plan_day = day;
    }

    /// Put everything held on `day` at `at`, in the order it was picked up.
    /// With nothing held, the selection moves by itself, so a one-off move needs no grab.
    pub fn drop_grabbed(&mut self, day: NaiveDate, at: Option<usize>) {
        let keys = if self.state.grabbed.is_empty() {
            match self.state.selected.clone() {
                Some(key) => {
                    debug!(%key, "nothing held, so the selection is dropped by itself");
                    vec![key]
                }
                None => return self.state.notify("Nothing held or selected", true),
            }
        } else {
            std::mem::take(&mut self.state.grabbed)
        };
        self.move_to(&keys, Some(day), at);
    }

    /// Schedule by what was typed: a date in Taskwarrior's syntax, or nothing to unschedule.
    pub fn schedule_at(&mut self, key: &str, input: &str) {
        let input = input.trim();
        if input.is_empty() {
            return self.move_to(&[key.to_string()], None, None);
        }
        let expr = match DateSpec::parse(input) {
            DateSpec::Day(day) => return self.move_to(&[key.to_string()], Some(day), None),
            DateSpec::Expr(expr) => expr,
        };
        let Some(item) = self.item(key).cloned() else {
            self.state.notify("Nothing selected", true);
            return;
        };
        // The day isn't known until Taskwarrior resolves it, so nothing changes on screen first,
        // and the task goes last on whatever day that turns out to be.
        let tw = self.tw.clone();
        self.plan_write(async move {
            let day = tw.resolve_date(&expr).await?;
            match item.task_uuid() {
                Some(uuid) => {
                    tw.edit(
                        uuid,
                        &PlanEdit {
                            scheduled: Some(Some(day)),
                            order: Some(None),
                            ..PlanEdit::default()
                        },
                    )
                    .await?
                }
                None => drop(tw.create(&chunk_of(&item, Some(day), None)).await?),
            }
            Ok(format!(
                "Scheduled {} for {}",
                item.reference,
                day_name(day)
            ))
        });
    }

    /// Set the estimate from what was typed (`2h`, `90m`), or clear it back to the default.
    pub fn set_estimate(&mut self, key: &str, input: &str) {
        let input = input.trim().trim_start_matches('~');
        let estimate = if input.is_empty() {
            None
        } else {
            match parse_estimate(input) {
                Some(e) => Some(e),
                None => {
                    self.state
                        .notify(format!("`{input}` isn't an estimate like 2h or 90m"), true);
                    return;
                }
            }
        };
        let Some(uuid) = self.item(key).and_then(WorkItem::task_uuid) else {
            self.state.notify(
                "Only tasks have estimates – break the item down first",
                true,
            );
            return;
        };
        self.patch(key, |item| item.planning.estimate = estimate);
        let tw = self.tw.clone();
        self.plan_write(async move {
            tw.edit(
                uuid,
                &PlanEdit {
                    estimate: Some(estimate),
                    ..PlanEdit::default()
                },
            )
            .await?;
            Ok(match estimate {
                Some(e) => format!("Estimate set to {}", plan::editor::format_estimate(e)),
                None => "Estimate cleared".into(),
            })
        });
    }

    /// `f`: write a task's changed area fields. The row changes straight away and the write
    /// joins the plan queue, so a refetch afterwards confirms it or takes it back.
    pub fn apply_fields(&mut self, item: &WorkItem, changes: Vec<crate::fields::Change>) {
        if changes.is_empty() {
            self.state.notify("Fields unchanged", false);
            return;
        }
        let Some(uuid) = item.task_uuid() else {
            return;
        };
        let area = item.area().to_string();
        let keys: Vec<&str> = changes.iter().map(|(k, _)| *k).collect();
        info!(task = %item.reference, area, ?keys, "saving area fields");
        let updated = crate::fields::apply(&area, &item.planning.fields, &changes);
        self.patch(item.key(), |i| i.planning.fields = updated.clone());
        let args = crate::fields::modify_args(&changes);
        let tw = self.tw.clone();
        let reference = item.reference.clone();
        self.plan_write(async move {
            tw.modify(uuid, &args).await?;
            Ok(format!("{reference}: {} saved", keys.join(", ")))
        });
    }

    /// `L`: save a link on a task, as a `link:` annotation, so it shows in the popup and the
    /// detail pane.
    pub fn add_link(&mut self, key: &str, input: &str) {
        let Some(link) = Link::from_input(input) else {
            self.state.notify(
                "Start with the URL (https://…), then a title if you like",
                true,
            );
            return;
        };
        let Some(uuid) = self.item(key).and_then(WorkItem::task_uuid) else {
            self.state.notify(
                "Links go on tasks – break the item down and link a chunk",
                true,
            );
            return;
        };
        debug!(%key, url = %link.url, title = link.title.as_deref(), "adding a link");
        self.patch(key, |item| item.planning.links.push(link.clone()));
        let tw = self.tw.clone();
        self.plan_write(async move {
            tw.annotate(uuid, &link.annotation()).await?;
            Ok(format!("Linked {}", link.label()))
        });
    }

    /// Delete a task. Taskwarrior keeps it as `deleted`, so `task <uuid> modify status:pending`
    /// brings it back.
    pub fn delete_task(&mut self, key: &str) {
        let Some(item) = self.item(key).cloned() else {
            self.state.notify("Nothing selected", true);
            return;
        };
        let Some(uuid) = item.task_uuid() else {
            self.state.notify(
                format!(
                    "{} isn't a task – only tasks can be deleted",
                    item.reference
                ),
                true,
            );
            return;
        };
        for fs in self
            .state
            .forges
            .iter_mut()
            .filter(|f| f.name == forge::taskwarrior::NAME)
        {
            fs.items.retain(|i| i.key() != key);
        }
        self.state.rows.retain(|r| r.item.key() != key);
        self.state.grabbed.retain(|k| k != key);
        let tw = self.tw.clone();
        self.plan_write(async move {
            tw.delete(uuid).await?;
            Ok(format!("Deleted {} ({uuid})", item.title))
        });
    }

    /// Apply what was saved in the breakdown editor for `parent`. Applied in file order; if a
    /// write fails, the ones before it stay and the message says how far it got.
    pub fn apply_breakdown(&mut self, parent: WorkItem, changes: Changes) {
        if changes.is_empty() {
            self.state.notify("Breakdown unchanged", false);
            return;
        }
        let tw: Arc<Taskwarrior> = self.tw.clone();
        self.plan_write(async move {
            let (create, edit, delete) = (
                changes.create.len(),
                changes.edit.len(),
                changes.delete.len(),
            );
            let mut applied = 0;
            let result: Result<()> = async {
                for new in changes.create {
                    let scheduled = match &new.date {
                        Some(date) => Some(resolve(&tw, date).await?),
                        None => None,
                    };
                    tw.create(&NewTask {
                        description: chunk_description(&parent.reference, &new.text),
                        project: Some(parent.repo_name().to_string()),
                        scheduled,
                        estimate: new.estimate,
                        order: None,
                        parent: Some(parent.url.clone()),
                    })
                    .await
                    .with_context(|| format!("adding \"{}\"", new.text))?;
                    applied += 1;
                }
                for change in changes.edit {
                    let scheduled = match &change.date {
                        Some(Some(date)) => Some(Some(resolve(&tw, date).await?)),
                        Some(None) => Some(None),
                        None => None,
                    };
                    tw.edit(
                        change.uuid,
                        &PlanEdit {
                            scheduled,
                            estimate: change.estimate,
                            // A new day means a new place in it: last, until reordered.
                            order: scheduled.map(|_| None),
                            description: change
                                .text
                                .map(|text| chunk_description(&parent.reference, &text)),
                        },
                    )
                    .await
                    .with_context(|| format!("changing {}", change.uuid))?;
                    applied += 1;
                }
                for uuid in changes.delete {
                    tw.delete(uuid)
                        .await
                        .with_context(|| format!("deleting {uuid}"))?;
                    applied += 1;
                }
                Ok(())
            }
            .await;
            let total = create + edit + delete;
            result.with_context(|| format!("after {applied} of {total} breakdown changes"))?;
            Ok(format!(
                "{}: {create} added, {edit} changed, {delete} deleted",
                parent.reference
            ))
        });
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::config::Config;
    use crate::model::ItemKind;
    use crate::plan::editor::NewChunk;
    use crate::tracker::taskwarrior::sandbox;

    /// Tick until every write has landed and the refetch after it has come back.
    fn settle(app: &mut App) {
        let start = Instant::now();
        loop {
            app.tick();
            if app.writes_pending == 0 && !app.state.loading() {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "never settled");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn scheduled(app: &App, key: &str) -> Option<NaiveDate> {
        app.item(key).and_then(|i| i.planning.scheduled)
    }

    fn order(app: &App, key: &str) -> Option<f64> {
        app.item(key).and_then(|i| i.planning.order)
    }

    /// `cargo test -p forgelink-reference -- --ignored`
    #[test]
    #[ignore = "needs Taskwarrior installed"]
    fn plan_operations_reach_taskwarrior() {
        sandbox();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let tw = Taskwarrior::new("forgelink");
        let day = plan::shift(today(), 2);
        let task = |name: &str, order: Option<f64>, on: Option<NaiveDate>| {
            let uuid = rt
                .block_on(tw.create(&NewTask {
                    description: format!("app test {name}"),
                    scheduled: on,
                    order,
                    ..NewTask::default()
                }))
                .unwrap();
            format!("task:{uuid}")
        };
        let a = task("a", Some(10.0), Some(day));
        let b = task("b", Some(20.0), Some(day));
        let c = task("c", Some(30.0), Some(day));
        let d = task("d", None, None);

        let cfg: Config = toml::from_str("").unwrap();
        let mut app = App::new(&cfg, rt.handle().clone()).unwrap();
        settle(&mut app);

        app.move_to(std::slice::from_ref(&d), Some(day), Some(1));
        assert_eq!(
            scheduled(&app, &d),
            Some(day),
            "on screen before the write lands"
        );
        app.shift(&a, 1);
        app.reorder(&c, -1);
        app.set_estimate(&b, "90m");
        settle(&mut app);

        assert_eq!(scheduled(&app, &d), Some(day));
        assert_eq!(order(&app, &d), Some(15.0), "between a and b");
        assert_eq!(scheduled(&app, &a), Some(plan::shift(day, 1)));
        let (b_order, c_order) = (order(&app, &b).unwrap(), order(&app, &c).unwrap());
        assert!(
            c_order < b_order && c_order > 15.0,
            "c now sits between d and b"
        );
        assert_eq!(
            app.item(&b).unwrap().planning.estimate,
            Some(chrono::Duration::minutes(90))
        );

        app.toggle_grab(&b);
        app.toggle_grab(&c);
        app.drop_grabbed(plan::shift(day, 1), Some(0));
        app.schedule_at(&d, "fri");
        settle(&mut app);
        let friday = rt.block_on(tw.resolve_date("fri")).unwrap();
        assert!(app.state.grabbed.is_empty());
        assert_eq!(scheduled(&app, &b), Some(plan::shift(day, 1)));
        assert!(
            order(&app, &b) < order(&app, &c),
            "dropped in the order grabbed"
        );
        assert!(order(&app, &c) < order(&app, &a), "both ahead of a");
        assert_eq!(scheduled(&app, &d), Some(friday));

        let mut parent = crate::model::sample("https://x/issues/77");
        parent.kind = ItemKind::Issue;
        parent.reference = "x#77".into();
        app.apply_breakdown(
            parent,
            Changes {
                create: vec![NewChunk {
                    text: "app test chunk".into(),
                    estimate: Some(chrono::Duration::hours(2)),
                    date: Some(DateSpec::Expr("fri".into())),
                }],
                edit: vec![],
                delete: vec![a.strip_prefix("task:").unwrap().parse().unwrap()],
            },
        );
        settle(&mut app);
        assert!(app.item(&a).is_none(), "deleted");
        let chunk = app
            .state
            .rows
            .iter()
            .find(|r| r.item.title == "x#77 app test chunk")
            .expect("the new chunk was fetched");
        assert_eq!(
            chunk.item.planning.parent.as_deref(),
            Some("https://x/issues/77")
        );
        assert_eq!(chunk.item.planning.scheduled, Some(friday));
        assert_eq!(
            chunk.item.project, "proj",
            "the parent's repo, from `group/proj`"
        );

        app.delete_task(&d);
        assert!(app.item(&d).is_none(), "gone from the screen at once");
        settle(&mut app);
        assert!(app.item(&d).is_none());
        assert!(!app.state.message.as_ref().unwrap().error);
    }
}

//! Planning rules: which day each task sits on, how full each day is, what is still waiting to be
//! planned, and where a moved task ends up.
//!
//! Like `sort`, everything here is a pure function over rows, so the rules are
//! tested without Taskwarrior or a terminal. Panes draw a `Plan`; the moves (`shift`, `place`,
//! `reorder`) return the values to write and leave the writing to the app.
//!
//! Only tasks sit on days. An issue or MR gets onto the plan by being broken into chunks – tasks
//! whose `forgeparent` points back at it – and until then it waits in the backlog. A task with
//! chunks of its own (a book split into sessions) leaves the backlog the same way.

pub mod editor;

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{Datelike, Duration, NaiveDate, Weekday};
use tracing::trace;

use crate::app::Row;
use crate::config::PlanConfig;
use crate::model::ItemKind;

/// A task on a day.
pub struct Entry<'a> {
    pub row: &'a Row,
    /// Its own estimate, or the configured default.
    pub estimate: Duration,
    /// The issue or MR it is a chunk of, when that is on my list.
    pub parent: Option<&'a Row>,
    /// The earlier of its own `due` and its parent's.
    pub deadline: Option<NaiveDate>,
}

impl Entry<'_> {
    /// Planned for after the day it has to be done by. A task's own `due` counts even when it's
    /// left over from before the task was scheduled: then it's a nudge to clear it.
    pub fn late(&self) -> bool {
        matches!(
            (self.row.item.do_date(), self.deadline),
            (Some(day), Some(deadline)) if day > deadline
        )
    }
}

/// One day of the plan. Past days only hold what got done on them.
pub struct Day<'a> {
    pub date: NaiveDate,
    /// Still to do, in the order I mean to do them.
    pub entries: Vec<Entry<'a>>,
    /// Finished on this day, whatever day they were planned for.
    pub done: Vec<Entry<'a>>,
    /// Open items due this day whose deadline isn't already their do-date: issues and MRs, and
    /// tasks scheduled on some other day.
    pub deadlines: Vec<&'a Row>,
}

impl Day<'_> {
    fn new(date: NaiveDate) -> Self {
        Day {
            date,
            entries: vec![],
            done: vec![],
            deadlines: vec![],
        }
    }
}

/// A day as the week strip shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaySummary {
    pub date: NaiveDate,
    /// Open and finished together, so a full day stays full as things get ticked off.
    pub load: Duration,
    /// Of `load`, how much is finished.
    pub done_load: Duration,
    /// Open tasks.
    pub tasks: usize,
    pub done: usize,
    pub over: bool,
}

/// Why something is in the backlog, in the order the backlog groups ties.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Waiting {
    /// A task with no do-date.
    Unscheduled,
    /// My issue or MR, with no chunks yet.
    BreakDown,
    /// Someone else's MR to review, scheduled as a chunk of its own.
    Review,
}

pub struct BacklogEntry<'a> {
    pub row: &'a Row,
    pub why: Waiting,
    pub deadline: Option<NaiveDate>,
    /// The deadline is within `warn_days` (or past) and nothing for it is scheduled.
    pub urgent: bool,
}

pub struct Plan<'a> {
    pub today: NaiveDate,
    pub capacity: Duration,
    /// Planned before today and not done yet, oldest first. They count as today's work until
    /// they're moved or finished.
    pub carried_over: Vec<Entry<'a>>,
    days: BTreeMap<NaiveDate, Day<'a>>,
    /// Soonest deadline first.
    pub backlog: Vec<BacklogEntry<'a>>,
}

impl<'a> Plan<'a> {
    pub fn build(rows: &'a [Row], today: NaiveDate, cfg: &PlanConfig) -> Plan<'a> {
        let by_key: HashMap<&str, &Row> = rows.iter().map(|r| (r.item.key(), r)).collect();
        let chunked: HashSet<&str> = rows
            .iter()
            .filter_map(|r| r.item.planning.parent.as_deref())
            .collect();
        let warn_until = today + Duration::days(cfg.warn_days.into());
        let mut days: BTreeMap<NaiveDate, Day> = BTreeMap::new();
        let mut backlog = vec![];
        let mut placed: Vec<(NaiveDate, Entry)> = vec![];
        let entry = |row: &'a Row| {
            let parent = row
                .item
                .planning
                .parent
                .as_deref()
                .and_then(|key| by_key.get(key).copied());
            Entry {
                row,
                estimate: row
                    .item
                    .planning
                    .estimate
                    .unwrap_or_else(|| cfg.default_estimate()),
                parent,
                deadline: [row.item.due_date, parent.and_then(|p| p.item.due_date)]
                    .into_iter()
                    .flatten()
                    .min(),
            }
        };

        for row in rows {
            let item = &row.item;
            // Inbox notes and list items aren't planned work; see `tendlink`.
            if !item.on_plan() {
                continue;
            }
            if let Some(day) = item.planning.completed {
                let entry = entry(row);
                days.entry(day)
                    .or_insert_with(|| Day::new(day))
                    .done
                    .push(entry);
                continue;
            }
            if !item.is_open() {
                continue;
            }
            if item.kind != ItemKind::Task {
                if let Some(due) = item.due_date {
                    mark_deadline(&mut days, row, due, today);
                }
                // Waiting items are hidden elsewhere until their start date; here too.
                if chunked.contains(item.key()) || item.is_waiting(today) {
                    continue;
                }
                let mine =
                    item.is_mine() && matches!(item.kind, ItemKind::Issue | ItemKind::MergeRequest);
                backlog.push(BacklogEntry {
                    row,
                    why: if mine {
                        Waiting::BreakDown
                    } else {
                        Waiting::Review
                    },
                    deadline: item.due_date,
                    urgent: item.due_date.is_some_and(|d| d <= warn_until),
                });
                continue;
            }

            // With nothing scheduled, `due` is the do-date, so it'd only mark its own day twice.
            if item.planning.scheduled.is_some()
                && let Some(due) = item.due_date
            {
                mark_deadline(&mut days, row, due, today);
            }
            let entry = entry(row);
            let deadline = entry.deadline;
            match item.do_date() {
                Some(day) => placed.push((day, entry)),
                None if item.is_waiting(today) => {}
                // A task with chunks (a book split into sessions, say) is planned through them,
                // as a broken-down issue is.
                None if chunked.contains(item.key()) => {}
                None => backlog.push(BacklogEntry {
                    row,
                    why: Waiting::Unscheduled,
                    deadline,
                    urgent: deadline.is_some_and(|d| d <= warn_until),
                }),
            }
        }

        // Oldest first, so what has waited longest is at the top of today.
        placed.sort_by(|(a_day, a), (b_day, b)| a_day.cmp(b_day).then_with(|| by_order(a, b)));
        let mut carried_over = vec![];
        for (day, entry) in placed {
            if day < today {
                carried_over.push(entry);
            } else {
                days.entry(day)
                    .or_insert_with(|| Day::new(day))
                    .entries
                    .push(entry);
            }
        }
        for day in days.values_mut() {
            day.entries.sort_by(by_order);
            day.done.sort_by(by_order);
            day.deadlines
                .sort_by(|a, b| a.item.reference.cmp(&b.item.reference));
        }
        backlog.sort_by(|a, b| {
            soonest(a.deadline, b.deadline)
                .then(a.why.cmp(&b.why))
                .then_with(|| rank(b.row).cmp(&rank(a.row)))
                .then_with(|| a.row.item.reference.cmp(&b.row.item.reference))
        });

        trace!(
            %today,
            rows = rows.len(),
            carried_over = carried_over.len(),
            days = days.len(),
            backlog = backlog.len(),
            "built the plan"
        );
        Plan {
            today,
            capacity: cfg.capacity(),
            carried_over,
            days,
            backlog,
        }
    }

    pub fn day(&self, date: NaiveDate) -> Option<&Day<'a>> {
        self.days.get(&date)
    }

    /// Everything to do on `date`: for today, what's carried over comes first.
    pub fn entries(&self, date: NaiveDate) -> impl Iterator<Item = &Entry<'a>> {
        let carried: &[Entry] = if date == self.today {
            &self.carried_over
        } else {
            &[]
        };
        carried
            .iter()
            .chain(self.day(date).into_iter().flat_map(|d| &d.entries))
    }

    /// What got finished on `date`.
    pub fn done(&self, date: NaiveDate) -> &[Entry<'a>] {
        self.day(date).map_or(&[], |d| &d.done)
    }

    pub fn summary(&self, date: NaiveDate) -> DaySummary {
        let sum = |entries: &mut dyn Iterator<Item = &Entry>| {
            entries.fold((0, Duration::zero()), |(n, load), e| {
                (n + 1, load + e.estimate)
            })
        };
        let (tasks, open_load) = sum(&mut self.entries(date));
        let (done, done_load) = sum(&mut self.done(date).iter());
        let load = open_load + done_load;
        DaySummary {
            date,
            load,
            done_load,
            tasks,
            done,
            over: load > self.capacity,
        }
    }

    /// The Monday-to-Friday week holding `anchor`, plus a weekend day when tasks are planned or
    /// were finished on it.
    pub fn week(&self, anchor: NaiveDate) -> Vec<DaySummary> {
        let monday = anchor - Duration::days(anchor.weekday().num_days_from_monday().into());
        (0..7)
            .map(|i| monday + Duration::days(i))
            .filter(|d| {
                !is_weekend(*d) || self.entries(*d).next().is_some() || !self.done(*d).is_empty()
            })
            .map(|d| self.summary(d))
            .collect()
    }

    /// Days after today with tasks or deadlines on them. Empty days, weekends included, are left
    /// out.
    pub fn agenda(&self) -> impl Iterator<Item = &Day<'a>> {
        let tomorrow = self.today + Duration::days(1);
        self.days.range(tomorrow..).map(|(_, day)| day)
    }
}

/// How far an issue or MR's chunks have got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub done: usize,
    pub total: usize,
    /// The soonest do-date among the open chunks, if any are on a day.
    pub next: Option<NaiveDate>,
}

/// Chunk progress for every parent with chunks, keyed by the parent's key (its URL).
pub fn progress(rows: &[Row]) -> HashMap<&str, Progress> {
    let mut out: HashMap<&str, Progress> = HashMap::new();
    for row in rows {
        let Some(parent) = row.item.planning.parent.as_deref() else {
            continue;
        };
        let p = out.entry(parent).or_insert(Progress {
            done: 0,
            total: 0,
            next: None,
        });
        p.total += 1;
        if row.item.is_done() {
            p.done += 1;
        } else if let Some(day) = row.item.do_date() {
            p.next = Some(p.next.map_or(day, |n| n.min(day)));
        }
    }
    out
}

/// Chunks of an item that is on the list, which the items pane folds into their parent. A
/// chunk whose issue has left the list (closed, or reassigned) stays visible on its own.
pub fn folded_chunks(rows: &[Row]) -> HashSet<&str> {
    let keys: HashSet<&str> = rows.iter().map(|r| r.item.key()).collect();
    rows.iter()
        .filter(|r| {
            r.item
                .planning
                .parent
                .as_deref()
                .is_some_and(|p| keys.contains(p))
        })
        .map(|r| r.item.key())
        .collect()
}

/// Note `row` on the day it's due, unless that day has already passed.
fn mark_deadline<'a>(
    days: &mut BTreeMap<NaiveDate, Day<'a>>,
    row: &'a Row,
    due: NaiveDate,
    today: NaiveDate,
) {
    if due >= today {
        days.entry(due)
            .or_insert_with(|| Day::new(due))
            .deadlines
            .push(row);
    }
}

/// Lowest `order` first and unordered tasks last, then highest priority, then reference.
fn by_order(a: &Entry, b: &Entry) -> Ordering {
    let order = |e: &Entry| e.row.item.planning.order;
    let ordered = match (order(a), order(b)) {
        (Some(x), Some(y)) => x.total_cmp(&y),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    };
    ordered
        .then_with(|| rank(b.row).cmp(&rank(a.row)))
        .then_with(|| a.row.item.reference.cmp(&b.row.item.reference))
}

fn rank(row: &Row) -> Option<i64> {
    row.priority.as_ref().map(|p| p.rank)
}

/// Earlier dates first, `None` last.
fn soonest(a: Option<NaiveDate>, b: Option<NaiveDate>) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

pub fn is_weekend(date: NaiveDate) -> bool {
    matches!(date.weekday(), Weekday::Sat | Weekday::Sun)
}

/// `days` working days from `date`, skipping weekends either way. From a weekend, one day
/// forward is Monday and one back is Friday.
pub fn shift(date: NaiveDate, days: i64) -> NaiveDate {
    let step = Duration::days(days.signum());
    let mut day = date;
    for _ in 0..days.unsigned_abs() {
        day += step;
        while is_weekend(day) {
            day += step;
        }
    }
    day
}

/// Gap between orders when a day is numbered from scratch.
const STEP: f64 = 10.0;
/// Below this, midpoints stop being distinct enough to trust, so the day gets renumbered.
const MIN_GAP: f64 = 1e-3;

/// A day's tasks as `(key, order)`, in display order: the shape `place` and `reorder` take.
pub fn orders<'a>(entries: &[Entry<'a>]) -> Vec<(&'a str, Option<f64>)> {
    entries
        .iter()
        .map(|e| (e.row.item.key(), e.row.item.planning.order))
        .collect()
}

/// New orders for `moving`, inserted at position `at` among `others` – a day's tasks in display
/// order, not counting the ones being moved. Usually only the moved tasks change, taking evenly
/// spaced orders between their new neighbours. When there's no room between them, or a task on
/// the day has no order yet, the whole day is renumbered in steps of ten and every task whose
/// order changes is returned.
pub fn place<'k>(
    others: &[(&'k str, Option<f64>)],
    at: usize,
    moving: &[&'k str],
) -> Vec<(&'k str, f64)> {
    if moving.is_empty() {
        return vec![];
    }
    let at = at.min(others.len());
    let n = moving.len() as f64;
    let ordered: Option<Vec<f64>> = others.iter().map(|(_, o)| *o).collect();
    match ordered {
        Some(orders) => {
            let span = STEP * (n + 1.0);
            let (lo, hi) = match (at.checked_sub(1).map(|i| orders[i]), orders.get(at)) {
                (None, None) => (0.0, span),
                (Some(lo), None) => (lo, lo + span),
                (None, Some(&hi)) => (hi - span, hi),
                (Some(lo), Some(&hi)) => (lo, hi),
            };
            let gap = (hi - lo) / (n + 1.0);
            if gap >= MIN_GAP {
                return moving
                    .iter()
                    .enumerate()
                    .map(|(i, key)| (*key, lo + gap * (i as f64 + 1.0)))
                    .collect();
            }
            trace!(
                lo,
                hi, "no room between the neighbours, so renumbering the day"
            );
        }
        None => trace!("a task on the day has no order yet, so renumbering the day"),
    }
    let mut all = others.to_vec();
    all.splice(at..at, moving.iter().map(|key| (*key, None)));
    all.iter()
        .enumerate()
        .filter_map(|(i, (key, old))| {
            let new = STEP * (i as f64 + 1.0);
            (*old != Some(new)).then_some((*key, new))
        })
        .collect()
}

/// Move the task at `from` so it ends up at position `to` of the same day.
pub fn reorder<'k>(day: &[(&'k str, Option<f64>)], from: usize, to: usize) -> Vec<(&'k str, f64)> {
    if from >= day.len() || from == to {
        return vec![];
    }
    let mut others = day.to_vec();
    let (key, _) = others.remove(from);
    place(&others, to, &[key])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Role, sample};
    use crate::sort::Priority;

    fn date(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    /// Wednesday.
    const TODAY: &str = "2026-12-16";

    fn task(key: &str) -> Row {
        let mut item = sample(&format!("task:{key}"));
        item.kind = ItemKind::Task;
        item.reference = key.into();
        Row {
            item,
            priority: None,
        }
    }

    fn on(key: &str, day: &str) -> Row {
        let mut row = task(key);
        row.item.planning.scheduled = Some(date(day));
        row
    }

    fn issue(key: &str, roles: Vec<Role>) -> Row {
        let mut row = task(key);
        row.item.url = key.into();
        row.item.kind = ItemKind::Issue;
        row.item.roles = roles;
        row
    }

    fn keys<'a>(entries: impl Iterator<Item = &'a Entry<'a>>) -> Vec<&'a str> {
        entries.map(|e| e.row.item.reference.as_str()).collect()
    }

    fn build(rows: &[Row]) -> Plan<'_> {
        Plan::build(rows, date(TODAY), &PlanConfig::default())
    }

    #[test]
    fn tasks_land_on_their_do_date_and_leftovers_carry_over() {
        let mut due_only = task("due-only");
        due_only.item.due_date = Some(date("2026-12-17"));
        let mut closed = on("closed", TODAY);
        closed.item.state = "closed".into();
        let rows = [
            on("today", TODAY),
            on("monday", "2026-12-14"),
            on("last-week", "2026-12-09"),
            due_only,
            closed,
            task("unscheduled"),
        ];
        let plan = build(&rows);
        assert_eq!(keys(plan.carried_over.iter()), ["last-week", "monday"]);
        assert_eq!(
            keys(plan.entries(date(TODAY))),
            ["last-week", "monday", "today"],
            "carried over first, then today's own"
        );
        assert_eq!(keys(plan.entries(date("2026-12-17"))), ["due-only"]);
        assert_eq!(plan.backlog.len(), 1);
        assert_eq!(plan.backlog[0].why, Waiting::Unscheduled);
    }

    #[test]
    fn a_day_runs_by_order_then_priority() {
        let mut first = on("b-first", TODAY);
        first.item.planning.order = Some(5.0);
        let mut second = on("a-second", TODAY);
        second.item.planning.order = Some(10.0);
        let mut urgent = on("z-urgent", TODAY);
        urgent.priority = Some(Priority {
            rank: 3,
            label: "H".into(),
        });
        let rows = [on("y-plain", TODAY), urgent, second, first];
        let plan = build(&rows);
        assert_eq!(
            keys(plan.entries(date(TODAY))),
            ["b-first", "a-second", "z-urgent", "y-plain"]
        );
    }

    #[test]
    fn todays_load_counts_carried_over_and_flags_over_capacity() {
        let six_hours = || {
            let mut long = on("long", TODAY);
            long.item.planning.estimate = Some(Duration::hours(4));
            vec![long, on("default", TODAY), on("left", "2026-12-15")]
        };
        let rows = six_hours();
        let today = build(&rows).summary(date(TODAY));
        assert_eq!((today.tasks, today.load), (3, Duration::hours(6)));
        assert!(!today.over, "exactly at capacity is fine");

        let mut rows = six_hours();
        rows.push(on("one-more", TODAY));
        assert!(build(&rows).summary(date(TODAY)).over);
    }

    fn finished(key: &str, day: &str) -> Row {
        let mut row = on(key, "2026-12-14");
        row.item.state = "closed".into();
        row.item.planning.completed = Some(date(day));
        row
    }

    #[test]
    fn finished_tasks_show_as_done_on_the_day_they_ended() {
        let rows = [
            finished("planned-monday", "2026-12-15"),
            finished("sunday-chore", "2026-12-13"),
            on("still-open", TODAY),
            finished("done-today", TODAY),
        ];
        let plan = build(&rows);
        assert!(plan.carried_over.is_empty(), "finished isn't left over");
        assert_eq!(
            keys(plan.done(date("2026-12-15")).iter()),
            ["planned-monday"]
        );
        assert!(
            plan.done(date("2026-12-14")).is_empty(),
            "not the day it was planned"
        );
        assert_eq!(keys(plan.entries(date(TODAY))), ["still-open"]);
        assert_eq!(keys(plan.done(date(TODAY)).iter()), ["done-today"]);

        let today = plan.summary(date(TODAY));
        assert_eq!(
            (today.tasks, today.done, today.load, today.done_load),
            (1, 1, Duration::hours(2), Duration::hours(1)),
            "finished work still fills the day"
        );
        let last_week: Vec<NaiveDate> = plan
            .week(date("2026-12-09"))
            .iter()
            .map(|d| d.date)
            .collect();
        assert_eq!(
            last_week.last(),
            Some(&date("2026-12-13")),
            "Sunday shows for its chore"
        );
        assert!(
            plan.agenda().all(|d| d.date > date(TODAY)),
            "history stays out of the agenda"
        );
        assert!(plan.backlog.is_empty());
    }

    #[test]
    fn the_week_is_weekdays_plus_weekends_with_tasks() {
        let rows = [on("saturday", "2026-12-19")];
        let plan = build(&rows);
        let week: Vec<NaiveDate> = plan.week(date(TODAY)).iter().map(|d| d.date).collect();
        let expected: Vec<NaiveDate> = [14, 15, 16, 17, 18, 19]
            .iter()
            .map(|d| date(&format!("2026-12-{d}")))
            .collect();
        assert_eq!(week, expected, "Mon–Fri, Saturday for its task, no Sunday");
    }

    #[test]
    fn the_agenda_shows_future_days_with_their_deadlines() {
        let mut issue_due = issue("infra#12", vec![Role::Assignee]);
        issue_due.item.due_date = Some(date("2026-12-21"));
        let mut scheduled_with_due = on("chunk", "2026-12-17");
        scheduled_with_due.item.due_date = Some(date("2026-12-22"));
        let mut due_only = task("due-only");
        due_only.item.due_date = Some(date("2026-12-18"));
        let rows = [on("today", TODAY), issue_due, scheduled_with_due, due_only];
        let plan = build(&rows);
        let agenda: Vec<(NaiveDate, Vec<&str>, Vec<&str>)> = plan
            .agenda()
            .map(|d| {
                (
                    d.date,
                    keys(d.entries.iter()),
                    d.deadlines
                        .iter()
                        .map(|r| r.item.reference.as_str())
                        .collect(),
                )
            })
            .collect();
        assert_eq!(
            agenda,
            [
                (date("2026-12-17"), vec!["chunk"], vec![]),
                (date("2026-12-18"), vec!["due-only"], vec![]),
                (date("2026-12-21"), vec![], vec!["infra#12"]),
                (date("2026-12-22"), vec![], vec!["chunk"]),
            ],
            "today stays out; a due-only task isn't its own deadline marker"
        );
    }

    #[test]
    fn planning_after_a_deadline_is_flagged_whoever_owns_it() {
        let mut parent = issue("https://x/issues/1", vec![Role::Assignee]);
        parent.item.due_date = Some(date("2026-12-17"));
        let mut chunk = on("chunk", "2026-12-18");
        chunk.item.planning.parent = Some("https://x/issues/1".into());
        let mut own = on("own", "2026-12-18");
        own.item.due_date = Some(date("2026-12-17"));
        let mut fine = on("fine", "2026-12-17");
        fine.item.due_date = Some(date("2026-12-17"));
        let rows = [parent, chunk, own, fine];
        let plan = build(&rows);
        let late: Vec<(&str, bool)> = plan
            .day(date("2026-12-18"))
            .unwrap()
            .entries
            .iter()
            .chain(&plan.day(date("2026-12-17")).unwrap().entries)
            .map(|e| (e.row.item.reference.as_str(), e.late()))
            .collect();
        assert_eq!(late, [("chunk", true), ("own", true), ("fine", false)]);
    }

    #[test]
    fn the_backlog_holds_what_isnt_planned_soonest_deadline_first() {
        let mut broken_down = issue("https://x/issues/1", vec![Role::Assignee]);
        broken_down.item.reference = "broken-down".into();
        let mut chunk = task("unscheduled-chunk");
        chunk.item.planning.parent = Some("https://x/issues/1".into());
        broken_down.item.due_date = Some(date("2026-12-18"));
        let mut needs_breakdown = issue("https://x/issues/2", vec![Role::Assignee]);
        needs_breakdown.item.reference = "needs-breakdown".into();
        needs_breakdown.item.due_date = Some(date("2027-01-15"));
        let mut review = issue("https://x/mr/3", vec![Role::Reviewer]);
        review.item.kind = ItemKind::MergeRequest;
        review.item.reference = "review".into();
        let mut later = issue("https://x/issues/5", vec![Role::Assignee]);
        later.item.reference = "later".into();
        later.item.start_date = Some(date("2027-02-01"));

        let book = task("book");
        let mut session = on("session", "2026-12-18");
        session.item.planning.parent = Some("task:book".into());

        let rows = [broken_down, chunk, needs_breakdown, review, later, book, session];
        let plan = build(&rows);
        let backlog: Vec<(&str, Waiting, bool)> = plan
            .backlog
            .iter()
            .map(|b| (b.row.item.reference.as_str(), b.why, b.urgent))
            .collect();
        assert_eq!(
            backlog,
            [
                ("unscheduled-chunk", Waiting::Unscheduled, true),
                ("needs-breakdown", Waiting::BreakDown, false),
                ("review", Waiting::Review, false),
            ],
            "the chunked issue and task and the waiting one stay out; the chunk inherits its parent's deadline"
        );
    }

    #[test]
    fn shifting_skips_weekends_both_ways() {
        let friday = date("2026-12-18");
        assert_eq!(shift(friday, 1), date("2026-12-21"));
        assert_eq!(shift(date("2026-12-21"), -1), friday);
        assert_eq!(shift(date(TODAY), 3), date("2026-12-21"));
        assert_eq!(
            shift(date("2026-12-19"), 1),
            date("2026-12-21"),
            "Saturday → Monday"
        );
        assert_eq!(shift(date("2026-12-20"), -1), friday, "Sunday → Friday");
        assert_eq!(shift(friday, 0), friday);
    }

    #[test]
    fn placing_takes_the_midpoint_and_renumbers_only_when_it_must() {
        let day = [("a", Some(10.0)), ("b", Some(20.0)), ("c", Some(30.0))];
        assert_eq!(place(&day, 1, &["x"]), [("x", 15.0)]);
        assert_eq!(place(&day, 0, &["x"]), [("x", 0.0)]);
        assert_eq!(place(&day, 3, &["x"]), [("x", 40.0)]);
        assert_eq!(place(&day, 9, &["x"]), [("x", 40.0)], "past the end clamps");
        assert_eq!(place(&[], 0, &["x", "y"]), [("x", 10.0), ("y", 20.0)]);
        assert_eq!(
            place(&day, 1, &["x", "y"]),
            [("x", 10.0 + 10.0 / 3.0), ("y", 10.0 + 20.0 / 3.0)]
        );

        let unordered = [("a", Some(10.0)), ("b", None)];
        assert_eq!(
            place(&unordered, 1, &["x"]),
            [("x", 20.0), ("b", 30.0)],
            "a gets to keep 10"
        );

        let cramped = [("a", Some(1.0)), ("b", Some(1.0005))];
        assert_eq!(
            place(&cramped, 1, &["x"]),
            [("a", 10.0), ("x", 20.0), ("b", 30.0)]
        );
    }

    #[test]
    fn reordering_moves_one_task_within_its_day() {
        let day = [("a", Some(10.0)), ("b", Some(20.0)), ("c", Some(30.0))];
        assert_eq!(reorder(&day, 0, 1), [("a", 25.0)], "a goes after b");
        assert_eq!(reorder(&day, 2, 0), [("c", 0.0)]);
        assert_eq!(reorder(&day, 1, 2), [("b", 40.0)]);
        assert!(reorder(&day, 1, 1).is_empty());
        assert!(reorder(&day, 5, 0).is_empty());
    }

    #[test]
    fn progress_counts_every_chunk_and_finds_the_next_day() {
        let parent = issue("https://x/issues/1", vec![Role::Assignee]);
        let chunk = |key: &str| {
            let mut row = task(key);
            row.item.planning.parent = Some("https://x/issues/1".into());
            row
        };
        let mut done = chunk("done");
        done.item.planning.completed = Some(date("2026-12-01"));
        done.item.state = "closed".into();
        let mut thu = chunk("thu");
        thu.item.planning.scheduled = Some(date("2026-12-17"));
        let mut tue = chunk("tue");
        tue.item.planning.scheduled = Some(date("2026-12-15"));
        let loose = chunk("loose");
        let mut orphan = task("orphan");
        orphan.item.planning.parent = Some("https://x/issues/gone".into());
        let rows = vec![parent, done, thu, tue, loose, orphan, task("plain")];

        let progress = progress(&rows);
        assert_eq!(
            progress["https://x/issues/1"],
            Progress {
                done: 1,
                total: 4,
                next: Some(date("2026-12-15"))
            }
        );
        assert_eq!(progress["https://x/issues/gone"].total, 1);

        let folded = folded_chunks(&rows);
        assert_eq!(folded.len(), 4);
        assert!(!folded.contains("task:orphan"), "its issue isn't listed");
        assert!(!folded.contains("task:plain"));
    }
}

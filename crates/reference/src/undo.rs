//! Undo and redo for forgelink's own Taskwarrior writes.
//!
//! Every write through a journaling [`Taskwarrior`](crate::tracker::taskwarrior::Taskwarrior)
//! records the task's full export before and after it. Writes made under one trace ID (one
//! keypress, however many `task` calls it took) form one step. Undoing a step imports each
//! task's first recorded state back (`task import` replaces a task whole, `start`, `end` and
//! annotations included), or deletes a task the step created. Redo imports the last state.
//!
//! The journal lives for the process: quitting forgets it.

use std::collections::VecDeque;
use std::sync::{LazyLock, Mutex};

use serde_json::Value;
use tracing::{debug, info};
use uuid::Uuid;

/// Steps kept; the oldest are dropped past this.
const DEPTH: usize = 200;
/// Background trace IDs remembered as not undoable.
const SKIPPED: usize = 64;

/// One task's states around a step: `before` is `None` when the step created it.
#[derive(Debug, Clone)]
pub struct Change {
    pub uuid: Uuid,
    pub description: String,
    pub before: Option<Value>,
    pub after: Value,
}

#[derive(Debug, Clone)]
pub struct Step {
    pub trace: Option<String>,
    pub changes: Vec<Change>,
}

impl Step {
    /// What the status bar names: the one task's description, or a count.
    pub fn label(&self) -> String {
        match self.changes.as_slice() {
            [one] => one.description.clone(),
            many => format!("{} tasks", many.len()),
        }
    }
}

/// How an undo or redo went, short of `task` failing to run.
#[derive(Debug)]
pub enum Applied {
    Done,
    /// The named task changed after the journal last saw it, so nothing was written.
    Changed(String),
}

#[derive(Default)]
struct Journal {
    undo: VecDeque<Step>,
    redo: Vec<Step>,
    skipped: VecDeque<String>,
}

static JOURNAL: LazyLock<Mutex<Journal>> = LazyLock::new(Mutex::default);

fn journal() -> std::sync::MutexGuard<'static, Journal> {
    // A panic while holding the lock leaves plain data behind; carry on with it.
    JOURNAL.lock().unwrap_or_else(|e| e.into_inner())
}

/// Mark a background job's trace as not undoable: work no key asked for (word counts, say)
/// shouldn't be what `u` takes back.
pub fn skip(trace: &str) {
    let mut j = journal();
    j.skipped.push_back(trace.to_string());
    if j.skipped.len() > SKIPPED {
        j.skipped.pop_front();
    }
}

/// Whether writes under the current trace go in the journal.
pub fn recording() -> bool {
    match crate::trace::current() {
        Some(id) => !journal().skipped.contains(&id),
        None => true,
    }
}

/// Record one write. A write under the same trace as the newest step joins it; a task already
/// in that step keeps its first `before` and takes the new `after`. Any new write clears redo.
pub fn record(uuid: Uuid, before: Option<Value>, after: Value) {
    let trace = crate::trace::current();
    let description = after["description"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let mut j = journal();
    j.redo.clear();
    let joins = j
        .undo
        .back()
        .is_some_and(|s| s.trace.is_some() && s.trace == trace);
    if !joins {
        j.undo.push_back(Step {
            trace: trace.clone(),
            changes: Vec::new(),
        });
        if j.undo.len() > DEPTH {
            j.undo.pop_front();
        }
    }
    let step = j.undo.back_mut().expect("just pushed");
    match step.changes.iter_mut().find(|c| c.uuid == uuid) {
        Some(c) => c.after = after,
        None => step.changes.push(Change {
            uuid,
            description,
            before,
            after,
        }),
    }
    debug!(%uuid, trace = trace.as_deref(), joined = joins, steps = j.undo.len(), "journaled a Taskwarrior write");
}

pub fn pop_undo() -> Option<Step> {
    journal().undo.pop_back()
}

pub fn pop_redo() -> Option<Step> {
    journal().redo.pop()
}

/// Put a step back where it came from, after an undo or redo that didn't go through.
pub fn restore_undo(step: Step) {
    journal().undo.push_back(step);
}

pub fn restore_redo(step: Step) {
    journal().redo.push(step);
}

/// After an undo: the step can be redone.
pub fn undone(step: Step) {
    info!(label = %step.label(), "undid a step; it can be redone");
    journal().redo.push(step);
}

/// After a redo: the step can be undone again, without clearing what else can be redone.
pub fn redone(step: Step) {
    journal().undo.push_back(step);
}

/// Strip what Taskwarrior computes on export (`id`, `urgency`) so states compare and import
/// cleanly.
pub fn normalise(mut task: Value) -> Value {
    if let Some(map) = task.as_object_mut() {
        map.remove("id");
        map.remove("urgency");
    }
    task
}

/// The fields that differ between two states, `modified` and computed fields aside, each as
/// `field: expected → now`.
pub fn differences(now: &Value, expected: &Value) -> Vec<String> {
    let (now, expected) = (normalise(now.clone()), normalise(expected.clone()));
    let empty = serde_json::Map::new();
    let (n, e) = (
        now.as_object().unwrap_or(&empty),
        expected.as_object().unwrap_or(&empty),
    );
    let mut keys: Vec<&String> = n
        .keys()
        .chain(e.keys())
        .filter(|k| *k != "modified")
        .collect();
    keys.sort();
    keys.dedup();
    keys.into_iter()
        .filter(|k| !same(n.get(*k), e.get(*k)))
        .map(|k| {
            format!(
                "{k}: {} → {}",
                e.get(k).unwrap_or(&Value::Null),
                n.get(k).unwrap_or(&Value::Null)
            )
        })
        .collect()
}

/// Whether the task still looks as the journal last left it, ignoring `modified` (an import
/// sets it to the imported value; anything else touching the task changes more than that).
pub fn unchanged(now: &Value, expected: &Value) -> bool {
    differences(now, expected).is_empty()
}

/// Equal as Taskwarrior means it: numbers by value, since a numeric UDA comes back as `10`
/// from an import and `10.0` from a `modify`.
fn same(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (Some(Value::Number(x)), Some(Value::Number(y))) => x.as_f64() == y.as_f64(),
        (Some(Value::Array(x)), Some(Value::Array(y))) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same(Some(x), Some(y)))
        }
        _ => a == b,
    }
}

#[cfg(test)]
pub(crate) fn reset() {
    *journal() = Journal::default();
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The journal is one per process, and tests run in parallel.
    static LOCK: Mutex<()> = Mutex::new(());

    fn task(desc: &str, project: &str) -> Value {
        json!({ "uuid": "x", "description": desc, "project": project, "id": 3, "urgency": 1.5 })
    }

    #[test]
    fn writes_under_one_trace_form_one_step_keeping_the_first_before() {
        let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        let u = Uuid::new_v4();
        let _t = crate::trace::enter("aaaa0001");
        record(u, Some(task("a", "one")), task("a", "two"));
        record(u, Some(task("a", "two")), task("a", "three"));
        drop(_t);
        let step = pop_undo().expect("a step");
        assert_eq!(step.changes.len(), 1);
        assert_eq!(step.changes[0].before.as_ref().unwrap()["project"], "one");
        assert_eq!(step.changes[0].after["project"], "three");
    }

    #[test]
    fn a_new_write_clears_redo_and_skipped_traces_are_not_recorded() {
        let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        let u = Uuid::new_v4();
        let _t = crate::trace::enter("aaaa0002");
        record(u, None, task("b", "x"));
        drop(_t);
        let step = pop_undo().unwrap();
        undone(step);
        assert!(journal().redo.len() == 1);
        let _t = crate::trace::enter("aaaa0003");
        record(u, None, task("b", "y"));
        assert!(journal().redo.is_empty());
        drop(_t);
        skip("aaaa0004");
        let _t = crate::trace::enter("aaaa0004");
        assert!(!recording());
    }

    #[test]
    fn unchanged_ignores_computed_fields() {
        let mut later = task("c", "p");
        later["urgency"] = json!(9.0);
        later["id"] = json!(7);
        later["modified"] = json!("20270101T000000Z");
        assert!(unchanged(&later, &task("c", "p")));
        assert!(!unchanged(&task("c", "q"), &task("c", "p")));
        let mut float = task("c", "p");
        float["planorder"] = json!(10.0);
        let mut int = task("c", "p");
        int["planorder"] = json!(10);
        assert!(
            unchanged(&float, &int),
            "10 and 10.0 are the same planorder"
        );
    }
}

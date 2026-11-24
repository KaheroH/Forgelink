//! Ordering rules for items and epics: priority from labels, and the sort modes the panes cycle.
//!
//! Like `next_steps`, everything here is a pure function, so the rules are tested without a
//! terminal. A sort is a primary key plus a direction; ties fall through to the remaining keys in
//! their natural direction, so "by priority" still puts the most urgent of equal priority first.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use serde::Deserialize;

use crate::app::Row;
use crate::model::Epic;
use crate::next_steps;

/// Label → rank, higher first. Matching ignores case.
#[derive(Debug, Clone, Deserialize)]
#[serde(transparent)]
pub struct PriorityMap(BTreeMap<String, i64>);

impl Default for PriorityMap {
    fn default() -> Self {
        PriorityMap(
            [
                ("Priority::Critical", 4),
                ("Priority::High", 3),
                ("Priority::Medium", 2),
                ("Priority::Low", 1),
                // Taskwarrior's own priorities, as plain tasks carry them.
                ("priority:H", 3),
                ("priority:M", 2),
                ("priority:L", 1),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Priority {
    pub rank: i64,
    /// The part worth showing: `High` for `Priority::High`, `H` for `priority:H`.
    pub label: String,
}

impl PriorityMap {
    /// The highest-ranked label present, if any label is in the map.
    pub fn of(&self, labels: &[String]) -> Option<Priority> {
        labels
            .iter()
            .filter_map(|label| {
                let (_, &rank) = self.0.iter().find(|(k, _)| k.eq_ignore_ascii_case(label))?;
                let short = label.rsplit(':').next().unwrap_or(label);
                Some(Priority {
                    rank,
                    label: short.to_string(),
                })
            })
            .max_by_key(|p| p.rank)
    }
}

/// A sort key and whether it's flipped from its natural direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sort<K> {
    pub key: K,
    pub reversed: bool,
}

pub trait SortKey: Copy + PartialEq + 'static {
    const ALL: &'static [Self];
    fn name(self) -> &'static str;
}

impl<K: SortKey> Sort<K> {
    pub fn new(key: K) -> Self {
        Sort {
            key,
            reversed: false,
        }
    }

    /// The next (or previous) key, back in its natural direction.
    pub fn cycled(self, delta: isize) -> Self {
        let at = K::ALL.iter().position(|k| *k == self.key).unwrap_or(0) as isize;
        let len = K::ALL.len() as isize;
        Sort::new(K::ALL[(at + delta).rem_euclid(len) as usize])
    }

    pub fn flipped(self) -> Self {
        Sort {
            reversed: !self.reversed,
            ..self
        }
    }

    /// `priority ▼` – the arrow says which way the primary key runs on screen.
    pub fn describe(self) -> String {
        format!(
            "{} {}",
            self.key.name(),
            if self.reversed { "▲" } else { "▼" }
        )
    }

    /// The primary key first, then every other key as a tie-breaker.
    fn chain(self) -> impl Iterator<Item = (K, bool)> {
        std::iter::once((self.key, self.reversed)).chain(
            K::ALL
                .iter()
                .filter(move |k| **k != self.key)
                .map(|k| (*k, false)),
        )
    }
}

/// Compare two optional values, `None` always last. `descending` is the direction for `Some`s.
fn by<T: Ord>(a: Option<T>, b: Option<T>, descending: bool) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) if descending => b.cmp(&a),
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemSort {
    /// Highest priority first.
    Priority,
    /// Most pressing next step first. The historical default.
    Urgency,
    /// Soonest due date first.
    Due,
    /// Most recently updated first.
    Updated,
    /// Alphabetical by project, then reference.
    Project,
}

impl SortKey for ItemSort {
    const ALL: &'static [Self] = &[
        ItemSort::Priority,
        ItemSort::Urgency,
        ItemSort::Due,
        ItemSort::Updated,
        ItemSort::Project,
    ];

    fn name(self) -> &'static str {
        match self {
            ItemSort::Priority => "priority",
            ItemSort::Urgency => "urgency",
            ItemSort::Due => "due",
            ItemSort::Updated => "updated",
            ItemSort::Project => "project",
        }
    }
}

/// Group order when sorting by type: what someone is waiting on first, my own tasks last.
fn type_rank(row: &Row) -> u8 {
    use crate::model::ItemKind;
    if row.item.todo.is_some() {
        return 0;
    }
    match row.item.kind {
        ItemKind::MergeRequest => 1,
        ItemKind::Issue => 2,
        ItemKind::Task => 3,
        ItemKind::Other => 4,
    }
}

/// `by_type` groups first (TODOs, MRs, issues, tasks) and sorts within each group; it composes
/// with any `sort` rather than being one of them.
pub fn compare_rows(a: &Row, b: &Row, sort: Sort<ItemSort>, by_type: bool) -> Ordering {
    if by_type {
        let group = type_rank(a).cmp(&type_rank(b));
        if group != Ordering::Equal {
            return group;
        }
    }
    for (key, reversed) in sort.chain() {
        // Each arm states the key's natural direction; `reversed` flips it.
        let ord = match key {
            ItemSort::Priority => by(
                a.priority.as_ref().map(|p| p.rank),
                b.priority.as_ref().map(|p| p.rank),
                !reversed,
            ),
            ItemSort::Urgency => by(
                Some(next_steps::urgency(&a.steps)),
                Some(next_steps::urgency(&b.steps)),
                !reversed,
            ),
            ItemSort::Due => by(a.item.due_date, b.item.due_date, reversed),
            ItemSort::Updated => by(Some(a.item.updated_at), Some(b.item.updated_at), !reversed),
            ItemSort::Project => by(Some(&a.item.project), Some(&b.item.project), reversed),
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
    a.item.reference.cmp(&b.item.reference)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EpicSort {
    /// Most of my items first. The historical default.
    Yours,
    Priority,
    Due,
    /// Furthest along first.
    Progress,
    Updated,
}

impl SortKey for EpicSort {
    const ALL: &'static [Self] = &[
        EpicSort::Yours,
        EpicSort::Priority,
        EpicSort::Due,
        EpicSort::Progress,
        EpicSort::Updated,
    ];

    fn name(self) -> &'static str {
        match self {
            EpicSort::Yours => "yours",
            EpicSort::Priority => "priority",
            EpicSort::Due => "due",
            EpicSort::Progress => "progress",
            EpicSort::Updated => "updated",
        }
    }
}

/// An epic with what's derived from it, the way `Row` is for items.
pub struct EpicRow<'a> {
    pub epic: &'a Epic,
    /// How many of my rows sit in it.
    pub yours: usize,
    pub priority: Option<Priority>,
}

/// Fraction done in thousandths, so it sorts as an integer.
fn done(epic: &Epic) -> Option<usize> {
    epic.progress
        .filter(|(_, total)| *total > 0)
        .map(|(closed, total)| closed * 1000 / total)
}

pub fn compare_epics(a: &EpicRow, b: &EpicRow, sort: Sort<EpicSort>) -> Ordering {
    // Closed epics sink whatever the sort: they are context, not work.
    let open = (a.epic.state != "open").cmp(&(b.epic.state != "open"));
    if open != Ordering::Equal {
        return open;
    }
    for (key, reversed) in sort.chain() {
        let ord = match key {
            EpicSort::Yours => by(Some(a.yours), Some(b.yours), !reversed),
            EpicSort::Priority => by(
                a.priority.as_ref().map(|p| p.rank),
                b.priority.as_ref().map(|p| p.rank),
                !reversed,
            ),
            EpicSort::Due => by(a.epic.due_date, b.epic.due_date, reversed),
            EpicSort::Progress => by(done(a.epic), done(b.epic), !reversed),
            EpicSort::Updated => by(Some(a.epic.updated_at), Some(b.epic.updated_at), !reversed),
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
    a.epic.reference.cmp(&b.epic.reference)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::sample;
    use crate::next_steps::suggest;

    fn row(url: &str, labels: &[&str], due: Option<&str>) -> Row {
        let mut item = sample(url);
        item.labels = labels.iter().map(|l| l.to_string()).collect();
        item.due_date = due.map(|d| d.parse().unwrap());
        Row {
            steps: suggest(&item),
            priority: PriorityMap::default().of(&item.labels),
            item,
        }
    }

    fn order(rows: &mut [Row], sort: Sort<ItemSort>) -> Vec<String> {
        rows.sort_by(|a, b| compare_rows(a, b, sort, false));
        rows.iter().map(|r| r.item.url.clone()).collect()
    }

    #[test]
    fn priority_picks_the_highest_label_ignoring_case() {
        let labels = ["priority::low".to_string(), "Priority::High".to_string()];
        let p = PriorityMap::default().of(&labels).unwrap();
        assert_eq!((p.rank, p.label.as_str()), (3, "High"));
        assert_eq!(PriorityMap::default().of(&["k8s".to_string()]), None);
    }

    #[test]
    fn unprioritised_items_stay_last_even_reversed() {
        let mut rows = [
            row("none", &[], None),
            row("low", &["Priority::Low"], None),
            row("high", &["Priority::High"], None),
        ];
        let sort = Sort::new(ItemSort::Priority);
        assert_eq!(order(&mut rows, sort), ["high", "low", "none"]);
        assert_eq!(order(&mut rows, sort.flipped()), ["low", "high", "none"]);
    }

    #[test]
    fn ties_fall_through_to_the_next_keys() {
        let mut rows = [
            row("late", &["Priority::High"], Some("2027-01-01")),
            row("soon", &["Priority::High"], Some("2026-12-01")),
        ];
        // Same priority and urgency, so due date decides.
        assert_eq!(
            order(&mut rows, Sort::new(ItemSort::Priority)),
            ["soon", "late"]
        );
    }

    #[test]
    fn grouping_by_type_keeps_the_sort_inside_each_group() {
        use crate::model::ItemKind;
        let mut task = row("task-high", &["priority:H"], None);
        task.item.kind = ItemKind::Task;
        let mut rows = [
            task,
            row("mr-low", &["Priority::Low"], None),
            row("mr-high", &["Priority::High"], None),
        ];
        let sort = Sort::new(ItemSort::Priority);
        rows.sort_by(|a, b| compare_rows(a, b, sort, true));
        let urls: Vec<_> = rows.iter().map(|r| r.item.url.as_str()).collect();
        assert_eq!(urls, ["mr-high", "mr-low", "task-high"]);
        assert_eq!(order(&mut rows, sort), ["mr-high", "task-high", "mr-low"]);
    }

    #[test]
    fn cycling_wraps_and_resets_direction() {
        let sort = Sort::new(ItemSort::Project).flipped();
        assert_eq!(sort.cycled(1), Sort::new(ItemSort::Priority));
        assert_eq!(
            Sort::new(ItemSort::Priority).cycled(-1).key,
            ItemSort::Project
        );
    }
}

//! Areas: the part of my life a task belongs to, read from its Taskwarrior project. Painting,
//! reading, cooking and writing live under `life.<area>.<slug>`. Forge items and every other
//! project are `coding`. Chunks copy their parent's project, so they land in its area without
//! looking the parent up.

use std::collections::{BTreeMap, HashSet};

use chrono::NaiveDate;

use crate::app::Row;

/// The area of anything that isn't under `life.`.
pub const CODING: &str = "coding";
/// The project prefix life areas sit under.
pub const LIFE: &str = "life";

/// The area of a project: `life.reading.dune` → `reading`. A bare `life` (or `life.`) is the
/// area `life`. `lifestyle` isn't under `life.`, so it's `coding` like any other project.
pub fn of(project: &str) -> &str {
    let Some(rest) = project.strip_prefix(LIFE) else {
        return CODING;
    };
    if rest.is_empty() {
        return LIFE;
    }
    match rest.strip_prefix('.') {
        Some(rest) => rest
            .split('.')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(LIFE),
        None => CODING,
    }
}

/// What the Areas pane shows for one area.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Count {
    pub name: String,
    /// Unfinished rows as the items list shows them, with chunks folded into their parent.
    pub open: usize,
    /// Unfinished rows whose do-date is `today`, chunks included, since chunks are what go on
    /// days.
    pub today: usize,
}

/// One `Count` per area with any rows, plus each name in `extra` (hidden areas, which should
/// stay listed so they can be shown again). `coding` comes first, then the rest by name.
pub fn counts<'a>(
    rows: &[Row],
    today: NaiveDate,
    extra: impl IntoIterator<Item = &'a str>,
) -> Vec<Count> {
    let folded: HashSet<&str> = crate::plan::folded_chunks(rows);
    let mut by_name: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for name in extra {
        by_name.entry(name).or_default();
    }
    for row in rows.iter().filter(|r| !r.item.is_done()) {
        let entry = by_name.entry(row.item.area()).or_default();
        if !folded.contains(row.item.key()) {
            entry.0 += 1;
        }
        if row.item.do_date() == Some(today) {
            entry.1 += 1;
        }
    }
    let mut out: Vec<Count> = by_name
        .into_iter()
        .map(|(name, (open, today))| Count {
            name: name.to_string(),
            open,
            today,
        })
        .collect();
    out.sort_by_key(|c| (c.name != CODING, c.name.clone()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::sample;

    #[test]
    fn the_area_is_the_segment_after_life() {
        assert_eq!(of("life.reading.dune"), "reading");
        assert_eq!(of("life.cooking"), "cooking");
        assert_eq!(of("life"), LIFE);
        assert_eq!(of("life."), LIFE);
        assert_eq!(of("lifestyle"), CODING);
        assert_eq!(of("forgelink"), CODING);
        assert_eq!(of("epic-hosting/services/infra"), CODING);
        assert_eq!(of(""), CODING);
    }

    fn row(url: &str, project: &str, parent: Option<&str>, on: Option<NaiveDate>) -> Row {
        let mut item = sample(url);
        item.project = project.into();
        item.planning.parent = parent.map(Into::into);
        item.planning.scheduled = on;
        item.due_date = None;
        Row {
            item,
            steps: vec![],
            priority: None,
        }
    }

    #[test]
    fn counts_fold_chunks_into_open_but_not_into_today() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 24).unwrap();
        let book = row("task:book", "life.reading.dune", None, None);
        let session = row("task:s1", "life.reading.dune", Some("task:book"), Some(day));
        let issue = row("https://github.com/o/r/issues/1", "o/r", None, None);
        let mut done = row("task:done", "life.reading.dune", None, Some(day));
        done.item.planning.completed = Some(day);
        let rows = vec![book, session, issue, done];
        assert_eq!(
            counts(&rows, day, ["painting"]),
            vec![
                Count {
                    name: "coding".into(),
                    open: 1,
                    today: 0
                },
                Count {
                    name: "painting".into(),
                    open: 0,
                    today: 0
                },
                Count {
                    name: "reading".into(),
                    open: 1,
                    today: 1
                },
            ]
        );
    }
}

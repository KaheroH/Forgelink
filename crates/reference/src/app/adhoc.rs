//! `J` in the Diary or Lists: log something watched or read ad hoc, without a planned chunk or
//! session. Either progress on an entry that's already listed (`Read more of Dune`), or something
//! new that was never on a list (`Heat`, finished; `Dune`, read to p. 120 so far).
//!
//! A new entry gets `tend_stage:logged`: the dispatcher runs its type's `lookup` (metadata only,
//! nothing requested or fetched) and never its action. What was read or watched is a finished
//! session under the entry, as `d` on an open session leaves it, so the Diary, Stats and reading
//! speed count it the same way. A day other than today goes after `@` (`Heat @ yesterday`).
//! The line parsers are tend's ([`tend::adhoc`]), so jot's Log new reads them the same way.

use chrono::{Duration, Local, NaiveDate};
pub use tend::adhoc::{moment, parse_new_listened, parse_new_played, parse_new_reached, split_day};
use tend::Split;
use tracing::{info, instrument, warn};
use uuid::Uuid;

use super::media::{chunk_days, days_from_text, days_text, parse_reached, progress_of, spans, split_of, unit_minutes};
use super::{App, AppState};
use crate::model::{TASK_URL, WorkItem};
use crate::tracker::taskwarrior::{Logged, NewTask};

/// What `J` is logging, carried in `Pending` between its prompts.
#[derive(Debug, Clone, PartialEq)]
pub struct AdHoc {
    /// A new entry of this type (`None`: progress on the entry in `Pending::key`).
    pub ty: Option<String>,
    /// The new entry's title, as typed (`Dune by Frank Herbert`).
    pub title: String,
    /// The day it was watched or read.
    pub day: NaiveDate,
}

/// The picker's choices: more of the selected entry, or something new of a type.
#[derive(Debug, Clone, PartialEq)]
pub enum LogPick {
    Progress(String),
    New(String),
}

/// The entry `J` would log more of: the selected row if it's an open book, paper or series,
/// or the entry a selected chunk belongs to (a Diary row) while that's still open.
pub fn progress_target(state: &AppState, key: &str) -> Option<WorkItem> {
    let item = state.rows.iter().find(|r| r.item.key() == key).map(|r| &r.item)?;
    let open_entry = |i: &WorkItem| {
        (!i.is_done() && i.planning.parent.is_none() && i.planning.tend.span.is_none() && split_of(state, i).is_some()).then(|| i.clone())
    };
    open_entry(item).or_else(|| {
        let parent = item.planning.parent.as_deref()?;
        state.rows.iter().find(|r| r.item.key() == parent).and_then(|r| open_entry(&r.item))
    })
}

/// The prompt for where `J` on an entry got to.
pub fn progress_prompt(state: &AppState, key: &str) -> String {
    let Some(item) = state.rows.iter().find(|r| r.item.key() == key).map(|r| &r.item) else {
        return " Where did you stop? ".into();
    };
    let Some(split) = split_of(state, item) else { return " Where did you stop? ".into() };
    let (done, total) = progress_of(item, split);
    if split == Split::Time {
        return format!(" {}: {} played so far. How long this time, and a day (`1h30m @ yesterday`) ", item.title, tend::registry::minutes(done));
    }
    if split == Split::Listen {
        let of = total.map(|t| format!(" of {}", tend::registry::minutes(t))).unwrap_or_default();
        return format!(" {}: the position you stopped at (after {}{of}), the time, a day (`5h10m 40m @ yesterday`) ", item.title, split.amount(done));
    }
    let of = total.map(|t| format!(" of {t}")).unwrap_or_default();
    format!(
        " {}: the {} you stopped at (after {done}{of}), the time, a day (`{} 40m @ yesterday`) ",
        item.title,
        split.place(),
        done + 1
    )
}

/// Parse `J`'s line on an entry: `230`, `230 40m`, `230 40m @ yesterday`.
pub fn parse_progress(state: &AppState, key: &str, input: &str, today: NaiveDate) -> Result<(u32, Option<u32>, NaiveDate), String> {
    let item = state.rows.iter().find(|r| r.item.key() == key).map(|r| &r.item).ok_or("That entry isn't loaded")?;
    let split = split_of(state, item).ok_or("That entry has no pages or episodes to count")?;
    let (done, total) = progress_of(item, split);
    let (rest, day) = split_day(input, today)?;
    let (reached, minutes) = parse_reached(&rest, done, total, split)?;
    Ok((reached, minutes, day))
}

impl App {
    /// Log a new entry watched or read ad hoc. `reached` is where a book or series got to
    /// (`None`: all of it, finished); a film or album is always finished. A finished entry is
    /// completed on `day` with its feelings, time and review. One that stopped part-way stays
    /// open, at `reached`, with the part as a finished session. Either way it's `logged`, so
    /// the dispatcher only looks it up.
    #[instrument(skip(self, note), fields(feelings = feelings.len(), note = note.is_some()))]
    #[allow(clippy::too_many_arguments)]
    pub fn log_new(&mut self, ty: &str, title: &str, day: NaiveDate, reached: Option<u32>, minutes: Option<u32>, feelings: Vec<String>, note: Option<String>) {
        let Some(def) = self.state.registry.types.get(ty) else {
            return self.state.notify(format!("{ty} isn't in the registry"), true);
        };
        let area = def.area.clone().unwrap_or_else(|| "lists".into());
        let project = tend::project_for(&area, title);
        let split = def.split;
        let today = Local::now().date_naive();
        let at = moment(day, today);
        let uuid = Uuid::new_v4();
        let entry_key = format!("{TASK_URL}{uuid}");
        let part = match (split, reached) {
            (Some(split), Some(r)) => Some((split, r)),
            _ => None,
        };
        info!(
            %ty, %area, %project, %day, part = ?part.map(|p| p.1), ?minutes,
            "logging something new ad hoc: logged stage, so its type's lookup runs and never its action; finished unless a book or series stopped part-way"
        );
        let entry = Logged {
            uuid,
            description: title.to_string(),
            project: Some(project.clone()),
            ty: Some(ty.to_string()),
            stage: Some(tend::Stage::Logged),
            parent: None,
            end: part.is_none().then_some(at),
            span: None,
            minutes: if part.is_none() { minutes } else { None },
            feelings: if part.is_none() { feelings.clone() } else { vec![] },
            note: if part.is_none() { note.clone() } else { None },
            fields: part.map(|(split, r)| vec![(split.fields().0, r)]).unwrap_or_default(),
            text: vec![],
        };
        let session = part.map(|(split, r)| Logged {
            uuid: Uuid::new_v4(),
            description: format!("{title}: {}", split.span(1, r)),
            project: Some(project.clone()),
            ty: None,
            stage: None,
            parent: Some(entry_key.clone()),
            end: Some(at),
            span: Some((1, r)),
            minutes,
            feelings: feelings.clone(),
            note: note.clone(),
            fields: vec![],
            text: vec![],
        });
        let when = if day == today { String::new() } else { format!(" on {}", day.format("%a %d %b")) };
        let message = match part {
            Some((split, r)) => format!("Logged {title}: {}{when} – it's in Lists to carry on", split.span(1, r)),
            None => format!("Logged {title}{when}"),
        };
        let tw = self.tw.clone();
        self.plan_write(async move {
            tw.create_logged(&entry).await?;
            if let Some(s) = &session {
                tw.create_logged(s).await?;
            }
            Ok(message)
        });
    }

    /// Log progress on an open entry with nothing planned for it: a finished session from the
    /// page or episode after its last up to `reached`, on `day`. Its fixed chunks still to do
    /// are split again from there, the same size on the same weekdays, starting where they
    /// did. Open sessions are left: they start from wherever the entry is when finished.
    /// True when it reached the end, so the entry's own finish follows.
    #[instrument(skip(self, note), fields(feelings = feelings.len(), note = note.is_some()))]
    pub fn log_progress(&mut self, key: &str, reached: u32, minutes: Option<u32>, day: NaiveDate, feelings: Vec<String>, note: Option<String>) -> bool {
        let Some(entry) = self.item(key).cloned() else {
            self.state.notify("That entry isn't loaded", true);
            return false;
        };
        let Some(split) = split_of(&self.state, &entry) else { return false };
        let Some(entry_uuid) = entry.task_uuid() else { return false };
        let (done, total) = progress_of(&entry, split);
        let from = done + 1;
        // A game ends when you finish it, not when it passes its time to beat.
        let ended = split != Split::Time && total.is_some_and(|t| reached >= t);
        let today = Local::now().date_naive();
        let session = Logged {
            uuid: Uuid::new_v4(),
            description: format!("{}: {}", entry.title, split.span(from, reached)),
            project: Some(entry.project.clone()).filter(|p| !p.is_empty()),
            ty: None,
            stage: None,
            parent: Some(key.to_string()),
            end: Some(moment(day, today)),
            span: Some((from, reached)),
            minutes,
            feelings,
            note,
            fields: vec![],
            text: vec![],
        };
        let (old, new) = self.resplit(&entry, split, reached, total, ended, today);
        let field = split.fields().0;
        info!(
            title = %entry.title, from, reached, ?minutes, %day, ended, replaced = old.len(), chunks = new.len(),
            "ad hoc progress: a finished session from the page or episode after the entry's last, the entry moved up, and its fixed chunks split again from there"
        );
        self.patch(key, |i| {
            let area = i.area().to_string();
            i.planning.fields = crate::fields::apply(&area, &i.planning.fields, &[(field, Some(reached.to_string()))]);
        });
        let message = match total {
            _ if ended => format!("{}: the end", entry.title),
            _ if split == Split::Listen => format!("{}: {}", entry.title, split.of(reached, total)),
            Some(t) => format!("{}: {reached}/{t} {}", entry.title, split.noun()),
            None => format!("{}: {} {reached}", entry.title, split.place()),
        };
        let resplit = if new.is_empty() { String::new() } else { format!(" · {} chunks again from {}", new.len(), if split == Split::Listen { split.amount(reached) } else { split.span(reached + 1, reached + 1) }) };
        let message = format!("{message}{resplit}");
        // Reading or watching it means it's in progress: promoted or resumed first.
        self.start(key);
        let tw = self.tw.clone();
        self.plan_write(async move {
            tw.create_logged(&session).await?;
            tw.modify(entry_uuid, &[format!("{field}:{reached}")]).await?;
            for uuid in old {
                tw.delete(uuid).await?;
            }
            for (task, from, to, days) in &new {
                tw.create_media(task, Some((*from, *to)), days.clone()).await?;
            }
            Ok(message)
        });
        ended
    }

    /// The entry's fixed chunks still to do (to delete), and their replacements covering what's
    /// left after `reached`: the old size (the first one's span) on the old weekdays (`tend_days`,
    /// daily when a chunk predates it), from the first one's day, or today if that's past.
    #[allow(clippy::type_complexity)]
    fn resplit(
        &self,
        entry: &WorkItem,
        split: Split,
        reached: u32,
        total: Option<u32>,
        ended: bool,
        today: NaiveDate,
    ) -> (Vec<Uuid>, Vec<(NewTask, u32, u32, Option<String>)>) {
        let mut open: Vec<&WorkItem> = self
            .state
            .rows
            .iter()
            .map(|r| &r.item)
            .filter(|i| i.planning.parent.as_deref() == Some(entry.key()) && i.planning.tend.span.is_some() && !i.is_done())
            .collect();
        open.sort_by_key(|i| i.planning.tend.span.map(|s| s.0));
        let Some(first) = open.first() else { return (vec![], vec![]) };
        let old: Vec<Uuid> = open.iter().filter_map(|i| i.task_uuid()).collect();
        let Some(total) = total.filter(|_| !ended) else { return (old, vec![]) };
        let (a, b) = first.planning.tend.span.expect("filtered on span");
        let size = b.saturating_sub(a) + 1;
        let weekdays = days_from_text(first.planning.tend.days.as_deref().unwrap_or("daily"));
        let start = open.iter().filter_map(|i| i.planning.scheduled).min().map_or(today, |d| d.max(today));
        let chunks = spans(reached + 1, total, size);
        if first.planning.tend.days.is_none() {
            warn!(title = %entry.title, "its chunks predate storing their weekdays: split again daily");
        }
        let per_unit = unit_minutes(&self.state, entry, split);
        let days = chunk_days(start, chunks.len(), &weekdays);
        let text = (!weekdays.is_empty()).then(|| days_text(&weekdays));
        let new = chunks
            .iter()
            .zip(&days)
            .map(|(&(from, to), &day)| {
                let task = NewTask {
                    description: format!("{}: {}", entry.title, split.span(from, to)),
                    project: Some(entry.project.clone()).filter(|p| !p.is_empty()),
                    scheduled: Some(day),
                    estimate: per_unit.map(|m| Duration::minutes((m * f64::from(to - from + 1)).round() as i64)),
                    order: None,
                    parent: Some(entry.key().to_string()),
                };
                (task, from, to, text.clone())
            })
            .collect();
        (old, new)
    }
}

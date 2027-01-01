//! `J` in the Diary or Lists: log something watched or read ad hoc, without a planned chunk or
//! session. Either progress on an entry that's already listed (`Read more of Dune`), or something
//! new that was never on a list (`Heat`, finished; `Dune`, read to p. 120 so far).
//!
//! A new entry gets `tend_stage:logged`: the dispatcher runs its type's `lookup` (metadata only,
//! nothing requested or fetched) and never its action. What was read or watched is a finished
//! session under the entry, as `d` on an open session leaves it, so the Diary, Stats and reading
//! speed count it the same way. A day other than today goes after `@` (`Heat @ yesterday`).

use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, NaiveTime, Utc, Weekday};
use tend::Split;
use tracing::{info, instrument, warn};
use uuid::Uuid;

use super::media::{chunk_days, days_from_text, days_text, parse_minutes, parse_reached, progress_of, spans, split_of, unit_minutes};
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

/// `Heat @ yesterday` → (`Heat`, yesterday). No `@`: today.
pub fn split_day(text: &str, today: NaiveDate) -> Result<(String, NaiveDate), String> {
    match text.rsplit_once('@') {
        None => Ok((text.trim().to_string(), today)),
        Some((rest, day)) => Ok((rest.trim().to_string(), past_day(day, today)?)),
    }
}

/// A day on or before `today`: `today`, `yesterday`, a weekday (its latest, today counting),
/// `dec 20` or `20 december` (this year's, else last year's), or `2026-12-20`.
pub fn past_day(text: &str, today: NaiveDate) -> Result<NaiveDate, String> {
    let t = text.trim().to_lowercase();
    let refuse = || format!("`{}` isn't a day: try yesterday, mon, dec 20 or 2026-12-20", text.trim());
    match t.as_str() {
        "" => return Err(refuse()),
        "today" => return Ok(today),
        "yesterday" => return Ok(today - Duration::days(1)),
        _ => {}
    }
    if let Some(day) = weekday(&t) {
        let back = (7 + today.weekday().num_days_from_monday() - day.num_days_from_monday()) % 7;
        return Ok(today - Duration::days(back.into()));
    }
    if let Ok(d) = NaiveDate::parse_from_str(&t, "%Y-%m-%d") {
        return if d > today { Err(format!("{d} hasn't happened yet")) } else { Ok(d) };
    }
    let words: Vec<&str> = t.split_whitespace().collect();
    let (m, d) = match words.as_slice() {
        [a, b] => match (month(a), b.parse::<u32>(), month(b), a.parse::<u32>()) {
            (Some(m), Ok(d), _, _) | (_, _, Some(m), Ok(d)) => (m, d),
            _ => return Err(refuse()),
        },
        _ => return Err(refuse()),
    };
    let this = NaiveDate::from_ymd_opt(today.year(), m, d).ok_or_else(refuse)?;
    if this <= today {
        Ok(this)
    } else {
        NaiveDate::from_ymd_opt(today.year() - 1, m, d).ok_or_else(refuse)
    }
}

/// `mon`, `thurs`, `saturday`: three letters or more of the name.
fn weekday(word: &str) -> Option<Weekday> {
    use Weekday::*;
    [Mon, Tue, Wed, Thu, Fri, Sat, Sun].into_iter().find(|d| {
        let name = match d {
            Mon => "monday",
            Tue => "tuesday",
            Wed => "wednesday",
            Thu => "thursday",
            Fri => "friday",
            Sat => "saturday",
            Sun => "sunday",
        };
        word.len() >= 3 && name.starts_with(word)
    })
}

fn month(word: &str) -> Option<u32> {
    const NAMES: [&str; 12] =
        ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];
    NAMES.iter().position(|n| word.len() >= 3 && n.starts_with(word)).map(|i| i as u32 + 1)
}

/// Where a new entry got to, typed after its title: empty or a bare time (`3h`) is all of it;
/// otherwise the page or episode it stopped at, then optionally the time (`120 40m`).
pub fn parse_new_reached(input: &str) -> Result<(Option<u32>, Option<u32>), String> {
    let words: Vec<&str> = input.split_whitespace().collect();
    match words.as_slice() {
        [] => Ok((None, None)),
        [one] if parse_minutes(one).is_some() => Ok((None, parse_minutes(one))),
        [n, rest @ ..] => {
            let reached = n.parse::<u32>().ok().filter(|n| *n > 0).ok_or_else(|| format!("`{n}` isn't a page or episode number"))?;
            match rest {
                [] => Ok((Some(reached), None)),
                [t] => parse_minutes(t).map(|m| (Some(reached), Some(m))).ok_or_else(|| format!("`{t}` isn't a time like 45m or 1h30m")),
                _ => Err("the number, then the time if you like: `120 40m`".into()),
            }
        }
    }
}

/// A new audiobook's line: the position it stopped at (`5h10m`, `5:10`), then the time it
/// took if you like (`5h10m 40m`), or empty if it's finished. (part reached, minutes) as
/// `parse_new_reached` gives them.
pub fn parse_new_listened(input: &str) -> Result<(Option<u32>, Option<u32>), String> {
    let words: Vec<&str> = input.split_whitespace().collect();
    let position = |w: &str| tend::media::parse_length(w).filter(|m| *m > 0).ok_or_else(|| format!("`{w}` isn't a position like 5h10m or 5:10"));
    match words.as_slice() {
        [] => Ok((None, None)),
        [p] => Ok((Some(position(p)?), None)),
        [p, t] => Ok((Some(position(p)?), Some(parse_minutes(t).ok_or_else(|| format!("`{t}` isn't a time like 45m or 1h30m"))?))),
        _ => Err("the position, then the time if you like: `5h10m 40m`".into()),
    }
}

/// A new game's line: `1h30m` played so far (still playing), or `done` after it (`20h done`), or
/// empty, if it's finished. (part reached, minutes) as `parse_new_reached` gives them.
pub fn parse_new_played(input: &str) -> Result<(Option<u32>, Option<u32>), String> {
    let words: Vec<&str> = input.split_whitespace().collect();
    let time = |w: &str| parse_minutes(w).ok_or_else(|| format!("`{w}` isn't a time like 45m or 1h30m"));
    match words.as_slice() {
        [] | ["done"] => Ok((None, None)),
        [t, "done"] => Ok((None, Some(time(t)?))),
        [t] => {
            let m = time(t)?;
            Ok((Some(m), Some(m)))
        }
        _ => Err("the time played (`1h30m`), with `done` after it if you finished: `20h done`".into()),
    }
}

/// When it happened: now for today, else midday that day (only the day shows anywhere).
fn moment(day: NaiveDate, today: NaiveDate) -> DateTime<Utc> {
    if day == today {
        return Utc::now();
    }
    day.and_time(NaiveTime::from_hms_opt(12, 0, 0).expect("a valid time"))
        .and_local_timezone(Local)
        .earliest()
        .map_or_else(Utc::now, |t| t.with_timezone(&Utc))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn a_day_after_the_at_is_on_or_before_today() {
        let fri = d("2026-12-25");
        assert_eq!(split_day("Heat", fri), Ok(("Heat".into(), fri)));
        assert_eq!(split_day("Heat @ yesterday", fri), Ok(("Heat".into(), d("2026-12-24"))));
        assert_eq!(split_day("Heat@mon", fri), Ok(("Heat".into(), d("2026-12-21"))));
        assert_eq!(past_day("fri", fri), Ok(fri), "today counts");
        assert_eq!(past_day("Saturday", fri), Ok(d("2026-12-19")));
        assert_eq!(past_day("dec 20", fri), Ok(d("2026-12-20")));
        assert_eq!(past_day("20 December", fri), Ok(d("2026-12-20")));
        assert_eq!(past_day("dec 31", fri), Ok(d("2025-12-31")), "not yet this year, so last year's");
        assert_eq!(past_day("2026-11-02", fri), Ok(d("2026-11-02")));
        assert!(past_day("2027-01-01", fri).is_err());
        assert!(past_day("soon", fri).is_err());
        assert!(past_day("fr", fri).is_err());
        assert!(split_day("Heat @", fri).is_err());
    }

    #[test]
    fn a_new_game_is_still_playing_unless_it_says_done() {
        assert_eq!(parse_new_played("1h30m"), Ok((Some(90), Some(90))));
        assert_eq!(parse_new_played("20h done"), Ok((None, Some(1200))));
        assert_eq!(parse_new_played(""), Ok((None, None)));
        assert_eq!(parse_new_played("done"), Ok((None, None)));
        assert!(parse_new_played("soon").is_err());
        assert!(parse_new_played("1h done again").is_err());
    }

    #[test]
    fn a_new_entry_is_finished_unless_it_stopped_somewhere() {
        assert_eq!(parse_new_reached(""), Ok((None, None)));
        assert_eq!(parse_new_reached("3h"), Ok((None, Some(180))));
        assert_eq!(parse_new_reached("120"), Ok((Some(120), None)));
        assert_eq!(parse_new_reached("120 40m"), Ok((Some(120), Some(40))));
        assert!(parse_new_reached("0").is_err());
        assert!(parse_new_reached("120 soon").is_err());
        assert!(parse_new_reached("120 40m more").is_err());
    }
}

//! Films, series, books and the rest that tend tracks, as things you get through: `b` splits
//! what's left of an entry into chunks a day apart, and `d` on a chunk or an entry logs how it
//! made you feel, and a note, before finishing it.
//!
//! A chunk is an ordinary chunk of its entry (`forgeparent`), plus the span it covers in
//! `tend_from` and `tend_to`. Finishing one moves the entry's `page` or `episode` up to the
//! chunk's last, never down, so finishing them out of order still ends at the furthest one.
//!
//! An open session (`Read Dune`) is a chunk with weekdays (`tend_days`) instead of a span: `d`
//! asks where you stopped, gives it the span it covered, and puts the next session on the next
//! matching day. Reading time is words left ÷ words a minute, measured from sessions given
//! minutes once there are enough, and `[media] wpm` until then.

use chrono::{Datelike, Duration, Local, NaiveDate, Weekday};
use tend::Split;
use tracing::{info, instrument, warn};

use super::{App, AppState};
use crate::model::WorkItem;
use crate::tracker::taskwarrior::NewTask;

/// What `d` is about to finish, when it's tend media.
#[derive(Debug, Clone, PartialEq)]
pub enum Finishing {
    /// A chunk (`pp. 101–200`) of the entry `parent`.
    Chunk { parent: String },
    /// An open session (`Read Dune`) of the entry `parent`: no span until it's finished.
    Session { parent: String },
    /// The entry itself: the film, the book. `dropped` records it as given up part-way
    /// (`tend_outcome:dropped`); Tab in the feelings picker flips it.
    Entry { dropped: bool },
    /// Already finished: `c` in the Diary, editing what was logged. `entry` for a film or book
    /// (feelings and a review), else a chunk or session (feelings, then time and note).
    Relog { entry: bool },
    /// Logged ad hoc with `J`: what, in `Pending::log`.
    Log,
}

/// A chunk or session `d` is part-way through finishing, carried between its prompts.
#[derive(Debug, Clone, PartialEq)]
pub struct Pending {
    /// The chunk, session or entry; for `J` on something new, empty.
    pub key: String,
    pub finishing: Finishing,
    /// What `J` is logging, when that's what this is.
    pub log: Option<super::AdHoc>,
    /// The page or episode a session stopped at.
    pub reached: Option<u32>,
    pub minutes: Option<u32>,
    pub feelings: Vec<String>,
    /// A note typed with the time, for a timed session (`1h30m Beat the second boss`), so the
    /// note prompt is skipped.
    pub note: Option<String>,
}

/// What `b` was asked for: fixed chunks, or open sessions rolling on the weekdays (none: daily).
#[derive(Debug, Clone, PartialEq)]
pub enum SplitPlan {
    Fixed { size: u32, days: Vec<Weekday> },
    Open { days: Vec<Weekday> },
}

/// `sat,sun`, or `daily` when no days were named: how `tend_days` stores them.
pub fn days_text(days: &[Weekday]) -> String {
    if days.is_empty() {
        "daily".into()
    } else {
        days.iter().map(|d| d.to_string().to_lowercase()).collect::<Vec<_>>().join(",")
    }
}

/// `tend_days` back into weekdays; `daily` (or anything unreadable) is every day.
pub fn days_from_text(text: &str) -> Vec<Weekday> {
    text.split(',').filter_map(weekday).collect()
}

/// `45m`, `1h`, `1h30m`, `90min`: minutes, for a session's time.
pub fn parse_minutes(word: &str) -> Option<u32> {
    let w = word.to_lowercase();
    let (hours, rest) = match w.split_once('h') {
        Some((h, rest)) => (h.parse::<u32>().ok()?, rest),
        None => (0, w.as_str()),
    };
    let rest = rest.trim_end_matches("min").trim_end_matches('m');
    let minutes = if rest.is_empty() {
        if !w.contains('h') {
            return None;
        }
        0
    } else {
        if !w.ends_with('m') && !w.ends_with("min") {
            return None;
        }
        rest.parse::<u32>().ok()?
    };
    Some(hours * 60 + minutes).filter(|m| *m > 0)
}

/// A session's `230` or `230 45m`: where you stopped, past `done` and no further than `total`,
/// and optionally how long it took.
pub fn parse_reached(input: &str, done: u32, total: Option<u32>, split: Split) -> Result<(u32, Option<u32>), String> {
    if split == Split::Time {
        let (reached, minutes, _) = parse_played(input, done)?;
        return Ok((reached, Some(minutes)));
    }
    // An audiobook's position reads as a time (`5h10m`, `5:10`): tend's parser has it.
    if split == Split::Listen {
        return tend::media::parse_reached(input, done, total, split);
    }
    let mut words = input.split_whitespace();
    let place = split.place();
    let first = words.next().ok_or_else(|| format!("Give the {place} you reached, and the time if you like: `230 45m`"))?;
    let reached: u32 = first.parse().map_err(|_| format!("{first:?} isn't a {place} number"))?;
    if reached <= done {
        return Err(format!("You were already at {place} {done}: give one past it"));
    }
    if let Some(t) = total
        && reached > t
    {
        return Err(format!("It ends at {place} {t}"));
    }
    let minutes = match words.next() {
        None => None,
        Some(w) => Some(parse_minutes(w).ok_or_else(|| format!("{w:?} isn't a time: `45m`, `1h`, `1h30m`"))?),
    };
    if let Some(extra) = words.next() {
        return Err(format!("{extra:?} wasn't expected: give the {place}, then the time"));
    }
    Ok((reached, minutes))
}

/// A timed session's `1h30m Beat the second boss`: the time played, which moves progress from
/// `done` to `done + minutes` (no end: playing past the time to beat is fine), and a note.
pub fn parse_played(input: &str, done: u32) -> Result<(u32, u32, Option<String>), String> {
    let mut words = input.split_whitespace();
    let first = words.next().ok_or("How long did you play? `1h30m`, then a note if you like")?;
    let minutes = parse_minutes(first).ok_or_else(|| format!("{first:?} isn't a time: `45m`, `1h`, `1h30m`"))?;
    let note = words.collect::<Vec<_>>().join(" ");
    Ok((done + minutes, minutes, Some(note).filter(|n| !n.is_empty())))
}

/// A chunk's note with an optional time first: `45m The Fremen at last`.
pub fn split_note(text: &str) -> (Option<u32>, Option<String>) {
    let text = text.trim();
    let (first, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    match parse_minutes(first) {
        Some(m) => (Some(m), Some(rest.trim().to_string()).filter(|r| !r.is_empty())),
        None => (None, Some(text.to_string()).filter(|t| !t.is_empty())),
    }
}

/// How fast a type reads: words a minute, and how many timed sessions it came from (0: the
/// configured `wpm`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Speed {
    pub wpm: f64,
    pub sessions: usize,
}

/// Sessions it takes before the measured speed replaces `[media] wpm`, and how many count.
const MEASURED_AFTER: usize = 3;
const MEASURED_FROM: usize = 10;

/// Words a page of `entry`: its `words_total` ÷ `pages_total` when it has both, else the
/// configured figure.
pub fn words_per_page(state: &AppState, entry: &WorkItem) -> f64 {
    let n = |k: &str| entry.planning.fields.get(k).and_then(|v| v.parse::<f64>().ok()).filter(|n| *n > 0.0);
    match (n("words_total"), n("pages_total")) {
        (Some(w), Some(p)) => w / p,
        _ => f64::from(state.media.words_per_page),
    }
}

/// The reading speed of type `ty`, from its last `MEASURED_FROM` finished, timed sessions and
/// chunks once there are `MEASURED_AFTER`, else `[media] wpm`.
pub fn speed(state: &AppState, ty: &str) -> Speed {
    let mut timed: Vec<(chrono::NaiveDate, f64, u32)> = state
        .rows
        .iter()
        .filter_map(|r| {
            let t = &r.item.planning.tend;
            let (minutes, (from, to), day) = (t.minutes?, t.span?, r.item.planning.completed?);
            let parent = state.rows.iter().find(|p| Some(p.item.key()) == r.item.planning.parent.as_deref())?;
            (parent.item.planning.tend.ty.as_deref() == Some(ty)).then_some(())?;
            let words = f64::from(to.saturating_sub(from) + 1) * words_per_page(state, &parent.item);
            Some((day, words, minutes))
        })
        .collect();
    if timed.len() < MEASURED_AFTER {
        return Speed { wpm: f64::from(state.media.wpm), sessions: 0 };
    }
    timed.sort_by_key(|t| std::cmp::Reverse(t.0));
    timed.truncate(MEASURED_FROM);
    let words: f64 = timed.iter().map(|t| t.1).sum();
    let minutes: u32 = timed.iter().map(|t| t.2).sum();
    Speed { wpm: words / f64::from(minutes.max(1)), sessions: timed.len() }
}

/// Minutes one unit takes: a page at the type's speed, or an episode's runtime.
pub fn unit_minutes(state: &AppState, entry: &WorkItem, split: Split) -> Option<f64> {
    match split {
        Split::Pages => {
            let ty = entry.planning.tend.ty.as_deref()?;
            Some(words_per_page(state, entry) / speed(state, ty).wpm)
        }
        Split::Episodes => entry.planning.fields.get("runtime").and_then(|v| v.parse::<f64>().ok()).filter(|m| *m > 0.0),
        Split::Time | Split::Listen => Some(1.0),
    }
}

/// Time left on an entry, and what it's worked out from: `at 262 wpm (measured, 4 sessions)`,
/// `13 episodes × 49 min`, `170 min`. `None` when it's finished or there's nothing to go on.
pub fn time_left(state: &AppState, entry: &WorkItem) -> Option<(f64, String)> {
    if entry.is_done() || entry.planning.parent.is_some() {
        return None;
    }
    let runtime = || entry.planning.fields.get("runtime").and_then(|v| v.parse::<f64>().ok()).filter(|m| *m > 0.0);
    match split_of(state, entry) {
        Some(split @ Split::Pages) => {
            let (done, total) = progress_of(entry, split);
            let left = total?.checked_sub(done).filter(|l| *l > 0)?;
            let ty = entry.planning.tend.ty.as_deref()?;
            let sp = speed(state, ty);
            let basis = match sp.sessions {
                0 => format!("at {} wpm (configured)", sp.wpm.round()),
                n => format!("at {} wpm (measured, {n} sessions)", sp.wpm.round()),
            };
            Some((f64::from(left) * words_per_page(state, entry) / sp.wpm, basis))
        }
        Some(split @ Split::Episodes) => {
            let (done, total) = progress_of(entry, split);
            let left = total?.checked_sub(done).filter(|l| *l > 0)?;
            let each = runtime()?;
            Some((f64::from(left) * each, format!("{left} episodes × {each} min")))
        }
        Some(split @ Split::Time) => {
            let (done, total) = progress_of(entry, split);
            let total = total?;
            let left = total.checked_sub(done).filter(|l| *l > 0)?;
            Some((f64::from(left), format!("of {} to beat", tend::registry::minutes(total))))
        }
        Some(split @ Split::Listen) => {
            let (done, total) = progress_of(entry, split);
            let total = total?;
            let left = total.checked_sub(done).filter(|l| *l > 0)?;
            Some((f64::from(left), format!("of {} at 1×", tend::registry::minutes(total))))
        }
        None if entry.area() == "watching" => runtime().map(|m| (m, format!("{m} min"))),
        None => None,
    }
}

/// `~45 min`, `~6.1 h`.
pub fn fmt_minutes(minutes: f64) -> String {
    if minutes < 59.5 {
        format!("~{} min", minutes.round().max(1.0))
    } else {
        format!("~{:.1} h", minutes / 60.0)
    }
}

/// A session's entry and its split unit and progress, for the stop-point prompt.
fn session_entry<'a>(state: &'a AppState, key: &str) -> Option<(&'a WorkItem, Split, u32, Option<u32>)> {
    let session = state.rows.iter().find(|r| r.item.key() == key)?;
    let parent = session.item.planning.parent.as_deref()?;
    let entry = &state.rows.iter().find(|r| r.item.key() == parent)?.item;
    let split = split_of(state, entry)?;
    let (done, total) = progress_of(entry, split);
    Some((entry, split, done, total))
}

/// ` Dune by Frank Herbert: you were on page 142 of 604. Where did you stop? (`230`, `230 45m`) `
pub fn reached_prompt(state: &AppState, key: &str) -> String {
    match session_entry(state, key) {
        Some((entry, Split::Time, done, total)) => {
            let of = total.map(|t| format!(" of ~{}", tend::registry::minutes(t))).unwrap_or_default();
            format!(" {}: {} played{of}. How long this time, and a note? `1h30m Beat the second boss` ", entry.title, tend::registry::minutes(done))
        }
        Some((entry, Split::Listen, done, total)) => {
            let of = total.map(|t| format!(" of {}", tend::registry::minutes(t))).unwrap_or_default();
            format!(" {}: you were at {}{of}. Where did you stop? `5h10m` or `5:10`, or with the time `5h10m 45m` ", entry.title, Split::Listen.amount(done))
        }
        Some((entry, split, done, total)) => {
            let of = total.map(|t| format!(" of {t}")).unwrap_or_default();
            let place = split.place();
            format!(" {}: you were on {place} {done}{of}. Where did you stop? `230`, or with the time `230 45m` ", entry.title)
        }
        None => " Where did you stop? ".into(),
    }
}

/// Read the stop-point prompt's answer against the session's entry: where it got to, the time,
/// and for a timed session the note typed after the time.
pub fn session_reached(state: &AppState, key: &str, input: &str) -> Result<(u32, Option<u32>, Option<String>), String> {
    let (_, split, done, total) = session_entry(state, key).ok_or("This session's entry isn't loaded")?;
    if split == Split::Time {
        let (reached, minutes, note) = parse_played(input, done)?;
        // Empty rather than none, so the note prompt is still skipped: the line was the note.
        return Ok((reached, Some(minutes), Some(note.unwrap_or_default())));
    }
    let (reached, minutes) = parse_reached(input, done, total, split)?;
    Ok((reached, minutes, None))
}

/// Chunk starts and ends: `from..=total` in steps of `size`.
pub fn spans(from: u32, total: u32, size: u32) -> Vec<(u32, u32)> {
    if size == 0 || from > total {
        return vec![];
    }
    (from..=total).step_by(size as usize).map(|a| (a, (a + size - 1).min(total))).collect()
}

/// The registry's split unit for an entry, if its type has one.
pub fn split_of(state: &AppState, item: &WorkItem) -> Option<Split> {
    let ty = item.planning.tend.ty.as_deref()?;
    state.registry.types.get(ty)?.split
}

/// (done so far, total) in the entry's split unit, from its fields.
pub fn progress_of(item: &WorkItem, split: Split) -> (u32, Option<u32>) {
    let (done, total) = split.fields();
    let n = |k: &str| item.planning.fields.get(k).and_then(|v| v.parse::<u32>().ok());
    (n(done).unwrap_or(0), n(total))
}

/// Whether `d` on `item` logs feelings first, and as what.
pub fn finishing(state: &AppState, item: &WorkItem) -> Option<Finishing> {
    if item.is_done() || item.task_uuid().is_none() {
        return None;
    }
    if let Some(parent) = &item.planning.parent {
        if item.planning.tend.span.is_some() {
            return Some(Finishing::Chunk { parent: parent.clone() });
        }
        if item.planning.tend.days.is_some() {
            return Some(Finishing::Session { parent: parent.clone() });
        }
    }
    let ty = item.planning.tend.ty.as_deref()?;
    // Listable types (the ones with an area) are the media; timer runs and follow-ups aren't.
    state.registry.types.get(ty)?.area.as_ref()?;
    Some(Finishing::Entry { dropped: drops(state, item) })
}

/// Whether finishing `item` now drops it: in progress or paused, short of a known end.
pub fn drops(state: &AppState, item: &WorkItem) -> bool {
    use tend::lifecycle::Phase;
    if !matches!(item.planning.tend.phase(item.is_done()), Some(Phase::InProgress | Phase::Paused)) {
        return false;
    }
    let split = split_of(state, item);
    let (done, total) = split.map_or((0, None), |s| progress_of(item, s));
    tend::lifecycle::drops(split, done, total)
}

/// The prompt for `b` on a media entry: what's left and in what unit, or why it can't split.
/// `None` when the item isn't a media entry with a split unit, so `b` does its usual thing.
pub fn split_prompt(state: &AppState, item: &WorkItem) -> Option<Result<String, String>> {
    if item.planning.parent.is_some() {
        return None;
    }
    let split = split_of(state, item)?;
    let (done, total) = progress_of(item, split);
    let (_, total_field) = split.fields();
    Some(match total {
        // Sessions don't need an end, so a game with no time to beat can still roll them.
        None if split == Split::Time => Ok(format!(" {} ({} played): open sessions, `daily` or `sat sun` ", item.title, tend::registry::minutes(done))),
        None => Err(format!("{} has no {total_field} yet: set it with f", item.title)),
        Some(t) if done >= t => Err(format!("{}: {} done already", item.title, split.all(t))),
        Some(t) => {
            let n = match split {
                Split::Pages => 100,
                Split::Episodes => 3,
                Split::Time | Split::Listen => 60,
            };
            Ok(format!(
                " {} ({} left): `{n}`, `{n} sat sun`, or open sessions: `daily`, `sat sun` ",
                item.title,
                split.span(done + 1, t),
            ))
        }
    })
}

/// `100` or `100 mon wed fri`: fixed chunks of that size, on those weekdays (none: every day).
/// `daily` or `sat sun` with no size: open sessions on those days. Days are English names or
/// any prefix of three letters or more, in any case.
pub fn parse_split(input: &str) -> Result<SplitPlan, String> {
    let words: Vec<&str> = input.split(|c: char| c.is_whitespace() || c == ',').filter(|w| !w.is_empty()).collect();
    let Some(first) = words.first() else {
        return Err("Give a chunk size (`100`, `100 mon wed fri`) or days for open sessions (`daily`, `sat sun`)".into());
    };
    let (size, rest) = match first.parse::<u32>() {
        Ok(0) => return Err("A chunk needs at least 1".into()),
        Ok(n) => (Some(n), &words[1..]),
        Err(_) if first.chars().all(|c| c.is_ascii_digit() || c == '-' || c == '.') => {
            return Err(format!("{first:?} isn't a whole number above 0"));
        }
        Err(_) => (None, &words[..]),
    };
    let mut days: Vec<Weekday> = vec![];
    let daily = rest.len() == 1 && rest[0].eq_ignore_ascii_case("daily");
    if !daily {
        for word in rest {
            let day = weekday(word).ok_or_else(|| {
                format!("{word:?} isn't a day: use mon, tue, wed, thu, fri, sat, sun or daily (after a size, only days)")
            })?;
            if !days.contains(&day) {
                days.push(day);
            }
        }
    }
    days.sort_by_key(|d| d.num_days_from_monday());
    Ok(match size {
        Some(size) => SplitPlan::Fixed { size, days },
        None => SplitPlan::Open { days },
    })
}

/// `daily`, `on Sat, Sun`.
fn on_days(days: &[Weekday]) -> String {
    if days.is_empty() {
        "daily".into()
    } else {
        format!("on {}", days.iter().map(|d| d.to_string()).collect::<Vec<_>>().join(", "))
    }
}

fn weekday(word: &str) -> Option<Weekday> {
    let w = word.to_lowercase();
    if w.len() < 3 {
        return None;
    }
    [
        ("monday", Weekday::Mon),
        ("tuesday", Weekday::Tue),
        ("wednesday", Weekday::Wed),
        ("thursday", Weekday::Thu),
        ("friday", Weekday::Fri),
        ("saturday", Weekday::Sat),
        ("sunday", Weekday::Sun),
    ]
    .into_iter()
    .find(|(name, _)| name.starts_with(&w))
    .map(|(_, d)| d)
}

/// The days `n` chunks go on: from `today` (included), every day, or only the `weekdays`.
pub fn chunk_days(today: NaiveDate, n: usize, weekdays: &[Weekday]) -> Vec<NaiveDate> {
    (0..)
        .map(|i| today + Duration::days(i))
        .filter(|d| weekdays.is_empty() || weekdays.contains(&d.weekday()))
        .take(n)
        .collect()
}

impl App {
    /// `b` on a media entry: replace its open chunks with ones of `size` covering what's left,
    /// one a day from today, or on the weekdays given (`100 mon wed fri`), week after week.
    #[instrument(skip(self))]
    pub fn split_entry(&mut self, key: &str, input: &str) {
        let (size, weekdays) = match parse_split(input) {
            Ok(SplitPlan::Fixed { size, days }) => (size, days),
            Ok(SplitPlan::Open { days }) => return self.open_sessions(key, &days),
            Err(why) => return self.state.notify(why, true),
        };
        let Some(item) = self.item(key).cloned() else {
            return self.state.notify("Nothing selected", true);
        };
        let Some(split) = split_of(&self.state, &item) else { return };
        let (done, Some(total)) = progress_of(&item, split) else {
            let (_, total_field) = split.fields();
            return self.state.notify(format!("{} has no {total_field} to split up to: give days only for open sessions, or set it with f", item.title), true);
        };
        let chunks = spans(done + 1, total, size);
        if chunks.is_empty() {
            return self.state.notify("Nothing left to split", true);
        }
        let old = self.open_chunks(key);
        let per_unit = unit_minutes(&self.state, &item, split);
        let today = Local::now().date_naive();
        let days = chunk_days(today, chunks.len(), &weekdays);
        info!(
            title = %item.title, done, total, size, chunks = chunks.len(), replaced = old.len(),
            weekdays = ?weekdays, first = %days[0], last = %days[days.len() - 1],
            "splitting what's left into chunks on the next matching days from today (every day when none are named), replacing the open chunks of an earlier split"
        );
        let new: Vec<(NewTask, u32, u32)> = chunks
            .iter()
            .zip(&days)
            .map(|(&(from, to), &day)| {
                (
                    NewTask {
                        description: format!("{}: {}", item.title, split.span(from, to)),
                        project: Some(item.project.clone()).filter(|p| !p.is_empty()),
                        scheduled: Some(day),
                        estimate: per_unit.map(|m| Duration::minutes((m * f64::from(to - from + 1)).round() as i64)),
                        order: None,
                        parent: Some(key.to_string()),
                    },
                    from,
                    to,
                )
            })
            .collect();
        let on = if weekdays.is_empty() { String::new() } else { format!(" {}", on_days(&weekdays)) };
        let message = format!(
            "{}: {} chunks of {size} {}{on}, {} to {}",
            item.title,
            chunks.len(),
            split.noun(),
            days[0].format("%a %d"),
            days[days.len() - 1].format("%a %d %b")
        );
        // The weekdays go on each chunk, so `J` can split again on the same ones.
        let text = (!weekdays.is_empty()).then(|| days_text(&weekdays));
        self.start(key);
        let tw = self.tw.clone();
        self.plan_write(async move {
            for uuid in old {
                tw.delete(uuid).await?;
            }
            for (task, from, to) in &new {
                tw.create_media(task, Some((*from, *to)), text.clone()).await?;
            }
            Ok(message)
        });
    }

    /// The entry's unfinished chunks and sessions, which a new split replaces.
    fn open_chunks(&self, key: &str) -> Vec<uuid::Uuid> {
        self.state
            .rows
            .iter()
            .filter(|r| {
                let t = &r.item.planning.tend;
                r.item.planning.parent.as_deref() == Some(key) && (t.span.is_some() || t.days.is_some()) && !r.item.is_done()
            })
            .filter_map(|r| r.item.task_uuid())
            .collect()
    }

    /// `b` with only days: replace the entry's open chunks with one open session (`Read Dune`)
    /// on the next matching day from today. Finishing it makes the next.
    #[instrument(skip(self))]
    fn open_sessions(&mut self, key: &str, days: &[Weekday]) {
        let Some(item) = self.item(key).cloned() else {
            return self.state.notify("Nothing selected", true);
        };
        let Some(split) = split_of(&self.state, &item) else { return };
        let old = self.open_chunks(key);
        let day = chunk_days(Local::now().date_naive(), 1, days)[0];
        let text = days_text(days);
        info!(title = %item.title, days = %text, %day, replaced = old.len(), "open sessions: one on the next matching day, the rest made as each is finished");
        let task = self.session_task(&item, split, day);
        let message = format!("{}: open sessions {}, the first on {}", item.title, on_days(days), day.format("%a %d %b"));
        self.start(key);
        let tw = self.tw.clone();
        self.plan_write(async move {
            for uuid in old {
                tw.delete(uuid).await?;
            }
            tw.create_media(&task, None, Some(text)).await?;
            Ok(message)
        });
    }

    fn session_task(&self, entry: &WorkItem, split: Split, day: NaiveDate) -> NewTask {
        NewTask {
            description: format!("{} {}", split.verb(), entry.title),
            project: Some(entry.project.clone()).filter(|p| !p.is_empty()),
            scheduled: Some(day),
            estimate: None,
            order: None,
            parent: Some(entry.key().to_string()),
        }
    }

    /// Finish an open session: it gets the span it covered (and its title says so), its time,
    /// feelings and note; the entry's progress moves to `reached`; and unless that's the end,
    /// the next session goes on the next matching day after today. True when it reached the end.
    #[instrument(skip(self, note), fields(feelings = feelings.len(), note = note.is_some()))]
    pub fn finish_session(&mut self, key: &str, reached: u32, minutes: Option<u32>, feelings: Vec<String>, note: Option<String>) -> bool {
        let Some(session) = self.item(key).cloned() else {
            self.state.notify("Nothing selected", true);
            return false;
        };
        let (Some(uuid), Some(parent_key)) = (session.task_uuid(), session.planning.parent.clone()) else { return false };
        let Some(entry) = self.item(&parent_key).cloned() else {
            warn!(parent = %parent_key, "session's entry isn't loaded: can't tell where it started, so nothing is written");
            self.state.notify("This session's book or series isn't loaded", true);
            return false;
        };
        let Some(split) = split_of(&self.state, &entry) else { return false };
        let (done, total) = progress_of(&entry, split);
        let from = done + 1;
        // Playing past the time to beat is normal: a game ends when you finish it with `d`.
        let ended = split != Split::Time && total.is_some_and(|t| reached >= t);
        let days = days_from_text(session.planning.tend.days.as_deref().unwrap_or("daily"));
        // After the session's own day when it was read ahead of it, so the next isn't on the same day.
        let after = session.planning.scheduled.map_or(Local::now().date_naive(), |d| d.max(Local::now().date_naive()));
        let next = (!ended).then(|| {
            let day = chunk_days(after + Duration::days(1), 1, &days)[0];
            (self.session_task(&entry, split, day), day)
        });
        let field = split.fields().0;
        info!(
            title = %entry.title, from, reached, ?minutes, ended, next = ?next.as_ref().map(|n| n.1),
            "session finished: it covered from the page or episode after the entry's last up to where it stopped"
        );
        let title = format!("{}: {}", entry.title, split.span(from, reached));
        self.patch(key, |i| {
            i.planning.completed = Some(Local::now().date_naive());
            i.planning.tend.feelings = feelings.clone();
            i.planning.tend.span = Some((from, reached));
            i.planning.tend.minutes = minutes;
            i.title = title.clone();
        });
        self.patch(&parent_key, |i| {
            let area = i.area().to_string();
            i.planning.fields = crate::fields::apply(&area, &i.planning.fields, &[(field, Some(reached.to_string()))]);
        });
        let message = match (total, &next) {
            _ if split == Split::Time => format!(
                "{}: {} played{} – next session {}",
                entry.title,
                tend::registry::minutes(reached),
                total.map(|t| format!(" of ~{}", tend::registry::minutes(t))).unwrap_or_default(),
                next.as_ref().map_or_else(String::new, |(_, d)| d.format("%a %d").to_string())
            ),
            (_, Some((_, day))) if split == Split::Listen => format!("{}: {} – next session {}", entry.title, split.of(reached, total), day.format("%a %d")),
            (Some(t), Some((_, day))) => format!("{}: {reached}/{t} {} – next session {}", entry.title, split.noun(), day.format("%a %d")),
            (None, Some((_, day))) => format!("{}: {} {reached} – next session {}", entry.title, split.place(), day.format("%a %d")),
            (_, None) => format!("{}: the end", entry.title),
        };
        let days_text = session.planning.tend.days.clone().unwrap_or_else(|| "daily".into());
        let entry_uuid = entry.task_uuid();
        let tw = self.tw.clone();
        self.plan_write(async move {
            let mut mods = vec![
                format!("description:{title}"),
                format!("{}:{from}", tend::uda::FROM),
                format!("{}:{reached}", tend::uda::TO),
            ];
            if let Some(m) = minutes {
                mods.push(format!("{}:{m}", tend::uda::MINUTES));
            }
            if !feelings.is_empty() {
                mods.push(format!("feelings:{}", feelings.join(",")));
            }
            tw.modify(uuid, &mods).await?;
            if let Some(note) = &note {
                tw.annotate(uuid, note).await?;
            }
            tw.done(uuid).await?;
            if let Some(p) = entry_uuid {
                tw.modify(p, &[format!("{field}:{reached}")]).await?;
            }
            if let Some((task, _)) = &next {
                tw.create_media(task, None, Some(days_text)).await?;
            }
            Ok(message)
        });
        ended
    }

    /// Finish a chunk: its feelings, time and note on the chunk, the entry's progress moved up
    /// to the chunk's last page or episode, then `task done`.
    #[instrument(skip(self, note), fields(feelings = feelings.len(), note = note.is_some()))]
    pub fn finish_chunk(&mut self, key: &str, feelings: Vec<String>, minutes: Option<u32>, note: Option<String>) {
        let Some(chunk) = self.item(key).cloned() else {
            return self.state.notify("Nothing selected", true);
        };
        let (Some(uuid), Some((_, to)), Some(parent_key)) =
            (chunk.task_uuid(), chunk.planning.tend.span, chunk.planning.parent.clone())
        else {
            return self.state.notify(format!("{} isn't a chunk with a span", chunk.title), true);
        };
        let parent = self.item(&parent_key).cloned();
        let split = parent.as_ref().and_then(|p| split_of(&self.state, p));
        // The entry's progress only ever moves forward.
        let progress = match (&parent, split) {
            (Some(p), Some(split)) => {
                let (done, total) = progress_of(p, split);
                let field = split.fields().0;
                let shown = match total {
                    Some(t) if to >= t => format!("{}: {} – d on it to finish it", p.title, split.all(t)),
                    _ => format!("{}: {}", p.title, split.of(to, total)),
                };
                (to > done).then(|| (p.task_uuid(), field, shown))
            }
            _ => {
                warn!(parent = %parent_key, "chunk's entry isn't loaded or has no split unit: finishing the chunk without moving progress");
                None
            }
        };
        self.patch(key, |i| {
            i.planning.completed = Some(Local::now().date_naive());
            i.planning.tend.feelings = feelings.clone();
            i.planning.tend.minutes = minutes;
        });
        if let Some(&(_, field, _)) = progress.as_ref() {
            self.patch(&parent_key, |i| {
                let area = i.area().to_string();
                i.planning.fields = crate::fields::apply(&area, &i.planning.fields, &[(field, Some(to.to_string()))]);
            });
        }
        let message = progress.as_ref().map_or_else(|| format!("Done: {}", chunk.title), |(_, _, m)| m.clone());
        let tw = self.tw.clone();
        self.plan_write(async move {
            let mut mods = vec![];
            if !feelings.is_empty() {
                mods.push(format!("feelings:{}", feelings.join(",")));
            }
            if let Some(m) = minutes {
                mods.push(format!("{}:{m}", tend::uda::MINUTES));
            }
            if !mods.is_empty() {
                tw.modify(uuid, &mods).await?;
            }
            if let Some(note) = &note {
                tw.annotate(uuid, note).await?;
            }
            tw.done(uuid).await?;
            if let Some((Some(p), field, _)) = progress {
                tw.modify(p, &[format!("{field}:{to}")]).await?;
            }
            Ok(message)
        });
    }

    /// Rewrite what was logged on a finished chunk, session or entry: its feelings, time and
    /// closing note, as `c` in the Diary edited them.
    #[instrument(skip(self, note), fields(feelings = feelings.len(), note = note.is_some()))]
    pub fn relog(&mut self, key: &str, feelings: Vec<String>, minutes: Option<u32>, note: Option<String>) {
        let Some(item) = self.item(key).cloned() else {
            return self.state.notify("Nothing selected", true);
        };
        let Some(uuid) = item.task_uuid() else { return };
        info!(title = %item.title, ?minutes, "relogging a finished chunk or entry from the Diary");
        self.patch(key, |i| {
            i.planning.tend.feelings = feelings.clone();
            i.planning.tend.minutes = minutes;
            i.planning.closing_note = note.clone();
        });
        let message = format!("Updated {}", item.title);
        let tw = self.tw.clone();
        self.plan_write(async move {
            tw.relog(uuid, &feelings, minutes, note.as_deref()).await?;
            Ok(message)
        });
    }

    /// Finish an entry: feelings and the review note on it, then `task done`. Its unfinished
    /// chunks and sessions are deleted, since they plan reading or watching that's over.
    #[instrument(skip(self, note), fields(feelings = feelings.len(), note = note.is_some()))]
    pub fn finish_entry(&mut self, key: &str, feelings: Vec<String>, note: Option<String>, dropped: bool) {
        let Some(item) = self.item(key).cloned() else {
            return self.state.notify("Nothing selected", true);
        };
        let Some(uuid) = item.task_uuid() else { return };
        let leftover = self.open_chunks(key);
        info!(title = %item.title, leftover = leftover.len(), dropped, "finishing a media entry with its feelings and note, deleting its unfinished chunks and sessions");
        self.patch(key, |i| {
            i.planning.completed = Some(Local::now().date_naive());
            i.state = "closed".into();
            i.planning.tend.feelings = feelings.clone();
            i.planning.tend.dropped = dropped;
        });
        let verb = if dropped { "Dropped" } else { "Finished" };
        let message = match feelings.is_empty() {
            true => format!("{verb} {}", item.title),
            false => format!("{verb} {} – {}", item.title, feelings.join(", ")),
        };
        let tw = self.tw.clone();
        self.plan_write(async move {
            let mut changes = vec![];
            if !feelings.is_empty() {
                changes.push(format!("feelings:{}", feelings.join(",")));
            }
            if dropped {
                changes.push(format!("{}:{}", tend::uda::OUTCOME, tend::uda::DROPPED));
            }
            if !changes.is_empty() {
                tw.modify(uuid, &changes).await?;
            }
            if let Some(note) = &note {
                tw.annotate(uuid, note).await?;
            }
            tw.done(uuid).await?;
            for chunk in leftover {
                tw.delete(chunk).await?;
            }
            Ok(message)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_split_reads_its_size_then_weekdays() {
        use chrono::Weekday::*;
        let fixed = |size, days: Vec<Weekday>| Ok(SplitPlan::Fixed { size, days });
        assert_eq!(parse_split("100"), fixed(100, vec![]));
        assert_eq!(parse_split(" 100 fri Mon, wednesday mon "), fixed(100, vec![Mon, Wed, Fri]));
        assert!(parse_split("mon 100").is_err());
        assert!(parse_split("100 mo").is_err());
        assert!(parse_split("0 mon").is_err());
        assert!(parse_split("-3").is_err());
        assert!(parse_split("").is_err());
    }

    #[test]
    fn days_alone_make_open_sessions() {
        use chrono::Weekday::*;
        assert_eq!(parse_split("daily"), Ok(SplitPlan::Open { days: vec![] }));
        assert_eq!(parse_split("Sun sat"), Ok(SplitPlan::Open { days: vec![Sat, Sun] }));
        assert_eq!(days_text(&[Sat, Sun]), "sat,sun");
        assert_eq!(days_text(&[]), "daily");
        assert_eq!(days_from_text("sat,sun"), [Sat, Sun]);
        assert_eq!(days_from_text("daily"), []);
    }

    #[test]
    fn times_read_with_a_unit() {
        assert_eq!(parse_minutes("45m"), Some(45));
        assert_eq!(parse_minutes("90min"), Some(90));
        assert_eq!(parse_minutes("1h"), Some(60));
        assert_eq!(parse_minutes("1h30m"), Some(90));
        assert_eq!(parse_minutes("45"), None);
        assert_eq!(parse_minutes("moved"), None);
        assert_eq!(parse_minutes("0m"), None);
        assert_eq!(split_note("45m The Fremen at last"), (Some(45), Some("The Fremen at last".into())));
        assert_eq!(split_note("1h"), (Some(60), None));
        assert_eq!(split_note("Mostly the desert"), (None, Some("Mostly the desert".into())));
        assert_eq!(split_note(""), (None, None));
    }

    #[test]
    fn where_a_session_stopped_is_past_the_last_and_within_the_end() {
        let p = Split::Pages;
        assert_eq!(parse_reached("230", 142, Some(604), p), Ok((230, None)));
        assert_eq!(parse_reached("604 1h30m", 142, Some(604), p), Ok((604, Some(90))));
        assert!(parse_reached("142", 142, Some(604), p).is_err());
        assert!(parse_reached("605", 142, Some(604), p).is_err());
        assert!(parse_reached("230 soon", 142, Some(604), p).is_err());
        assert!(parse_reached("", 142, Some(604), p).is_err());
        assert_eq!(parse_reached("9", 6, None, Split::Episodes), Ok((9, None)));
    }

    #[test]
    fn a_game_session_is_a_time_and_a_note() {
        assert_eq!(parse_played("1h30m Beat the second boss", 200), Ok((290, 90, Some("Beat the second boss".into()))));
        assert_eq!(parse_played("45m", 0), Ok((45, 45, None)));
        assert!(parse_played("Beat the boss", 0).is_err());
        assert!(parse_played("", 0).is_err());
        // Past the time to beat is fine: a game ends when you finish it.
        assert_eq!(parse_reached("2h", 1300, Some(1320), Split::Time), Ok((1420, Some(120))));
    }

    #[test]
    fn minutes_read_short_and_long() {
        assert_eq!(fmt_minutes(44.6), "~45 min");
        assert_eq!(fmt_minutes(0.2), "~1 min");
        assert_eq!(fmt_minutes(366.0), "~6.1 h");
    }

    #[test]
    fn chunk_days_start_today_and_repeat_weekly() {
        use chrono::Weekday::*;
        let thu = NaiveDate::from_ymd_opt(2026, 12, 24).unwrap();
        let d = |m, day| NaiveDate::from_ymd_opt(2026, m, day).unwrap();
        let jan = |day| NaiveDate::from_ymd_opt(2027, 1, day).unwrap();
        assert_eq!(chunk_days(thu, 3, &[]), [thu, d(12, 25), d(12, 26)]);
        assert_eq!(chunk_days(thu, 4, &[Mon, Thu, Sat]), [thu, d(12, 26), d(12, 28), d(12, 31)]);
        assert_eq!(chunk_days(thu, 2, &[Wed]), [d(12, 30), jan(6)]);
    }

    #[test]
    fn spans_cover_whats_left_with_a_short_last_one() {
        assert_eq!(spans(143, 428, 100), [(143, 242), (243, 342), (343, 428)]);
        assert_eq!(spans(1, 10, 3), [(1, 3), (4, 6), (7, 9), (10, 10)]);
        assert_eq!(spans(11, 10, 3), []);
        assert_eq!(spans(1, 10, 0), []);
    }
}

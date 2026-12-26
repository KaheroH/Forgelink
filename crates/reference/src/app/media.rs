//! Films, series, books and the rest that tend tracks, as things you get through: `b` splits
//! what's left of an entry into chunks a day apart, and `d` on a chunk or an entry logs how it
//! made you feel, and a note, before finishing it.
//!
//! A chunk is an ordinary chunk of its entry (`forgeparent`), plus the span it covers in
//! `tend_from` and `tend_to`. Finishing one moves the entry's `page` or `episode` up to the
//! chunk's last, never down, so finishing them out of order still ends at the furthest one.

use chrono::{Duration, Local, NaiveDate};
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
    /// The entry itself: the film, the book.
    Entry,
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
    if let Some(parent) = &item.planning.parent
        && item.planning.tend.span.is_some()
    {
        return Some(Finishing::Chunk { parent: parent.clone() });
    }
    let ty = item.planning.tend.ty.as_deref()?;
    // Listable types (the ones with an area) are the media; timer runs and follow-ups aren't.
    state.registry.types.get(ty)?.area.as_ref()?;
    Some(Finishing::Entry)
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
        None => Err(format!("{} has no {total_field} yet: set it with f", item.title)),
        Some(t) if done >= t => Err(format!("{}: all {t} {} done already", item.title, split.noun())),
        Some(t) => Ok(format!(
            " Split {} ({} left) into chunks of how many {}? One a day from today ",
            item.title,
            split.span(done + 1, t),
            split.noun()
        )),
    })
}

impl App {
    /// `b` on a media entry: replace its open chunks with ones of `size` covering what's left,
    /// one a day from today.
    #[instrument(skip(self))]
    pub fn split_entry(&mut self, key: &str, size: &str) {
        let Ok(size) = size.trim().parse::<u32>() else {
            return self.state.notify(format!("{size:?} isn't a whole number"), true);
        };
        let Some(item) = self.item(key).cloned() else {
            return self.state.notify("Nothing selected", true);
        };
        let Some(split) = split_of(&self.state, &item) else { return };
        let (done, Some(total)) = progress_of(&item, split) else { return };
        let chunks = spans(done + 1, total, size);
        if chunks.is_empty() {
            return self.state.notify("Nothing left to split", true);
        }
        let old: Vec<uuid::Uuid> = self
            .state
            .rows
            .iter()
            .filter(|r| r.item.planning.parent.as_deref() == Some(key) && r.item.planning.tend.span.is_some() && !r.item.is_done())
            .filter_map(|r| r.item.task_uuid())
            .collect();
        info!(
            title = %item.title, done, total, size, chunks = chunks.len(), replaced = old.len(),
            "splitting what's left into chunks a day apart, replacing the open chunks of an earlier split"
        );
        let today = Local::now().date_naive();
        let new: Vec<(NewTask, u32, u32)> = chunks
            .iter()
            .enumerate()
            .map(|(i, &(from, to))| {
                let day: NaiveDate = today + Duration::days(i as i64);
                (
                    NewTask {
                        description: format!("{}: {}", item.title, split.span(from, to)),
                        project: Some(item.project.clone()).filter(|p| !p.is_empty()),
                        scheduled: Some(day),
                        estimate: None,
                        order: None,
                        parent: Some(key.to_string()),
                    },
                    from,
                    to,
                )
            })
            .collect();
        let last = today + Duration::days(chunks.len() as i64 - 1);
        let message = format!(
            "{}: {} chunks of {size} {}, {} to {}",
            item.title,
            chunks.len(),
            split.noun(),
            today.format("%a %d"),
            last.format("%a %d %b")
        );
        let tw = self.tw.clone();
        self.plan_write(async move {
            for uuid in old {
                tw.delete(uuid).await?;
            }
            for (task, from, to) in &new {
                tw.create_span(task, *from, *to).await?;
            }
            Ok(message)
        });
    }

    /// Finish a chunk: its feelings and note on the chunk, the entry's progress moved up to the
    /// chunk's last page or episode, then `task done`.
    #[instrument(skip(self, note), fields(feelings = feelings.len(), note = note.is_some()))]
    pub fn finish_chunk(&mut self, key: &str, feelings: Vec<String>, note: Option<String>) {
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
                    Some(t) if to >= t => format!("{}: all {t} {} – d on it to finish it", p.title, split.noun()),
                    Some(t) => format!("{}: {to}/{t} {}", p.title, split.noun()),
                    None => format!("{}: {to} {}", p.title, split.noun()),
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
            if !feelings.is_empty() {
                tw.modify(uuid, &[format!("feelings:{}", feelings.join(","))]).await?;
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

    /// Finish an entry: feelings and the review note on it, then `task done`.
    #[instrument(skip(self, note), fields(feelings = feelings.len(), note = note.is_some()))]
    pub fn finish_entry(&mut self, key: &str, feelings: Vec<String>, note: Option<String>) {
        let Some(item) = self.item(key).cloned() else {
            return self.state.notify("Nothing selected", true);
        };
        let Some(uuid) = item.task_uuid() else { return };
        info!(title = %item.title, "finishing a media entry with its feelings and note");
        self.patch(key, |i| {
            i.planning.completed = Some(Local::now().date_naive());
            i.state = "closed".into();
            i.planning.tend.feelings = feelings.clone();
        });
        let message = match feelings.is_empty() {
            true => format!("Finished {}", item.title),
            false => format!("Finished {} – {}", item.title, feelings.join(", ")),
        };
        let tw = self.tw.clone();
        self.plan_write(async move {
            if !feelings.is_empty() {
                tw.modify(uuid, &[format!("feelings:{}", feelings.join(","))]).await?;
            }
            if let Some(note) = &note {
                tw.annotate(uuid, note).await?;
            }
            tw.done(uuid).await?;
            Ok(message)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::spans;

    #[test]
    fn spans_cover_whats_left_with_a_short_last_one() {
        assert_eq!(spans(143, 428, 100), [(143, 242), (243, 342), (343, 428)]);
        assert_eq!(spans(1, 10, 3), [(1, 3), (4, 6), (7, 9), (10, 10)]);
        assert_eq!(spans(11, 10, 3), []);
        assert_eq!(spans(1, 10, 0), []);
    }
}

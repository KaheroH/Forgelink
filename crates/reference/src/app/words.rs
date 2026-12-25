//! Word counts for writing tasks: after each Taskwarrior fetch, every unfinished task under
//! `life.writing` with a `note` gets that note counted (`wordcount::count`), and a count that
//! differs from its `words` UDA is written back through the plan queue. The write's refetch
//! counts again, finds nothing changed and stops there.

use std::path::PathBuf;

use anyhow::Result;
use tracing::{Span, info, warn};
use uuid::Uuid;

use super::{App, Msg};
use crate::fields::AreaData;

/// One note's count, against what its task held.
#[derive(Debug)]
pub struct Counted {
    pub key: String,
    pub uuid: Uuid,
    pub reference: String,
    pub path: PathBuf,
    pub old: Option<u32>,
    pub result: Result<u32>,
}

impl App {
    /// Count every writing note off the UI thread. Does nothing without a vault.
    pub(super) fn count_words(&mut self) {
        let Some(vault) = self.vault.clone() else {
            return;
        };
        let jobs: Vec<_> = self
            .state
            .rows
            .iter()
            .map(|r| &r.item)
            .filter(|i| i.area() == "writing" && !i.is_done())
            .filter_map(|i| match &i.planning.fields {
                AreaData::Writing {
                    note: Some(note),
                    words,
                    ..
                } => Some((
                    i.key().to_string(),
                    i.task_uuid()?,
                    i.reference.clone(),
                    crate::wordcount::resolve(&vault, note),
                    *words,
                )),
                _ => None,
            })
            .collect();
        if jobs.is_empty() {
            return;
        }
        tracing::debug!(notes = jobs.len(), "counting writing notes");
        self.spawn(async move {
            let span = Span::current();
            let counted = tokio::task::spawn_blocking(move || {
                span.in_scope(|| {
                    jobs.into_iter()
                        .map(|(key, uuid, reference, path, old)| Counted {
                            result: crate::wordcount::count_file(&path),
                            key,
                            uuid,
                            reference,
                            path,
                            old,
                        })
                        .collect()
                })
            })
            .await
            .unwrap_or_default();
            Msg::WordCounts(counted)
        });
    }

    /// Write each changed count to its task, and say which notes couldn't be read.
    pub(super) fn apply_word_counts(&mut self, counted: Vec<Counted>) {
        let mut unreadable = vec![];
        for c in counted {
            match c.result {
                Ok(n) if Some(n) == c.old => {}
                Ok(n) => {
                    info!(
                        task = %c.reference,
                        path = %c.path.display(),
                        old = ?c.old,
                        new = n,
                        "the note's word count changed, so it's written to the task"
                    );
                    self.patch(&c.key, |item| {
                        if let AreaData::Writing { words, .. } = &mut item.planning.fields {
                            *words = Some(n);
                        }
                    });
                    let tw = self.tw.clone();
                    let (uuid, reference) = (c.uuid, c.reference);
                    self.plan_write(async move {
                        tw.modify(uuid, &[format!("words:{n}")]).await?;
                        Ok(format!(
                            "{reference}: {} words",
                            crate::fields::thousands(n)
                        ))
                    });
                }
                Err(e) => {
                    warn!(
                        task = %c.reference,
                        path = %c.path.display(),
                        error = %format!("{e:#}"),
                        "couldn't count the note, so its words stay as they were"
                    );
                    unreadable.push(c.reference);
                }
            }
        }
        if !unreadable.is_empty() {
            self.state.notify(
                format!("Couldn't read the note for {}", unreadable.join(", ")),
                true,
            );
        }
    }
}

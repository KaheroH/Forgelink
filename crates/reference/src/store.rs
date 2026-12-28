//! What forgelink remembers between runs, in `~/.local/state/forgelink/state.toml`.
//!
//! Not config: it changes as you use the app, and losing it costs nothing worse than reviewed
//! items coming back and hidden forges showing again. So a missing or unreadable file is
//! logged and treated as empty rather than stopping startup.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use tracing::{info, instrument, warn};

use crate::review::Review;

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    /// Forge names whose items are hidden everywhere.
    pub hidden_forges: BTreeSet<String>,
    /// Area names (`coding`, `reading`, …) whose rows are hidden everywhere.
    pub hidden_areas: BTreeSet<String>,
    /// Keyed by `WorkItem::key`.
    pub reviews: BTreeMap<String, Review>,
    /// What the Lists pane shows (`v`).
    pub lists: ListFilter,
}

/// The Lists pane's filter: types switched off (so a new type shows until you hide it), and
/// whether finished and dropped entries show.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ListFilter {
    pub hidden_types: BTreeSet<String>,
    pub done: bool,
}

impl Saved {
    /// Drop reviews whose date has arrived; they hide nothing any more.
    pub fn prune(&mut self, today: NaiveDate) -> usize {
        let before = self.reviews.len();
        self.reviews.retain(|_, r| r.until > today);
        before - self.reviews.len()
    }
}

/// `$XDG_STATE_HOME/forgelink`, which is also where the log lives.
pub fn dir() -> PathBuf {
    dirs::state_dir()
        .or_else(dirs::data_local_dir)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("forgelink")
}

pub struct Store {
    path: PathBuf,
}

impl Store {
    pub fn new(path: PathBuf) -> Store {
        Store { path }
    }

    pub fn default_path() -> PathBuf {
        dir().join("state.toml")
    }

    #[instrument(skip(self), fields(path = %self.path.display()))]
    pub fn load(&self, today: NaiveDate) -> Saved {
        let mut saved = match read(&self.path) {
            Ok(saved) => saved,
            Err(e) => {
                warn!(error = %format!("{e:#}"), "starting with empty state because the file could not be read");
                Saved::default()
            }
        };
        let expired = saved.prune(today);
        info!(
            reviews = saved.reviews.len(),
            expired,
            hidden_forges = ?saved.hidden_forges,
            hidden_areas = ?saved.hidden_areas,
            "loaded saved state"
        );
        saved
    }

    /// Write through a temporary file, so a crash mid-write leaves the old state intact.
    #[instrument(skip_all, err, fields(path = %self.path.display(), reviews = saved.reviews.len()))]
    pub fn save(&self, saved: &Saved) -> Result<()> {
        let dir = self.path.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        let tmp = self.path.with_extension("toml.tmp");
        std::fs::write(&tmp, toml::to_string(saved)?)
            .with_context(|| format!("writing {}", tmp.display()))?;
        std::fs::rename(&tmp, &self.path)
            .with_context(|| format!("replacing {}", self.path.display()))?;
        Ok(())
    }
}

fn read(path: &Path) -> Result<Saved> {
    match std::fs::read_to_string(path) {
        Ok(text) => toml::from_str(&text).with_context(|| format!("parsing {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Saved::default()),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_prunes_expired_reviews() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("state.toml"));
        let today: NaiveDate = "2026-12-08".parse().unwrap();
        let review = |until: &str| Review {
            until: until.parse().unwrap(),
            at: chrono::Utc::now(),
            pipeline_failed: false,
        };
        let mut saved = Saved::default();
        saved.hidden_forges.insert("github".into());
        saved.hidden_areas.insert("reading".into());
        saved.reviews.insert(
            "https://example.com/a/-/issues/1".into(),
            review("2026-12-09"),
        );
        saved
            .reviews
            .insert("task:old".into(), review("2026-12-08"));
        store.save(&saved).unwrap();

        let loaded = store.load(today);
        assert_eq!(loaded.hidden_forges, saved.hidden_forges);
        assert_eq!(loaded.hidden_areas, saved.hidden_areas);
        assert_eq!(
            loaded.reviews.keys().collect::<Vec<_>>(),
            ["https://example.com/a/-/issues/1"]
        );
    }

    #[test]
    fn a_missing_file_is_empty_state() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("nope.toml"));
        assert_eq!(store.load("2026-12-08".parse().unwrap()), Saved::default());
    }
}

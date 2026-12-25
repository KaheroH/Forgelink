//! Forges: anything that can list my work and act on it.
//!
//! To add a forge (Gitea, Bitbucket, a second GitLab flavour…):
//!   1. Create a struct in a new module and `impl Forge` for it.
//!   2. Add its `kind` string to `build` below.
//!   3. Add a `[[forge]]` block with that `kind` to the config.
//!
//! Nothing else in the app knows which forges exist.

mod github;
mod gitlab;
mod http;
pub mod taskwarrior;

use std::sync::Arc;

use anyhow::{Result, bail};
use async_trait::async_trait;

use crate::config::ForgeConfig;
use crate::model::{Comment, Epic, WorkItem};

#[derive(Debug, Clone)]
pub enum ForgeAction {
    /// Finish a task, annotating it with `note` first when there is one (a cooking attempt's
    /// tasting note). Only Taskwarrior does this; forges refuse it.
    MarkDone {
        note: Option<String>,
    },
    Comment(String),
    /// Mark work begun: a GitHub issue goes to In Progress on its Project, with today as its
    /// Start date; a Taskwarrior task is `task start`ed.
    StartWork,
    Approve,
    Unapprove,
    Merge,
}

impl ForgeAction {
    pub fn verb(&self) -> &'static str {
        match self {
            ForgeAction::MarkDone { .. } => "Marked done",
            ForgeAction::Comment(_) => "Commented on",
            ForgeAction::StartWork => "Starting",
            ForgeAction::Approve => "Approved",
            ForgeAction::Unapprove => "Unapproved",
            ForgeAction::Merge => "Merged",
        }
    }
}

// `async_trait` boxes the returned futures so `dyn Forge` is possible. Native `async fn` in traits
// (stable since 1.75) is not object safe yet, and we want a `Vec<Arc<dyn Forge>>`.
#[async_trait]
pub trait Forge: Send + Sync {
    /// The `name` from the config. Items carry it so actions can be routed back here.
    fn name(&self) -> &str;

    /// Everything on my plate: assigned issues, my MRs and review requests.
    /// Duplicates across those lists are fine; they get merged by URL afterwards.
    async fn fetch(&self) -> Result<Vec<WorkItem>>;

    /// Perform a write action and return a short message for the status bar.
    async fn perform(&self, item: &WorkItem, action: &ForgeAction) -> Result<String>;

    /// Epics my work belongs to or that I opened. Fetched alongside `fetch` but reported
    /// separately, so a forge without epics (or without the licence for them) only loses this.
    /// Optional, like `comments`.
    async fn epics(&self) -> Result<Vec<Epic>> {
        Ok(vec![])
    }

    /// The most recent human comments on an item, oldest first. Fetched on demand when the item
    /// is selected, because doing it for every item on each refresh would be one request per row.
    /// Optional: a forge that leaves this out simply shows none.
    async fn comments(&self, _item: &WorkItem) -> Result<Vec<Comment>> {
        Ok(vec![])
    }
}

/// How many comments `Forge::comments` should return at most.
pub const COMMENTS: usize = 10;

pub fn build(cfg: &ForgeConfig) -> Result<Arc<dyn Forge>> {
    Ok(match cfg.kind.as_str() {
        "gitlab" => Arc::new(gitlab::GitLab::new(cfg)?),
        "github" => Arc::new(github::GitHub::new(cfg)?),
        other => bail!(
            "forge '{}': unknown kind '{other}' (known: gitlab, github)",
            cfg.name
        ),
    })
}

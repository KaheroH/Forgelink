//! `~/.config/forgelink/config.toml`. See `EXAMPLE` for every option.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::sort::{EpicSort, ItemSort, PriorityMap};
use crate::ui::layout::LayoutSpec;

pub const EXAMPLE: &str = r#"# forgelink configuration

# Seconds between automatic refreshes of forge data.
refresh_secs = 300

# Command used to open URLs. The URL is appended as the last argument.
open_cmd = "xdg-open"

[taskwarrior]
# Every task forgelink creates gets this tag (and `mr`/`issue`), so `task +forgelink` lists them.
tag = "forgelink"
# How time is logged when you start an item:
#   "auto"   – use the on-modify.timewarrior hook if it is installed, otherwise "direct"
#   "hook"   – `task start` only; the hook starts Timewarrior
#   "direct" – `task start` and `timew start` separately
#   "off"    – no time tracking: timew is never run, s/S are unbound, and the footer and
#              detail pane leave time out
time = "auto"

[ui]
# Column headers on table panes (items, epics). _ toggles them per pane.
headers = true
# What's behind the text:
#   "theme"     – the active theme's background and foreground (~/.config/theme/palette.toml,
#                 Carnation if it's missing); "carnation" is accepted as an old name for this
#   "terminal"  – the terminal's own default colours
background = "theme"
# Starting sort. < and > cycle through the keys, = reverses the current one.
#   items: priority, due, updated, project
#   epics: yours, priority, due, progress, updated
sort = { items = "updated", epics = "yours" }
# Narrower than this many columns (a phone over SSH), a view shows one pane at a time, full size.
# Tab / S-Tab and the ^h/^n/^e/^i focus keys move to the next pane as if the screen were wide.
compact_below = 100

# How labels map to priority, for sorting by it: higher ranks first, case is ignored, and an
# item with several takes the highest. Replaces the defaults below when given.
[priority]
"Priority::Critical" = 4
"Priority::High" = 3
"Priority::Medium" = 2
"Priority::Low" = 1
# Plain Taskwarrior tasks carry their priority as `priority:H/M/L`.
"priority:H" = 3
"priority:M" = 2
"priority:L" = 1

# Daily planning. A task's do-date is its `scheduled` date, or `due` when nothing is scheduled.
[plan]
# What a day is measured in on the week strip and day title:
#   "hours" – estimated hours against capacity_hours (3h/6h), with an over-capacity warning
#   "tasks" – tasks done against tasks planned (2/5 done); estimates aren't shown
measure = "hours"
# Hours of work a day holds before the week strip and day title call it over.
capacity_hours = 6
# What a task without an `estimate` counts as, in minutes.
default_estimate_minutes = 60
# A deadline this many days off (or already past) with nothing scheduled is flagged in the backlog.
warn_days = 3
# How many days back finished plain tasks are fetched, so past days show what got done.
# Finished chunks are fetched at any age, so an issue's chunk count stays complete.
history_days = 14

# Writing tasks (projects under life.writing) can point a `note` UDA at a file in the vault,
# relative to this root. On every refresh forgelink counts the note's body prose and writes the
# number to the task's `words`. Unset means $WRITING_VAULT; with neither, counts are off.
[writing]
# vault = "~/ghq/github.com/KaheroH/Writing"

# What d asks on a finished chunk ("pp. 101–200") or a finished film, book or album: any number
# of these, stored in the `feelings` UDA. Stats counts them by month.
[media]
feelings = ["moved", "joyful", "comforted", "inspired", "curious", "amused", "tense",
            "unsettled", "melancholy", "angry", "bored", "drained"]
# Reading time: words left ÷ wpm. A book's words are pages × words_per_page unless it has
# words_total (a paper's is counted from its PDF). Once 3 sessions of a type have minutes
# (`230 45m` at d), the last 10 of them give your measured speed instead.
wpm = 250
words_per_page = 275

# Rebind any action by name: one key or a list. A binding replaces that action's keys, [] unbinds
# it, and two actions on one key is an error at startup. The defaults suit classic Colemak.
# [keys]
# down = ["j", "C-j"]
# up = "k"
# shift_later = "K"
# delete = []

# One block per forge. `kind` picks the implementation (gitlab, github). `host` is a hostname
# or a full base URL; GitHub defaults to github.com.
# `token_cmd` is run with `sh -c` and its first line of output is the API token.
[[forge]]
name = "gs"
kind = "gitlab"
host = "code.gs.epichosted.com"
# glab logs in with OAuth, and its tokens expire after two hours. glab only renews the stored
# token when it makes an API call, so make one first; forgelink re-runs this on a 401.
token_cmd = "glab api user --hostname code.gs.epichosted.com >/dev/null && glab config get token --host code.gs.epichosted.com"
# Epics come from your assigned issues, plus ones you opened in the same top-level groups.
# List more groups here to find epics you opened elsewhere.
# epic_groups = ["epic-hosting"]

[[forge]]
name = "github"
kind = "github"
token_cmd = "pass show github.com/token"

# Views are tabs. A layout is either a pane or a split with children.
# `row` lays children out left to right, `column` top to bottom; `weight` is the relative size.
# `size = N` fixes a child at N rows (in a column) or columns (in a row), borders included,
# and the weighted children share what is left.
# Panes: week, day, agenda, backlog, items, detail, epics, log, forges, areas, done.
# Leave views out entirely to get the defaults below.
[[view]]
name = "Plan"
layout = { split = "row", children = [
  { split = "column", weight = 3, children = [{ pane = "week", size = 6 }, { pane = "day" }] },
  { split = "column", weight = 2, children = [{ pane = "agenda" }, { pane = "backlog" }] },
] }

[[view]]
name = "Work"
layout = { split = "row", children = [
  { pane = "items", weight = 3 },
  { split = "column", weight = 2, children = [{ pane = "detail", weight = 3 }, { pane = "areas" }] },
] }

[[view]]
name = "Epics"
layout = { split = "row", children = [
  { pane = "epics", weight = 2 },
  { split = "column", weight = 3, children = [{ pane = "items" }, { pane = "detail" }] },
] }

[[view]]
name = "Log"
layout = { split = "row", children = [{ pane = "log", weight = 3 }, { pane = "detail", weight = 2 }] }
"#;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "default_refresh")]
    pub refresh_secs: u64,
    #[serde(default = "default_open")]
    pub open_cmd: String,
    #[serde(default)]
    pub taskwarrior: TaskConfig,
    #[serde(default)]
    pub ui: UiConfig,
    #[serde(default)]
    pub priority: PriorityMap,
    #[serde(default)]
    pub plan: PlanConfig,
    #[serde(default)]
    pub writing: WritingConfig,
    #[serde(default)]
    pub media: MediaConfig,
    /// Rebindings on top of the Colemak defaults; see `keys`.
    #[serde(default)]
    pub keys: std::collections::HashMap<crate::keys::Action, crate::keys::Binding>,
    #[serde(default, rename = "forge")]
    pub forges: Vec<ForgeConfig>,
    #[serde(default, rename = "view")]
    pub views: Vec<ViewSpec>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForgeConfig {
    pub name: String,
    pub kind: String,
    pub host: Option<String>,
    pub token_cmd: String,
    /// GitLab: groups to look for epics you opened in, beyond those your issues' epics are in.
    #[serde(default)]
    pub epic_groups: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskConfig {
    #[serde(default = "default_tag")]
    pub tag: String,
    #[serde(default)]
    pub time: TimeMode,
}

impl Default for TaskConfig {
    fn default() -> Self {
        TaskConfig {
            tag: default_tag(),
            time: TimeMode::default(),
        }
    }
}

/// Films, series, books and the rest that tend tracks: how finishing one is logged.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaConfig {
    /// The feelings `d` offers on a finished chunk or entry, in this order. Several can be
    /// picked; they're stored comma-separated in the `feelings` UDA, and Stats counts them.
    #[serde(default = "default_feelings")]
    pub feelings: Vec<String>,
    /// Your reading speed, until 3 timed sessions of a type (`d` … `45m`) measure it.
    #[serde(default = "default_wpm")]
    pub wpm: u32,
    /// Words on a page, for a book without `words_total` (Open Library has no word counts).
    #[serde(default = "default_words_per_page")]
    pub words_per_page: u32,
}

impl Default for MediaConfig {
    fn default() -> Self {
        Self { feelings: default_feelings(), wpm: default_wpm(), words_per_page: default_words_per_page() }
    }
}

fn default_wpm() -> u32 {
    250
}

fn default_words_per_page() -> u32 {
    275
}

fn default_feelings() -> Vec<String> {
    [
        "moved", "joyful", "comforted", "inspired", "curious", "amused", "tense", "unsettled",
        "melancholy", "angry", "bored", "drained",
    ]
    .map(String::from)
    .to_vec()
}

/// Where writing tasks' `note` paths point.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WritingConfig {
    /// The vault root. `~` is expanded. Unset means `$WRITING_VAULT`, and if that's unset too,
    /// word counts are off.
    pub vault: Option<String>,
}

impl WritingConfig {
    /// The vault directory, and where it came from, for the startup log.
    pub fn vault_dir(&self) -> Option<(std::path::PathBuf, &'static str)> {
        let expand = |s: &str| match s.strip_prefix("~/") {
            Some(rest) => dirs::home_dir().map_or_else(|| s.into(), |h| h.join(rest)),
            None => s.into(),
        };
        match &self.vault {
            Some(v) if !v.is_empty() => Some((expand(v), "[writing] vault")),
            _ => std::env::var("WRITING_VAULT")
                .ok()
                .filter(|v| !v.is_empty())
                .map(|v| (expand(&v), "$WRITING_VAULT")),
        }
    }
}

/// How much fits in a day, for the planning views.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanConfig {
    /// Whether days are measured in hours against capacity, or in tasks done against planned.
    #[serde(default)]
    pub measure: Measure,
    /// Hours of chunks a day holds before it shows as over capacity.
    #[serde(default = "default_capacity_hours")]
    pub capacity_hours: f64,
    /// What a task without an `estimate` counts as.
    #[serde(default = "default_estimate_minutes")]
    pub default_estimate_minutes: u32,
    /// A deadline this many days off (or past) with nothing scheduled gets flagged.
    #[serde(default = "default_warn_days")]
    pub warn_days: u32,
    /// How many days back finished tasks are fetched, to show what got done on past days.
    #[serde(default = "default_history_days")]
    pub history_days: u32,
}

impl Default for PlanConfig {
    fn default() -> Self {
        PlanConfig {
            measure: Measure::default(),
            capacity_hours: default_capacity_hours(),
            default_estimate_minutes: default_estimate_minutes(),
            warn_days: default_warn_days(),
            history_days: default_history_days(),
        }
    }
}

/// `[plan] measure`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Measure {
    /// `3h/6h`: estimates against `capacity_hours`.
    #[default]
    Hours,
    /// `2/5 done`: no estimates, no capacity.
    Tasks,
}

impl PlanConfig {
    pub fn capacity(&self) -> chrono::Duration {
        chrono::Duration::minutes((self.capacity_hours * 60.0).round() as i64)
    }

    pub fn default_estimate(&self) -> chrono::Duration {
        chrono::Duration::minutes(self.default_estimate_minutes.into())
    }
}

fn default_capacity_hours() -> f64 {
    6.0
}

fn default_estimate_minutes() -> u32 {
    60
}

fn default_warn_days() -> u32 {
    3
}

fn default_history_days() -> u32 {
    14
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiConfig {
    /// Whether table panes start with column headers; `_` flips it per pane.
    #[serde(default = "yes")]
    pub headers: bool,
    #[serde(default)]
    pub sort: SortDefaults,
    #[serde(default)]
    pub background: Background,
    /// Below this many columns, a view shows one pane at a time (a phone over SSH).
    #[serde(default = "default_compact_below")]
    pub compact_below: u16,
}

fn default_compact_below() -> u16 {
    100
}

impl Default for UiConfig {
    fn default() -> Self {
        UiConfig {
            headers: true,
            sort: SortDefaults::default(),
            background: Background::default(),
            compact_below: default_compact_below(),
        }
    }
}

/// What fills cells nothing else coloured.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Background {
    /// The active theme's background and foreground (`palette::tui::bg`/`fg`). `carnation`, the
    /// old name from before themes were switchable, still parses.
    #[default]
    #[serde(alias = "carnation")]
    Theme,
    /// The terminal's own default colours.
    Terminal,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SortDefaults {
    #[serde(default = "default_items_sort")]
    pub items: ItemSort,
    #[serde(default = "default_epics_sort")]
    pub epics: EpicSort,
}

impl Default for SortDefaults {
    fn default() -> Self {
        SortDefaults {
            items: default_items_sort(),
            epics: default_epics_sort(),
        }
    }
}

fn yes() -> bool {
    true
}

fn default_items_sort() -> ItemSort {
    ItemSort::Updated
}

fn default_epics_sort() -> EpicSort {
    EpicSort::Yours
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TimeMode {
    #[default]
    Auto,
    Hook,
    Direct,
    /// No time tracking: `timew` is never run and the tracking keys are unbound.
    Off,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ViewSpec {
    pub name: String,
    pub layout: LayoutSpec,
}

fn default_refresh() -> u64 {
    300
}
fn default_open() -> String {
    "xdg-open".into()
}
fn default_tag() -> String {
    "forgelink".into()
}

pub fn default_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("~/.config"))
        .join("forgelink/config.toml")
}

pub fn load(path: &Path) -> Result<Config> {
    let text = std::fs::read_to_string(path).with_context(|| {
        format!(
            "reading {} (run `forgelink config --init` to create one)",
            path.display()
        )
    })?;
    toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn example_config_parses() {
        let cfg: super::Config = toml::from_str(super::EXAMPLE).unwrap();
        assert_eq!(cfg.forges.len(), 2);
        assert_eq!(cfg.views.len(), 4);
        assert_eq!(cfg.views[0].name, "Plan");
        assert_eq!(cfg.plan.capacity(), chrono::Duration::hours(6));
        assert_eq!(cfg.plan.default_estimate(), chrono::Duration::hours(1));
    }

    /// The `[keys]` block is commented out in the example, so check it still parses and builds
    /// a keymap once someone uncomments it.
    #[test]
    fn the_example_keys_block_works_uncommented() {
        let start = super::EXAMPLE.find("# [keys]").unwrap();
        let block = &super::EXAMPLE[start..];
        let block: String = block[..block.find("\n\n").unwrap()]
            .lines()
            .map(|l| l.strip_prefix("# ").unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        let cfg: super::Config = toml::from_str(&block).unwrap();
        assert_eq!(cfg.keys.len(), 4);
        crate::keys::Keymap::new(&cfg.keys).unwrap();
    }
}

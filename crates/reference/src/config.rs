//! `~/.config/forgelink/config.toml`. See `EXAMPLE` for every option.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;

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
time = "auto"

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
# Panes: items, detail, epics, log, forges. Leave views out entirely to get the defaults below.
[[view]]
name = "Work"
layout = { split = "row", children = [
  { pane = "items", weight = 3 },
  { split = "column", weight = 2, children = [{ pane = "detail", weight = 3 }, { pane = "forges" }] },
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

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TimeMode {
    #[default]
    Auto,
    Hook,
    Direct,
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
        assert_eq!(cfg.views.len(), 3);
    }
}

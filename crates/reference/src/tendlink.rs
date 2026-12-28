//! forgelink's side of tend: the task UDAs tend uses, the registry of apps and task types, and
//! the state of each app's systemd units for the Directory.
//!
//! A tend task moves inbox → list → task (`tend_stage`), and on to paused and back. Inbox, list
//! and paused tasks stay off the plan and the items list: they're things wanted some day, or set
//! aside, not work. Triaging into a list runs the type's lookup on htpc (fields only). Promoting
//! a list item (`+`) puts it in progress, and the dispatcher runs its type's action (requesting a
//! film from Radarr, fetching a paper), writing `tend_state` and `tend_status` back. The moves
//! between phases are `tend::lifecycle`'s.

use std::collections::BTreeMap;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tend::{Stage, State};
use tracing::{debug, instrument};

/// `rc.` overrides for tend's UDAs (its own and the media ones), so `task` knows them without
/// the home-manager taskrc. Straight from `tend::uda::rc_overrides`, so the two can't drift.
pub static OVERRIDES: std::sync::LazyLock<Vec<String>> = std::sync::LazyLock::new(tend::uda::rc_overrides);

/// The tend UDAs as `task export` prints them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Uda {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tend_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tend_stage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tend_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tend_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tend_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tend_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tend_trace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tend_file: Option<String>,
    /// On a chunk of a media entry: the first and last page or episode it covers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tend_from: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tend_to: Option<f64>,
    /// On an open session: the weekdays it rolls on (`sat,sun`), or `daily`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tend_days: Option<String>,
    /// On a finished session or chunk: the minutes it took, when given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tend_minutes: Option<f64>,
    /// When the dispatcher first ran the action, as `task export` writes a date.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tend_acted: Option<String>,
    /// `dropped` on an entry finished before its end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tend_outcome: Option<String>,
    /// On an entry read or watched again: the earlier one's key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tend_previous: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feelings: Option<String>,
}

/// What a row knows about its place in tend.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Info {
    pub ty: Option<String>,
    pub stage: Option<Stage>,
    pub state: Option<State>,
    pub status: String,
    pub reference: String,
    pub file: String,
    /// A chunk's span: pages or episodes `from..=to` of its parent.
    pub span: Option<(u32, u32)>,
    /// An open session's weekdays (`sat,sun`, or `daily`): it has no span until it's finished.
    pub days: Option<String>,
    /// Minutes a finished session or chunk took, when given at `d`.
    pub minutes: Option<u32>,
    pub overview: String,
    pub feelings: Vec<String>,
    /// Whether the action has run once (`tend_acted`), so promoting again keeps its state.
    pub acted: bool,
    /// Finished part-way (`tend_outcome:dropped`).
    pub dropped: bool,
    /// The finished entry this one repeats (`task:<uuid>`).
    pub previous: Option<String>,
}

impl Info {
    pub fn from_uda(u: &Uda) -> Info {
        let some = |s: &Option<String>| s.clone().filter(|s| !s.is_empty());
        Info {
            ty: some(&u.tend_type),
            stage: u.tend_stage.as_deref().and_then(Stage::parse),
            state: u.tend_state.as_deref().and_then(State::parse),
            status: u.tend_status.clone().unwrap_or_default(),
            reference: u.tend_ref.clone().unwrap_or_default(),
            file: u.tend_file.clone().unwrap_or_default(),
            span: match (whole(u.tend_from), whole(u.tend_to)) {
                (Some(f), Some(t)) => Some((f, t)),
                _ => None,
            },
            days: some(&u.tend_days),
            minutes: whole(u.tend_minutes),
            overview: u.overview.clone().unwrap_or_default(),
            feelings: split_feelings(u.feelings.as_deref().unwrap_or_default()),
            acted: some(&u.tend_acted).is_some(),
            dropped: u.tend_outcome.as_deref() == Some(tend::uda::DROPPED),
            previous: some(&u.tend_previous),
        }
    }

    /// Where a media entry stands, given whether it's finished.
    pub fn phase(&self, done: bool) -> Option<tend::lifecycle::Phase> {
        tend::lifecycle::Phase::of(self.stage, done, self.dropped.then_some(tend::uda::DROPPED))
    }

    /// Inbox notes, list items, paused entries (and their held chunks) and entries logged ad hoc
    /// aren't planned work: they stay off the plan and the items list, and show in the Inbox and
    /// Lists panes instead. One you've put on a day (`x` then `p`) is planned, so it shows on
    /// that day without being promoted.
    pub fn on_plan(&self, scheduled: bool) -> bool {
        scheduled || !matches!(self.stage, Some(Stage::Inbox | Stage::List | Stage::Paused | Stage::Logged))
    }

    pub fn is_tend(&self) -> bool {
        self.ty.is_some() || self.stage.is_some()
    }

    /// `ready`, `grabbed 43%`: the state and, when it adds something, the status line.
    pub fn badge(&self) -> String {
        match (self.state, self.status.is_empty()) {
            (Some(s), true) => s.to_string(),
            (Some(s), false) => format!("{s} · {}", self.status),
            (None, _) if self.stage == Some(Stage::Task) && self.ty.is_some() => "waiting for the dispatcher".into(),
            (None, _) => String::new(),
        }
    }
}

/// A whole, non-negative number from a numeric UDA.
fn whole(n: Option<f64>) -> Option<u32> {
    n.filter(|n| *n >= 0.0 && n.fract() == 0.0).map(|n| n as u32)
}

/// `moved, tense` (as stored) as its feelings, trimmed, empty ones dropped.
pub fn split_feelings(s: &str) -> Vec<String> {
    s.split(',').map(str::trim).filter(|f| !f.is_empty()).map(str::to_string).collect()
}

/// The registry, or an empty one and why. Never fails: a missing registry only empties the
/// Lists types and the Directory.
pub fn load_registry() -> (tend::Registry, Option<String>) {
    tend::Registry::load_or_empty()
}

/// This machine's name, to tell a local app from one that needs `ssh -t <host>`.
pub fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// The command that opens `app`'s interface from here, or `None` if it has none.
pub fn launch_argv(app: &tend::App, here: &str) -> Option<Vec<String>> {
    if app.launch.is_empty() {
        return None;
    }
    Some(match app.host.as_deref() {
        Some(host) if host != here => {
            let mut v = vec!["ssh".to_string(), "-t".into(), host.to_string()];
            v.extend(app.launch.iter().cloned());
            v
        }
        _ => app.launch.clone(),
    })
}

/// One systemd unit as `systemctl show` reports it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Unit {
    pub load: String,
    pub active: String,
    pub sub: String,
    /// Timers only: when they next fire, as systemd prints it.
    pub next: String,
    pub last: String,
    /// `user` or `system`: which manager knows it.
    pub scope: &'static str,
}

impl Unit {
    pub fn healthy(&self) -> Option<bool> {
        match self.active.as_str() {
            "" => None,
            "active" | "activating" | "reloading" => Some(true),
            // A oneshot run by a timer sits inactive between runs; only failed is a problem.
            "inactive" => Some(self.load == "loaded"),
            _ => Some(false),
        }
    }
}

const PROPS: &str = "Id,LoadState,ActiveState,SubState,NextElapseUSecRealtime,LastTriggerUSec";

/// Every unit of every app, by unit name, from the system and user managers of each app's host.
/// Remote hosts are asked over `ssh -o BatchMode=yes`, so a missing key fails rather than
/// prompting on forgelink's terminal.
#[instrument(skip(registry), fields(apps = registry.apps.len()), err)]
pub async fn units(registry: &tend::Registry, here: &str) -> Result<BTreeMap<String, Unit>> {
    let mut by_host: BTreeMap<Option<String>, Vec<String>> = BTreeMap::new();
    for app in registry.apps.values() {
        let host = app.host.clone().filter(|h| h != here);
        by_host.entry(host).or_default().extend(app.units.iter().cloned());
    }
    let mut out = BTreeMap::new();
    for (host, units) in by_host {
        if units.is_empty() {
            continue;
        }
        for scope in ["system", "user"] {
            let shown = match show(host.as_deref(), scope, &units).await {
                Ok(s) => s,
                Err(e) => {
                    tracing::warn!(host = ?host, scope, error = %format!("{e:#}"), "couldn't read unit states: they show as unknown");
                    continue;
                }
            };
            for (name, unit) in shown {
                // A unit the system manager doesn't know is not-found there; the user manager's
                // answer wins for it.
                let better = out.get(&name).is_none_or(|u: &Unit| u.load != "loaded");
                if unit.load == "loaded" || better {
                    out.insert(name, unit);
                }
            }
        }
    }
    Ok(out)
}

#[instrument(fields(peer = host.unwrap_or("systemctl")), skip(units), err)]
async fn show(host: Option<&str>, scope: &'static str, units: &[String]) -> Result<Vec<(String, Unit)>> {
    let mut args: Vec<String> = vec![];
    if scope == "user" {
        args.push("--user".into());
    }
    args.extend(["show".into(), format!("--property={PROPS}")]);
    args.extend(units.iter().cloned());
    let mut cmd = match host {
        Some(h) => {
            let mut c = tokio::process::Command::new("ssh");
            c.args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=5", h, "systemctl"]).args(&args);
            c
        }
        None => {
            let mut c = tokio::process::Command::new("systemctl");
            c.args(&args);
            c
        }
    };
    crate::trace::tag(&mut cmd);
    let out = cmd.stdin(std::process::Stdio::null()).kill_on_drop(true).output().await.context("running systemctl")?;
    if !out.status.success() && out.stdout.is_empty() {
        anyhow::bail!("systemctl exited {}: {}", out.status, String::from_utf8_lossy(&out.stderr).trim());
    }
    let parsed = parse_show(&String::from_utf8_lossy(&out.stdout), scope);
    debug!(units = parsed.len(), scope, "unit states read");
    Ok(parsed)
}

/// `systemctl show` prints one `Key=value` block per unit, separated by blank lines.
pub fn parse_show(text: &str, scope: &'static str) -> Vec<(String, Unit)> {
    text.split("\n\n")
        .filter_map(|block| {
            let mut id = None;
            let mut u = Unit { scope, ..Unit::default() };
            for line in block.lines() {
                let Some((k, v)) = line.split_once('=') else { continue };
                let v = v.trim().to_string();
                match k {
                    "Id" => id = Some(v),
                    "LoadState" => u.load = v,
                    "ActiveState" => u.active = v,
                    "SubState" => u.sub = v,
                    "NextElapseUSecRealtime" => u.next = v,
                    "LastTriggerUSec" => u.last = v,
                    _ => {}
                }
            }
            Some((id?, u))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overrides_match_the_tend_crate() {
        assert_eq!(*OVERRIDES, tend::uda::rc_overrides());
        assert!(OVERRIDES.contains(&"rc.uda.tend_to.type=numeric".to_string()));
    }

    #[test]
    fn inbox_and_list_stay_off_the_plan() {
        let info = |stage: &str| Info::from_uda(&Uda { tend_stage: Some(stage.into()), ..Uda::default() });
        assert!(!info("inbox").on_plan(false) && !info("list").on_plan(false));
        assert!(info("task").on_plan(false) && Info::default().on_plan(false));
        // Put on a day, a list item is planned.
        assert!(info("list").on_plan(true));
    }

    #[test]
    fn chunk_spans_and_feelings_read_from_the_udas() {
        let i = Info::from_uda(&Uda {
            tend_from: Some(101.0),
            tend_to: Some(200.0),
            feelings: Some("moved, tense,,".into()),
            ..Uda::default()
        });
        assert_eq!(i.span, Some((101, 200)));
        assert_eq!(i.feelings, ["moved", "tense"]);
        assert_eq!(Info::from_uda(&Uda { tend_from: Some(1.5), tend_to: Some(3.0), ..Uda::default() }).span, None);
    }

    #[test]
    fn launch_goes_over_ssh_from_elsewhere() {
        let app = tend::App { host: Some("htpc".into()), launch: vec!["arrtui".into()], ..tend::App::default() };
        assert_eq!(launch_argv(&app, "htpc").unwrap(), ["arrtui"]);
        assert_eq!(launch_argv(&app, "nixos").unwrap(), ["ssh", "-t", "htpc", "arrtui"]);
        assert!(launch_argv(&tend::App::default(), "htpc").is_none());
    }

    #[test]
    fn show_output_parses_per_unit() {
        let text = "Id=radarr.service\nLoadState=loaded\nActiveState=active\nSubState=running\nNextElapseUSecRealtime=\nLastTriggerUSec=\n\nId=nope.timer\nLoadState=not-found\nActiveState=inactive\nSubState=dead\n";
        let units = parse_show(text, "system");
        assert_eq!(units.len(), 2);
        assert_eq!(units[0].1.healthy(), Some(true));
        assert_eq!(units[1].1.healthy(), Some(false));
    }
}

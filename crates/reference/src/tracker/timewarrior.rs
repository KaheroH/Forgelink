//! Timewarrior through its CLI. Reading is `timew export` and `timew get dom.active.json`,
//! which are stable JSON.
//!
//! Timewarrior is the truth about time: whatever you start, move, retag or delete with `timew`
//! itself shows up here, because nothing is cached beyond the last read. `watch` says when to
//! read again.

use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, TimeZone, Utc};
use serde::Deserialize;
use tokio::process::Command;
use tracing::{debug, instrument, warn};

#[derive(Debug, Clone, PartialEq)]
pub struct Interval {
    pub start: DateTime<Local>,
    /// `None` while the interval is still running.
    pub end: Option<DateTime<Local>>,
    pub tags: Vec<String>,
    pub annotation: Option<String>,
}

impl Interval {
    pub fn duration(&self) -> chrono::Duration {
        self.end.unwrap_or_else(Local::now) - self.start
    }

    /// Timewarrior stores tags as a sorted set, so the task description isn't necessarily
    /// first. It is almost always the longest, though: the others are the project and tags.
    pub fn title(&self) -> &str {
        self.tags
            .iter()
            .max_by_key(|t| t.len())
            .map_or("(untagged)", String::as_str)
    }

    pub fn has_tag(&self, tag: &str) -> bool {
        self.tags.iter().any(|t| t == tag)
    }
}

#[derive(Deserialize)]
struct RawInterval {
    start: String,
    end: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    annotation: Option<String>,
}

impl RawInterval {
    fn parse(self) -> Result<Interval> {
        Ok(Interval {
            start: parse_stamp(&self.start)?,
            end: self.end.as_deref().map(parse_stamp).transpose()?,
            tags: self.tags,
            annotation: self.annotation,
        })
    }
}

/// Parse the compact UTC timestamps both Taskwarrior and Timewarrior export (`20261124T153000Z`).
pub fn parse_stamp(s: &str) -> Result<DateTime<Local>> {
    let naive = NaiveDateTime::parse_from_str(s, "%Y%m%dT%H%M%SZ")
        .with_context(|| format!("bad timestamp {s}"))?;
    Ok(Utc.from_utc_datetime(&naive).with_timezone(&Local))
}

pub fn parse_export(json: &str) -> Result<Vec<Interval>> {
    let raw: Vec<RawInterval> = serde_json::from_str(json).context("parsing `timew export`")?;
    raw.into_iter().map(RawInterval::parse).collect()
}

#[instrument(name = "timew", level = "debug", fields(peer = "timew"), err)]
async fn run(args: &[&str]) -> Result<String> {
    let started = Instant::now();
    debug!("starting timew");
    // stdin is never the terminal: on first run timew asks "Create new database? (yes/no)" and
    // would sit reading the keys meant for forgelink. With nothing to read it exits instead.
    let out = crate::trace::tag(&mut Command::new("timew"))
        .args(args)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .context("running `timew` – is Timewarrior installed?")?;
    debug!(
        status = out.status.code(),
        ms = started.elapsed().as_millis() as u64,
        stdout_bytes = out.stdout.len(),
        "timew finished"
    );
    if !out.status.success() {
        bail!(
            "timew {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub async fn day(date: NaiveDate) -> Result<Vec<Interval>> {
    let from = format!("{date}T00:00:00");
    let to = format!("{}T00:00:00", date.succ_opt().unwrap_or(date));
    let intervals = parse_export(&run(&["export", "from", &from, "to", &to]).await?)?;
    debug!(%date, intervals = intervals.len(), "read day from timew");
    Ok(intervals)
}

/// The open interval, whoever started it.
pub async fn active() -> Result<Option<Interval>> {
    // `dom.active.json` prints nothing useful when idle, so ask first rather than guess.
    if run(&["get", "dom.active"]).await?.trim() != "1" {
        return Ok(None);
    }
    let json = run(&["get", "dom.active.json"]).await?;
    let raw: RawInterval =
        serde_json::from_str(&json).context("parsing `timew get dom.active.json`")?;
    raw.parse().map(Some)
}

pub async fn start(tags: &[String]) -> Result<()> {
    let mut args = vec!["start"];
    args.extend(tags.iter().map(String::as_str));
    run(&args).await.map(drop)
}

pub async fn stop() -> Result<()> {
    run(&["stop"]).await.map(drop)
}

/// Add tags to the running interval.
pub async fn tag_active(tags: &[&str]) -> Result<()> {
    let mut args = vec!["tag", "@1"];
    args.extend(tags);
    run(&args).await.map(drop)
}

/// Annotate the running interval. Annotations replace, they don't append, so keep the latest.
pub async fn annotate_active(text: &str) -> Result<()> {
    run(&["annotate", "@1", text]).await.map(drop)
}

/// Where Timewarrior keeps its intervals, by the same rules it uses: `$TIMEWARRIORDB`, then
/// `~/.timewarrior` if it exists, then `$XDG_DATA_HOME/timewarrior`.
pub fn data_dir() -> Option<PathBuf> {
    if let Some(db) = std::env::var_os("TIMEWARRIORDB") {
        return Some(PathBuf::from(db).join("data"));
    }
    let legacy = dirs::home_dir()?.join(".timewarrior");
    if legacy.is_dir() {
        return Some(legacy.join("data"));
    }
    Some(dirs::data_dir()?.join("timewarrior/data"))
}

/// Call `on_change` whenever Timewarrior writes its data. Every `timew` command that changes
/// an interval rewrites a month file there, so this sees edits made outside forgelink.
/// Dropping the watcher stops it.
pub fn watch(on_change: impl Fn() + Send + 'static) -> Result<notify::RecommendedWatcher> {
    use notify::{EventKind, RecursiveMode, Watcher};
    let dir = data_dir().context("no home directory to find Timewarrior's data in")?;
    let mut watcher =
        notify::recommended_watcher(move |event: notify::Result<notify::Event>| match event {
            Ok(e)
                if matches!(
                    e.kind,
                    EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
                ) =>
            {
                on_change()
            }
            Ok(_) => {}
            Err(e) => warn!(error = %e, "timew watcher reported an error"),
        })?;
    watcher
        .watch(&dir, RecursiveMode::NonRecursive)
        .with_context(|| format!("watching {}", dir.display()))?;
    debug!(dir = %dir.display(), "watching timew data for changes");
    Ok(watcher)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_open_and_closed_intervals() {
        let json = r#"[
          {"id":2,"start":"20261124T140000Z","end":"20261124T143000Z","tags":["forgelink","infra","infra!412 fix"]},
          {"id":1,"start":"20261124T150000Z","tags":["infra!412 fix"],"annotation":"ci"}
        ]"#;
        let intervals = parse_export(json).unwrap();
        assert_eq!(intervals.len(), 2);
        assert_eq!(intervals[0].duration(), chrono::Duration::minutes(30));
        assert_eq!(intervals[0].title(), "infra!412 fix");
        assert!(intervals[1].end.is_none());
        assert_eq!(intervals[1].annotation.as_deref(), Some("ci"));
    }
}

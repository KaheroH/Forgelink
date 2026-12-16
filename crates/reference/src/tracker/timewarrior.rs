//! Timewarrior through its CLI. Reading is `timew export`, which is stable JSON.

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, TimeZone, Utc};
use serde::Deserialize;
use tokio::process::Command;
use tracing::{debug, instrument};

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
}

#[derive(Deserialize)]
struct RawInterval {
    start: String,
    end: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    annotation: Option<String>,
}

/// Parse the compact UTC timestamps both Taskwarrior and Timewarrior export (`20261124T153000Z`).
pub fn parse_stamp(s: &str) -> Result<DateTime<Local>> {
    let naive = NaiveDateTime::parse_from_str(s, "%Y%m%dT%H%M%SZ")
        .with_context(|| format!("bad timestamp {s}"))?;
    Ok(Utc.from_utc_datetime(&naive).with_timezone(&Local))
}

pub fn parse_export(json: &str) -> Result<Vec<Interval>> {
    let raw: Vec<RawInterval> = serde_json::from_str(json).context("parsing `timew export`")?;
    raw.into_iter()
        .map(|r| {
            Ok(Interval {
                start: parse_stamp(&r.start)?,
                end: r.end.as_deref().map(parse_stamp).transpose()?,
                tags: r.tags,
                annotation: r.annotation,
            })
        })
        .collect()
}

#[instrument(name = "timew", level = "debug", err)]
async fn run(args: &[&str]) -> Result<String> {
    let started = std::time::Instant::now();
    let out = Command::new("timew")
        .args(args)
        .kill_on_drop(true)
        .output()
        .await
        .context("running `timew` – is Timewarrior installed?")?;
    debug!(
        status = %out.status,
        elapsed_ms = started.elapsed().as_millis() as u64,
        stdout_bytes = out.stdout.len(),
        "timew exited"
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
    parse_export(&run(&["export", "from", &from, "to", &to]).await?)
}

pub async fn start(tags: &[String]) -> Result<()> {
    let mut args = vec!["start"];
    args.extend(tags.iter().map(String::as_str));
    run(&args).await.map(drop)
}

pub async fn stop() -> Result<()> {
    run(&["stop"]).await.map(drop)
}

/// Annotate the running interval. Annotations replace, they don't append, so keep the latest.
pub async fn annotate_active(text: &str) -> Result<()> {
    run(&["annotate", "@1", text]).await.map(drop)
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

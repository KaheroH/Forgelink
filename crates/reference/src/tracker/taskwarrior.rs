//! Taskwarrior through its CLI.
//!
//! Tasks are found by a `forgeurl` UDA. Rather than asking you to define it in `.taskrc`, every
//! call passes the definition as `rc.` overrides, so there is no setup step.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tokio::{io::AsyncWriteExt, process::Command};
use uuid::Uuid;

use crate::model::WorkItem;

const OVERRIDES: &[&str] = &[
    "rc.confirmation=off",
    "rc.verbose=nothing",
    "rc.uda.forgeurl.type=string",
    "rc.uda.forgeurl.label=Forge URL",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub uuid: Uuid,
    pub description: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    /// Taskwarrior's compact UTC format, `20261124T153000Z`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    #[serde(default, skip_serializing)]
    pub annotations: Vec<Annotation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forgeurl: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Annotation {
    pub entry: String,
    pub description: String,
}

pub struct Taskwarrior {
    pub tag: String,
}

impl Taskwarrior {
    async fn run(&self, args: &[&str], stdin: Option<&[u8]>) -> Result<String> {
        let mut cmd = Command::new("task");
        cmd.args(OVERRIDES).args(args).kill_on_drop(true);
        cmd.stdin(if stdin.is_some() {
            std::process::Stdio::piped()
        } else {
            std::process::Stdio::null()
        });
        cmd.stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut child = cmd
            .spawn()
            .context("running `task` – is Taskwarrior installed?")?;
        if let Some(input) = stdin {
            let mut pipe = child.stdin.take().expect("stdin was piped");
            pipe.write_all(input).await?;
        }
        let out = child.wait_with_output().await?;
        if !out.status.success() {
            bail!(
                "task {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    pub async fn export(&self, filter: &[&str]) -> Result<Vec<Task>> {
        let mut args = filter.to_vec();
        args.push("export");
        let json = self.run(&args, None).await?;
        serde_json::from_str(&json).context("parsing `task export`")
    }

    /// All tasks forgelink created, in any state.
    pub async fn ours(&self) -> Result<Vec<Task>> {
        self.export(&[&format!("+{}", self.tag)]).await
    }

    pub async fn active(&self) -> Result<Vec<Task>> {
        self.export(&["+ACTIVE"]).await
    }

    pub async fn find(&self, item: &WorkItem) -> Result<Option<Task>> {
        let tasks = self
            .export(&[&format!("+{}", self.tag), "status:pending"])
            .await?;
        Ok(tasks
            .into_iter()
            .find(|t| t.forgeurl.as_deref() == Some(item.url.as_str())))
    }

    pub async fn find_or_create(&self, item: &WorkItem) -> Result<Task> {
        if let Some(task) = self.find(item).await? {
            return Ok(task);
        }
        // `task import` instead of `task add`: a title containing `project:x` or `+tag` would
        // otherwise be parsed as attributes.
        let task = Task {
            uuid: Uuid::new_v4(),
            description: item.task_description(),
            status: "pending".into(),
            project: Some(item.repo_name().to_string()),
            tags: vec![self.tag.clone(), item.kind.tag().to_string()],
            start: None,
            annotations: vec![],
            forgeurl: Some(item.url.clone()),
        };
        self.run(
            &["import", "-"],
            Some(serde_json::to_string(&task)?.as_bytes()),
        )
        .await?;
        Ok(task)
    }

    pub async fn start(&self, uuid: Uuid) -> Result<()> {
        self.run(&[&uuid.to_string(), "start"], None)
            .await
            .map(drop)
    }

    pub async fn stop(&self, uuid: Uuid) -> Result<()> {
        self.run(&[&uuid.to_string(), "stop"], None).await.map(drop)
    }

    pub async fn annotate(&self, uuid: Uuid, text: &str) -> Result<()> {
        // `--` stops Taskwarrior from parsing the note for attributes.
        self.run(&[&uuid.to_string(), "annotate", "--", text], None)
            .await
            .map(drop)
    }

    /// Where hooks live, so we can tell whether the Timewarrior hook is installed.
    pub async fn hooks_dir(&self) -> Result<std::path::PathBuf> {
        let hooks = self.run(&["_get", "rc.hooks.location"], None).await?;
        if !hooks.trim().is_empty() {
            return Ok(expand(hooks.trim()));
        }
        let data = self.run(&["_get", "rc.data.location"], None).await?;
        Ok(expand(data.trim()).join("hooks"))
    }
}

fn expand(path: &str) -> std::path::PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => dirs::home_dir().unwrap_or_default().join(rest),
        None => path.into(),
    }
}

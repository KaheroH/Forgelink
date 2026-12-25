//! Logging, and the trace ID that ties one user action to everything it set off.
//!
//! Logs go to `~/.local/state/forgelink/forgelink.log`, never the terminal, which belongs to the
//! TUI. `FORGELINK_LOG` takes an `EnvFilter` directive (`debug`, `forgelink=trace,reqwest=info`)
//! and defaults to `DEFAULT_FILTER`.
//!
//! Every key the UI acts on gets a fresh trace ID. It is a field on the span the command runs
//! in, background jobs inherit it through `App::spawn`, and child processes (`task`, `timew`,
//! `token_cmd`) see it as `FORGELINK_TRACE_ID`, so a hook that logs can be matched up too.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::{
    EnvFilter, Layer as _, layer::SubscriberExt as _, util::SubscriberInitExt as _,
};

/// forgelink's own events at `debug`, so every `task`, `timew` and HTTP call is in the log, and
/// libraries at `info`: reqwest and hyper at `debug` log connection-pool chatter on every request.
/// Events are targeted by the binary's crate name (`forgelink`), not the package's.
const DEFAULT_FILTER: &str = concat!("info,", env!("CARGO_CRATE_NAME"), "=debug");

/// The variable child processes find the trace ID in.
pub const ENV: &str = "FORGELINK_TRACE_ID";

tokio::task_local! {
    static TASK_TRACE: String;
}

thread_local! {
    /// The UI thread's current trace, set for the duration of one command.
    static THREAD_TRACE: RefCell<Option<String>> = const { RefCell::new(None) };
}

pub fn log_path() -> PathBuf {
    crate::store::dir().join("forgelink.log")
}

/// The flow view's layout: forgelink's modules as nodes, in the order data moves through them.
/// Targets are the binary crate's (`forgelink::…`). The externals column is declared so the
/// systems keep a fixed order; spans name them with a `peer` field.
pub fn topology() -> flowmap::Topology {
    let c = |m: &str| format!("{}::{m}", env!("CARGO_CRATE_NAME"));
    let p = |ms: &[&str]| ms.iter().map(|m| c(m)).collect::<Vec<_>>();
    let node = |t: flowmap::Topology, id: &str, label: &str, ms: &[&str]| {
        let owned = p(ms);
        let refs: Vec<&str> = owned.iter().map(String::as_str).collect();
        t.node(id, label, &refs)
    };
    let t = flowmap::Topology::new("forgelink").column("Input");
    let t = node(t, "ui", "UI", &["ui", "keys"]);
    let t = node(t, "app", "App", &["app"]);
    // The crate root (main.rs) and anything not claimed below.
    let t = t.node("core", "Startup", &[env!("CARGO_CRATE_NAME")]);
    let t = t.column("Planning");
    let t = node(t, "planning", "Planning", &["app::planning", "plan"]);
    let t = node(t, "review", "Review", &["review"]);
    let t = node(t, "next_steps", "Next steps", &["next_steps", "sort"]);
    let t = node(
        t,
        "areas",
        "Areas",
        &["area", "fields", "wordcount", "app::words"],
    );
    // tend: inbox, lists, the directory and the registry behind them.
    let t = node(t, "tend", "tend", &["tendlink", "app::lists", "ui::launch"]);
    let t = t.column("Sources");
    let t = node(t, "forge.github", "GitHub client", &["forge::github"]);
    let t = node(t, "forge.gitlab", "GitLab client", &["forge::gitlab"]);
    let t = node(
        t,
        "forge.task",
        "Task source",
        &["forge::taskwarrior", "forge"],
    );
    let t = node(t, "http", "HTTP", &["forge::http"]);
    let t = node(t, "tracker", "Tracker", &["tracker"]);
    let t = node(t, "store", "Store", &["store", "config"]);
    // The palette crate loads ~/.config/theme/palette.toml and reloads it on change; its spans
    // carry peer = "theme_file".
    let t = t.node("palette", "Theme", &["palette"]);
    t.column("External")
        .node("github", "GitHub", &[])
        .node("gitlab", "GitLab", &[])
        .node("token_cmd", "token_cmd", &[])
        .node("task", "task", &[])
        .node("timew", "timew", &[])
        .node("theme_file", "Theme file", &[])
        // Writing notes, read for word counts; spans carry peer = "vault".
        .node("vault", "Vault", &[])
        // tend: the registry file, systemctl (or ssh to the app's host), launched apps.
        .node("registry_file", "Registry", &[])
        .node("systemctl", "systemctl", &[])
}

fn filter() -> EnvFilter {
    EnvFilter::try_from_env("FORGELINK_LOG").unwrap_or_else(|_| EnvFilter::new(DEFAULT_FILTER))
}

/// Start logging to `path`, and feed the flow view. Keep the guard alive for as long as logs
/// should be flushed. Both layers take the same `FORGELINK_LOG` filter.
pub fn init(path: &Path) -> Result<(WorkerGuard, flowmap::Flow)> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    let (writer, guard) = tracing_appender::non_blocking(file);
    let (flow_layer, flow) = flowmap::layer(&topology());
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(writer)
                .with_ansi(false)
                .with_filter(filter()),
        )
        .with(flow_layer.with_filter(filter()))
        .init();

    // A panic inside the TUI is otherwise only a message on a terminal that is being torn down.
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        tracing::error!(
            %panic,
            backtrace = %std::backtrace::Backtrace::force_capture(),
            "panicked"
        );
        previous(panic);
    }));
    Ok((guard, flow))
}

/// A short random ID; eight hex digits are plenty to tell one session's actions apart.
pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..8].to_string()
}

/// The trace this code runs under: the background job's, else the UI thread's command.
pub fn current() -> Option<String> {
    TASK_TRACE
        .try_with(Clone::clone)
        .ok()
        .or_else(|| THREAD_TRACE.with(|t| t.borrow().clone()))
}

/// Make `id` the UI thread's trace until the guard drops, so jobs spawned meanwhile pick it up.
pub fn enter(id: &str) -> ThreadGuard {
    ThreadGuard(THREAD_TRACE.with(|t| t.replace(Some(id.to_string()))))
}

/// Puts back the trace that was current before `enter`.
pub struct ThreadGuard(Option<String>);

impl Drop for ThreadGuard {
    fn drop(&mut self) {
        let previous = self.0.take();
        THREAD_TRACE.with(|t| *t.borrow_mut() = previous);
    }
}

/// Carry `id` into a future that will run on another thread.
pub async fn scoped<F: Future>(id: Option<String>, fut: F) -> F::Output {
    match id {
        Some(id) => TASK_TRACE.scope(id, fut).await,
        None => fut.await,
    }
}

/// Pass the current trace to a child process.
pub fn tag(cmd: &mut tokio::process::Command) -> &mut tokio::process::Command {
    if let Some(id) = current() {
        cmd.env(ENV, id);
    }
    cmd
}

#[cfg(test)]
mod flow_tests {
    use ratatui::{Terminal, backend::TestBackend};
    use tracing_subscriber::prelude::*;

    /// One refresh as forgelink's spans shape it, with explicit targets standing in for the
    /// real modules: a key in the UI, a GitHub fetch, its HTTP request and token lookup, and a
    /// Taskwarrior call. Renders the flow view and opens the failed request's trace.
    #[test]
    fn flow_view_renders_forgelink_topology() {
        let (layer, flow) = flowmap::layer(&super::topology());
        let sub = tracing_subscriber::registry().with(layer);
        tracing::subscriber::with_default(sub, || {
            let cmd = tracing::info_span!(target: "forgelink::ui", "command", trace_id = "7f3a9c01", command = "Refresh");
            let _c = cmd.enter();
            tracing::debug!(target: "forgelink::ui", key = "r", "executing");
            {
                let fetch = tracing::info_span!(target: "forgelink::forge::github", "fetch", forge = "github.com");
                let _f = fetch.enter();
                {
                    let tok = tracing::debug_span!(target: "forgelink::forge::http", "fetch", peer = "token_cmd");
                    let _t = tok.enter();
                    tracing::debug!(target: "forgelink::forge::http", "token_cmd produced a token");
                }
                let send = tracing::debug_span!(target: "forgelink::forge::http", "send", method = "GET", peer = "github");
                let _s = send.enter();
                tracing::info!(target: "forgelink::forge::http", "retrying with a fresh token because the forge answered 401");
                tracing::error!(target: "forgelink::forge::http", status = 502, "Bad Gateway");
            }
            let task = tracing::debug_span!(target: "forgelink::tracker::taskwarrior", "task", peer = "task");
            let _t = task.enter();
            tracing::debug!(target: "forgelink::tracker::taskwarrior", status = 0, ms = 41, "task finished");
        });

        let mut view = flowmap::FlowView::new(flow);
        let mut term = Terminal::new(TestBackend::new(150, 42)).unwrap();
        // From UI (Input, row 0): i → Planning, i → Sources (GitHub client), n×3 → HTTP.
        use ratatui::crossterm::event::{KeyCode, KeyEvent};
        for k in ['i', 'i', 'n', 'n', 'n'] {
            assert!(view.handle_key(KeyEvent::from(KeyCode::Char(k))));
        }
        view.handle_key(KeyEvent::from(KeyCode::Enter));
        term.draw(|f| view.render(f, f.area())).unwrap();
        let buf = term.backend().buffer();
        let mut s = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                s.push_str(buf[(x, y)].symbol());
            }
            s.push('\n');
        }
        println!("{s}");
        for want in [
            "UI",
            "GitHub client",
            "HTTP",
            "GitHub",
            "token_cmd",
            "Trace 7f3a9c01",
            "Bad Gateway",
        ] {
            assert!(s.contains(want), "missing {want}");
        }
    }
}

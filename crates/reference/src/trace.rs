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
use tracing_subscriber::EnvFilter;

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

/// Start logging to `path`. Keep the guard alive for as long as logs should be flushed.
pub fn init(path: &Path) -> Result<WorkerGuard> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    let (writer, guard) = tracing_appender::non_blocking(file);
    let filter =
        EnvFilter::try_from_env("FORGELINK_LOG").unwrap_or_else(|_| EnvFilter::new(DEFAULT_FILTER));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(writer)
        .with_ansi(false)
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
    Ok(guard)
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

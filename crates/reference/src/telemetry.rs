//! Logging to a file, since stdout belongs to the TUI.
//!
//! Every user action runs inside an `action` span with its own `action_id`, and background jobs
//! inherit the span they were spawned from. So one `grep action_id=12` on the log shows a key
//! press, the `task`/HTTP calls it caused, and how each one ended. `task` and `timew` can't carry
//! the id themselves, so the log line around each call is where it crosses the process boundary.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result};
use tracing::{Span, info, info_span};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{Builder, Rotation};
use tracing_subscriber::EnvFilter;

/// Overrides the filter, in `RUST_LOG` syntax, e.g. `FORGELINK_LOG=trace`.
pub const FILTER_VAR: &str = "FORGELINK_LOG";
/// Events are targeted by the binary's crate name (`forgelink`), not the package's.
const DEFAULT_FILTER: &str = concat!("warn,", env!("CARGO_CRATE_NAME"), "=debug");
/// Days of logs kept; older files are removed as new ones are opened.
const KEEP_DAYS: usize = 7;

/// `~/.local/state/forgelink` on Linux, where XDG puts logs.
pub fn log_dir() -> PathBuf {
    dirs::state_dir()
        .or_else(dirs::data_local_dir)
        .unwrap_or_else(std::env::temp_dir)
        .join("forgelink")
}

/// Start logging to `log_dir()/forgelink.<date>.log`. Keep the guard alive until exit: dropping
/// it flushes whatever the background writer still holds.
pub fn init() -> Result<WorkerGuard> {
    let dir = log_dir();
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let appender = Builder::new()
        .rotation(Rotation::DAILY)
        .filename_prefix("forgelink")
        .filename_suffix("log")
        .max_log_files(KEEP_DAYS)
        .build(&dir)
        .with_context(|| format!("opening a log file in {}", dir.display()))?;
    let (writer, guard) = tracing_appender::non_blocking(appender);
    let filter = EnvFilter::try_from_env(FILTER_VAR).unwrap_or_else(|_| DEFAULT_FILTER.into());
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

    info!(
        version = env!("CARGO_PKG_VERSION"),
        log_dir = %dir.display(),
        "logging started"
    );
    Ok(guard)
}

static NEXT_ACTION: AtomicU64 = AtomicU64::new(1);

/// A span for one thing the user (or a timer) set off. `trigger` says which: `key`, `timer`,
/// `startup`. Enter it before doing the work, so jobs spawned inside inherit it. Key actions
/// fill in `command` with `span.record`.
pub fn action(trigger: &'static str) -> Span {
    let id = NEXT_ACTION.fetch_add(1, Ordering::Relaxed);
    info_span!(
        "action",
        action_id = id,
        trigger,
        command = tracing::field::Empty
    )
}

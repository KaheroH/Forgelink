//! Handing the terminal to another app (arrtui, ledgerline, unlisted) and taking it back when it
//! exits, the same way `$EDITOR` gets it.

use anyhow::{Context, Result};
use ratatui::{
    DefaultTerminal,
    crossterm::{
        execute,
        terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
    },
};
use tracing::{info, instrument};

#[instrument(skip(terminal), fields(peer = %argv.first().map(String::as_str).unwrap_or("")), err)]
pub fn run(terminal: &mut DefaultTerminal, argv: &[String]) -> Result<std::process::ExitStatus> {
    let (bin, args) = argv.split_first().context("empty launch command")?;
    info!(?argv, "handing the terminal to the app");
    super::term::release();
    disable_raw_mode()?;
    execute!(std::io::stdout(), LeaveAlternateScreen)?;
    let mut cmd = std::process::Command::new(bin);
    cmd.args(args);
    // The trace of the key that opened it, for apps that read it (ssh drops it, by design).
    if let Some(id) = crate::trace::current() {
        cmd.env(crate::trace::ENV, &id).env(tend::TRACE_ENV, id);
    }
    let status = cmd.status();
    enable_raw_mode()?;
    execute!(std::io::stdout(), EnterAlternateScreen)?;
    super::term::enhance();
    terminal.clear()?;
    let status = status.with_context(|| format!("running {bin}"))?;
    info!(code = status.code(), "app exited, terminal taken back");
    Ok(status)
}

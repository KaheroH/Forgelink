//! forgelink (reference): forge issues and MRs as tasks, tracked with Taskwarrior and
//! Timewarrior.
//!
//! Layers, from the bottom up – each only knows about the ones below it:
//!   model, next_steps, sort, review   plain data and pure rules
//!   forge, tracker, store             I/O: HTTP APIs, the task/timew CLIs, the state file
//!   app                               state + background jobs, no drawing
//!   ui                                views, panes, keys
//! `trace` sits beside them all: logging, and the trace ID each user action carries.

mod app;
mod area;
mod config;
mod fields;
mod forge;
mod keys;
mod model;
mod next_steps;
mod plan;
mod review;
mod sort;
mod store;
mod tendlink;
mod trace;
mod tracker;
mod ui;
mod undo;
mod wordcount;

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};
use tracing::{error, info, info_span, warn};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Config file [default: ~/.config/forgelink/config.toml]
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Print items and their next steps without the TUI. Good for checking tokens.
    List,
    /// Show the config path, or create it from the example with --init.
    Config {
        #[arg(long)]
        init: bool,
        /// Print the example config.
        #[arg(long)]
        example: bool,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let path = cli.config.unwrap_or_else(config::default_path);

    if let Some(Cmd::Config { init, example }) = cli.command {
        if example {
            print!("{}", config::EXAMPLE);
        } else if init {
            if path.exists() {
                bail!("{} already exists", path.display());
            }
            std::fs::create_dir_all(path.parent().unwrap_or(&path))?;
            std::fs::write(&path, config::EXAMPLE)?;
            println!(
                "Wrote {} – edit the [[forge]] blocks, then run forgelink",
                path.display()
            );
        } else {
            println!("{}", path.display());
        }
        return Ok(());
    }

    let (_log, flow) = trace::init(&trace::log_path())?;
    // Live theme reload; palette logs why if it cannot watch, and the theme stays as loaded.
    let _theme_watch = palette::watch().ok();
    info!(version = env!("CARGO_PKG_VERSION"), config = %path.display(), "forgelink starting");
    let result = run(cli.command, &path, flow);
    match &result {
        Ok(()) => info!("forgelink exiting"),
        Err(e) => error!(error = %format!("{e:#}"), "forgelink exiting with an error"),
    }
    result
}

fn run(command: Option<Cmd>, path: &Path, flow: flowmap::Flow) -> Result<()> {
    let cfg = config::load(path)?;
    let runtime = tokio::runtime::Runtime::new()?;
    // Startup is an action of its own: the first fetches log under its trace ID.
    let id = trace::new_id();
    let startup = trace::enter(&id);
    let span = info_span!("startup", trace_id = %id).entered();

    if let Some(Cmd::List) = command {
        return runtime.block_on(list(&cfg));
    }
    let mut app = app::App::new(&cfg, runtime.handle().clone())?;
    let views = if cfg.views.is_empty() {
        ui::default_views()
    } else {
        cfg.views.clone()
    };
    drop((span, startup));
    ui::run(
        &mut app,
        &views,
        flow,
        cfg.ui.background,
        cfg.ui.compact_below,
    )
}

async fn list(cfg: &config::Config) -> Result<()> {
    for fc in &cfg.forges {
        let forge = forge::build(fc)?;
        match forge.fetch().await {
            Ok(items) => {
                let items = model::merge_duplicates(items);
                println!("{} – {} items", fc.name, items.len());
                for item in items {
                    let steps = next_steps::suggest(&item);
                    println!(
                        "  {:<4}{:<28} {:<60.60}  → {}",
                        item.kind.badge(),
                        item.reference,
                        item.title,
                        steps[0].label
                    );
                }
            }
            Err(e) => {
                warn!(forge = %fc.name, error = %format!("{e:#}"), "fetch failed");
                println!("{} – error: {e:#}", fc.name)
            }
        }
    }
    Ok(())
}

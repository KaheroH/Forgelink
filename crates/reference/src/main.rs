//! forgelink (reference): forge issues and MRs as tasks, tracked with Taskwarrior and
//! Timewarrior.
//!
//! Layers, from the bottom up – each only knows about the ones below it:
//!   model, next_steps   plain data and pure rules
//!   forge, tracker      I/O: HTTP APIs and the task/timew CLIs
//!   app                 state + background jobs, no drawing
//!   ui                  views, panes, keys

mod app;
mod config;
mod forge;
mod keys;
mod model;
mod next_steps;
mod plan;
mod sort;
mod telemetry;
mod tracker;
mod ui;

use std::path::PathBuf;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};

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

    let _log = telemetry::init()?;
    tracing::info!(config = %path.display(), "loading config");
    let cfg = config::load(&path)?;
    let runtime = tokio::runtime::Runtime::new()?;

    match cli.command {
        Some(Cmd::List) => runtime.block_on(list(&cfg)),
        _ => {
            let mut app = {
                let _startup = telemetry::action("startup").entered();
                app::App::new(&cfg, runtime.handle().clone())?
            };
            let views = if cfg.views.is_empty() {
                ui::default_views()
            } else {
                cfg.views.clone()
            };
            ui::run(&mut app, &views)
        }
    }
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
            Err(e) => println!("{} – error: {e:#}", fc.name),
        }
    }
    Ok(())
}

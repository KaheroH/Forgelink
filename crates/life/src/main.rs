use anyhow::*;
use clap::Parser;
use life::{life::tui::TerminalApp, life::*};
use std::{thread::sleep, time::Duration};

fn main() -> Result<()> {
    let args = Args::parse();

    let app = TerminalApp::init()?.game_of_life();
    loop {}
}

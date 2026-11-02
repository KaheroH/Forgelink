use anyhow::*;
use clap::Parser;
use forgelink::life::*;
use std::{thread::sleep, time::Duration};

fn main() -> Result<()> {
    let args = Args::parse();

    let biome = Biome::default();
    loop {
        print!("\x1B[2J");
        biome.draw();
        sleep(Duration::from_millis(250));
        biome.update();
    }
}

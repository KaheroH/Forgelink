use anyhow::Result;
use crossterm::{
    event::EnableMouseCapture,
    execute,
    terminal::{EnterAlternateScreen, enable_raw_mode},
};
use std::io;
use tui::{
    Terminal,
    backend::CrosstermBackend,
    widgets::{Block, Borders},
};

pub struct TerminalApp<B: tui::backend::Backend> {
    terminal: Terminal<B>,
}

impl TerminalApp<CrosstermBackend<io::Stdout>> {
    pub fn init() -> Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
        let backend = CrosstermBackend::new(stdout);
        let terminal = Terminal::new(backend)?;

        Ok(TerminalApp { terminal })
    }

    pub fn game_of_life(&mut self) -> Result<&Self> {
        self.terminal.draw(|f| {
            let widget = Block::default()
                .title("Conroy's Game of Life")
                .borders(Borders::ALL);
            let area = f.size();
            f.render_widget(widget, area);
        })?;

        Ok(self)
    }
}

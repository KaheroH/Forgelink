//! Handing the terminal to `$VISUAL`/`$EDITOR` for a longer text, like `git commit` does.

use std::io::Write;

use anyhow::Result;
use ratatui::{
    DefaultTerminal,
    crossterm::{
        execute,
        terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
    },
};
use tracing::{debug, instrument};

const MARKER: &str = "<!-- forgelink:";

/// The text written, or `None` when the editor failed or the file was left empty.
#[instrument(skip(terminal), err)]
pub fn edit_text(terminal: &mut DefaultTerminal, header: &str) -> Result<Option<String>> {
    let mut file = tempfile::Builder::new()
        .prefix("forgelink-")
        .suffix(".md")
        .tempfile()?;
    writeln!(
        file,
        "\n\n{MARKER} {header}\n     This block is removed. Save an empty file to cancel. -->"
    )?;
    file.flush()?;

    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".into());
    debug!(editor, "handing the terminal to the editor");
    disable_raw_mode()?;
    execute!(std::io::stdout(), LeaveAlternateScreen)?;
    // `sh -c` so EDITOR can carry arguments, e.g. `code --wait`.
    let status = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("{editor} \"$1\""))
        .arg("sh")
        .arg(file.path())
        .status();
    enable_raw_mode()?;
    execute!(std::io::stdout(), EnterAlternateScreen)?;
    terminal.clear()?;

    let status = status?;
    if !status.success() {
        debug!(code = status.code(), "editor failed, so nothing is sent");
        return Ok(None);
    }
    let text = strip_marker(&std::fs::read_to_string(file.path())?);
    debug!(chars = text.len(), "editor closed");
    Ok((!text.is_empty()).then_some(text))
}

/// The text minus the instructions block, trimmed.
fn strip_marker(text: &str) -> String {
    let text = match text.find(MARKER) {
        Some(start) => {
            let end = text[start..]
                .find("-->")
                .map_or(text.len(), |e| start + e + 3);
            format!("{}{}", &text[..start], &text[end..])
        }
        None => text.to_string(),
    };
    text.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_instructions_block_is_removed() {
        let file = format!("LGTM\n\n{MARKER} Comment on x\n  removed -->\n");
        assert_eq!(strip_marker(&file), "LGTM");
        assert_eq!(strip_marker(&format!("{MARKER} only -->")), "");
    }
}

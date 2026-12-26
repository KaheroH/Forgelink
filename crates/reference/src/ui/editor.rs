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
    let initial = format!(
        "\n\n{MARKER} {header}\n     This block is removed. Save an empty file to cancel. -->\n"
    );
    let Some(text) = edit_file(terminal, &initial, ".md")? else {
        return Ok(None);
    };
    let text = strip_marker(&text);
    debug!(chars = text.len(), "editor closed");
    Ok((!text.is_empty()).then_some(text))
}

/// What came back from `edit_note`.
#[derive(Debug, PartialEq, Eq)]
pub enum Note {
    /// The editor exited with an error.
    BackedOut,
    /// Saved with nothing but the instructions.
    Empty,
    Text(String),
}

/// Like `edit_text`, but tells an empty save apart from backing out, for when the two mean
/// different things (finish without a note, or don't finish at all).
#[instrument(skip(terminal), err)]
pub fn edit_note(terminal: &mut DefaultTerminal, header: &str) -> Result<Note> {
    edit_note_from(terminal, header, "")
}

/// `edit_note`, starting from `text` (a review being edited) rather than an empty file.
#[instrument(skip(terminal, text), fields(chars = text.len()), err)]
pub fn edit_note_from(terminal: &mut DefaultTerminal, header: &str, text: &str) -> Result<Note> {
    let initial = format!("{text}\n\n{MARKER} {header}\n     This block is removed. -->\n");
    let Some(text) = edit_file(terminal, &initial, ".md")? else {
        return Ok(Note::BackedOut);
    };
    let text = strip_marker(&text);
    debug!(chars = text.len(), "editor closed");
    Ok(if text.is_empty() {
        Note::Empty
    } else {
        Note::Text(text)
    })
}

/// Edit `initial` in a file ending in `suffix` and return what was saved, or `None` when the
/// editor exits with an error (`:cq` in vim), which is how to back out.
#[instrument(skip(terminal, initial), fields(bytes = initial.len()), err)]
pub fn edit_file(
    terminal: &mut DefaultTerminal,
    initial: &str,
    suffix: &str,
) -> Result<Option<String>> {
    let mut file = tempfile::Builder::new()
        .prefix("forgelink-")
        .suffix(suffix)
        .tempfile()?;
    file.write_all(initial.as_bytes())?;
    file.flush()?;

    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".into());
    debug!(editor, "handing the terminal to the editor");
    super::term::release();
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
    super::term::enhance();
    terminal.clear()?;

    let status = status?;
    if !status.success() {
        debug!(
            code = status.code(),
            "editor failed, so its file is ignored"
        );
        return Ok(None);
    }
    Ok(Some(std::fs::read_to_string(file.path())?))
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

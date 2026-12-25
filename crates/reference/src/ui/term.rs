//! The terminal around forgelink: the kitty keyboard protocol, and WezTerm pane navigation.
//!
//! Terminals send Ctrl-i as Tab and Ctrl-m as Enter, because the legacy encoding has no room to
//! tell them apart. Terminals that speak the kitty protocol (kitty, WezTerm, foot, Ghostty,
//! recent Alacritty) can, once asked to "disambiguate escape codes", which is what lets `C-i`
//! focus the pane on the right. Everywhere else the keys arrive the old way, so nothing breaks:
//! `C-i` is just Tab.
//!
//! WezTerm pane navigation works like vim-tmux-navigator. While forgelink runs, its pane is
//! titled `forgelink` (and the user var `forgelink` is `1`), so a WezTerm binding on the same keys
//! can pass them through instead of moving between WezTerm panes. Titles survive Windows' ConPTY,
//! which user vars may not. At the edge of forgelink's own panes it picks the WezTerm pane that
//! way (wrapping like tmux) and focuses it through `wezterm cli`, which works from WSL too.

use std::sync::atomic::{AtomicBool, Ordering};

use ratatui::crossterm::{
    event::{KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags},
    execute,
    terminal::supports_keyboard_enhancement,
};
use std::io::Write;
use std::process::{Command, Stdio};

use ratatui::layout::Rect;
use tracing::{debug, info, instrument, warn};

use super::layout::{self, Toward};

/// Whether the flags are pushed, so `release` only pops what `enhance` pushed.
static PUSHED: AtomicBool = AtomicBool::new(false);
/// Whether the terminal said yes when asked, so `enhance` only asks once.
static SUPPORTED: AtomicBool = AtomicBool::new(false);
static ASKED: AtomicBool = AtomicBool::new(false);

/// Ask the terminal to tell Ctrl-i from Tab, if it can, and tell WezTerm forgelink has the
/// keyboard. Needs raw mode, which `ratatui::init` turns on.
pub fn enhance() {
    set_title("forgelink");
    set_user_var("forgelink", "1");
    if !ASKED.swap(true, Ordering::Relaxed) {
        let supported = supports_keyboard_enhancement().unwrap_or_else(|e| {
            warn!(error = %e, "couldn't ask the terminal about the kitty keyboard protocol");
            false
        });
        SUPPORTED.store(supported, Ordering::Relaxed);
        info!(
            supported,
            "kitty keyboard protocol {}",
            if supported {
                "on, so C-i and Tab are different keys"
            } else {
                "unavailable, so C-i arrives as Tab"
            }
        );
    }
    if SUPPORTED.load(Ordering::Relaxed) && !PUSHED.swap(true, Ordering::Relaxed) {
        let flags = KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES;
        if let Err(e) = execute!(std::io::stdout(), PushKeyboardEnhancementFlags(flags)) {
            PUSHED.store(false, Ordering::Relaxed);
            warn!(error = %e, "couldn't turn on the kitty keyboard protocol");
        }
    }
}

/// Put the keyboard back the way it was: on exit, and before handing the terminal to `$EDITOR`,
/// which would otherwise receive keys in an encoding it didn't ask for.
pub fn release() {
    // The shell retitles the pane at its next prompt; until then an empty title hands the keys back.
    set_title("");
    // "0" rather than empty: WezTerm may ignore an empty value and keep the old "1", and the
    // pane would go on passing Ctrl-h/n/e/i to the shell after forgelink quits.
    set_user_var("forgelink", "0");
    if PUSHED.swap(false, Ordering::Relaxed) {
        debug!("turning the kitty keyboard protocol off");
        if let Err(e) = execute!(std::io::stdout(), PopKeyboardEnhancementFlags) {
            warn!(error = %e, "couldn't turn off the kitty keyboard protocol");
        }
    }
}

/// Move WezTerm's focus past forgelink's edge, `toward` the next pane or wrapping to the far
/// side like tmux. False when not in WezTerm, or when the only pane that way is forgelink's own,
/// so forgelink wraps among its panes instead.
///
/// WezTerm works out the neighbour itself only relative to `WEZTERM_PANE`, which doesn't reach
/// WSL, so forgelink reads the layout and activates the pane it picked by id.
#[instrument(level = "debug", ret)]
pub fn hand_off(toward: Toward) -> bool {
    if std::env::var("TERM_PROGRAM").as_deref() != Ok("WezTerm") {
        debug!("not in WezTerm, so forgelink wraps among its own panes");
        return false;
    }
    let Some(program) = wezterm() else {
        warn!("in WezTerm, but neither wezterm nor wezterm.exe is on the PATH");
        return false;
    };
    let panes = match wezterm_panes(program) {
        Ok(panes) => panes,
        Err(e) => {
            warn!(error = %format!("{e:#}"), "couldn't read WezTerm's panes");
            return false;
        }
    };
    let Some(target) = terminal_target(&panes, toward) else {
        return false;
    };
    // Activating takes a few hundred milliseconds through the CLI; don't hold up the UI for it.
    std::thread::spawn(move || {
        let status = Command::new(program)
            .args(["cli", "activate-pane", "--pane-id", &target.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        match status {
            Ok(s) if s.success() => debug!(target, "WezTerm focused the pane"),
            Ok(s) => warn!(target, code = s.code(), "WezTerm couldn't focus the pane"),
            Err(e) => warn!(target, error = %e, "couldn't run the WezTerm CLI"),
        }
    });
    true
}

/// One pane from `wezterm cli list --format json`.
#[derive(Debug, serde::Deserialize)]
struct WezPane {
    pane_id: usize,
    tab_id: usize,
    title: String,
    is_active: bool,
    left_col: u16,
    top_row: u16,
    size: WezSize,
}

#[derive(Debug, serde::Deserialize)]
struct WezSize {
    rows: u16,
    cols: u16,
}

/// The WezTerm pane to focus: forgelink's neighbour `toward` in its tab, or the far side's
/// when there's none. `None` when the far side is forgelink itself.
fn terminal_target(panes: &[WezPane], toward: Toward) -> Option<usize> {
    let Some(ours) = panes.iter().find(|p| p.is_active && p.title == "forgelink") else {
        warn!("no active WezTerm pane titled forgelink, so the terminal can't take the move");
        return None;
    };
    let areas: Vec<(usize, Rect)> = panes
        .iter()
        .filter(|p| p.tab_id == ours.tab_id)
        .map(|p| {
            let rect = Rect::new(p.left_col, p.top_row, p.size.cols, p.size.rows);
            (p.pane_id, rect)
        })
        .collect();
    let next = layout::neighbour(&areas, ours.pane_id, toward, |_| 0);
    let target = next.or_else(|| layout::wrap(&areas, ours.pane_id, toward, |_| 0));
    debug!(
        ours = ours.pane_id,
        ?toward,
        ?target,
        wrapped = next.is_none() && target.is_some(),
        panes = areas.len(),
        "picked the WezTerm pane"
    );
    target
}

fn wezterm_panes(program: &str) -> anyhow::Result<Vec<WezPane>> {
    let out = Command::new(program)
        .args(["cli", "list", "--format", "json"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()?;
    anyhow::ensure!(
        out.status.success(),
        "wezterm cli list exited with {}",
        out.status
    );
    Ok(serde_json::from_slice(&out.stdout)?)
}

/// Linux WezTerm is `wezterm`; from WSL the Windows one is `wezterm.exe` on the PATH. Looked up
/// once, since each try through WSL interop costs a process start.
fn wezterm() -> Option<&'static str> {
    static FOUND: std::sync::OnceLock<Option<&'static str>> = std::sync::OnceLock::new();
    *FOUND.get_or_init(|| {
        ["wezterm", "wezterm.exe"].into_iter().find(|program| {
            Command::new(program)
                .arg("--version")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        })
    })
}

fn set_title(title: &str) {
    let mut out = std::io::stdout();
    if let Err(e) = write!(out, "\x1b]2;{title}\x07").and_then(|()| out.flush()) {
        warn!(error = %e, "couldn't set the terminal title");
    }
}

/// WezTerm's (and iTerm2's) `SetUserVar`; terminals without it ignore the sequence.
fn set_user_var(name: &str, value: &str) {
    let mut out = std::io::stdout();
    let written = write!(out, "{}", user_var_sequence(name, value)).and_then(|()| out.flush());
    if let Err(e) = written {
        warn!(error = %e, name, "couldn't set the terminal user var");
    }
}

fn user_var_sequence(name: &str, value: &str) -> String {
    format!(
        "\x1b]1337;SetUserVar={name}={}\x07",
        base64(value.as_bytes())
    )
}

/// Standard padded base64, which is all `SetUserVar` needs: not worth a dependency.
fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ABC[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_standard_alphabet_and_padding() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"1"), "MQ==");
        assert_eq!(base64(b"Up"), "VXA=");
    }

    fn pane(id: usize, title: &str, active: bool, top: u16, rows: u16) -> WezPane {
        WezPane {
            pane_id: id,
            tab_id: 0,
            title: title.into(),
            is_active: active,
            left_col: 0,
            top_row: top,
            size: WezSize { rows, cols: 280 },
        }
    }

    #[test]
    fn the_terminal_moves_and_wraps_around_forgelink() {
        // Your layout: forgelink on top, a shell below it.
        let panes = [
            pane(0, "forgelink", true, 0, 42),
            pane(2, "fish", false, 43, 31),
        ];
        assert_eq!(terminal_target(&panes, Toward::Down), Some(2));
        assert_eq!(
            terminal_target(&panes, Toward::Up),
            Some(2),
            "wraps to the bottom"
        );
        assert_eq!(
            terminal_target(&panes, Toward::Left),
            None,
            "alone in its row"
        );
        let unfocused = [
            pane(0, "forgelink", false, 0, 42),
            pane(2, "fish", true, 43, 31),
        ];
        assert_eq!(terminal_target(&unfocused, Toward::Down), None);
    }

    #[test]
    fn wezterm_json_parses() {
        let json = r#"[{"window_id": 0, "tab_id": 0, "pane_id": 0, "workspace": "default",
            "size": {"rows": 42, "cols": 282, "pixel_width": 2538, "pixel_height": 798, "dpi": 96},
            "title": "forgelink", "cursor_x": 71, "cursor_y": 41, "cursor_shape": "Default",
            "cursor_visibility": "Hidden", "left_col": 0, "top_row": 0, "tab_title": "",
            "window_title": "x", "is_active": false, "is_zoomed": false, "tty_name": null}]"#;
        let panes: Vec<WezPane> = serde_json::from_str(json).unwrap();
        assert_eq!(
            (panes[0].size.cols, panes[0].title.as_str()),
            (282, "forgelink")
        );
    }

    #[test]
    fn user_vars_are_osc_1337() {
        assert_eq!(
            user_var_sequence("forgelink", "1"),
            "\x1b]1337;SetUserVar=forgelink=MQ==\x07"
        );
    }
}

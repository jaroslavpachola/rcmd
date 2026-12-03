//! The terminal's modes rcmd turns on and off: the kitty keyboard
//! protocol, bracketed paste, mouse capture.

use super::*;

/// The kitty keyboard protocol is on: the terminal said it has it, and
/// the flags were pushed. Esc is then an Esc and nothing else.
static KITTY_KEYS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn kitty_keys() -> bool {
    KITTY_KEYS.load(std::sync::atomic::Ordering::Relaxed)
}

/// Ask for the kitty keyboard protocol where the terminal is one that
/// might have it, and turn it on when it says it does: Esc stops being
/// the first byte of every other key, Ctrl+I stops being Tab, and the
/// Ctrl-digits arrive. Only asked of terminals known to answer - one
/// that never does would cost two seconds at every start.
pub fn start_kitty_keys() {
    let term = std::env::var("TERM").unwrap_or_default();
    let program = std::env::var("TERM_PROGRAM").unwrap_or_default();
    let known = term == "xterm-kitty"
        || term.starts_with("foot")
        || term == "alacritty"
        || term == "xterm-ghostty"
        || matches!(program.as_str(), "WezTerm" | "ghostty");
    if known
        && std::env::var_os("TMUX").is_none()
        && ratatui::crossterm::terminal::supports_keyboard_enhancement().unwrap_or(false)
    {
        KITTY_KEYS.store(true, std::sync::atomic::Ordering::Relaxed);
        set_keyboard_protocol(true);
    }
}

/// The kitty flags pushed or popped - popped whenever the terminal goes
/// to a shell or a program, which want the keys the old way.
pub fn set_keyboard_protocol(on: bool) {
    use ratatui::crossterm::event::{
        KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
    };
    if !kitty_keys() {
        return;
    }
    let mut out = std::io::stdout();
    let _ = if on {
        ratatui::crossterm::execute!(
            out,
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )
    } else {
        ratatui::crossterm::execute!(out, PopKeyboardEnhancementFlags)
    };
}

/// Bracketed paste on or off. On, a paste arrives as one event rather
/// than as keystrokes, so a newline in it is text and not Enter, and a
/// leading `+` is not the select-group key. Off whenever the terminal
/// is handed to a shell or a program, which want pastes as their own.
pub fn set_bracketed_paste(on: bool) {
    let mut out = std::io::stdout();
    let _ = if on {
        ratatui::crossterm::execute!(out, event::EnableBracketedPaste)
    } else {
        ratatui::crossterm::execute!(out, event::DisableBracketedPaste)
    };
}

/// Turn terminal mouse reporting on or off (a no-op if the terminal
/// ignores it). Kept here so the shell suspend can toggle it too.
pub fn set_mouse_capture(on: bool) {
    let mut out = std::io::stdout();
    let _ = if on {
        ratatui::crossterm::execute!(out, EnableMouseCapture)
    } else {
        ratatui::crossterm::execute!(out, DisableMouseCapture)
    };
}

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

/// The terminal the keys come from: stdin, or `/dev/tty` when stdin is
/// something else (`cmd | rcview -`) - crossterm's own rule.
pub(super) struct Tty(Option<std::fs::File>);

/// What a wait on the terminal ended with.
enum TtyWait {
    /// Input, a signal, or the time was up.
    Look,
    /// The terminal has closed.
    Gone,
    /// This system cannot poll it (macOS's `/dev/tty`).
    Unknown,
}

impl Tty {
    pub(super) fn open() -> Tty {
        use std::io::IsTerminal as _;
        Tty(match std::io::stdin().is_terminal() {
            true => None,
            false => std::fs::File::open("/dev/tty").ok(),
        })
    }

    /// The next event, waiting up to `timeout` for it. A terminal that
    /// has closed is an error, and is looked for before crossterm is
    /// asked: its read loop takes the end of the terminal for "try
    /// again" and never comes back.
    pub(super) fn next_event(&self, timeout: Duration) -> std::io::Result<Option<event::Event>> {
        // what crossterm has read already does not show on the terminal
        for wait in [Duration::ZERO, timeout] {
            let ready = match self.wait(wait) {
                TtyWait::Look => event::poll(Duration::ZERO)?,
                TtyWait::Unknown => event::poll(wait)?,
                TtyWait::Gone => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "the terminal has closed",
                    ));
                }
            };
            if ready {
                return event::read().map(Some);
            }
        }
        Ok(None)
    }

    fn wait(&self, timeout: Duration) -> TtyWait {
        let mut fd = libc::pollfd {
            fd: self
                .0
                .as_ref()
                .map_or(libc::STDIN_FILENO, std::os::fd::AsRawFd::as_raw_fd),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: poll reads and writes the one pollfd `fd` is
        let rc = unsafe { libc::poll(&mut fd, 1, timeout.as_millis() as libc::c_int) };
        match rc > 0 {
            true if fd.revents & libc::POLLNVAL != 0 => TtyWait::Unknown,
            true if fd.revents & (libc::POLLHUP | libc::POLLERR) != 0 => TtyWait::Gone,
            _ => TtyWait::Look,
        }
    }
}

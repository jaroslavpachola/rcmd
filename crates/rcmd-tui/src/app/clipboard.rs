//! The clipboard: the desktop's where there is one, the window's when
//! rcmd runs in one, the terminal's (OSC 52) when there is neither -
//! over ssh, say - and a file of rcmd's own always.

use super::*;

/// The window's clipboard is egui's: copies go into this box, and the
/// window hands them over on its next frame. Off in a terminal.
static HOSTED_CLIPBOARD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

static CLIPBOARD_OUT: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Whether there is a desktop to have a clipboard at all. Over ssh
/// there is not, and the X tools would each be a process spawned to
/// fail - so the question is asked before they are.
fn desktop_clipboard() -> bool {
    cfg!(target_os = "macos")
        || std::env::var_os("WAYLAND_DISPLAY").is_some()
        || std::env::var_os("DISPLAY").is_some()
}

/// mc's clipboard file - what `%q` spends and where mcedit leaves what
/// it copied. rcmd writes the same file, so a block yanked in either
/// editor is the same block to the other one.
fn clip_file() -> PathBuf {
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".cache"));
    cache.join("mc/mcedit/mcedit.clip")
}

fn clip_file_write(text: &str) {
    let path = clip_file();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, text);
}

pub(super) fn clip_file_read() -> Option<String> {
    std::fs::read_to_string(clip_file()).ok()
}

/// Hand text to the desktop clipboard through whichever tool is
/// installed. False = none was, so the editor's own clipboard is all
/// there is - which is not an error worth a message, only a smaller
/// world.
pub(super) fn clipboard_set(text: &str) -> bool {
    // the file first: it works over ssh, where no clipboard tool does,
    // and it is what `%q` in a user command reads
    clip_file_write(text);
    if HOSTED_CLIPBOARD.load(std::sync::atomic::Ordering::Relaxed) {
        *CLIPBOARD_OUT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(text.to_string());
        return true;
    }
    if !desktop_clipboard() {
        return terminal_clipboard_set(text);
    }
    const TOOLS: &[(&str, &[&str])] = &[
        ("wl-copy", &[]),
        ("xclip", &["-selection", "clipboard"]),
        ("xsel", &["--clipboard", "--input"]),
        ("pbcopy", &[]),
    ];
    for (tool, args) in TOOLS {
        let child = std::process::Command::new(tool)
            .args(*args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        let Ok(mut child) = child else { continue };
        if let Some(stdin) = child.stdin.as_mut() {
            use std::io::Write as _;
            let _ = stdin.write_all(text.as_bytes());
        }
        drop(child.stdin.take());
        let _ = child.wait();
        return true;
    }
    false
}

/// The most an OSC 52 carries. Terminals cap what they take (xterm and
/// kitty well past this, some far below), and one that refuses says
/// nothing: past this the clipboard file has it and that is all.
const OSC52_MAX: usize = 1 << 20;

/// Over ssh, or on a console with no desktop, hand the text to the
/// terminal itself: OSC 52 asks it to put the text on its clipboard,
/// which is the user's local one however many hops away rcmd runs. A
/// terminal without it ignores the sequence. True = it was sent; no
/// answer comes back to say it was taken.
fn terminal_clipboard_set(text: &str) -> bool {
    if text.len() > OSC52_MAX {
        return false;
    }
    use std::io::Write as _;
    let mut out = std::io::stdout().lock();
    out.write_all(osc52(text).as_bytes()).is_ok() && out.flush().is_ok()
}

/// `ESC ] 52 ; c ; <base64> BEL`: c is the clipboard (not the primary
/// selection), and BEL ends it where ST would trip up older terminals.
fn osc52(text: &str) -> String {
    format!("\x1b]52;c;{}\x07", base64(text.as_bytes()))
}

/// Standard base64, padded - all OSC 52 needs, and not a crate's worth.
fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
        for i in 0..4 {
            out.push(match i <= chunk.len() {
                true => char::from(ABC[(n >> (18 - 6 * i) & 63) as usize]),
                false => '=',
            });
        }
    }
    out
}

/// ...and back. None = no tool and no file, or neither had anything to
/// say.
pub(super) fn clipboard_get() -> Option<String> {
    if !desktop_clipboard() {
        return clip_file_read().filter(|text| !text.is_empty());
    }
    const TOOLS: &[(&str, &[&str])] = &[
        ("wl-paste", &["--no-newline"]),
        ("xclip", &["-selection", "clipboard", "-o"]),
        ("xsel", &["--clipboard", "--output"]),
        ("pbpaste", &[]),
    ];
    for (tool, args) in TOOLS {
        let out = std::process::Command::new(tool)
            .args(*args)
            .stderr(std::process::Stdio::null())
            .output();
        let Ok(out) = out else { continue };
        if !out.status.success() {
            continue;
        }
        return Some(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    clip_file_read().filter(|text| !text.is_empty())
}

impl App {
    /// The window takes over the clipboard: copies wait for it in a
    /// box instead of going to `wl-copy` and friends.
    pub fn set_host_clipboard(&mut self) {
        HOSTED_CLIPBOARD.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// What was copied since the window last asked.
    pub fn take_clipboard_out(&mut self) -> Option<String> {
        CLIPBOARD_OUT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_standard_vectors() {
        // RFC 4648's own test vectors
        for (plain, coded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(plain.as_bytes()), coded, "{plain:?}");
        }
        assert_eq!(base64("ž\n".as_bytes()), "xb4K");
    }

    #[test]
    fn osc52_asks_for_the_clipboard_and_ends_with_bel() {
        assert_eq!(osc52("a.txt\nb.txt"), "\x1b]52;c;YS50eHQKYi50eHQ=\x07");
    }
}

//! Running a command from a window, when the shell pane cannot.
//!
//! The terminal build leaves the alternate screen and hands the real
//! tty to the child. The window has the subshell on a pty of its own,
//! drawn by `term.rs`, and commands run there as they do in the
//! terminal. This file is for what is left over - the subshell switched
//! off, or a shell that would not spawn - where there is no tty to hand
//! over, so:
//!
//! * `Exec::Quiet` - the openers and the `[[open]]` rules, which rcmd
//!   already documents as wanting a trailing `&` for GUI programs - is
//!   spawned detached, which is exactly right here and needs no tty.
//! * `Exec::Command` and `Exec::Shell` want a terminal, so one is
//!   asked for: `$TERMINAL` first, then the usual emulators. Without
//!   one the command still runs, detached and silent, and says so.

use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Result, bail};
use rcmd_tui::app::Exec;

/// Terminal emulators worth trying, and the flag each one takes before
/// a command. `-e` is near-universal; the exceptions are listed by name.
const TERMINALS: &[(&str, &str)] = &[
    ("x-terminal-emulator", "-e"),
    ("alacritty", "-e"),
    ("kitty", "-e"),
    ("wezterm", "-e"),
    ("foot", "-e"),
    ("ghostty", "-e"),
    ("konsole", "-e"),
    ("gnome-terminal", "--"),
    ("xfce4-terminal", "-x"),
    ("urxvt", "-e"),
    ("xterm", "-e"),
];

/// Run what a key press queued. `Ok(Some(note))` is something worth
/// putting on the status line.
pub fn run(exec: &Exec, cwd: &Path) -> Result<Option<String>> {
    match exec {
        // no pause, no terminal wanted: this is the opener path, and a
        // detached child is what an opener has always been
        Exec::Quiet(cmd) => {
            spawn_detached(cmd, cwd)?;
            Ok(None)
        }
        Exec::Command(cmd) => match terminal_for(cmd) {
            Some((program, args)) => {
                spawn_in(&program, &args, cwd)?;
                Ok(None)
            }
            None => {
                spawn_detached(cmd, cwd)?;
                Ok(Some(
                    "no terminal emulator found - ran it detached, with no output".into(),
                ))
            }
        },
        Exec::Shell => match terminal_for("") {
            Some((program, args)) => {
                spawn_in(&program, &args, cwd)?;
                Ok(None)
            }
            None => bail!("no terminal emulator found (set $TERMINAL)"),
        },
    }
}

/// The emulator to use and the arguments to give it. An empty `cmd`
/// asks for a plain interactive shell.
fn terminal_for(cmd: &str) -> Option<(String, Vec<String>)> {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    // The command runs, then the shell stays: without the second half
    // a window that only prints an error closes before it can be read -
    // this is the window's answer to the terminal build's "press Enter"
    let script = (!cmd.is_empty()).then(|| with_pause(cmd));

    let mut candidates: Vec<(String, String)> = Vec::new();
    if let Ok(preferred) = std::env::var("TERMINAL")
        && !preferred.is_empty()
    {
        candidates.push((preferred, "-e".into()));
    }
    candidates.extend(
        TERMINALS
            .iter()
            .map(|(name, flag)| ((*name).to_string(), (*flag).to_string())),
    );

    let (program, flag) = candidates.into_iter().find(|(name, _)| which(name))?;
    let args = match &script {
        Some(script) => vec![flag, shell, "-c".into(), script.clone()],
        None => vec![flag, shell],
    };
    Some((program, args))
}

/// `cmd`, then a pause until Enter, as one script for the user's shell.
/// A newline between them, not `;`: `cmd &;` is a syntax error and a
/// trailing `# comment` would swallow the pause. And `read` into a name
/// of its own: fish refuses `_`, which is read-only there.
fn with_pause(cmd: &str) -> String {
    format!("{cmd}\nprintf '\\n[rcmd-egui] press Enter to close '; read rcmd_close")
}

/// Is `name` on the PATH (or an absolute path that exists)?
fn which(name: &str) -> bool {
    let path = Path::new(name);
    if path.is_absolute() {
        return path.is_file();
    }
    let Ok(var) = std::env::var("PATH") else {
        return false;
    };
    std::env::split_paths(&var).any(|dir| dir.join(name).is_file())
}

fn spawn_in(program: &str, args: &[String], cwd: &Path) -> Result<()> {
    Command::new(program)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}

fn spawn_detached(cmd: &str, cwd: &Path) -> Result<()> {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    spawn_in(&shell, &["-c".to_string(), cmd.to_string()], cwd)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pause was joined with `;` and read into `_`: fish refuses
    /// `read _` (a read-only variable), `cmd &;` is a syntax error in
    /// bash, and a trailing `# comment` swallowed the pause. Joined by a
    /// newline and read into a name every shell takes (PLAN11 D2.10).
    #[test]
    fn the_pause_runs_in_every_shell() {
        for shell in ["sh", "bash", "fish"] {
            let found = std::env::var("PATH")
                .unwrap_or_default()
                .split(':')
                .any(|d| Path::new(d).join(shell).is_file());
            if !found {
                continue;
            }
            for cmd in ["echo ran", "echo ran &", "echo ran # a comment"] {
                let mut child = Command::new(shell)
                    .arg("-c")
                    .arg(with_pause(cmd))
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped())
                    .spawn()
                    .unwrap();
                std::io::Write::write_all(child.stdin.as_mut().unwrap(), b"\n").unwrap();
                let out = child.wait_with_output().unwrap();
                let text = String::from_utf8_lossy(&out.stdout);
                assert!(
                    text.contains("press Enter"),
                    "{shell} {cmd:?}: {text:?} {}",
                    String::from_utf8_lossy(&out.stderr)
                );
                assert!(
                    out.status.success(),
                    "{shell} {cmd:?}: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
            }
        }
    }

    #[test]
    fn a_command_gets_a_pause_and_a_shell_does_not() {
        // whichever emulator this machine has, the shape is the same
        if let Some((_, args)) = terminal_for("ls") {
            let script = args.last().expect("a script");
            assert!(script.starts_with("ls\n"));
            assert!(script.contains("press Enter"));
        }
        if let Some((_, args)) = terminal_for("") {
            assert!(!args.iter().any(|a| a == "-c"));
        }
    }

    #[test]
    fn which_finds_what_is_there_and_not_what_is_not() {
        assert!(which("sh"));
        assert!(!which("a-program-nobody-has-installed-here"));
        assert!(which("/bin/sh") || which("/usr/bin/sh"));
        assert!(!which("/nonexistent/binary"));
    }
}

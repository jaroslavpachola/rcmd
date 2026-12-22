use std::sync::mpsc::{Receiver, RecvTimeoutError};

use super::*;

impl App {
    /// Leave the TUI, run a command or an interactive shell in the active
    /// panel's directory, then restore the TUI and reload both panels.
    pub(super) fn execute(&mut self, terminal: &mut DefaultTerminal, exec: Exec) -> Result<()> {
        use std::io::Write as _;
        use std::os::unix::process::CommandExt as _;

        let cwd = self.panels[self.active].local_cwd();
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string());
        if self.config.mouse {
            set_mouse_capture(false);
        }
        set_bracketed_paste(false);
        set_keyboard_protocol(false);
        ratatui::restore();
        // the terminal as the command gets it: a program that dies in raw
        // mode (or with echo off) leaves it so, and "Press Enter" could
        // then only be answered with Ctrl+J - and raw mode, re-entered,
        // would keep the broken settings as the ones to restore at exit
        let saved_modes = terminal_modes(libc::STDIN_FILENO);
        // Shell-style job control: the child runs in its own foreground
        // process group, so Ctrl+C/Ctrl+Z hit it and never rcmd. We ignore
        // the terminal signals meanwhile (SIGTTOU also lets us tcsetpgrp
        // back from the "background").
        let old = JOB_SIGNALS.map(|signal| set_disposition(signal, libc::SIG_IGN));
        let mut command = std::process::Command::new(&shell);
        match &exec {
            Exec::Command(cmd) => {
                println!("{}$ {cmd}", cwd.display());
                command.arg("-c").arg(cmd);
            }
            Exec::Quiet(cmd) => {
                command.arg("-c").arg(cmd);
            }
            Exec::Shell => {}
        }
        command.current_dir(&cwd);
        if let Some(server) = &self.remote {
            command.env("RCMD_SOCKET", server.path());
        }
        // SAFETY: the closure runs between fork and exec, where only
        // async-signal-safe calls may be made: sigaction and setpgid are
        // (set_disposition allocates nothing)
        unsafe {
            command.pre_exec(|| {
                // an ignored signal stays ignored across exec
                for signal in JOB_SIGNALS {
                    set_disposition(signal, libc::SIG_DFL);
                }
                set_disposition(libc::SIGTTIN, libc::SIG_DFL);
                libc::setpgid(0, 0);
                Ok(())
            });
        }
        match command.spawn() {
            Ok(child) => {
                let pid = child.id() as libc::pid_t;
                // SAFETY: setpgid takes any pid; idempotent with pre_exec's
                unsafe { libc::setpgid(pid, pid) };
                give_terminal_to(pid);
                let statuses = watch_child(pid);
                let mut hung_up = None;
                loop {
                    let status = match statuses.recv_timeout(SIGNAL_POLL) {
                        Ok(status) => status,
                        Err(RecvTimeoutError::Disconnected) => break,
                        // told to end: the command is hung up on, as a
                        // closing terminal would, and not waited for long
                        Err(RecvTimeoutError::Timeout) if signals::ended() => {
                            let since = *hung_up.get_or_insert_with(|| {
                                for signal in [libc::SIGHUP, libc::SIGCONT] {
                                    // SAFETY: kill takes any pid; -pid is the group
                                    unsafe { libc::kill(-pid, signal) };
                                }
                                Instant::now()
                            });
                            if since.elapsed() > COMMAND_GRACE {
                                break;
                            }
                            continue;
                        }
                        Err(RecvTimeoutError::Timeout) => continue,
                    };
                    if signals::ended() {
                        // nothing to say, and maybe no terminal to say it on
                        if libc::WIFSTOPPED(status) {
                            continue;
                        }
                        break;
                    }
                    if libc::WIFSTOPPED(status) {
                        // Ctrl+Z: we cannot park a stopped child (no jobs
                        // table), so take the tty, say so, and resume it.
                        take_terminal_back();
                        println!("[rcmd has no job control - resuming]");
                        give_terminal_to(pid);
                        // SAFETY: kill takes any pid; -pid is the group
                        unsafe { libc::kill(-pid, libc::SIGCONT) };
                        continue;
                    }
                    if libc::WIFEXITED(status) && libc::WEXITSTATUS(status) != 0 {
                        take_terminal_back();
                        println!("[exit code {}]", libc::WEXITSTATUS(status));
                    } else if libc::WIFSIGNALED(status) {
                        take_terminal_back();
                        println!("[killed by signal {}]", libc::WTERMSIG(status));
                    }
                    break;
                }
                take_terminal_back();
            }
            Err(err) => println!("cannot run {shell}: {err}"),
        }
        if let Some(modes) = &saved_modes {
            set_terminal_modes(libc::STDIN_FILENO, modes);
        }
        if matches!(exec, Exec::Command(_)) && !signals::ended() {
            print!("Press Enter to return to rcmd...");
            let _ = std::io::stdout().flush();
            if wait_for_input() {
                let mut sink = String::new();
                let _ = std::io::stdin().read_line(&mut sink);
            }
        }
        for (signal, old) in JOB_SIGNALS.into_iter().zip(old) {
            restore_disposition(signal, &old);
        }
        if signals::ended() {
            // the terminal is as main would leave it, or gone
            return Ok(());
        }
        reenter_terminal()?;
        if self.config.mouse {
            set_mouse_capture(true);
        }
        set_bracketed_paste(true);
        set_keyboard_protocol(true);
        // whatever ran may have set a title of its own
        self.title_shown = None;
        let _ = terminal.clear();
        for panel in &mut self.panels {
            let _ = panel.refresh();
        }
        self.git_refresh();
        Ok(())
    }

    /// Pump the hidden subshell every loop tick: collect output for the
    /// next Ctrl+O, keep the hook channel drained, respawn on `exit`.
    pub(super) fn subshell_tick(&mut self) {
        let Some(sub) = self.subshell.as_mut() else {
            return;
        };
        sub.pump(false);
        let note = sub.note.take();
        let failed = sub.failed;
        if let Some(note) = note {
            self.status = Some(note);
            self.dirty = true;
        }
        if failed {
            self.subshell = None;
            self.dirty = true;
        }
    }
}

/// What one pass of a subshell session wants the front end to do.
#[must_use]
pub enum SubshellStep {
    /// Bytes the shell produced: to the terminal's stdout, or to
    /// the window's VT parser.
    Output(Vec<u8>),
    /// Nothing to say this pass; the session continues.
    Waiting,
    /// The session is over - the fed command finished, or the shell
    /// died. Ctrl+O ends it from the other side, by not stepping.
    Done,
}

/// A subshell session in progress: Ctrl+O's output screen, or a
/// typed command running in it.
///
/// The protocol is the delicate part - wait for a prompt before
/// feeding anything, sync the directory in, feed the command, know
/// when it has finished - so it lives here once and both front ends
/// drive it: the terminal loops over [`App::step_subshell`] while
/// passing keys through raw, and the window calls it once per frame.
pub struct SubshellSession {
    /// The command still to be fed, once the shell is at a prompt.
    pending_cmd: Option<String>,
    /// A `cd` still to be fed, when the panels moved since the last
    /// time the two agreed on a directory.
    inject: Option<PathBuf>,
    /// Waiting for the shell's first prompt before feeding.
    start_wait: Option<Instant>,
    /// Waiting for the injected `cd` to land before the command.
    cd_wait: Option<Instant>,
    /// A command was fed and has not finished.
    awaiting: bool,
    /// The session is over - but whatever the shell printed last still
    /// has to be handed over before [`SubshellStep::Done`] is.
    finished: bool,
}

/// What a step hands back: the shell's last words first, `Done` only
/// once there are none left. A session that ended with output still
/// on the wire would lose a command's final line.
fn finish(session: &SubshellSession, bytes: Vec<u8>) -> SubshellStep {
    match (bytes.is_empty(), session.finished) {
        (false, _) => SubshellStep::Output(bytes),
        (true, true) => SubshellStep::Done,
        (true, false) => SubshellStep::Waiting,
    }
}

impl App {
    /// Open a subshell session for `exec`. `None` means there is none to
    /// open - no subshell, or a shell already busy with something else,
    /// which is what the status line then says (MC says the same).
    pub fn begin_subshell(&mut self, exec: Exec) -> Option<SubshellSession> {
        let pending_cmd = match exec {
            Exec::Command(cmd) => Some(cmd),
            _ => None,
        };
        let panel = &self.panels[self.active];
        let panel_dir = panel.is_local().then(|| panel.cwd.clone());
        let sub = self.subshell.as_mut()?;
        // a busy shell can't take a command (MC says the same); a shell
        // still starting up (slow rc files, compinit) is worth waiting
        // for - the session shows it booting
        if pending_cmd.is_some() && !sub.ready() && !sub.starting() {
            self.status = Some(" the shell is already running a command - Ctrl+O shows it ".into());
            return None;
        }
        sub.debug(&format!(
            "session start: cmd={pending_cmd:?} panel_dir={panel_dir:?} starting={}",
            sub.starting()
        ));

        // cd sync first if the panels moved since the last agreement
        // (the reverse sync happens on the way out)
        let mut inject = panel_dir.filter(|dir| *dir != sub.agreed && *dir != sub.cwd());
        if pending_cmd.is_none() && sub.ready() {
            // plain Ctrl+O at a prompt: sync the directory right away
            if let Some(dir) = inject.take() {
                sub.feed_cd(&dir);
            }
        }
        Some(SubshellSession {
            start_wait: pending_cmd.is_some().then(Instant::now),
            pending_cmd,
            inject,
            cd_wait: None,
            awaiting: false,
            finished: false,
        })
    }

    /// One pass of a session: drain the pty, advance the waiting, and
    /// hand back whatever the shell wrote. The caller supplies the
    /// waiting - a `poll` in the terminal, egui's frame timer in the
    /// window - and passes keystrokes on with [`Subshell::feed`].
    pub fn step_subshell(&mut self, session: &mut SubshellSession) -> SubshellStep {
        let Some(sub) = self.subshell.as_mut() else {
            return SubshellStep::Done;
        };
        // a terminal answers the shell's queries itself once the
        // session is on its screen; a window's parser never will
        sub.pump(!self.subshell_headless);
        let mut bytes = sub.take_output();
        if sub.failed {
            session.finished = true;
            return finish(session, bytes);
        }
        if let Some(since) = session.start_wait {
            if sub.ready() {
                session.start_wait = None;
                if let Some(dir) = session.inject.take() {
                    sub.feed_cd(&dir);
                    session.cd_wait = Some(Instant::now());
                } else if let Some(cmd) = session.pending_cmd.take() {
                    sub.feed_command(&cmd);
                    session.awaiting = true;
                }
            } else if since.elapsed() > START_WAIT {
                // a shell that never reports a prompt never will: given
                // up, and the command runs one-shot once the session is
                // over rather than being lost (PLAN11 D2.6)
                session.start_wait = None;
                session.finished = true;
                if let Some(cmd) = session.pending_cmd.take() {
                    self.pending_exec = Some(Exec::Command(cmd));
                }
                sub.give_up("the subshell never reached a prompt");
                bytes.extend_from_slice(
                    b"\r\n[rcmd: the shell never reached a prompt - running the command on its own]\r\n",
                );
                return SubshellStep::Output(bytes);
            }
        }
        // the command goes in at the prompt the cd brings back, however
        // late that is (direnv, nvm, a slow `cd` function): fed before
        // it, that late prompt would be taken for the command's own and
        // end the session while the command still ran (PLAN11 D2.8)
        if let Some(since) = session.cd_wait {
            if sub.ready() {
                session.cd_wait = None;
                if let Some(cmd) = session.pending_cmd.take() {
                    sub.feed_command(&cmd);
                    session.awaiting = true;
                }
            } else if since.elapsed() > START_WAIT {
                session.cd_wait = None;
                session.finished = true;
                if let Some(cmd) = session.pending_cmd.take() {
                    self.pending_exec = Some(Exec::Command(cmd));
                }
                sub.give_up("the subshell never came back from a cd");
                bytes.extend_from_slice(
                    b"\r\n[rcmd: the shell never came back from the cd - running the command on its own]\r\n",
                );
                return SubshellStep::Output(bytes);
            }
        }
        if session.awaiting && session.cd_wait.is_none() && sub.ready() {
            // the command finished - back to the panels, like MC
            session.finished = true;
        }
        finish(session, bytes)
    }

    /// Close a session: the shell moved, so the active panel follows,
    /// and both panels are reloaded because a command may have changed
    /// anything.
    pub fn end_subshell(&mut self) {
        if let Some(sub) = self.subshell.as_mut() {
            if sub.failed {
                self.status = sub.note.take();
                self.subshell = None;
            } else {
                let _ = sub.note.take(); // it was visible on the output screen
                let cwd = sub.cwd();
                sub.debug("session exit");
                sub.agreed = cwd.clone();
                // the shell moved -> the active panel follows
                let panel = &mut self.panels[self.active];
                if panel.is_local() && panel.cwd != cwd && cwd.is_dir() {
                    let _ = panel.cd(cwd);
                }
            }
        }
        for panel in &mut self.panels {
            let _ = panel.refresh();
        }
        self.git_refresh();
        self.dirty = true;
    }

    /// Whatever the shell has written and nobody has taken yet. The
    /// terminal build replays this onto the output screen when Ctrl+O
    /// leaves the alternate one; a window feeds it to its parser, so
    /// the pane opens on a screen that already has the prompt on it.
    pub fn take_subshell_output(&mut self) -> Vec<u8> {
        self.subshell
            .as_mut()
            .map(Subshell::take_output)
            .unwrap_or_default()
    }

    /// There is a subshell and it has not given up.
    pub fn subshell_alive(&self) -> bool {
        self.subshell.as_ref().is_some_and(|sub| !sub.failed)
    }

    /// Hand keystrokes to the shell.
    pub fn feed_subshell(&mut self, bytes: &[u8]) {
        if let Some(sub) = self.subshell.as_mut() {
            sub.feed(bytes);
        }
    }

    /// The pty's read end and the prompt-hook pipe, for a front end that
    /// wants to `poll` on them rather than spin.
    pub fn subshell_fds(&self) -> Option<(libc::c_int, libc::c_int)> {
        self.subshell
            .as_ref()
            .map(|sub| (sub.master_fd(), sub.pipe_fd()))
    }

    /// Ctrl+O or a typed command while the persistent subshell lives:
    /// leave the alternate screen (the shell owns the primary one - its
    /// scrollback IS MC's "output screen") and pass keys through raw
    /// until Ctrl+O comes back or the fed command finishes.
    pub(super) fn subshell_session(
        &mut self,
        terminal: &mut DefaultTerminal,
        exec: Exec,
    ) -> Result<()> {
        use std::io::Write as _;

        let Some(mut session) = self.begin_subshell(exec) else {
            return Ok(());
        };

        if self.config.mouse {
            set_mouse_capture(false);
        }
        set_bracketed_paste(false);
        set_keyboard_protocol(false);
        let mut out = std::io::stdout();
        ratatui::crossterm::execute!(out, LeaveAlternateScreen, cursor::Show)?;
        // whatever the shell wrote while it was hidden, replayed
        if let Some(sub) = self.subshell.as_mut() {
            out.write_all(&sub.take_output())?;
            out.flush()?;
        }

        let mut size = ratatui::crossterm::terminal::size().unwrap_or((80, 24));
        self.resize_subshell(size.0, size.1); // no-op unless it drifted
        loop {
            if signals::ended() {
                // the panels are not coming back, and the terminal may
                // be gone: only what the session leaves behind is kept
                self.end_subshell();
                return Ok(());
            }
            match self.step_subshell(&mut session) {
                SubshellStep::Output(bytes) => {
                    out.write_all(&bytes)?;
                    out.flush()?;
                }
                SubshellStep::Waiting => {}
                SubshellStep::Done => break,
            }
            let Some((master, pipe)) = self.subshell_fds() else {
                break;
            };
            let mut fds = [
                libc::pollfd {
                    fd: 0,
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: master,
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: pipe,
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            // SAFETY: poll reads and writes the three pollfds `fds` holds
            unsafe { libc::poll(fds.as_mut_ptr(), 3, 100) };
            if fds[0].revents & libc::POLLIN != 0 {
                let mut keys = [0u8; 1024];
                // SAFETY: read writes at most `keys.len()` bytes into it
                let n = unsafe { libc::read(0, keys.as_mut_ptr().cast(), keys.len()) };
                if n > 0 {
                    let keys = &keys[..n as usize];
                    // Ctrl+O never reaches the shell (MC-compatible -
                    // yes, that shadows nano's save inside the subshell)
                    if let Some(pos) = keys.iter().position(|&b| b == 0x0F) {
                        self.feed_subshell(&keys[..pos]);
                        break;
                    }
                    self.feed_subshell(keys);
                }
            }
            if fds[0].revents & (libc::POLLHUP | libc::POLLERR) != 0 {
                // closed, and no SIGHUP came of it (nohup): the panels'
                // loop finds the same and ends the session
                self.end_subshell();
                return Ok(());
            }
            let now = ratatui::crossterm::terminal::size().unwrap_or(size);
            if now != size {
                size = now;
                self.resize_subshell(now.0, now.1);
            }
        }

        ratatui::crossterm::execute!(out, EnterAlternateScreen)?;
        if self.config.mouse {
            set_mouse_capture(true);
        }
        set_bracketed_paste(true);
        set_keyboard_protocol(true);
        // whatever ran may have set a title of its own
        self.title_shown = None;
        let _ = terminal.clear();
        self.end_subshell();
        Ok(())
    }
}

/// How long a command typed before the subshell's first prompt waits
/// for it: a cold-start compinit can take a long while, and the user
/// watches the shell boot and can Ctrl+O out.
const START_WAIT: Duration = Duration::from_secs(30);

/// How often a wait for something else looks whether rcmd was told to end.
const SIGNAL_POLL: Duration = Duration::from_millis(100);

/// How long a command hung up on has to end before rcmd leaves it.
const COMMAND_GRACE: Duration = Duration::from_secs(1);

/// Wait for `pid` on a thread of its own and send on every status it
/// reports, until the one it ends with: `waitpid` has no timeout, and
/// the caller has a signal to look out for as well.
fn watch_child(pid: libc::pid_t) -> Receiver<libc::c_int> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        loop {
            let mut status: libc::c_int = 0;
            // SAFETY: `status` is the int waitpid writes
            let rc = unsafe { libc::waitpid(pid, &mut status, libc::WUNTRACED) };
            if rc < 0 || tx.send(status).is_err() || !libc::WIFSTOPPED(status) {
                break;
            }
        }
    });
    rx
}

/// Wait until stdin has something to read, its end included; false when
/// rcmd was told to end first.
fn wait_for_input() -> bool {
    loop {
        if signals::ended() {
            return false;
        }
        let mut fd = libc::pollfd {
            fd: libc::STDIN_FILENO,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: poll reads and writes the one pollfd `fd` is
        if unsafe { libc::poll(&mut fd, 1, SIGNAL_POLL.as_millis() as libc::c_int) } > 0 {
            return true;
        }
    }
}

/// The terminal's job-control signals rcmd ignores while a command it
/// runs has the terminal: Ctrl+C and Ctrl+Z are the command's, and
/// SIGTTOU lets rcmd take the terminal back from the background.
const JOB_SIGNALS: [libc::c_int; 3] = [libc::SIGINT, libc::SIGTSTP, libc::SIGTTOU];

/// Set what `signal` does to `handler` (`SIG_IGN`, `SIG_DFL`), and say
/// what it did before, whole, for [`restore_disposition`]. sigaction
/// rather than signal: signal's semantics differ between systems, and
/// what it hands back is only the handler, not its flags and mask.
/// Allocates nothing, so a `pre_exec` closure may call it.
fn set_disposition(signal: libc::c_int, handler: libc::sighandler_t) -> libc::sigaction {
    // SAFETY: a plain C struct; all zeroes is a value, an empty mask
    // and no flags among it
    let mut new: libc::sigaction = unsafe { std::mem::zeroed() };
    new.sa_sigaction = handler;
    // SAFETY: as above
    let mut old: libc::sigaction = unsafe { std::mem::zeroed() };
    // SAFETY: both structs are whole and ours, and `signal` is one of
    // the standard ones; a bad one is an error, not undefined behaviour
    unsafe { libc::sigaction(signal, &new, &mut old) };
    old
}

/// Put back what [`set_disposition`] handed back.
fn restore_disposition(signal: libc::c_int, old: &libc::sigaction) {
    // SAFETY: `old` is a whole struct sigaction, as sigaction filled it
    unsafe { libc::sigaction(signal, old, std::ptr::null_mut()) };
}

/// Make `group` the terminal's foreground process group.
fn give_terminal_to(group: libc::pid_t) {
    // SAFETY: tcsetpgrp on stdin takes any group; a wrong one, or a
    // stdin that is no terminal, is an error, not undefined behaviour
    unsafe { libc::tcsetpgrp(libc::STDIN_FILENO, group) };
}

/// A terminal's settings (termios), to put back later; `None` when `fd`
/// is no terminal.
fn terminal_modes(fd: libc::c_int) -> Option<libc::termios> {
    // SAFETY: a plain C struct; all zeroes is a value tcgetattr overwrites
    let mut modes: libc::termios = unsafe { std::mem::zeroed() };
    // SAFETY: tcgetattr writes one termios, which `modes` is
    let rc = unsafe { libc::tcgetattr(fd, &raw mut modes) };
    (rc == 0).then_some(modes)
}

/// Put back settings [`terminal_modes`] took, once pending output is out.
fn set_terminal_modes(fd: libc::c_int, modes: &libc::termios) {
    // SAFETY: tcsetattr reads one termios; a bad fd is an error, not UB
    unsafe { libc::tcsetattr(fd, libc::TCSADRAIN, modes) };
}

/// Make rcmd's own process group the terminal's foreground again.
fn take_terminal_back() {
    // SAFETY: getpgrp has no preconditions and cannot fail
    give_terminal_to(unsafe { libc::getpgrp() });
}

/// Take the terminal back after a command had it: raw mode and the
/// alternate screen, what `ratatui::restore` let go of. Not
/// `ratatui::init`, which does the same and builds a new terminal, but
/// also chains one more panic hook onto the last: one per command run,
/// for the whole session. main installed the one hook there is, and the
/// `Terminal` it made is still the one drawing.
fn reenter_terminal() -> std::io::Result<()> {
    ratatui::crossterm::terminal::enable_raw_mode()?;
    ratatui::crossterm::execute!(std::io::stdout(), EnterAlternateScreen)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The settings taken before a command go back after it, whatever
    /// it left: raw mode on a pty is cooked again (PLAN11 D2.12).
    #[test]
    fn terminal_modes_come_back() {
        let (mut master, mut slave) = (0, 0);
        // SAFETY: openpty writes two fds; the name, termios and size may be null
        let rc = unsafe {
            libc::openpty(
                &raw mut master,
                &raw mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(rc, 0);
        let before = terminal_modes(slave).unwrap();
        assert!(before.c_lflag & libc::ICANON != 0, "a new pty is cooked");
        let mut raw = before;
        // SAFETY: cfmakeraw edits the termios it is given
        unsafe { libc::cfmakeraw(&raw mut raw) };
        set_terminal_modes(slave, &raw);
        assert_eq!(terminal_modes(slave).unwrap().c_lflag & libc::ICANON, 0);
        set_terminal_modes(slave, &before);
        let after = terminal_modes(slave).unwrap();
        // BSD ttys (macOS) set PENDIN themselves when ICANON comes back
        // on, to retype pending input; it is the kernel's, not ours
        assert_eq!(after.c_lflag & !libc::PENDIN, before.c_lflag);
        assert_eq!(after.c_iflag, before.c_iflag);
        assert!(terminal_modes(-1).is_none());
        // SAFETY: both fds are ours and closed once
        unsafe {
            libc::close(master);
            libc::close(slave);
        }
    }
}

//! The persistent subshell (PLAN3 R1): a long-lived `$SHELL` on its own
//! pty, spawned at startup. Ctrl+O toggles to its screen, typed commands
//! run inside it, and the panels follow its working directory.
//!
//! Mechanics (decision E2): bash, zsh and fish get a prompt hook that
//! writes `pwd` to an inherited pipe on fd 27 - each message doubles as
//! "the prompt is idle" detection. Shells without a precmd mechanism
//! (sh, dash, …) fall back to asking the kernel where the process is
//! (`/proc/<pid>/cwd` on Linux, `proc_pidinfo` on macOS) plus the pty's
//! foreground process group and output quiescence. The pty layer is
//! hand-rolled over `libc::openpty` (decision E1); the three terminal
//! ioctls it needs are spelled out per platform below.
//!
//! While the subshell is hidden its output is buffered (replayed on the
//! next Ctrl+O) and a tiny shim answers the terminal queries that every
//! real terminal must answer (DA1, DSR) - fish blocks at startup
//! waiting for those.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

/// The three terminal ioctls the pty needs. libc has them for Linux and
/// not for macOS, where they are the BSD numbers every BSD has agreed
/// on since 4.3 - `_IO('t', 97)` and friends. Spelling them out here is
/// what the alternative (a second crate) would do anyway.
#[cfg(target_os = "linux")]
mod ioctls {
    pub const SET_CTTY: libc::Ioctl = libc::TIOCSCTTY;
    pub const SET_WINSIZE: libc::Ioctl = libc::TIOCSWINSZ;
    pub const GET_PGRP: libc::Ioctl = libc::TIOCGPGRP;
}
#[cfg(not(target_os = "linux"))]
mod ioctls {
    pub const SET_CTTY: libc::c_ulong = 0x2000_7461;
    pub const SET_WINSIZE: libc::c_ulong = 0x8008_7467;
    pub const GET_PGRP: libc::c_ulong = 0x4004_7477;
}

/// The fd number the prompt hook writes to inside the shell. High
/// enough not to collide with scripted redirections (0–9).
const CTL_FD: libc::c_int = 27;
/// Keep at most this much hidden output for replay.
const BUF_CAP: usize = 1024 * 1024;
/// Plain shells: how long the pty must stay quiet, and the shell hold
/// its terminal, to count as idle.
const QUIET: Duration = Duration::from_millis(100);
/// Plain shells: minimum time after a feed before "idle" is believed
/// (covers the window before the command's process group takes over).
const FED_GUARD: Duration = Duration::from_millis(200);

/// How long keys fed to a shell that reads none are retried before
/// they are let go.
const FEED_DEADLINE: Duration = Duration::from_secs(2);

/// How long a shell sent SIGHUP has to end before it is killed, and
/// then again to be gone before it is left to itself.
const HANGUP_GRACE: Duration = Duration::from_millis(300);
/// How long a hook shell may hold its terminal without drawing a prompt
/// before it counts as one whose hook is gone (`exec tmux` in an rc
/// file, `exec zsh` typed): commands then run one-shot.
pub const SILENT_AFTER: Duration = Duration::from_secs(30);
/// A shell that dies sooner than this after it started died of starting.
const QUICK_DEATH: Duration = Duration::from_secs(5);
/// ...and after this many such deaths in a row it is not started again.
const QUICK_DEATHS: u32 = 3;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Bash,
    Zsh,
    Fish,
    /// No precmd mechanism - /proc + foreground-pgroup fallback.
    Plain,
}

impl Kind {
    fn of(shell: &str) -> Kind {
        let base = Path::new(shell)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        match base.as_str() {
            "bash" => Kind::Bash,
            "zsh" => Kind::Zsh,
            "fish" => Kind::Fish,
            _ => Kind::Plain,
        }
    }
}

pub struct Subshell {
    kind: Kind,
    shell: String,
    master: OwnedFd,
    child: Child,
    pipe_r: OwnedFd,
    /// Temp dir holding the injected rc files (bash/zsh), removed on drop.
    rcdir: Option<PathBuf>,
    /// Last cwd the shell reported (hook shells) or was seen at.
    cwd: PathBuf,
    /// The directory panels and subshell last agreed on; whoever moved
    /// away from it since is the one to sync from.
    pub agreed: PathBuf,
    /// A prompt message arrived since the last feed (hook shells).
    prompt_seen: bool,
    /// The shell reached a prompt at least once - distinguishes "still
    /// starting up" (worth waiting for) from "busy with a command".
    ever_ready: bool,
    /// Since when the shell has gone without drawing a prompt: from its
    /// start, and from each line it was given; `None` at a prompt.
    unprompted_since: Option<Instant>,
    /// When this shell was started, and how many before it died of
    /// starting, one after another.
    born: Instant,
    quick_deaths: u32,
    /// [`SILENT_AFTER`], shorter in the tests.
    silent_after: Duration,
    /// No terminal behind it (the window): it gets a terminal identity
    /// of its own, kept across a respawn.
    headless: bool,
    /// The script the last multi-line command was sourced from.
    script: Option<PathBuf>,
    last_output: Instant,
    /// Since when every [`Subshell::pump`] has found the shell holding
    /// its own terminal; `None` while a program has it.
    in_front_since: Option<Instant>,
    fed_at: Option<Instant>,
    /// Output collected while the subshell screen is hidden.
    buf: Vec<u8>,
    /// Partial hook message (a cwd line split across reads).
    pipe_acc: Vec<u8>,
    /// Tail of the previous chunk, for query patterns split across reads.
    carry: Vec<u8>,
    /// What the shell has printed since its last line break: at a
    /// prompt, the prompt itself.
    line: Vec<u8>,
    /// One-shot status-line note (respawn and the like).
    pub note: Option<String>,
    /// The shell died and could not be respawned; fall back to plain exec.
    pub failed: bool,
    size: (u16, u16),
}

impl Subshell {
    /// Spawn `$SHELL` on a fresh pty in `dir`. Any failure here means
    /// "no subshell this session" - the caller falls back to plain exec.
    pub fn spawn(dir: &Path, cols: u16, rows: u16) -> Result<Subshell> {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string());
        Subshell::spawn_shell(&shell, dir, cols, rows)
    }

    /// ...for a front end with no terminal behind the pty, the window:
    /// see [`Subshell::headless_env`].
    pub fn spawn_headless(dir: &Path, cols: u16, rows: u16) -> Result<Subshell> {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string());
        Subshell::spawn_as(&shell, dir, cols, rows, true)
    }

    /// The variables a headless shell gets and loses. Started from a
    /// desktop, TERM is not set at all, and less and vim complain; from
    /// a terminal, its own TERM and identity leak in - `xterm-kitty`,
    /// `TERM_PROGRAM=iTerm.app` - and programs talk to a terminal that
    /// is not there. The window's parser is a VT100 with 256 colours.
    const HEADLESS_TERM: &'static str = "xterm-256color";
    const OUTER_IDENTITY: &'static [&'static str] = &[
        "TERM_PROGRAM",
        "TERM_PROGRAM_VERSION",
        "COLORTERM",
        "KITTY_WINDOW_ID",
        "KITTY_PID",
        "KITTY_LISTEN_ON",
        "WEZTERM_PANE",
        "WEZTERM_EXECUTABLE",
        "ITERM_SESSION_ID",
        "VTE_VERSION",
        "WT_SESSION",
        "ALACRITTY_WINDOW_ID",
        "KONSOLE_VERSION",
        "GHOSTTY_RESOURCES_DIR",
    ];

    fn headless_env(command: &mut Command) {
        command.env("TERM", Subshell::HEADLESS_TERM);
        for name in Subshell::OUTER_IDENTITY {
            command.env_remove(name);
        }
    }

    fn spawn_shell(shell: &str, dir: &Path, cols: u16, rows: u16) -> Result<Subshell> {
        Subshell::spawn_as(shell, dir, cols, rows, false)
    }

    fn spawn_as(shell: &str, dir: &Path, cols: u16, rows: u16, headless: bool) -> Result<Subshell> {
        // a 0×0 terminal (size not yet negotiated) breaks readline
        let (cols, rows) = if cols == 0 || rows == 0 {
            (80, 24)
        } else {
            (cols, rows)
        };
        let kind = Kind::of(shell);
        let (rcdir, mut command) = build_command(shell, kind)?;
        let (master, slave) = open_pty(cols, rows)?;
        let (pipe_r, pipe_w) = control_pipe()?;

        command.current_dir(dir).env("RCMD_SUBSHELL", "1");
        if headless {
            Subshell::headless_env(&mut command);
        }
        // ...and where to reach the panels from in there: `rcmd
        // --remote` needs no argument when it is told which instance
        if let Ok(socket) = crate::remote::socket_path() {
            command.env("RCMD_SOCKET", socket);
        }
        let slave: std::fs::File = slave.into();
        command
            .stdin(slave.try_clone().context("dup pty slave")?)
            .stdout(slave.try_clone().context("dup pty slave")?)
            .stderr(slave);
        let ctl = pipe_w.as_raw_fd();
        // SAFETY: the closure runs between fork and exec, where only
        // async-signal-safe calls may be made: setsid, ioctl, fcntl and
        // dup2 are, and it allocates nothing
        unsafe {
            command.pre_exec(move || {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::ioctl(0, ioctls::SET_CTTY, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                // hand the hook channel to the shell on a fixed fd;
                // dup2 clears CLOEXEC - except in the equal-fd special
                // case, where it is a no-op and the flag must go by hand
                if ctl == CTL_FD {
                    if libc::fcntl(CTL_FD, libc::F_SETFD, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                } else if libc::dup2(ctl, CTL_FD) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn().with_context(|| format!("spawn {shell}"))?;
        drop(pipe_w);

        let mut sub = Subshell {
            kind,
            shell: shell.to_string(),
            master,
            child,
            pipe_r,
            rcdir,
            cwd: dir.to_path_buf(),
            agreed: dir.to_path_buf(),
            prompt_seen: false,
            unprompted_since: Some(Instant::now()),
            born: Instant::now(),
            quick_deaths: 0,
            silent_after: SILENT_AFTER,
            script: None,
            headless,
            ever_ready: false,
            last_output: Instant::now(),
            in_front_since: None,
            fed_at: None,
            buf: Vec::new(),
            pipe_acc: Vec::new(),
            carry: Vec::new(),
            line: Vec::new(),
            note: None,
            failed: false,
            size: (cols, rows),
        };
        sub.debug(&format!(
            "spawned: master={} pipe_r={} rcdir={:?} size={:?}",
            sub.master.as_raw_fd(),
            sub.pipe_r.as_raw_fd(),
            sub.rcdir,
            sub.size,
        ));
        Ok(sub)
    }

    pub fn master_fd(&self) -> libc::c_int {
        self.master.as_raw_fd()
    }

    pub fn pipe_fd(&self) -> libc::c_int {
        self.pipe_r.as_raw_fd()
    }

    /// Drain the pty and the hook channel; respawn the shell if it
    /// exited. With `visible` false, terminal queries in the output get
    /// answered by the shim (nobody else will).
    pub fn pump(&mut self, visible: bool) {
        if self.failed {
            return;
        }
        if let Ok(Some(_)) = self.child.try_wait() {
            self.debug("child exited - respawning");
            self.respawn();
            return;
        }
        let mut chunk = [0u8; 4096];
        loop {
            // SAFETY: read writes at most `chunk.len()` bytes into it; the
            // fd is the pty master this struct owns
            let n = unsafe {
                libc::read(
                    self.master.as_raw_fd(),
                    chunk.as_mut_ptr().cast(),
                    chunk.len(),
                )
            };
            if n <= 0 {
                break; // EAGAIN, EOF or EIO (exit is caught by try_wait)
            }
            let chunk = &chunk[..n as usize];
            self.last_output = Instant::now();
            if !visible {
                self.answer_queries(chunk);
            }
            self.buf.extend_from_slice(chunk);
            for &byte in chunk {
                match byte {
                    b'\n' | b'\r' => self.line.clear(),
                    _ => self.line.push(byte),
                }
            }
            if self.line.len() > 4096 {
                self.line.drain(..self.line.len() - 1024);
            }
        }
        if self.buf.len() > BUF_CAP {
            let cut = self.buf.len() - BUF_CAP / 2;
            self.buf.drain(..cut);
        }
        loop {
            // SAFETY: as above, on the hook pipe this struct owns
            let n = unsafe {
                libc::read(
                    self.pipe_r.as_raw_fd(),
                    chunk.as_mut_ptr().cast(),
                    chunk.len(),
                )
            };
            if n <= 0 {
                break;
            }
            self.pipe_acc.extend_from_slice(&chunk[..n as usize]);
        }
        // each message is the directory and a NUL: a newline is a byte
        // a directory's name may hold (PLAN11 D2.16)
        while let Some(pos) = self.pipe_acc.iter().position(|&b| b == 0) {
            let line: Vec<u8> = self.pipe_acc.drain(..=pos).collect();
            let line = &line[..line.len() - 1];
            if !line.is_empty() {
                self.cwd = PathBuf::from(std::ffi::OsStr::from_bytes(line));
            }
            self.prompt_seen = true;
            self.unprompted_since = None;
            self.debug("prompt message");
        }
        if self.fg_is_shell() {
            self.in_front_since.get_or_insert_with(Instant::now);
        } else {
            self.in_front_since = None;
        }
        if !self.ever_ready && self.ready() {
            self.ever_ready = true;
        }
    }

    /// Still waiting for the shell's very first prompt (slow rc files,
    /// compinit, …)? Worth waiting for, unlike a running command.
    pub fn starting(&self) -> bool {
        !self.ever_ready && !self.failed
    }

    /// The buffered output (screen bytes) collected since the last take.
    pub fn take_output(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.buf)
    }

    /// Is the shell sitting at its prompt, safe to inject into?
    pub fn ready(&self) -> bool {
        if self.failed {
            return false;
        }
        match self.kind {
            Kind::Plain => {
                // in front for a while, not only now: between two
                // commands of one line it is in front for a moment
                self.fg_is_shell()
                    && self.in_front_since.is_some_and(|t| t.elapsed() >= QUIET)
                    && self.last_output.elapsed() >= QUIET
                    && self.fed_at.is_none_or(|t| t.elapsed() >= FED_GUARD)
            }
            // the hook says a prompt was drawn; the terminal says whether
            // the shell still has it, or a program started since does -
            // a nested shell, ssh, sudo -s, an editor
            _ => self.prompt_seen && self.fg_is_shell(),
        }
    }

    /// A hook shell that holds its own terminal and has drawn no prompt
    /// for [`SILENT_AFTER`]: its hook is gone - `exec tmux` or `exec
    /// fish` in an rc file, `exec zsh` typed - and every command would
    /// wait for a prompt message that never comes. (A plain sh has no
    /// hook to lose.)
    pub fn silent(&self) -> bool {
        self.kind != Kind::Plain
            && !self.failed
            && self.fg_is_shell()
            && self
                .unprompted_since
                .is_some_and(|t| t.elapsed() > self.silent_after)
    }

    /// Stop using this shell: commands run one-shot from here on, and
    /// the status line says why.
    pub fn give_up(&mut self, why: &str) {
        self.failed = true;
        self.note = Some(format!(" {why} - commands now run one at a time "));
        self.debug(&format!("given up: {why}"));
    }

    /// The pty's size, columns and rows.
    pub fn size(&self) -> (u16, u16) {
        self.size
    }

    /// Whether quitting would take something with it: a program the
    /// shell started holds its terminal (`make` left running behind
    /// Ctrl+O, an editor, ssh), or the shell has children of its own
    /// still running (`cmd &`). The hangup at quit ends both, so quit
    /// asks first, as mc does. Background jobs are seen where `/proc`
    /// lists a process's children (Linux); elsewhere only the first.
    pub fn active(&self) -> bool {
        if self.failed || !self.ever_ready {
            return false;
        }
        !self.fg_is_shell() || has_children(self.child.id())
    }

    /// The shell's own prompt, as it drew it, while it sits at one: what
    /// mc puts in front of the command line. Colours and cursor moves
    /// are taken out; `None` when the shell is busy or said nothing.
    pub fn prompt(&self) -> Option<String> {
        if !self.ready() {
            return None;
        }
        let text = strip_escapes(&self.line);
        (!text.trim().is_empty()).then_some(text)
    }

    /// Last known working directory of the shell.
    pub fn cwd(&mut self) -> PathBuf {
        if self.kind == Kind::Plain
            && let Some(cwd) = plain_cwd(self.child.id())
        {
            self.cwd = cwd;
        }
        self.cwd.clone()
    }

    /// Temporary R1 debugging: RCMD_SUBSHELL_LOG=/path appends events.
    pub fn debug(&mut self, event: &str) {
        if let Ok(path) = std::env::var("RCMD_SUBSHELL_LOG")
            && let Ok(mut f) = std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(path)
        {
            use std::io::Write as _;
            let _ = writeln!(
                f,
                "[{:?} pid={} ready={} prompt_seen={} cwd={} agreed={}] {event}",
                self.kind,
                self.child.id(),
                self.ready(),
                self.prompt_seen,
                self.cwd.display(),
                self.agreed.display(),
            );
        }
    }

    /// Type a line at the shell's prompt: the line cleared first of
    /// anything the user left half-typed, a leading space
    /// (history-friendly), then the line and Enter.
    ///
    /// ^U alone deletes only what is left of the cursor in bash, zsh's
    /// emacs keys and fish, so ^E goes first to the end of the line. A
    /// plain sh has no line editor - the terminal's own ^U kills the
    /// whole line, and a ^E would be typed into it. vi keys take both as
    /// commands of their own; README says so.
    pub fn feed_line(&mut self, line: &str) {
        self.feed_line_bytes(line.as_bytes());
    }

    /// [`Subshell::feed_line`] for a line that is bytes.
    pub fn feed_line_bytes(&mut self, line: &[u8]) {
        self.prompt_seen = false;
        self.unprompted_since.get_or_insert_with(Instant::now);
        self.fed_at = Some(Instant::now());
        let mut bytes = Vec::with_capacity(line.len() + 4);
        if self.kind != Kind::Plain {
            bytes.push(0x05); // ^E
        }
        bytes.push(0x15); // ^U
        bytes.push(b' ');
        bytes.extend_from_slice(line);
        bytes.push(b'\n');
        self.feed(&bytes);
        self.debug(&format!("feed_line: {}", String::from_utf8_lossy(line)));
    }

    /// Run a command at the shell's prompt. One line is typed in; more
    /// than one would be typeahead - the shell back at a prompt after
    /// the first, which ends the session while the rest runs unseen, and
    /// a line after `vim %f` typed into vim - so they go into a script
    /// in the scratch directory and the shell is given one line that
    /// sources it, as mc does.
    pub fn feed_command(&mut self, cmd: &str) {
        if !cmd.contains('\n') {
            self.feed_line(cmd);
            return;
        }
        if let Some(old) = self.script.take() {
            let _ = std::fs::remove_file(old);
        }
        let written = crate::scratch::create("command.sh").and_then(|(mut file, path)| {
            std::io::Write::write_all(&mut file, format!("{cmd}\n").as_bytes()).map(|()| path)
        });
        match written {
            Ok(path) => {
                let quoted = rcmd_core::shell::quote(&path.to_string_lossy());
                let line = match self.kind {
                    Kind::Fish => format!("source {quoted}"),
                    _ => format!(". {quoted}"),
                };
                self.script = Some(path);
                self.feed_line(&line);
            }
            // no scratch file to be had: the old way, typeahead and all
            Err(_) => self.feed_line(cmd),
        }
    }

    /// Move the shell to `dir`, its name as the bytes it is: a name that
    /// is not UTF-8 is quoted byte for byte, not turned into U+FFFD and
    /// a directory that is not there.
    ///
    /// fish reads its input as UTF-8, so a byte that is not reaches it as
    /// U+FFFD even inside quotes; there such a name is spelled with fish's
    /// `\xHH` escapes, which give the byte itself.
    pub fn feed_cd(&mut self, dir: &Path) {
        use std::os::unix::ffi::OsStrExt as _;
        let name = dir.as_os_str().as_bytes();
        let mut line = b"cd ".to_vec();
        if self.kind == Kind::Fish && std::str::from_utf8(name).is_err() {
            for &b in name {
                match b.is_ascii_alphanumeric() || b"/._-+".contains(&b) {
                    true => line.push(b),
                    false => line.extend_from_slice(format!("\\x{b:02x}").as_bytes()),
                }
            }
        } else {
            line.extend_from_slice(&rcmd_core::shell::quote_bytes(name));
        }
        self.feed_line_bytes(&line);
    }

    /// Raw keyboard passthrough into the shell's pty. An Enter in it
    /// ends whatever line the shell had - perhaps starting a program
    /// that is not the shell, `ssh host` or `vim` typed on the Ctrl+O
    /// screen - so the prompt seen before it no longer counts.
    pub fn feed(&mut self, bytes: &[u8]) {
        if bytes.iter().any(|&b| b == b'\r' || b == b'\n') {
            self.prompt_seen = false;
            self.unprompted_since.get_or_insert_with(Instant::now);
        }
        let deadline = Instant::now() + FEED_DEADLINE;
        let mut off = 0;
        while off < bytes.len() && Instant::now() < deadline {
            // SAFETY: write reads `bytes.len() - off` bytes from the
            // slice's rest; the fd is the pty master this struct owns
            let n = unsafe {
                libc::write(
                    self.master.as_raw_fd(),
                    bytes[off..].as_ptr().cast(),
                    bytes.len() - off,
                )
            };
            if n > 0 {
                off += n as usize;
            } else if std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock {
                std::thread::sleep(Duration::from_millis(5));
            } else {
                break;
            }
        }
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        if (cols, rows) == self.size {
            return;
        }
        self.size = (cols, rows);
        let ws = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: SET_WINSIZE reads one struct winsize, which `ws` is
        unsafe { libc::ioctl(self.master.as_raw_fd(), ioctls::SET_WINSIZE, &ws) };
    }

    /// `exit` (or a crash) killed the shell: start a fresh one in its
    /// last directory, like MC.
    fn respawn(&mut self) {
        // a shell that cannot start (SHELL=/usr/sbin/nologin, an rc that
        // exits) dies as soon as it is up: started again on every tick
        // for ever, unless it is given up after a few
        let deaths = match self.born.elapsed() < QUICK_DEATH {
            true => self.quick_deaths + 1,
            false => 0,
        };
        if deaths >= QUICK_DEATHS {
            self.give_up("the subshell keeps exiting as it starts");
            return;
        }
        let dir = if self.cwd.is_dir() {
            self.cwd.clone()
        } else {
            PathBuf::from("/")
        };
        match Subshell::spawn_as(&self.shell, &dir, self.size.0, self.size.1, self.headless) {
            Ok(fresh) => {
                let old_buf = std::mem::take(&mut self.buf);
                let note = "[rcmd: the subshell exited - respawned]";
                *self = fresh;
                self.quick_deaths = deaths;
                self.buf = old_buf;
                self.buf
                    .extend_from_slice(format!("\r\n{note}\r\n").as_bytes());
                self.note = Some(" the subshell exited - respawned ".into());
            }
            Err(err) => {
                self.failed = true;
                self.note = Some(format!(" subshell lost ({err}) - using plain exec "));
            }
        }
    }

    /// Foreground process group of the pty == the shell itself?
    fn fg_is_shell(&self) -> bool {
        let mut pgrp: libc::pid_t = 0;
        // SAFETY: GET_PGRP writes one pid_t, which `pgrp` is
        let rc = unsafe { libc::ioctl(self.master.as_raw_fd(), ioctls::GET_PGRP, &raw mut pgrp) };
        rc == 0 && pgrp == self.child.id() as libc::pid_t
    }

    /// Answer the terminal queries a hidden program blocks on. Every
    /// real terminal answers DA1 - programs use it as the "no more
    /// replies coming" fence for capability probing (fish does at
    /// startup) - and DSR/CPR.
    fn answer_queries(&mut self, chunk: &[u8]) {
        let mut data = std::mem::take(&mut self.carry);
        let watermark = data.len();
        data.extend_from_slice(chunk);
        let mut reply = Vec::new();
        for (pat, ans) in [
            (&b"\x1b[c"[..], &b"\x1b[?6c"[..]),
            (b"\x1b[0c", b"\x1b[?6c"),
            (b"\x1b[5n", b"\x1b[0n"),
            (b"\x1b[6n", b"\x1b[1;1R"),
        ] {
            for (i, w) in data.windows(pat.len()).enumerate() {
                // only matches that end in the new bytes; the rest were
                // answered on a previous call
                if w == pat && i + pat.len() > watermark {
                    reply.extend_from_slice(ans);
                }
            }
        }
        if !reply.is_empty() {
            self.feed(&reply);
        }
        let keep = data.len().min(3);
        self.carry = data[data.len() - keep..].to_vec();
    }
}

impl Subshell {
    /// Wait for the shell to end, `grace` at most; whether it has. What
    /// it wrote is read and dropped meanwhile: on macOS a process does
    /// not finish exiting while its terminal holds output nobody has
    /// read, not even killed (PLAN11 D2.19).
    fn reap(&mut self, grace: Duration) -> bool {
        let deadline = Instant::now() + grace;
        loop {
            while Instant::now() < deadline {
                let mut chunk = [0u8; 4096];
                // SAFETY: read writes at most `chunk.len()` bytes into
                // it; the fd is the pty master this struct owns,
                // non-blocking
                let n = unsafe {
                    libc::read(
                        self.master.as_raw_fd(),
                        chunk.as_mut_ptr().cast(),
                        chunk.len(),
                    )
                };
                if n <= 0 {
                    break;
                }
            }
            if matches!(self.child.try_wait(), Ok(Some(_)) | Err(_)) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Subshell {
    fn drop(&mut self) {
        // an already-reaped child means the pid may be recycled - don't
        // signal it (try_wait returns the cached status without waiting)
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            // SAFETY: kill takes any pid; this one is our child, not yet
            // reaped, so not yet another process's
            unsafe { libc::kill(self.child.id() as libc::pid_t, libc::SIGHUP) };
            if !self.reap(HANGUP_GRACE) {
                let _ = self.child.kill();
                // never an open-ended wait: closing the pty, just after
                // this, lets go of whatever still holds the shell
                self.reap(HANGUP_GRACE);
            }
        }
        if let Some(dir) = &self.rcdir {
            let _ = std::fs::remove_dir_all(dir);
        }
        if let Some(script) = &self.script {
            let _ = std::fs::remove_file(script);
        }
    }
}

/// Whether process `pid` has children, by `/proc`'s list of them; never
/// where there is no such list.
fn has_children(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"))
        .is_ok_and(|list| !list.trim().is_empty())
}

/// The shell command line plus any rc scaffolding it needs so that the
/// user's own startup files still run before our prompt hook lands.
fn build_command(shell: &str, kind: Kind) -> Result<(Option<PathBuf>, Command)> {
    let mut command = Command::new(shell);
    let rcdir = match kind {
        Kind::Bash => {
            let dir = rc_dir()?;
            let rc = dir.join("bashrc");
            std::fs::write(
                &rc,
                format!(
                    "[ -r ~/.bashrc ] && . ~/.bashrc\n\
                     __rcmd_cwd() {{ local s=$?; builtin printf '%s\\0' \"$PWD\" >&{CTL_FD}; return $s; }}\n\
                     PROMPT_COMMAND=\"__rcmd_cwd${{PROMPT_COMMAND:+;$PROMPT_COMMAND}}\"\n"
                ),
            )?;
            command.arg("--rcfile").arg(rc);
            Some(dir)
        }
        Kind::Zsh => {
            let dir = rc_dir()?;
            // the user's .zshenv must run in the env phase (before
            // /etc/zsh/zshrc - skip_global_compinit and friends), with
            // ZDOTDIR restored afterwards so the rc phase finds our stub
            std::fs::write(
                dir.join(".zshenv"),
                "_rcmd_zdotdir=\"$ZDOTDIR\"; ZDOTDIR=\"$HOME\"\n\
                 [[ -r ~/.zshenv ]] && source ~/.zshenv\n\
                 ZDOTDIR=\"$_rcmd_zdotdir\"; unset _rcmd_zdotdir\n",
            )?;
            std::fs::write(
                dir.join(".zshrc"),
                format!(
                    "ZDOTDIR=\"$HOME\"\n\
                     [[ -r ~/.zshrc ]] && source ~/.zshrc\n\
                     __rcmd_cwd() {{ local s=$?; builtin printf '%s\\0' \"$PWD\" >&{CTL_FD}; return $s; }}\n\
                     precmd_functions+=(__rcmd_cwd)\n"
                ),
            )?;
            command.env("ZDOTDIR", &dir);
            Some(dir)
        }
        Kind::Fish => {
            // `>&27` names the fd itself: macOS has no /proc to reach it
            // through, and fish takes any fd number (PLAN11 D2.2)
            command.arg("-C").arg(format!(
                "function __rcmd_cwd --on-event fish_prompt; \
                 builtin printf '%s\\0' $PWD >&{CTL_FD}; end"
            ));
            None
        }
        Kind::Plain => None,
    };
    Ok((rcdir, command))
}

/// Inside the private scratch directory: the rc files are code the
/// shell runs, so they must not sit where someone else could have put
/// a directory of their own first. Each shell has one to itself, as
/// closing the shell removes it.
fn rc_dir() -> Result<PathBuf> {
    Ok(tempfile::Builder::new()
        .prefix("subshell-")
        .tempdir_in(crate::scratch::dir()?)?
        .keep())
}

fn open_pty(cols: u16, rows: u16) -> Result<(OwnedFd, OwnedFd)> {
    // mut: macOS's openpty takes the termios and the size as *mut,
    // glibc's as *const, which a *mut is too
    let mut ws = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let (mut master, mut slave) = (0, 0);
    // SAFETY: openpty writes two fds and reads one winsize, all ours;
    // the null name buffer and termios are allowed
    let rc = unsafe {
        libc::openpty(
            &raw mut master,
            &raw mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &raw mut ws,
        )
    };
    if rc != 0 {
        bail!("openpty: {}", std::io::Error::last_os_error());
    }
    // SAFETY: openpty succeeded, so both are open fds nothing else owns
    let (master, slave) = unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
    set_nonblocking(&master)?;
    // don't leak the pty into the shell or F5/F6 job children (the
    // shell's stdio comes from dup2, which clears the flag)
    set_cloexec(&master)?;
    set_cloexec(&slave)?;
    Ok((master, slave))
}

/// Where a shell with no prompt hook (sh, dash) has got to - the only
/// way to know is to ask the kernel about the process. Linux reads the
/// symlink in `/proc`; macOS has no `/proc` and answers the same
/// question through `proc_pidinfo`. Anywhere else the cwd simply stops
/// following, which is what it did before either of these existed.
fn plain_cwd(pid: u32) -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStringExt as _;
        // SAFETY: a plain C struct of integers and char arrays; all
        // zeroes is a value
        let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
        // SAFETY: proc_pidinfo writes at most `size` bytes into `info`,
        // which is that size
        let got = unsafe {
            libc::proc_pidinfo(
                pid as libc::c_int,
                libc::PROC_PIDVNODEPATHINFO,
                0,
                (&raw mut info).cast::<libc::c_void>(),
                size,
            )
        };
        if got != size {
            return None;
        }
        // vip_path is a fixed buffer holding a NUL-terminated path
        let bytes: Vec<u8> = info
            .pvi_cdir
            .vip_path
            .iter()
            .flatten()
            .map(|&c| c as u8)
            .take_while(|&c| c != 0)
            .collect();
        (!bytes.is_empty()).then(|| PathBuf::from(std::ffi::OsString::from_vec(bytes)))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        None
    }
}

/// The hook channel: both ends close-on-exec (std's pipe sets it, with
/// pipe2 where there is one), the read end nonblocking.
fn control_pipe() -> Result<(OwnedFd, OwnedFd)> {
    let (r, w) = std::io::pipe().context("pipe")?;
    let (r, w) = (OwnedFd::from(r), OwnedFd::from(w));
    set_nonblocking(&r)?;
    Ok((r, w))
}

fn set_nonblocking(fd: &OwnedFd) -> Result<()> {
    // SAFETY: fcntl's F_GETFL and F_SETFL take and give an int, on an fd
    // `fd` keeps open
    let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) };
    if flags < 0 {
        bail!("fcntl: {}", std::io::Error::last_os_error());
    }
    // SAFETY: as above
    if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        bail!("fcntl: {}", std::io::Error::last_os_error());
    }
    Ok(())
}

fn set_cloexec(fd: &OwnedFd) -> Result<()> {
    // SAFETY: F_SETFD takes an int, on an fd `fd` keeps open
    if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
        bail!("fcntl: {}", std::io::Error::last_os_error());
    }
    Ok(())
}

/// Debug label for the status line / tests.
impl std::fmt::Debug for Subshell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Subshell({}, {:?})", self.shell, self.kind)
    }
}

/// Terminal output with its escape sequences taken out: CSI (colours,
/// cursor moves), OSC (titles, hyperlinks) and the two-byte ones, and
/// every other control character.
fn strip_escapes(bytes: &[u8]) -> String {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            0x1b => match bytes.get(i + 1) {
                Some(b'[') => {
                    i += 2;
                    while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                        i += 1;
                    }
                    i += 1;
                }
                Some(b']') => {
                    i += 2;
                    while i < bytes.len() && bytes[i] != 0x07 {
                        if bytes[i] == 0x1b && bytes.get(i + 1) == Some(&b'\\') {
                            i += 1;
                            break;
                        }
                        i += 1;
                    }
                    i += 1;
                }
                _ => i += 2,
            },
            byte if byte < 0x20 || byte == 0x7f => i += 1,
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait_until(
        sub: &mut Subshell,
        visible: bool,
        secs: u64,
        mut done: impl FnMut(&mut Subshell) -> bool,
    ) -> bool {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < deadline {
            sub.pump(visible);
            if done(sub) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        false
    }

    fn spawn_with(shell: &str, dir: &Path) -> Option<Subshell> {
        let Some(path) = which(shell) else {
            eprintln!("skipping: no {shell} on this machine");
            return None;
        };
        Some(Subshell::spawn_shell(&path, dir, 80, 24).expect("spawn subshell"))
    }

    fn which(name: &str) -> Option<String> {
        let path = std::env::var("PATH").ok()?;
        path.split(':')
            .map(|d| format!("{d}/{name}"))
            .find(|p| std::fs::metadata(p).is_ok())
    }

    #[test]
    fn kind_detection() {
        assert_eq!(Kind::of("/usr/bin/bash"), Kind::Bash);
        assert_eq!(Kind::of("/bin/zsh"), Kind::Zsh);
        assert_eq!(Kind::of("/usr/bin/fish"), Kind::Fish);
        assert_eq!(Kind::of("/bin/sh"), Kind::Plain);
        assert_eq!(Kind::of("/bin/dash"), Kind::Plain);
        assert_eq!(Kind::of(""), Kind::Plain);
    }

    #[test]
    fn plain_shell_prompt_and_cwd() {
        let tmp = tempfile::tempdir().unwrap();
        let Some(mut sub) = spawn_with("sh", tmp.path()) else {
            return;
        };
        assert!(
            wait_until(&mut sub, false, 10, |s| s.ready()),
            "sh never became ready"
        );
        sub.feed_line("cd /");
        assert!(
            wait_until(&mut sub, false, 10, |s| s.ready()
                && s.cwd() == Path::new("/")),
            "sh cwd did not follow cd, cwd={:?}",
            sub.cwd()
        );
    }

    #[test]
    fn bash_hook_reports_cwd() {
        let tmp = tempfile::tempdir().unwrap();
        let Some(mut sub) = spawn_with("bash", tmp.path()) else {
            return;
        };
        assert!(
            wait_until(&mut sub, false, 10, |s| s.ready()),
            "no prompt message from bash"
        );
        assert_eq!(
            sub.cwd().canonicalize().unwrap(),
            tmp.path().canonicalize().unwrap()
        );
        sub.feed_line("cd /");
        assert!(
            wait_until(&mut sub, false, 10, |s| s.ready()
                && s.cwd() == Path::new("/")),
            "bash cwd did not follow cd, cwd={:?}",
            sub.cwd()
        );
    }

    /// The hook ran first in PROMPT_COMMAND, so whatever the user's own
    /// prompt (starship, bash-preexec, vte.sh, liquidprompt) runs after
    /// it saw the hook's status, always 0, not the command's. The hook
    /// hands `$?` back as it found it (PLAN11 D2.3).
    #[test]
    fn bash_prompt_commands_see_the_commands_status() {
        let tmp = tempfile::tempdir().unwrap();
        let Some(mut sub) = spawn_with("bash", tmp.path()) else {
            return;
        };
        assert!(wait_until(&mut sub, false, 10, |s| s.ready()));
        let seen = tmp.path().join("seen");
        sub.feed_line(&format!(
            "PROMPT_COMMAND=\"$PROMPT_COMMAND;echo rc=\\$? >> {}\"",
            seen.display()
        ));
        assert!(wait_until(&mut sub, false, 10, |s| s.ready()));
        sub.feed_line("false");
        assert!(wait_until(&mut sub, false, 10, |s| s.ready()));
        let text = std::fs::read_to_string(&seen).unwrap_or_default();
        assert_eq!(text.lines().last(), Some("rc=1"), "{text:?}");
    }

    /// The fed line began with ^U, which in bash, zsh's emacs keys and
    /// fish deletes only what is left of the cursor: a word half-typed
    /// to the right of it on the Ctrl+O screen was appended to the
    /// command - `touch made` became `touch madeXYZ`, `rm -f old`
    /// `rm -f oldimportant` (PLAN11 D2.5).
    #[test]
    fn a_fed_line_clears_what_is_right_of_the_cursor() {
        for shell in ["bash", "fish"] {
            let tmp = tempfile::tempdir().unwrap();
            let Some(mut sub) = spawn_with(shell, tmp.path()) else {
                continue;
            };
            assert!(wait_until(&mut sub, false, 20, |s| s.ready()), "{shell}");
            sub.feed(b"XYZ\x1b[D\x1b[D\x1b[D");
            std::thread::sleep(Duration::from_millis(300));
            sub.feed_line("touch made");
            assert!(wait_until(&mut sub, false, 10, |s| s.ready()), "{shell}");
            let names: Vec<_> = std::fs::read_dir(tmp.path())
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            assert_eq!(names, ["made"], "{shell}");
        }
    }

    /// Quit hung the shell up whatever it was doing: `make` left behind
    /// Ctrl+O, a `cmd &` job, went with it unasked. The shell says when
    /// it is not free to go (PLAN11 D2.7).
    #[test]
    fn a_shell_running_something_is_active() {
        let tmp = tempfile::tempdir().unwrap();
        let Some(mut sub) = spawn_with("bash", tmp.path()) else {
            return;
        };
        assert!(wait_until(&mut sub, false, 10, |s| s.ready()));
        assert!(!sub.active(), "idle at its prompt");
        sub.feed(b"sleep 30\r");
        assert!(
            wait_until(&mut sub, false, 10, |s| s.active()),
            "a program in front"
        );
        sub.feed(b"\x03");
        assert!(wait_until(&mut sub, false, 10, |s| s.ready() && !s.active()));
        if std::path::Path::new("/proc/self/task").is_dir() {
            sub.feed_line("sleep 30 &");
            assert!(wait_until(&mut sub, false, 10, |s| s.ready()));
            assert!(sub.active(), "a job in the background");
            sub.feed_line("kill %1");
            assert!(wait_until(&mut sub, false, 10, |s| s.ready() && !s.active()));
        }
    }

    /// A shell that dies as it starts - SHELL=/usr/sbin/nologin, an rc
    /// that exits - was started again on every tick, for ever. After a
    /// few quick deaths it is given up (PLAN11 D2.14).
    #[test]
    fn a_shell_that_keeps_dying_is_given_up() {
        let tmp = tempfile::tempdir().unwrap();
        let Some(mut sub) = spawn_with("false", tmp.path()) else {
            return;
        };
        assert!(
            wait_until(&mut sub, false, 10, |s| s.failed),
            "still respawning"
        );
        assert!(
            sub.note
                .as_deref()
                .unwrap_or_default()
                .contains("keeps exiting")
        );
    }

    /// `exec sh` typed in bash, or `exec tmux` in an rc file: the shell
    /// still holds its terminal but the hook is gone, and every command
    /// waited 30 s for a prompt message and was dropped. Silent that
    /// long, it is given up (PLAN11 D2.6).
    #[test]
    fn a_shell_whose_hook_is_gone_falls_silent() {
        let tmp = tempfile::tempdir().unwrap();
        let Some(mut sub) = spawn_with("bash", tmp.path()) else {
            return;
        };
        sub.silent_after = Duration::from_millis(500);
        assert!(wait_until(&mut sub, false, 10, |s| s.ready()));
        assert!(!sub.silent());
        sub.feed_line("exec sh");
        assert!(
            wait_until(&mut sub, false, 10, |s| s.silent()),
            "never silent"
        );
        assert!(!sub.ready());
    }

    /// A command of several lines was typed in whole: the shell was
    /// back at a prompt after the first line, which ended the session
    /// while the rest ran unseen. It is sourced from a script now, one
    /// prompt for all of it (PLAN11 D2.4).
    #[test]
    fn a_command_of_several_lines_is_one_step() {
        for shell in ["bash", "fish", "sh"] {
            let tmp = tempfile::tempdir().unwrap();
            let Some(mut sub) = spawn_with(shell, tmp.path()) else {
                continue;
            };
            assert!(wait_until(&mut sub, false, 20, |s| s.ready()), "{shell}");
            let done = tmp.path().join("done");
            sub.feed_command(&format!("sleep 1\ntouch {}", done.display()));
            assert!(wait_until(&mut sub, false, 10, |s| s.ready()), "{shell}");
            assert!(done.exists(), "{shell}: ready before the last line ran");
        }
    }

    /// Between two commands of a line a plain shell has its terminal
    /// back for a moment, and after a quiet one that looked like its
    /// prompt: the session ended with the rest still to run (PLAN11
    /// D2.21).
    #[test]
    fn a_plain_shell_between_two_commands_is_busy() {
        let tmp = tempfile::tempdir().unwrap();
        let Some(mut sub) = spawn_with("sh", tmp.path()) else {
            return;
        };
        assert!(wait_until(&mut sub, false, 10, |s| s.ready()));
        let done = tmp.path().join("done");
        sub.feed_line(&format!(
            "{}touch {}",
            "sleep 0.03; ".repeat(30),
            done.display()
        ));
        // looked at without a pause, so that no gap goes unseen
        let deadline = Instant::now() + Duration::from_secs(20);
        while !sub.ready() && Instant::now() < deadline {
            sub.pump(false);
        }
        assert!(sub.ready(), "never back at its prompt");
        assert!(done.exists(), "ready with commands still to run");
    }

    /// The hook ended its message with a newline, so a directory with
    /// one in its name came back as two (and the panel went nowhere);
    /// the cd sync went through to_string_lossy, so one that is not
    /// UTF-8 was a directory that does not exist. Both are bytes now
    /// (PLAN11 D2.16).
    #[test]
    fn a_directory_name_is_bytes_both_ways() {
        use std::os::unix::ffi::OsStrExt as _;
        for shell in ["bash", "fish"] {
            let tmp = tempfile::tempdir().unwrap();
            let Some(mut sub) = spawn_with(shell, tmp.path()) else {
                continue;
            };
            assert!(wait_until(&mut sub, false, 20, |s| s.ready()), "{shell}");
            for name in [&b"two\nlines"[..], b"caf\xe9"] {
                let dir = tmp.path().join(std::ffi::OsStr::from_bytes(name));
                match std::fs::create_dir(&dir) {
                    // APFS (macOS) refuses a name that is not UTF-8
                    Err(e) if e.raw_os_error() == Some(libc::EILSEQ) => continue,
                    r => r.unwrap(),
                }
                let dir = dir.canonicalize().unwrap();
                sub.feed_cd(&dir);
                assert!(
                    wait_until(&mut sub, false, 10, |s| s.ready() && s.cwd() == dir),
                    "{shell}: {:?} came back as {:?}",
                    dir,
                    sub.cwd()
                );
            }
        }
    }

    /// fish's hook wrote through /proc/self/fd/27, and macOS has no
    /// /proc: fish there had no hook, and every command waited for a
    /// prompt message that never came. The fd is named directly
    /// (PLAN11 D2.2); the hook still reports where /proc is.
    #[test]
    fn the_fish_hook_needs_no_proc() {
        let (_, command) = build_command("fish", Kind::Fish).unwrap();
        let args: Vec<String> = command
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(!args.iter().any(|a| a.contains("/proc")), "{args:?}");
        let tmp = tempfile::tempdir().unwrap();
        let Some(mut sub) = spawn_with("fish", tmp.path()) else {
            return;
        };
        assert!(
            wait_until(&mut sub, false, 20, |s| s.ready()),
            "no prompt message"
        );
        assert_eq!(
            sub.cwd().canonicalize().unwrap(),
            tmp.path().canonicalize().unwrap()
        );
    }

    /// The window's shell took TERM from wherever rcmd-egui started:
    /// none from a desktop (less and vim complain), the outer terminal's
    /// from a terminal, with its identity variables, for a parser that
    /// is a VT100. It has a TERM of its own, and keeps it over a
    /// respawn (PLAN11 D2.9).
    #[test]
    fn the_windows_shell_has_a_term_of_its_own() {
        let tmp = tempfile::tempdir().unwrap();
        if spawn_with("bash", tmp.path()).is_none() {
            return;
        }
        let bash = which("bash").unwrap();
        let mut sub = Subshell::spawn_as(&bash, tmp.path(), 80, 24, true).unwrap();
        let seen = tmp.path().join("seen");
        for round in 0..2 {
            assert!(
                wait_until(&mut sub, false, 10, |s| s.ready()),
                "round {round}"
            );
            sub.feed_line(&format!(
                "printf '%s|%s' \"$TERM\" \"${{TERM_PROGRAM-none}}\" > {}",
                seen.display()
            ));
            assert!(wait_until(&mut sub, false, 10, |s| s.ready()));
            assert_eq!(
                std::fs::read_to_string(&seen).unwrap(),
                "xterm-256color|none"
            );
            sub.feed_line("exit"); // the respawned shell is asked again
            std::fs::remove_file(&seen).unwrap();
        }
    }

    /// Closing a shell whose output nobody has read waited for it with
    /// no limit, and on macOS it never finished exiting (PLAN11 D2.19).
    /// Closed on a thread, so a hang is a failure and not a hang.
    #[test]
    fn closing_a_shell_with_unread_output_does_not_hang() {
        for line in [None, Some("exit"), Some("echo unread; exit"), Some("yes")] {
            let tmp = tempfile::tempdir().unwrap();
            let Some(mut sub) = spawn_with("bash", tmp.path()) else {
                return;
            };
            // None: closed as it starts, as the window does with the
            // shell App::new gave it
            if let Some(line) = line {
                assert!(wait_until(&mut sub, false, 10, |s| s.ready()), "{line}");
                sub.feed_line(line);
                std::thread::sleep(Duration::from_millis(200));
            }
            let (closed, done) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                drop(sub);
                let _ = closed.send(());
            });
            assert!(
                done.recv_timeout(Duration::from_secs(10)).is_ok(),
                "still closing after {line:?}"
            );
        }
    }

    /// Every shell's rc file was in one directory, and closing a shell
    /// deleted it: a shell still starting found no rc file, so had no
    /// hook, and never reported a prompt (PLAN11 D2.20).
    #[test]
    fn closing_a_shell_leaves_one_that_is_starting_its_hook() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tempfile::tempdir().unwrap();
        let Some(bash) = which("bash") else {
            return;
        };
        // a bash that is slow to start, so the other is closed first
        let slow = tmp.path().join("bash");
        std::fs::write(&slow, format!("#!/bin/sh\nsleep 1\nexec {bash} \"$@\"\n")).unwrap();
        std::fs::set_permissions(&slow, std::fs::Permissions::from_mode(0o755)).unwrap();
        let other = Subshell::spawn_shell(&bash, tmp.path(), 80, 24).unwrap();
        let mut sub = Subshell::spawn_shell(&slow.to_string_lossy(), tmp.path(), 80, 24).unwrap();
        drop(other);
        assert!(
            wait_until(&mut sub, false, 10, |s| s.ready()),
            "no prompt message: the hook went with the other shell"
        );
    }

    #[test]
    fn bash_busy_then_ready() {
        let tmp = tempfile::tempdir().unwrap();
        let Some(mut sub) = spawn_with("bash", tmp.path()) else {
            return;
        };
        assert!(wait_until(&mut sub, false, 10, |s| s.ready()));
        sub.feed_line("sleep 0.6");
        assert!(!sub.ready(), "feeding must clear readiness");
        assert!(
            wait_until(&mut sub, false, 10, |s| s.ready()),
            "prompt never came back after sleep"
        );
    }

    /// A program started with Enter typed on the Ctrl+O screen has the
    /// shell's terminal, not the shell: nothing may be typed into it as
    /// a command line until the shell is back at a prompt (PLAN11 D1.6).
    #[test]
    fn bash_running_a_program_typed_raw_is_busy() {
        let tmp = tempfile::tempdir().unwrap();
        let Some(mut sub) = spawn_with("bash", tmp.path()) else {
            return;
        };
        assert!(wait_until(&mut sub, false, 10, |s| s.ready()));
        sub.feed(b"cat\r");
        assert!(!sub.ready(), "a raw Enter must clear readiness");
        // cat stays in the foreground: never ready while it runs
        assert!(
            !wait_until(&mut sub, false, 1, |s| s.ready()),
            "ready with cat in the foreground"
        );
        // and a stale prompt message does not make it so either
        sub.prompt_seen = true;
        assert!(
            !sub.ready(),
            "a prompt message outranked the foreground group"
        );
        sub.feed(b"\x04");
        assert!(
            wait_until(&mut sub, false, 10, |s| s.ready()),
            "the prompt never came back after cat"
        );
    }

    #[test]
    fn exit_respawns() {
        let tmp = tempfile::tempdir().unwrap();
        let Some(mut sub) = spawn_with("sh", tmp.path()) else {
            return;
        };
        assert!(wait_until(&mut sub, false, 10, |s| s.ready()));
        let pid = sub.child.id();
        sub.feed_line("exit");
        assert!(
            wait_until(&mut sub, false, 10, |s| s.child.id() != pid),
            "shell was not respawned"
        );
        assert!(!sub.failed);
        assert!(sub.note.take().is_some(), "respawn should leave a note");
        assert!(
            String::from_utf8_lossy(&sub.take_output()).contains("respawned"),
            "respawn note missing from the output screen"
        );
        assert!(
            wait_until(&mut sub, false, 10, |s| s.ready()),
            "respawned shell never became ready"
        );
    }

    #[test]
    fn hidden_da1_query_is_answered() {
        let tmp = tempfile::tempdir().unwrap();
        let Some(mut sub) = spawn_with("sh", tmp.path()) else {
            return;
        };
        assert!(wait_until(&mut sub, false, 10, |s| s.ready()));
        // the shell asks like fish does at startup; the shim's answer
        // lands on the prompt's input line. Linux's sh leaves it to the
        // tty, which echoes "^[[?6c" (ECHOCTL renders the ESC as "^[");
        // macOS's is bash, whose line editor takes "ESC [ ?" for a key
        // and shows only "6c". Neither the typed line nor a prompt
        // holds "6c", so it can only come from the shim.
        sub.feed_line("printf 'Q\\033[cQ'");
        assert!(
            wait_until(&mut sub, false, 10, |s| s
                .buf
                .windows(2)
                .any(|w| w == b"6c")),
            "DA1 was never answered: {:?}",
            String::from_utf8_lossy(&sub.take_output())
        );
    }

    #[test]
    fn fish_reaches_its_next_prompt_only_because_the_shim_answers() {
        // fish 4 sends DA1 before every prompt, not only the first one,
        // and waits for the reply. A front end with no terminal behind
        // the shell - the window - pumps with `visible` false for the
        // whole session so that the shim keeps answering; this is the
        // half of that contract the shim owes.
        let tmp = tempfile::tempdir().unwrap();
        let Some(mut sub) = spawn_with("fish", tmp.path()) else {
            return;
        };
        assert!(wait_until(&mut sub, false, 20, |s| s.ready()));
        sub.feed_line("echo marker-$fish_pid");
        assert!(
            wait_until(&mut sub, false, 10, |s| s.ready()),
            "fish never came back to a prompt: {:?}",
            String::from_utf8_lossy(&sub.take_output())
        );
        let out = String::from_utf8_lossy(&sub.take_output()).into_owned();
        assert!(
            out.contains("marker-"),
            "the command's output is not there: {out:?}"
        );
    }
}

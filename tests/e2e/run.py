#!/usr/bin/env python3
"""End-to-end tests: drive the real rcmd binary in a pseudo-terminal.

Usage:  python3 tests/e2e/run.py [-j N] [path-to-rcmd-binary] [NAME...]
        (the binary defaults to target/debug/rcmd under the repo root;
        an argument with a / in it, or naming a file, is the binary)

NAME...: only the tests with one of those words in their name
(test_sftp, or just sftp); all of them without any.

-j N: N tests at once, each in a process of its own (the CPU count by
default; they mostly wait on a screen). -j 1 runs them one after
another in this process, as the suite always did.

Each test runs in a fresh tempdir with an isolated $HOME, so the user's
real config is never touched. Exits non-zero if any check fails.
"""
import base64
import fcntl
import hashlib
import gzip
import io
import os
import pty
import re
import resource
import select
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tarfile
import tempfile
import termios
import time
import zipfile

REPO = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))


def parse_args(argv):
    """(binary, jobs, name words, --one test) from the command line."""
    binary, jobs, words, one = None, os.cpu_count() or 1, [], None
    it = iter(argv)
    for arg in it:
        if arg in ("-j", "--jobs"):
            jobs = int(next(it))
        elif arg.startswith("-j"):
            jobs = int(arg[2:])
        elif arg == "--one":              # the child half of -j
            one = next(it)
        elif binary is None and (os.sep in arg or os.path.isfile(arg)):
            binary = arg
        else:
            words.append(arg)
    # absolute: the child rcmd starts in the test's own directory
    binary = os.path.abspath(binary or os.path.join(REPO, "target/debug/rcmd"))
    return binary, max(jobs, 1), words, one


BIN, JOBS, WORDS, ONE = parse_args(sys.argv[1:])

COLS, ROWS = 120, 30
FAILURES = []
# (seconds, test name) per test, reported at the end
TIMINGS = []

# generous waits: CI runners are slow. They are upper bounds, not the
# cost of every keypress - see Session.drain.
STEP = float(os.environ.get("RCMD_E2E_STEP", "0.5"))
# How long the pty must stay quiet before a wait is over. Measured on
# the suite: rcmd answers a key in ~17 ms and, while it is doing
# something, repaints every ~65 ms - so this sits at about twice the
# gap between two frames of one answer, and an idle rcmd (which now
# repaints once every two seconds, not twenty times a second) is silent
# long before it.
SETTLE = float(os.environ.get("RCMD_E2E_SETTLE", "0.12"))
# The longest a new Session waits for its first frame (see __init__).
STARTUP = 10

# RCMD_E2E_SUBSHELL=1 runs the whole suite with the persistent subshell
# on (commands run inside it, no "Press Enter" pause); default is off.
SUBSHELL = os.environ.get("RCMD_E2E_SUBSHELL", "0") == "1"
# With the subshell on, running a command hands the terminal to a shell
# and takes it back again. That handover goes quiet in the middle - the
# shell is starting, rcmd is waiting - so the window has to be wider
# than the gap between two frames of a redraw.
if SUBSHELL and "RCMD_E2E_SETTLE" not in os.environ:
    SETTLE = 0.25

# Terminal queries a shell may block on (fish probes at every prompt);
# a real terminal answers these, so the harness must too.
QUERY = re.compile(rb"\x1b\[0?c|\x1b\[([56])n|(\x1b\[\?u)")

# A run of the whole suite in one process that has not finished in this
# long is stuck (the scale test is slow); under -j each test has
# TEST_TIMEOUT instead.
SUITE_TIMEOUT = 1200
TEST_TIMEOUT = 300


class Session:
    def __init__(self, cwd, home, args=(), shell="/bin/sh", subshell=None, argv0=None,
                 exec_argv=None, env=None, kitty=False, fsize=None):
        self.buf = b""
        self.eof = False      # the pty's other end has closed
        # answer the kitty keyboard query as kitty does, or not at all
        self.kitty = kitty
        want = SUBSHELL if subshell is None else subshell
        cfg = os.path.join(home, ".config", "rcmd", "config.toml")
        os.makedirs(os.path.dirname(cfg), exist_ok=True)
        line = "subshell = %s\n" % ("true" if want else "false")
        if os.path.exists(cfg):
            text = open(cfg).read()
            if "subshell" not in text:
                # prepend: the flag must come before any [[table]]
                open(cfg, "w").write(line + text)
        else:
            open(cfg, "w").write(line)
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            # the child only ever becomes rcmd: if it cannot, it says so
            # and dies here, rather than carry on as a second copy of the
            # suite that forks more of itself for every test after
            try:
                if fsize is not None:
                    # a disk that fills at `fsize` bytes into any file:
                    # past it a write fails (EFBIG) instead of the
                    # signal that would kill rcmd
                    signal.signal(signal.SIGXFSZ, signal.SIG_IGN)
                    resource.setrlimit(resource.RLIMIT_FSIZE, (fsize, fsize))
                self.become(cwd, home, shell, env, exec_argv, argv0, args)
            except BaseException as err:
                os.write(2, f"e2e: cannot start {BIN}: {err}\n".encode())
            os._exit(127)
        fcntl.ioctl(self.fd, termios.TIOCSWINSZ, struct.pack("HHHH", ROWS, COLS, 0, 0))
        os.kill(self.pid, signal.SIGWINCH)
        self.drain(STEP * 2)
        # The terminal setup arrives before the first frame, and a debug
        # build on a loaded machine (the suite at -j N) can go quiet
        # between them for longer than the settle: the test would then
        # look at a blank screen. Wait for something drawn, or for the
        # program to end.
        deadline = time.time() + STARTUP
        while not self.eof and not self.screen().strip() and time.time() < deadline:
            self.drain(STEP)

    def become(self, cwd, home, shell, env, exec_argv, argv0, args):
        """In the forked child: the sandbox's environment, then rcmd."""
        os.chdir(cwd)
        os.environ["HOME"] = home
        os.environ.pop("XDG_CONFIG_HOME", None)
        os.environ.pop("XDG_STATE_HOME", None)  # state.toml stays in $HOME
        os.environ.pop("XDG_DATA_HOME", None)   # F8's trash stays in $HOME
        # ...and the remote-control socket in the sandbox, so a test
        # never reaches a real rcmd of the user's
        os.environ["XDG_RUNTIME_DIR"] = home
        os.environ.pop("SSH_AUTH_SOCK", None)  # keep sftp auth deterministic
        # no desktop: a test must neither read the user's clipboard
        # nor overwrite it (the editor shares it through wl-copy /
        # xclip when there is one), and a test that wants a display
        # asks for one through `env`
        os.environ.pop("DISPLAY", None)
        os.environ.pop("WAYLAND_DISPLAY", None)
        os.environ["SHELL"] = shell
        os.environ["TERM"] = "xterm-256color"
        # the binary under test is what `rcmd` means in here - the
        # shipped wrappers call it by name
        os.environ["PATH"] = os.path.dirname(BIN) + ":" + os.environ.get("PATH", "")
        os.environ.update(env or {})
        if exec_argv:                     # a shell that will run rcmd itself
            os.execv(exec_argv[0], exec_argv)
        # argv[0] is what picks rcedit/rcview/rcdiff apart from rcmd
        os.execv(BIN, [argv0 or BIN, *args])

    def drain(self, timeout, settle=None):
        """Read the pty until it has been quiet for `settle` seconds,
        or until `timeout` runs out - whichever comes first. `timeout`
        is still the upper bound, so nothing waits longer than it used
        to; a redraw that has already landed just stops costing the
        rest of it.

        The quiet only counts once something has arrived: a key whose
        answer takes a moment (a debounced reload, the Esc timeout, a
        command that has to run first) must not be read as "nothing is
        coming". `settle=0` waits the whole timeout, which is what the
        checks that are waiting for the clock rather than for the
        screen need.
        """
        settle = SETTLE if settle is None else settle
        end = time.time() + timeout
        quiet_since = None
        while time.time() < end:
            r, _, _ = select.select([self.fd], [], [], 0.02)
            if r:
                try:
                    chunk = os.read(self.fd, 65536)
                except OSError:
                    self.eof = True
                    return
                self.buf += chunk
                quiet_since = time.time()
                for m in QUERY.finditer(chunk):  # act like a real terminal
                    if m.group(2):
                        if self.kitty:
                            os.write(self.fd, b"\x1b[?0u")
                    elif m.group(1) == b"6":
                        os.write(self.fd, b"\x1b[1;1R")
                    elif m.group(1) == b"5":
                        os.write(self.fd, b"\x1b[0n")
                    else:
                        os.write(self.fd, b"\x1b[?6c")
            elif settle and quiet_since and time.time() - quiet_since >= settle:
                return

    def send(self, keys, wait=None, settle=None):
        os.write(self.fd, keys)
        self.drain(wait if wait is not None else STEP, settle)

    def keys(self, *presses, wait=None, settle=None):
        """Several keys with one wait at the end. Nothing looks at the
        screen between them, so there is nothing to wait for until the
        last one - and one wait costs one settle rather than six.

        Not for a lone Esc: whether Esc and the key after it are two
        keystrokes or one Alt+key depends on the gap between them, so
        those stay separate sends.
        """
        for press in presses:
            os.write(self.fd, press)
        self.drain(wait if wait is not None else STEP, settle)

    def quit(self):
        self.send(b"\x1b[21~", wait=STEP * 2)  # F10
        try:
            os.waitpid(self.pid, 0)
        except ChildProcessError:
            pass
        # forkpty masters are inheritable: close, or they pile up in
        # every later child (which shifts its fd numbering)
        try:
            os.close(self.fd)
        except OSError:
            pass

    def screen(self):
        grid = [[" "] * COLS for _ in range(ROWS)]
        row = col = 0
        text = self.buf.decode("utf-8", "replace")
        i = 0
        while i < len(text):
            ch = text[i]
            if ch == "\x1b":
                m = re.match(r"\x1b\[(\d+);(\d+)H", text[i:])
                if m:
                    row, col = int(m.group(1)) - 1, int(m.group(2)) - 1
                    i += m.end()
                    continue
                # OSC (a window title, a hyperlink) runs to BEL or ST: its
                # text is for the terminal, not for the screen
                m = re.match(r"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)", text[i:])
                if m:
                    i += m.end()
                    continue
                m = re.match(r"\x1b\[[0-9;?]*[a-zA-Z]|\x1b[()][A-Z0-9]|\x1b.", text[i:])
                i += m.end() if m else 1
                continue
            if ch == "\r":
                col = 0
            elif ch == "\n":
                row = min(row + 1, ROWS - 1)
            elif ch >= " ":
                if 0 <= row < ROWS and 0 <= col < COLS:
                    grid[row][col] = ch
                col += 1
            i += 1
        return "\n".join("".join(r).rstrip() for r in grid)


def report_timings():
    """Where the wall clock went. Almost all of it is the harness's own
    waiting - `drain` burns its whole timeout whether or not the redraw
    it is waiting for has already landed - so a slow test here means a
    test that sends many keys, not a slow rcmd."""
    if not TIMINGS:
        return
    total = sum(seconds for seconds, _ in TIMINGS)
    print(f"\n{len(TIMINGS)} tests in {total:.0f}s - slowest:")
    for seconds, name in sorted(TIMINGS, reverse=True)[:10]:
        print(f"  {seconds:6.1f}s  {name}")


def check(name, cond, detail=""):
    tag = "PASS" if cond else "FAIL"
    print(f"{tag} {name}" + (f"  ({detail})" if detail and not cond else ""))
    if not cond:
        FAILURES.append(name)


def sandbox():
    root = tempfile.mkdtemp(prefix="rcmd-e2e-")
    play = os.path.join(root, "play")
    home = os.path.join(root, "home")
    os.makedirs(play)
    os.makedirs(home)
    return root, play, home


# Key escape sequences
F3, F5, F7, F8 = b"\x1b[13~", b"\x1b[15~", b"\x1b[18~", b"\x1b[19~"
ALT_F5 = b"\x1b[15;3~"
SF8 = b"\x1b[19;2~"
DOWN, END, HOME_K, INSERT = b"\x1b[B", b"\x1b[F", b"\x1b[H", b"\x1b[2~"
UP = b"\x1b[A"
RIGHT, LEFT = b"\x1b[C", b"\x1b[D"
BACKSPACE = b"\x7f"


def test_smoke():
    root, play, home = sandbox()
    open(os.path.join(play, "hello.txt"), "w").write("hi\n")
    s = Session(play, home)
    scr = s.screen()
    check("smoke: panels render", "Modify time" in scr and "hello.txt" in scr)
    check("smoke: keybar present", "10Quit" in scr)
    s.quit()
    shutil.rmtree(root)


def test_fileops():
    root, play, home = sandbox()
    for name in ("a.txt", "b.txt"):
        open(os.path.join(play, name), "w").write(name + "\n")
    s = Session(play, home)
    s.send(F7)
    s.send(b"sub\r")                       # mkdir sub
    s.send(END)                            # -> b.txt
    s.send(INSERT + b"\x1b[A" + INSERT)    # mark b.txt, up, mark a.txt
    s.send(F5)
    s.send(b"sub\r", wait=STEP * 3)        # copy both into sub/
    s.keys(
        END,                            # -> b.txt
        SF8,                            # permanent delete
        b"y",
        wait=STEP * 3,
    )
    s.quit()
    check("fileops: mkdir", os.path.isdir(os.path.join(play, "sub")))
    check("fileops: copy", open(os.path.join(play, "sub/a.txt")).read() == "a.txt\n")
    check("fileops: delete", not os.path.exists(os.path.join(play, "b.txt")))
    shutil.rmtree(root)


def test_cmdline():
    root, play, home = sandbox()
    os.makedirs(os.path.join(play, "sub"))
    open(os.path.join(play, "sub", "deep-target.txt"), "w").write("x\n")
    wdfile = os.path.join(root, "lastdir")
    s = Session(play, home, args=("-P", wdfile, play))
    s.keys(
        b"ls sub/de",
        b"\t",            # Tab completes the path
        wait=STEP,
    )
    check("cmdline: tab completion", wait_for(s, "ls sub/deep-target.txt"))
    s.send(b"\x1b", wait=STEP)          # clear the line (Esc Esc: real Esc)
    s.send(b"\x1b", wait=STEP)
    if SUBSHELL:
        # runs inside the subshell; panels return by themselves
        s.send(b"touch made.txt\r", wait=STEP * 4)
    else:
        s.send(b"touch made.txt\r", wait=STEP * 2)   # runs command, then pause
        s.send(b"\r", wait=STEP * 2)                 # return from pause
    s.send(b"cd sub\r")
    s.quit()
    check("cmdline: command ran", os.path.isfile(os.path.join(play, "made.txt")))
    check(
        "cmdline: -P wrote last dir",
        os.path.isfile(wdfile) and open(wdfile).read() == os.path.join(play, "sub"),
    )
    shutil.rmtree(root)


def test_viewer():
    root, play, home = sandbox()
    with open(os.path.join(play, "big.txt"), "w") as f:
        for i in range(200):
            f.write(f"line {i:04}\n")
        f.write("FINDME here\n")
    open(os.path.join(play, "code.rs"), "w").write(
        'fn main() {\n    let greeting = "hello";\n    println!("{greeting}");\n}\n'
    )
    s = Session(play, home)
    s.keys(
        DOWN,                        # -> big.txt
        F3,
        wait=STEP * 2,
    )
    check("viewer: opens", wait_for(s, "line 0000"), s.screen())
    s.keys(
        b"/",
        b"findme\r",  # case-insensitive search
        wait=STEP * 2,
    )
    check("viewer: search", wait_for(s, "FINDME here"))
    # the matched substring is styled on its own: a style change sits
    # between the match and the rest of the line in the raw stream
    check("viewer: match span highlighted",
          re.search(rb"FINDME(?:\x1b\[[0-9;]*m)+ here", s.buf))
    s.send(b"\x1b[14~")                 # F4 hex
    check("viewer: hex", wait_until(s, lambda: re.search(r"00000000  .*\|line", s.screen())))
    s.keys(
        b"\x1b[14~",                 # back to text
        b"f",             # follow mode (R3): tail -f
        wait=STEP,
    )
    # follow mode re-indexes the file before it draws, so this one
    # waits for the screen rather than assuming one keypress of time
    check("viewer: follow tag and jump to end",
          wait_for(s, "[follow]") and "FINDME here" in s.screen(), s.screen())
    with open(os.path.join(play, "big.txt"), "a") as f:
        f.write("APPENDED tail line\n")
    check("viewer: follow picks up appends", wait_for(s, "APPENDED tail line"))
    s.keys(
        b"f",                        # stop following
        b"q",
    )
    # syntax highlighting: a .rs file emits RGB color runs, plain .txt
    # (checked above) never did
    s.send(b"\x13code\r", wait=STEP)    # quick search -> code.rs
    mark = len(s.buf)
    s.send(F3, wait=STEP * 2)
    check("viewer: syntax colors on .rs",
          wait_until(s, lambda: b"[38;2;" in s.buf[mark:] and "greeting" in s.screen()))
    s.send(b"q")
    s.quit()
    shutil.rmtree(root)


def test_archive():
    root, play, home = sandbox()
    os.makedirs(os.path.join(play, "out"))
    src = os.path.join(root, "src")
    os.makedirs(src)
    open(os.path.join(src, "inside.txt"), "w").write("from the archive\n")
    with tarfile.open(os.path.join(play, "b.tar.gz"), "w:gz") as t:
        t.add(os.path.join(src, "inside.txt"), arcname="inside.txt")
    s = Session(play, home, args=(play, os.path.join(play, "out")))
    s.keys(
        DOWN + DOWN,                 # .., out, b.tar.gz -> b.tar.gz
        b"\r",        # enter archive
        wait=STEP * 2,
    )
    check("archive: entered", wait_for(s, "b.tar.gz://"))
    s.send(END)                         # -> inside.txt
    # a tar is writable now: F8 offers to delete rather than refusing.
    # Say no - the rest of this scenario wants the member still there.
    s.send(F8, wait=STEP)
    check("archive: delete offered", wait_for(s, "Delete"))
    s.send(b"n", wait=STEP)
    s.keys(
        F5,
        b"\r",        # extract to out/
        wait=STEP * 3,
    )
    extracted = os.path.join(play, "out/inside.txt")
    check(
        "archive: extracted",
        os.path.isfile(extracted) and open(extracted).read() == "from the archive\n",
    )

    # R4: copy INTO the tar - other panel (out/) holds a new file; F5
    # from there with the tar path as destination rewrites the archive
    open(os.path.join(play, "out", "fresh.txt"), "w").write("packed later\n")
    s.send(b"\t")                       # -> right panel (out/)
    s.send(b"\x12")                     # reload to see fresh.txt
    s.send(b"\x13fresh\r", wait=STEP)   # quick search -> fresh.txt
    s.keys(
        F5,
        b"\x15",                     # clear the prefilled destination
        os.path.join(play, "b.tar.gz").encode() + b"://\r",
        wait=STEP * 4,
    )
    check("archive: packed into tar", wait_for(s, "done -"))
    s.quit()
    with tarfile.open(os.path.join(play, "b.tar.gz")) as t:
        names = t.getnames()
        packed = t.extractfile("fresh.txt").read()
    check("archive: tar holds old and new",
          "inside.txt" in names and packed == b"packed later\n")
    shutil.rmtree(root)


def write_newc(members):
    """A cpio "newc" stream, built by hand so the fixture needs no tool.

    Each member is (name, st_mode, nlink, ino, data).
    """
    out = bytearray()
    for name, mode, nlink, ino, data in list(members) + [("TRAILER!!!", 0, 1, 0, b"")]:
        raw = name.encode() + b"\0"
        out += b"070701"
        for value in (ino, mode, 0, 0, nlink, 1700000000, len(data),
                      3, 4, 0, 0, len(raw), 0):
            out += b"%08X" % value
        out += raw
        out += b"\0" * (-len(out) % 4)
        out += data
        out += b"\0" * (-len(out) % 4)
    return bytes(out)


def test_cpio():
    """cpio archives: browse, view and extract - including a hard link,
    whose own record carries no bytes at all."""
    root, play, home = sandbox()
    os.makedirs(os.path.join(play, "out"))
    stream = write_newc([
        ("sub", 0o040755, 1, 1, b""),
        ("sub/inner.txt", 0o100644, 1, 2, b"deep\n"),
        ("hello.txt", 0o100644, 1, 3, b"from the cpio\n"),
        ("point", 0o120777, 1, 4, b"hello.txt"),
        # the alias comes first and is empty; the bytes ride with real.txt
        ("alias.txt", 0o100644, 2, 9, b""),
        ("real.txt", 0o100644, 2, 9, b"shared bytes\n"),
    ])
    with gzip.open(os.path.join(play, "box.cpio.gz"), "wb") as f:
        f.write(stream)

    s = Session(play, home, args=(play, os.path.join(play, "out")))
    s.send(b"\x13box\r", wait=STEP * 2)   # quick search: Enter goes in
    scr = s.screen()
    check("cpio: entered", "box.cpio.gz://" in scr)
    check("cpio: listing", "hello.txt" in scr and "sub" in scr and "point" in scr)
    s.send(F8, wait=STEP)               # cpio cannot be rewritten
    check("cpio: read-only", wait_for(s, "only .zip and .tar"))
    s.send(b"\x13hello\r", wait=STEP)   # -> hello.txt
    s.send(F3, wait=STEP * 2)
    check("cpio: F3 views member", wait_for(s, "from the cpio"))
    s.send(b"q")
    s.send(b"\x13alias\r", wait=STEP)   # -> alias.txt, the empty record
    s.keys(
        F5,
        b"\r",        # extract into out/
        wait=STEP * 3,
    )
    extracted = os.path.join(play, "out", "alias.txt")
    check("cpio: hard link extracts the shared bytes",
          wait_for(s, "done -") and open(extracted).read() == "shared bytes\n")
    s.quit()
    shutil.rmtree(root)


def test_cmdarchive():
    """rar/7z browsing through external tools (7z family / unrar)."""
    packer = None
    if shutil.which("rar"):
        packer, ext = "rar", "rar"
    elif shutil.which("7za") or shutil.which("7z"):
        packer, ext = (shutil.which("7za") and "7za") or "7z", "7z"
    if packer is None:
        print("SKIP cmdarchive (no rar/7z binary)")
        return
    root, play, home = sandbox()
    os.makedirs(os.path.join(play, "out"))
    src = os.path.join(root, "src")
    os.makedirs(os.path.join(src, "sub"))
    open(os.path.join(src, "hello.txt"), "w").write("packed content\n")
    open(os.path.join(src, "sub", "inner.txt"), "w").write("deep\n")
    box = os.path.join(play, "box." + ext)
    args = ["a", "-idq"] if packer == "rar" else ["a", "-bd"]
    subprocess.run([packer, *args, box, "hello.txt", "sub"],
                   cwd=src, check=True, capture_output=True)

    s = Session(play, home, args=(play, os.path.join(play, "out")))
    s.send(b"\x13box\r", wait=STEP * 3)   # quick search: Enter goes in
    scr = s.screen()
    check("cmdarchive: entered", ("box." + ext + "://") in scr)
    check("cmdarchive: listing", "hello.txt" in scr and "sub" in scr)
    s.send(F8)                          # must refuse
    check("cmdarchive: read-only", wait_for(s, "only .zip and .tar"))
    s.send(b"\x13hello\r", wait=STEP)   # -> hello.txt
    s.send(F3, wait=STEP * 2)
    check("cmdarchive: F3 views member", wait_for(s, "packed content"))
    s.keys(
        b"q",
        F5,
        b"\r",        # extract into out/
        wait=STEP * 3,
    )
    extracted = os.path.join(play, "out", "hello.txt")
    check("cmdarchive: F5 extracts",
          wait_for(s, "done -") and open(extracted).read() == "packed content\n")
    s.quit()
    shutil.rmtree(root)


def write_ar(members):
    """An `ar` archive: an 8-byte magic and a 60-byte header per member,
    each padded to an even offset."""
    out = bytearray(b"!<arch>\n")
    for name, data in members:
        out += ("%-16s%-12d%-6d%-6d%-8s%-10d" % (name, 1700000000, 0, 0, "100644",
                                                 len(data))).encode()
        out += b"\x60\n"
        out += data
        if len(data) % 2:
            out += b"\n"
    return bytes(out)


def write_targz(files):
    """A gzipped tar of (name, mode, bytes) triples, built in memory."""
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:gz") as t:
        for name, mode, data in files:
            info = tarfile.TarInfo(name)
            info.size = len(data)
            info.mode = mode
            info.mtime = 1700000000
            t.addfile(info, io.BytesIO(data))
    return buf.getvalue()


def test_deb():
    """A Debian package browses as one tree: the version stamp, the
    control half and the installed half."""
    root, play, home = sandbox()
    os.makedirs(os.path.join(play, "out"))
    control = write_targz([
        ("./control", 0o644, b"Package: hello\nVersion: 1.0\nArchitecture: all\n"),
        ("./postinst", 0o755, b"#!/bin/sh\nexit 0\n"),
    ])
    data = write_targz([
        ("./usr/share/doc/hello/README", 0o644, b"installed by the package\n"),
    ])
    open(os.path.join(play, "hello_1.0_all.deb"), "wb").write(write_ar([
        ("debian-binary", b"2.0\n"),
        ("control.tar.gz", control),
        ("data.tar.gz", data),
    ]))

    s = Session(play, home, args=(play, os.path.join(play, "out")))
    s.send(b"\x13hello\r", wait=STEP * 2)   # quick search: Enter goes in
    scr = s.screen()
    check("deb: entered", "hello_1.0_all.deb://" in scr)
    check("deb: both halves listed", "CONTROL" in scr and "CONTENTS" in scr)
    check("deb: the version stamp rides along", "debian-binary" in scr)

    # the root lists .., CONTENTS, CONTROL, debian-binary in that order
    s.keys(
        DOWN + DOWN,                 # -> CONTROL
        b"\r",
        wait=STEP * 2,
    )
    scr = s.screen()
    check("deb: control files listed", "control" in scr and "postinst" in scr)
    s.keys(
        DOWN,                        # -> control
        F3,
        wait=STEP * 2,
    )
    check("deb: F3 reads the control file", wait_for(s, "Package: hello"))
    s.send(b"q")

    s.send(BACKSPACE, wait=STEP)        # back to the package root
    s.keys(
        HOME_K + DOWN,               # -> CONTENTS
        b"\r",
        wait=STEP * 2,
    )
    check("deb: the installed tree opens", wait_for(s, "usr"))
    for _ in range(4):                  # usr/ share/ doc/ hello/
        s.send(DOWN)
        s.send(b"\r", wait=STEP)
    s.keys(
        DOWN,                        # -> README
        F5,
        b"\r",
        wait=STEP * 3,
    )
    extracted = os.path.join(play, "out", "README")
    check("deb: F5 extracts an installed file",
          wait_for(s, "done -") and open(extracted).read() == "installed by the package\n")
    s.quit()
    shutil.rmtree(root)


def write_rpm(tags, payload):
    """A package: the lead, a signature header to step over, the header
    that describes it, then the payload. `tags` is {tag: str}."""
    def header(entries):
        index, store = bytearray(), bytearray()
        for tag, value in entries.items():
            at = len(store)
            store += value.encode() + b"\0"
            index += struct.pack(">IIII", tag, 6, at, 1)
        return (b"\x8e\xad\xe8\x01" + b"\0" * 4
                + struct.pack(">II", len(entries), len(store)) + index + store)

    out = bytearray(b"\xed\xab\xee\xdb")
    out += b"\0" * (96 - len(out))
    out += header({1000: "sig"})
    out += b"\0" * (-len(out) % 8)      # the next header is 8-byte aligned
    out += header(tags)
    return bytes(out) + payload


def test_rpm():
    """An RPM package: the tags read as a file, the payload as a tree."""
    root, play, home = sandbox()
    os.makedirs(os.path.join(play, "out"))
    stream = write_newc([
        ("./usr/bin/hello", 0o100755, 1, 1, b"#!/bin/sh\necho hi\n"),
        ("./usr/share/doc/hello/README", 0o100644, 1, 2, b"shipped by the rpm\n"),
    ])
    open(os.path.join(play, "hello-1.0-3.noarch.rpm"), "wb").write(write_rpm({
        1000: "hello", 1001: "1.0", 1002: "3", 1004: "a fixture package",
        1022: "noarch", 1124: "cpio", 1125: "gzip",
    }, gzip.compress(stream)))

    s = Session(play, home, args=(play, os.path.join(play, "out")))
    s.send(b"\x13hello\r", wait=STEP * 2)   # quick search: Enter goes in
    scr = s.screen()
    check("rpm: entered", "hello-1.0-3.noarch.rpm://" in scr)
    check("rpm: both halves listed", "CONTROL" in scr and "CONTENTS" in scr)

    s.keys(
        DOWN + DOWN,                 # .., CONTENTS, CONTROL
        b"\r",        # into CONTROL/
        wait=STEP * 2,
    )
    check("rpm: the header is a file", wait_for(s, "header"))
    s.send(DOWN, wait=STEP)                 # the listing arrives on its
    s.send(F3, wait=STEP * 2)               # own thread - let it land
    scr = s.screen()
    check("rpm: F3 reads the header", "Name" in scr and "hello" in scr)
    check("rpm: the summary is there", "a fixture package" in scr)
    s.send(b"q")

    s.send(BACKSPACE, wait=STEP)
    s.keys(
        HOME_K + DOWN,               # -> CONTENTS
        b"\r",
        wait=STEP * 2,
    )
    check("rpm: the payload tree opens", wait_for(s, "usr"))
    s.send(DOWN)
    s.send(b"\r", wait=STEP)            # usr/
    s.send(DOWN)
    s.send(b"\r", wait=STEP)            # bin/
    s.keys(
        DOWN,                        # -> hello
        F5,
        b"\r",
        wait=STEP * 3,
    )
    extracted = os.path.join(play, "out", "hello")
    check("rpm: F5 extracts a payload file",
          wait_for(s, "done -") and open(extracted).read() == "#!/bin/sh\necho hi\n")
    s.quit()
    shutil.rmtree(root)


def test_iso():
    """An ISO 9660 image browses like any other archive - with Rock
    Ridge names, since a disc authored on Unix carries them."""
    tool = None
    for candidate in ("xorriso", "genisoimage", "mkisofs"):
        if shutil.which(candidate):
            tool = candidate
            break
    if tool is None:
        print("SKIP iso (no xorriso/genisoimage/mkisofs)")
        return
    root, play, home = sandbox()
    os.makedirs(os.path.join(play, "out"))
    src = os.path.join(root, "src")
    os.makedirs(os.path.join(src, "docs"))
    open(os.path.join(src, "readme.txt"), "w").write("burned to the disc\n")
    open(os.path.join(src, "docs", "manual.md"), "w").write("# manual\n")
    cmd = [tool] + (["-as", "mkisofs"] if tool == "xorriso" else [])
    subprocess.run(cmd + ["-R", "-J", "-o", os.path.join(play, "disc.iso"), src],
                   check=True, capture_output=True)

    s = Session(play, home, args=(play, os.path.join(play, "out")))
    s.send(b"\x13disc\r", wait=STEP * 2)    # quick search: Enter goes in
    scr = s.screen()
    check("iso: entered", "disc.iso://" in scr)
    check("iso: rock ridge names", "readme.txt" in scr and "docs" in scr)
    s.send(F8, wait=STEP)               # a disc image cannot be rewritten
    check("iso: read-only", wait_for(s, "only .zip and .tar"))
    s.keys(
        END,                         # -> readme.txt
        F3,
        wait=STEP * 2,
    )
    check("iso: F3 views a file", wait_for(s, "burned to the disc"))
    s.keys(
        b"q",
        F5,
        b"\r",
        wait=STEP * 3,
    )
    extracted = os.path.join(play, "out", "readme.txt")
    check("iso: F5 extracts",
          wait_for(s, "done -") and open(extracted).read() == "burned to the disc\n")
    s.quit()
    shutil.rmtree(root)


def test_hostilearchives():
    """Archives whose headers lie: an rpm tag counting four billion
    strings, an ar name table claiming 10 GB, and an ISO whose
    directories point back at its root. Each used to abort rcmd (which
    leaves the terminal raw), or to spin its listing thread for ever;
    now each opens as far as it honestly can, and rcmd goes on."""
    root, play, home = sandbox()
    stream = write_newc([("./greedy.txt", 0o100644, 1, 1, b"inside\n")])
    rpm = bytearray(write_rpm({1000: "greedy", 1004: "a summary", 1124: "cpio",
                               1125: "gzip"}, gzip.compress(stream)))
    main = rpm.rfind(b"\x8e\xad\xe8")
    entry = main + 16 + 16                  # the second tag: the summary
    rpm[entry + 4:entry + 8] = struct.pack(">I", 8)              # STRING_ARRAY
    rpm[entry + 12:entry + 16] = struct.pack(">I", 0xFFFFFFFF)   # of 4G strings
    open(os.path.join(play, "greedy-1.0-1.noarch.rpm"), "wb").write(bytes(rpm))
    ar = bytearray(b"!<arch>\n")
    ar += ("%-16s%-12d%-6d%-6d%-8s%-10d" % ("//", 0, 0, 0, "100644", 9999999999)).encode()
    ar += b"\x60\nnot ten gigabytes\n"
    open(os.path.join(play, "forged.a"), "wb").write(bytes(ar))
    tool = next((t for t in ("xorriso", "genisoimage", "mkisofs") if shutil.which(t)), None)
    if tool:
        src = os.path.join(root, "src")
        for d in ("a", "b"):
            os.makedirs(os.path.join(src, d))
            open(os.path.join(src, d, "f.txt"), "w").write("x\n")
        iso = os.path.join(play, "loop.iso")
        cmd = [tool] + (["-as", "mkisofs"] if tool == "xorriso" else [])
        subprocess.run(cmd + ["--norock", "-o", iso, src], check=True, capture_output=True)
        data = bytearray(open(iso, "rb").read())
        rootrec = 16 * 2048 + 156
        extent, size = struct.unpack_from("<I", data, rootrec + 2)[0], struct.unpack_from("<I", data, rootrec + 10)[0]
        at = extent * 2048
        while at < extent * 2048 + size and data[at]:
            name = bytes(data[at + 33:at + 33 + data[at + 32]])
            if name in (b"A", b"B"):        # both point back at the root
                struct.pack_into("<I", data, at + 2, extent)
                struct.pack_into(">I", data, at + 6, extent)
                struct.pack_into("<I", data, at + 10, size)
                struct.pack_into(">I", data, at + 14, size)
            at += data[at]
        open(iso, "wb").write(bytes(data))

    def alive():
        return os.waitpid(s.pid, os.WNOHANG) == (0, 0)

    s = Session(play, home)
    s.send(b"\x13greedy\r", wait=STEP * 2)
    check("hostile: the greedy rpm opens", wait_for(s, "CONTROL") and alive(), s.screen())
    s.send(BACKSPACE, wait=STEP * 2)
    s.send(b"\x13forged\r", wait=STEP * 2)
    check("hostile: the forged ar leaves rcmd running", alive(), s.screen())
    s.send(b"\x1b", wait=STEP)
    s.send(b"\x1b", wait=STEP)
    if tool:
        s.send(b"\x13loop\r", wait=STEP * 2)
        check("hostile: the looping iso lists", wait_for(s, "/B") and alive(), s.screen())
    s.quit()
    shutil.rmtree(root)


def test_patch():
    """A patch browses as the tree it would apply to, each entry holding
    that one file's hunks."""
    root, play, home = sandbox()
    os.makedirs(os.path.join(play, "out"))
    open(os.path.join(play, "change.patch"), "w").write(
        "diff --git a/src/main.rs b/src/main.rs\n"
        "--- a/src/main.rs\n"
        "+++ b/src/main.rs\n"
        "@@ -1 +1 @@\n"
        "-the old line\n"
        "+the new line\n"
        "diff --git a/docs/readme.md b/docs/readme.md\n"
        "--- a/docs/readme.md\n"
        "+++ b/docs/readme.md\n"
        "@@ -1 +1 @@\n"
        "-old title\n"
        "+new title\n")

    s = Session(play, home, args=(play, os.path.join(play, "out")))
    s.send(b"\x13change\r", wait=STEP * 2)   # quick search: Enter goes in
    check("patch: entered", wait_for(s, "change.patch://"))
    scr = s.screen()
    check("patch: paths became directories", "docs" in scr and "src" in scr)

    s.send(DOWN + DOWN + DOWN)          # .., docs, src -> src
    s.send(b"\r", wait=STEP * 2)
    check("patch: the file is inside its directory", wait_for(s, "main.rs"))
    s.send(DOWN)
    s.send(F3, wait=STEP * 2)
    shown = wait_for(s, "the new line")
    check("patch: F3 shows only this file's hunks",
          shown and "old title" not in s.screen(), s.screen())
    s.send(b"q")
    s.send(F5)
    s.send(b"\r", wait=STEP * 3)
    extracted = os.path.join(play, "out", "main.rs")
    check("patch: F5 writes the slice out",
          wait_for(s, "done -")
          and "+the new line" in open(extracted).read()
          and "readme" not in open(extracted).read())
    s.quit()
    shutil.rmtree(root)


def test_mbox():
    """An mbox browses as its messages, numbered and with the subject
    decoded out of its RFC 2047 wrapper."""
    root, play, home = sandbox()
    os.makedirs(os.path.join(play, "out"))
    open(os.path.join(play, "inbox.mbox"), "w").write(
        "From alice@example.com Mon Aug 23 10:00:00 2026\n"
        "From: Alice <alice@example.com>\n"
        "Subject: the first message\n"
        "\n"
        "Hello Bob, this is the body.\n"
        "\n"
        "From bob@example.com Mon Aug 23 11:00:00 2026\n"
        "From: Bob <bob@example.com>\n"
        "Subject: =?UTF-8?B?YSByZXBseQ==?=\n"
        "\n"
        "And a reply.\n")

    s = Session(play, home, args=(play, os.path.join(play, "out")))
    s.send(b"\x13inbox\r", wait=STEP * 2)   # quick search: Enter goes in
    scr = s.screen()
    check("mbox: entered", "inbox.mbox://" in scr)
    check("mbox: messages are numbered", "0001 the first message" in scr)
    check("mbox: the encoded subject is readable", "0002 a reply" in scr)

    s.keys(
        DOWN,                        # -> the first message
        F3,
        wait=STEP * 2,
    )
    scr = s.screen()
    check("mbox: F3 shows the message", "Hello Bob, this is the body." in scr)
    check("mbox: without the mbox separator line", "From alice@example.com Mon" not in scr)
    s.keys(
        b"q",
        F5,
        b"\r",
        wait=STEP * 3,
    )
    extracted = os.path.join(play, "out", "0001 the first message")
    check("mbox: F5 writes the message out",
          wait_for(s, "done -")
          and open(extracted).read().startswith("From: Alice"))
    s.quit()
    shutil.rmtree(root)


def test_vfslist():
    """C-x a: the archives and connections the panels are on, with Enter
    to go there and f to free one."""
    root, play, home = sandbox()
    os.makedirs(os.path.join(play, "out"))
    src = os.path.join(root, "src")
    os.makedirs(src)
    open(os.path.join(src, "inside.txt"), "w").write("in the archive\n")
    with tarfile.open(os.path.join(play, "b.tar.gz"), "w:gz") as t:
        t.add(os.path.join(src, "inside.txt"), arcname="inside.txt")

    s = Session(play, home, args=(play, os.path.join(play, "out")))
    s.send(b"\x18a", wait=STEP)          # C-x a with no archive open
    scr = s.screen()
    check("vfslist: what is mounted is always there",
          "disk" in scr and "free" in scr, scr)
    rows = [l for l in scr.split("\n") if "│ disk " in l]
    check("vfslist: the disks, not the kernel's filesystems",
          rows and not any("tmpfs" in l or "efivarfs" in l or " proc " in l for l in rows),
          rows)
    check("vfslist: / reads as itself, in a column with the rest",
          any(" / " in l and "free of" in l for l in rows)
          and len({l.index("free of") for l in rows if "free of" in l}) == 1, rows)
    s.send(b"f", wait=STEP)
    check("vfslist: a mount point is not ours to free",
          wait_for(s, "not rcmd's to free"), s.screen())
    s.send(b"\x1b", wait=STEP)

    s.send(b"\x13b.tar\r", wait=STEP * 2)   # quick search: Enter goes in
    check("vfslist: in the archive", wait_for(s, "b.tar.gz://"))

    s.send(b"\x18a", wait=STEP)
    scr = s.screen()
    check("vfslist: dialog opens", "Active VFS" in scr)
    check("vfslist: the archive is listed", "b.tar.gz://" in scr and "arch" in scr)
    check("vfslist: it says which panel is on it", "left" in scr)

    s.send(b"f", wait=STEP * 2)         # free it
    check("vfslist: freeing says so", wait_for(s, "freed"))
    s.send(b"\x1b", wait=STEP)          # only the mounts are left: Esc out
    scr = s.screen()
    check("vfslist: the panel left the archive", "b.tar.gz://" not in scr)
    check("vfslist: and is local again", play in scr)

    # Far's M-F1 names a side rather than taking the active panel
    s.send(b"\x1b[11;3~", wait=STEP)
    check("vfslist: M-F1 opens the same list",
          wait_for(s, "Active VFS and mounts"), s.screen())
    s.send(b"\x1b", wait=STEP)
    # rcmd's own lists say what they are, not "sftp"
    s.send(b"\x1bx", wait=STEP)
    s.send(b"disks\r", wait=STEP * 3)
    s.send(b"\x18a", wait=STEP * 2)
    check("vfslist: disks:// is disks, not sftp",
          "│ disks " in s.screen() and "sftp" not in s.screen(), s.screen())
    s.send(b"\x1b", wait=STEP)
    s.send(b"\x1b", wait=STEP)
    s.quit()
    shutil.rmtree(root)


def test_archive_write():
    """Delete, rename and mkdir inside a zip, and F5 replacing a member
    instead of shadowing it."""
    root, play, home = sandbox()
    os.makedirs(os.path.join(play, "out"))
    box = os.path.join(play, "box.zip")
    with zipfile.ZipFile(box, "w") as z:
        z.writestr("keep.txt", "kept\n")
        z.writestr("drop.txt", "dropped\n")
        z.writestr("dir/inner.txt", "inside\n")

    s = Session(play, home, args=(play, os.path.join(play, "out")))
    s.send(b"\x13box\r", wait=STEP * 2)   # quick search: Enter goes in
    check("archwrite: entered", wait_for(s, "box.zip://"))

    # .., dir, drop.txt, keep.txt
    s.keys(
        DOWN + DOWN,                 # -> drop.txt
        F8,
        wait=STEP,
    )
    check("archwrite: delete asks first", wait_for(s, "Delete"))
    s.send(b"y", wait=STEP * 3)
    check("archwrite: delete ran", wait_for(s, "done - 1 item"))
    with zipfile.ZipFile(box) as z:
        names = z.namelist()
    check("archwrite: the member is gone",
          "drop.txt" not in names and "keep.txt" in names)

    # rename the surviving file with F6 and a bare name
    s.send(HOME_K + DOWN + DOWN)        # .., dir, keep.txt -> keep.txt
    s.send(F6, wait=STEP)
    s.send(b"\x15renamed.txt\r", wait=STEP * 3)
    check("archwrite: rename ran", wait_for(s, "done -"))
    with zipfile.ZipFile(box) as z:
        names = z.namelist()
        body = z.read("renamed.txt").decode()
    check("archwrite: the member moved",
          "renamed.txt" in names and "keep.txt" not in names and body == "kept\n")

    # F7 makes a directory inside the archive
    s.send(F7, wait=STEP)
    s.send(b"fresh\r", wait=STEP * 3)
    check("archwrite: mkdir ran", wait_for(s, "done -"))
    with zipfile.ZipFile(box) as z:
        names = z.namelist()
    check("archwrite: the directory is there", "fresh/" in names)
    check("archwrite: and the tree survived", "dir/inner.txt" in names)

    # F5 a same-named file in: one member, not two
    s.quit()
    open(os.path.join(play, "out", "renamed.txt"), "w").write("replaced\n")
    s = Session(play, home, args=(os.path.join(play, "out"), play))
    s.send(b"\x13renamed\r", wait=STEP)
    s.keys(F5, b"\x15" + box.encode() + b"://\r", wait=STEP * 4)
    check("archwrite: packed over the member", wait_for(s, "done -"))
    s.quit()
    with zipfile.ZipFile(box) as z:
        names = z.namelist()
        body = z.read("renamed.txt").decode()
    check("archwrite: replaced, not shadowed",
          names.count("renamed.txt") == 1 and body == "replaced\n")
    shutil.rmtree(root)


def test_bulkundo():
    """A bulk rename that finished can be put back: it leaves the same
    record a move does."""
    root, play, home = sandbox()
    for name in ("one.txt", "two.txt"):
        open(os.path.join(play, name), "w").write(name + "\n")

    s = Session(play, home)
    env = dict(os.environ, HOME=home, XDG_RUNTIME_DIR=home)
    env.pop("XDG_CONFIG_HOME", None)
    subprocess.run([BIN, "--remote", "select *.txt"], env=env,
                   capture_output=True, text=True, timeout=10)
    subprocess.run([BIN, "--remote", "action bulk-rename"], env=env,
                   capture_output=True, text=True, timeout=10)
    check("bulkundo: the editor opened on the names", wait_for(s, "one.txt"), s.screen())
    # the buffer is "index<tab>name" per line: append to each name
    s.send(b"\x1b[H", wait=STEP)
    for _ in range(2):
        s.send(END, wait=STEP)
        s.send(b".bak", wait=STEP)
        s.send(b"\x1b[B", wait=STEP)
    s.send(b"\x1b[21~", wait=STEP)           # F10 out of the editor
    s.send(b"\r", wait=STEP * 2)             # Save
    check("bulkundo: it shows what it would do",
          wait_for(s, "one.txt.bak"), s.screen())
    s.send(b"y", wait=STEP * 3)              # the preview defaults to No
    check("bulkundo: the rename ran", wait_for(s, "renamed"), s.screen())
    check("bulkundo: the names changed",
          os.path.exists(os.path.join(play, "one.txt.bak")),
          str(sorted(os.listdir(play))))

    s.send(b"\x18u", wait=STEP)
    s.send(b"\r", wait=STEP * 3)
    check("bulkundo: and C-x u put them back",
          os.path.exists(os.path.join(play, "one.txt"))
          and not os.path.exists(os.path.join(play, "one.txt.bak")),
          str(sorted(os.listdir(play))))
    s.quit()
    shutil.rmtree(root)


def test_rclone():
    """A panel on an rclone remote. rclone itself is not needed: what is
    under test is rcmd's half of the contract - lsf's output read as a
    listing, and cat's as a file - so the test puts a small one on the
    PATH and checks rcmd against it."""
    root, play, home = sandbox()
    bindir = os.path.join(root, "bin")
    os.makedirs(bindir)
    fake = os.path.join(bindir, "rclone")
    open(fake, "w").write("""#!/bin/sh
# a tiny remote: a file and a folder at the root, one file inside
if [ "$1" = "lsf" ]; then
    case "$6" in
    demo:)
        printf 'photos/|-1|2026-08-26 09:00:00\\n'
        printf 'notes.txt|12|2026-08-27 10:11:12\\n'
        ;;
    demo:photos) printf 'cat.jpg|4|2026-08-25 08:00:00\\n' ;;
    *) exit 1 ;;
    esac
elif [ "$1 $2" = "cat demo:notes.txt" ]; then
    printf 'hello cloud'
else
    exit 1
fi
""")
    os.chmod(fake, 0o755)

    saved = dict(os.environ)
    os.environ["PATH"] = bindir + ":" + os.environ["PATH"]
    s = Session(play, home, args=(play,))
    os.environ.clear(); os.environ.update(saved)
    s.send(b"cd rclone://demo\r", wait=STEP * 4)
    check("rclone: the panel is on the remote", wait_for(s, "rclone://demo"), s.screen())
    scr = s.screen()
    check("rclone: the listing came through",
          "notes.txt" in scr and "photos" in scr, scr)
    check("rclone: with sizes and times", "12" in scr and "Aug 27" in scr, scr)

    s.send(b"\x13photos\r", wait=STEP * 3)   # quick search: Enter goes in
    check("rclone: and folders open", wait_for(s, "cat.jpg"), s.screen())
    s.send(BACKSPACE, wait=STEP * 2)

    # F3 reads it through rclone cat
    s.send(b"\x13notes\r", wait=STEP)
    s.send(F3, wait=STEP * 3)
    check("rclone: F3 reads the file", wait_for(s, "hello cloud"), s.screen())
    s.send(b"q", wait=STEP)

    # ...and F5 brings it down, which is what a remote panel is for
    s.send(F5, wait=STEP)
    s.send(b"\x15" + play.encode() + b"/\r", wait=STEP * 4)
    check("rclone: the copy ran", wait_for(s, "done -"))
    local = os.path.join(play, "notes.txt")
    check("rclone: and the file arrived whole",
          os.path.exists(local) and open(local).read() == "hello cloud",
          open(local).read() if os.path.exists(local) else "no file")
    s.quit()
    shutil.rmtree(root)


def test_shortcutsandfiles():
    """C-x <digit> is a numbered place, and the viewed/edited files are
    a list that survives the session."""
    root, play, home = sandbox()
    away = os.path.join(play, "away")
    os.makedirs(away)
    open(os.path.join(play, "seen.txt"), "w").write("read me\n")

    s = Session(play, home)
    env = dict(os.environ, HOME=home, XDG_RUNTIME_DIR=home)
    env.pop("XDG_CONFIG_HOME", None)

    def remote(line):
        return subprocess.run([BIN, "--remote", line], env=env,
                              capture_output=True, text=True, timeout=10)

    # an empty slot takes this directory
    s.send(b"\x181", wait=STEP)
    check("shortcuts: an empty slot is set here",
          wait_for(s, "shortcut 1 is now " + play), s.screen())
    s.send(b"\x13away\r", wait=STEP)   # quick search: Enter goes in
    check("shortcuts: we walked away", wait_for(s, away))
    s.send(b"\x181", wait=STEP)
    out = remote("pwd")
    check("shortcuts: and the slot brought us back", out.stdout.strip() == play,
          out.stdout + out.stderr)

    # F3 on a file puts it in the viewed/edited list
    s.send(b"\x13seen.txt\r", wait=STEP)
    s.send(F3, wait=STEP * 2)
    s.send(b"q", wait=STEP)
    remote("action file-history")
    check("shortcuts: the file is in the list",
          wait_for(s, "Viewed and edited") and "seen.txt" in s.screen(), s.screen())
    s.send(b"\x1b", wait=STEP)
    s.quit()

    # ...and it is still there next session
    s = Session(play, home)
    remote("action file-history")
    check("shortcuts: the list survived the session",
          wait_for(s, "seen.txt"), s.screen())
    s.send(b"\x1b", wait=STEP)
    s.quit()
    shutil.rmtree(root)


def test_checksums():
    """A sha256sum file written from the panel, and checked back."""
    root, play, home = sandbox()
    open(os.path.join(play, "a.txt"), "w").write("alpha")
    open(os.path.join(play, "b.txt"), "w").write("bravo")

    s = Session(play, home)
    env = dict(os.environ, HOME=home, XDG_RUNTIME_DIR=home)
    env.pop("XDG_CONFIG_HOME", None)

    def remote(line):
        return subprocess.run([BIN, "--remote", line], env=env,
                              capture_output=True, text=True, timeout=10)

    s.send(b"\x13a.txt\r", wait=STEP)
    s.send(INSERT, wait=STEP)
    s.send(b"\x13b.txt\r", wait=STEP)
    s.send(INSERT, wait=STEP)
    s.send(b"\x1b[20~", wait=STEP)             # F9
    s.send(b"f", wait=STEP)                    # the File menu has it
    check("checksums: the menu offers it", wait_for(s, "Checksum file"), s.screen())
    s.send(b"\x1b\x1b", wait=STEP)

    remote("action checksum")
    check("checksums: the dialog opened", wait_for(s, "Checksum"), s.screen())
    s.send(b"\r", wait=STEP * 3)
    check("checksums: it ran", wait_for(s, "done -"))
    sums = os.path.join(play, "SHA256SUMS")
    lines = open(sums).read().splitlines() if os.path.exists(sums) else []
    check("checksums: two lines, hash then two spaces then the name",
          len(lines) == 2 and all(len(l.split("  ")[0]) == 64 for l in lines), lines)
    # the hash is the one everything else calls sha256
    want = {name: hashlib.sha256(open(os.path.join(play, name), "rb").read()).hexdigest()
            for name in ("a.txt", "b.txt")}
    got = dict((l.split("  ")[1], l.split("  ")[0]) for l in lines)
    check("checksums: and it is the hash sha256sum would write", got == want,
          f"{got} != {want}")

    s.send(b"\x12", wait=STEP)                 # C-r so the file shows
    s.send(b"\x13SHA256\r", wait=STEP)
    remote("action verify-checksum")
    check("checksums: both matched", wait_for(s, "2 matched"), s.screen())

    open(os.path.join(play, "a.txt"), "w").write("alphb")
    remote("action verify-checksum")
    check("checksums: and it says when one does not",
          wait_for(s, "did NOT"), s.screen())
    s.quit()
    shutil.rmtree(root)


def test_wipeapply():
    """M-Del overwrites before it deletes; C-g runs one command per
    marked file."""
    root, play, home = sandbox()
    open(os.path.join(play, "secret.txt"), "w").write("the password is hunter2\n")
    for name in ("one.txt", "two.txt"):
        open(os.path.join(play, name), "w").write(name + "\n")

    s = Session(play, home)
    s.send(b"\x13secret\r", wait=STEP)
    s.send(b"\x1b[3;3~", wait=STEP)            # M-Del
    scr = s.screen()
    check("wipe: it asks, and says what it is worth",
          "Wipe" in scr and "snapshot" in scr, scr)
    s.send(b"\t\r", wait=STEP * 3)             # -> Yes
    check("wipe: it ran", wait_for(s, "done -"))
    check("wipe: the file is gone",
          not os.path.exists(os.path.join(play, "secret.txt")))

    # one command per marked file
    s.send(b"\x13one.txt\r", wait=STEP)
    s.send(INSERT, wait=STEP)
    s.send(b"\x13two.txt\r", wait=STEP)
    s.send(INSERT, wait=STEP)
    s.send(b"\x07", wait=STEP)                 # C-g
    check("apply: it asks for the command",
          wait_for(s, "Apply to each"), s.screen())
    s.send(b"cp %f copy-of-%f\r", wait=STEP * 4)
    s.send(b"\r", wait=STEP * 2)               # past the "press Enter"
    s.send(b"\x12", wait=STEP * 2)             # C-r reload
    check("apply: it ran once per file",
          os.path.exists(os.path.join(play, "copy-of-one.txt"))
          and os.path.exists(os.path.join(play, "copy-of-two.txt")),
          str(sorted(os.listdir(play))))
    s.quit()
    shutil.rmtree(root)


def test_panelconveniences():
    """C-x m puts the marks back, C-x space sizes every directory, and
    C-F1 / C-F2 give one panel the screen."""
    root, play, home = sandbox()
    for name in ("one", "two"):
        os.makedirs(os.path.join(play, name))
        open(os.path.join(play, name, "f.txt"), "w").write("x" * 100)
    open(os.path.join(play, "a.txt"), "w").write("a\n")
    open(os.path.join(play, "b.txt"), "w").write("b\n")
    os.makedirs(os.path.join(play, "out"))

    s = Session(play, home, args=(play, os.path.join(play, "out")))
    s.send(b"\x13a.txt\r", wait=STEP)
    s.send(INSERT, wait=STEP)
    s.send(b"\x13b.txt\r", wait=STEP)
    s.send(INSERT, wait=STEP)
    check("conveniences: two marked", wait_for(s, "2 file(s)"))

    # F5 spends the marks, C-x m puts them back
    s.send(F5, wait=STEP)
    s.send(b"\r", wait=STEP * 3)
    check("conveniences: the copy ran", wait_for(s, "done -"))
    check("conveniences: and the marks are gone", "2 file(s)" not in s.screen())
    s.send(b"\x18m", wait=STEP)
    check("conveniences: C-x m restores them", wait_for(s, "2 mark(s) restored"))

    # every directory sized in one keystroke
    s.send(b"\x18 ", wait=STEP * 4)
    scr = s.screen()
    sized = [l for l in scr.splitlines() if l.startswith("│/one") or l.startswith("│/two")]
    check("conveniences: every directory got a size",
          len(sized) == 2 and all("100" in l for l in sized), scr)

    # the names on the clipboard: the file half of it works with no
    # desktop tool installed, and is what %q reads
    s.send(b"\x1b[2;5~", wait=STEP)          # C-Ins
    check("conveniences: the names were copied", wait_for(s, "name(s) copied"))
    clip = os.path.join(home, ".cache", "mc", "mcedit", "mcedit.clip")
    check("conveniences: and landed in the clipboard file",
          os.path.exists(clip) and open(clip).read().split() == ["a.txt", "b.txt"],
          open(clip).read() if os.path.exists(clip) else "no file")
    # and, with no desktop to hand them to, the terminal gets them in
    # an OSC 52 - which is how they reach the local clipboard over ssh
    osc52 = b"\x1b]52;c;" + base64.b64encode(b"a.txt\nb.txt") + b"\x07"
    check("conveniences: the terminal was handed them (OSC 52)", osc52 in s.buf)

    # and one panel takes the screen
    s.send(b"\x1b[1;5Q", wait=STEP)          # C-F2 hides the right panel
    check("conveniences: the other panel is hidden",
          wait_until(s, lambda: s.screen().count("Modify time") == 1), s.screen())
    s.send(b"\x1b[1;5Q", wait=STEP)
    check("conveniences: and comes back",
          wait_until(s, lambda: s.screen().count("Modify time") == 2), s.screen())
    s.quit()
    shutil.rmtree(root)


def test_remote():
    """rcmd --remote drives a running instance: cd, select, any action
    by name, and the queries that let a script see where it is."""
    root, play, home = sandbox()
    os.makedirs(os.path.join(play, "sub"))
    for name in ("a.txt", "b.txt", "c.md"):
        open(os.path.join(play, name), "w").write(name + "\n")

    s = Session(play, home, args=(play, play))
    env = dict(os.environ, HOME=home, XDG_RUNTIME_DIR=home)
    env.pop("XDG_CONFIG_HOME", None)

    def remote(*argv):
        return subprocess.run([BIN, "--remote", *argv], env=env,
                              capture_output=True, text=True, timeout=10)

    out = remote("pwd")
    check("remote: pwd answers where the panel is",
          out.stdout.strip() == play, out.stdout + out.stderr)

    out = remote("select *.txt")
    check("remote: select marks by mask", out.stdout.strip() == "2",
          out.stdout + out.stderr)
    check("remote: and the panel shows it", wait_for(s, "2 file(s)"), s.screen())

    remote("cd " + os.path.join(play, "sub"))
    check("remote: cd moved the panel", wait_for(s, os.path.join(play, "sub")))

    out = remote("action listing-brief")
    check("remote: an action by name runs", out.returncode == 0,
          out.stdout + out.stderr)

    out = remote("action no-such-thing")
    check("remote: an unknown action is refused",
          out.returncode != 0 and "no action" in out.stderr,
          out.stdout + out.stderr)

    # a command rcmd starts is told which instance asked for it
    socket = [os.path.join(home, "rcmd", f) for f in os.listdir(os.path.join(home, "rcmd"))]
    env["RCMD_SOCKET"] = socket[0]
    out = remote("pwd")
    check("remote: RCMD_SOCKET names the instance",
          out.stdout.strip().endswith("sub"), out.stdout + out.stderr)
    del env["RCMD_SOCKET"]

    out = remote("status hello from a script")
    check("remote: a script can say something",
          wait_for(s, "hello from a script"), s.screen())

    s.quit()
    # the socket goes when the instance does
    time.sleep(0.5)
    out = remote("pwd")
    check("remote: nothing to talk to once it has quit", out.returncode != 0,
          out.stdout + out.stderr)
    shutil.rmtree(root)


def test_protocol():
    """PLAN5 S7: the socket as a protocol - a marked list that keeps a
    name with a space in it whole, a list pushed into a panel, events a
    script can listen to, and a prompt and a menu a script can raise."""
    root, play, home = sandbox()
    open(os.path.join(play, "a b.txt"), "w").write("a\n")
    open(os.path.join(play, "c.txt"), "w").write("c\n")
    elsewhere = os.path.join(root, "elsewhere")
    os.makedirs(elsewhere)
    # the other panel somewhere else, so what the list leaves out is
    # nowhere on screen
    s = Session(play, home, args=(play, elsewhere))
    env = dict(os.environ, HOME=home, XDG_RUNTIME_DIR=home)
    env.pop("XDG_CONFIG_HOME", None)

    def remote(*argv, stdin=None):
        return subprocess.run([BIN, "--remote", *argv], env=env, input=stdin,
                              capture_output=True, text=True, timeout=10)

    remote("select *.txt")
    marked = remote("marked").stdout.splitlines()
    check("protocol: marked is one path a line, spaces and all",
          marked == [os.path.join(play, "a b.txt"), os.path.join(play, "c.txt")], str(marked))
    zero = remote("marked -0").stdout
    check("protocol: and -0 separates them with NULs",
          zero.split("\0")[:2] == marked, repr(zero))

    out = remote("panelize", "picked", stdin="c.txt\n")
    check("protocol: panelize took the list", out.stdout.strip() == "1", out.stdout + out.stderr)
    check("protocol: and the panel shows it", wait_for(s, "picked")
          and "a b.txt" not in s.screen(), s.screen())
    s.send(b"\x12", wait=STEP)                  # Ctrl+R back to the directory

    # a subscriber hears the cd another client asks for
    listener = subprocess.Popen([BIN, "--remote", "subscribe", "cd"], env=env,
                                stdout=subprocess.PIPE, text=True)
    time.sleep(0.5)
    remote("cd " + elsewhere)
    line = ""
    deadline = time.time() + 5
    while time.time() < deadline and elsewhere not in line:
        line = listener.stdout.readline()
    listener.kill()
    listener.wait()
    check("protocol: subscribe streams the cd", line.strip() == "cd " + elsewhere, repr(line))

    # a prompt, answered on screen
    asking = subprocess.Popen([BIN, "--remote", "prompt", "Your name?"], env=env,
                              stdout=subprocess.PIPE, text=True)
    check("protocol: the prompt is on screen", wait_for(s, "Your name?"), s.screen())
    s.send(b"Ada\r", wait=STEP)
    check("protocol: and the script got the answer",
          asking.communicate(timeout=10)[0].strip() == "Ada")

    # a menu, picked from
    picking = subprocess.Popen([BIN, "--remote", "menu", "Which one"], env=env,
                               stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    picking.stdin.write("first\nsecond\nthird\n")
    picking.stdin.close()
    check("protocol: the menu is on screen", wait_for(s, "second"), s.screen())
    s.send(DOWN + b"\r", wait=STEP)
    picked = picking.stdout.read()
    picking.wait(timeout=10)
    check("protocol: and the pick went back", picked.strip() == "second", repr(picked))
    s.quit()
    shutil.rmtree(root)


def test_filtersets():
    """C-x f: named filter sets, several at once, and the union of what
    they show minus what they hide."""
    root, play, home = sandbox()
    cfgdir = os.path.join(home, ".config", "rcmd")
    os.makedirs(cfgdir)
    open(os.path.join(cfgdir, "config.toml"), "w").write(
        '[[filter]]\n'
        'name = "sources"\n'
        'mask = "*.c,*.h|*_test.*"\n'
        '\n'
        '[[filter]]\n'
        'name = "notes"\n'
        'mask = "*.md"\n'
    )
    for name in ("main.c", "main.h", "main_test.c", "readme.md", "a.out"):
        open(os.path.join(play, name), "w").write(name + "\n")

    s = Session(play, home)
    s.send(b"\x18f", wait=STEP)
    scr = s.screen()
    check("filtersets: the sets are listed",
          "sources" in scr and "notes" in scr and "*.c,*.h|*_test.*" in scr, scr)
    s.send(b" ", wait=STEP)                    # switch "sources" on
    s.send(b"\r", wait=STEP * 2)
    scr = s.screen()
    check("filtersets: the set filters the panel",
          scr.count("main.c") == 2 and scr.count("main.h") == 2, scr)
    # the right panel is on the same directory and unfiltered, so the
    # count is what says the left one is hiding them
    check("filtersets: and its exclusion is taken back out",
          scr.count("main_test.c") == 1 and scr.count("a.out") == 1, scr)
    check("filtersets: the panel says what it is under",
          "*.c,*.h" in scr, scr)

    # a second set switched on shows both, not the intersection
    s.send(b"\x18f", wait=STEP)
    s.send(DOWN + b" ", wait=STEP)
    s.send(b"\r", wait=STEP * 2)
    scr = s.screen()
    check("filtersets: two sets show both", "main.c" in scr and "readme.md" in scr, scr)
    check("filtersets: and still not the excluded one",
          scr.count("main_test.c") == 1, scr)

    # a switched to none clears the filter
    s.send(b"\x18f", wait=STEP)
    s.send(b"a", wait=STEP)
    s.send(b"\r", wait=STEP * 2)
    check("filtersets: a clears them", wait_for(s, "a.out"), s.screen())
    s.quit()
    shutil.rmtree(root)


def test_selectsize():
    """The select dialog asks DN's other two questions: how big, and how
    recently touched."""
    root, play, home = sandbox()
    open(os.path.join(play, "big.bin"), "w").write("x" * 200_000)
    open(os.path.join(play, "small.txt"), "w").write("tiny\n")
    old = os.path.join(play, "old.bin")
    open(old, "w").write("y" * 200_000)
    long_ago = time.time() - 40 * 86_400
    os.utime(old, (long_ago, long_ago))

    s = Session(play, home)
    s.send(b"+", wait=STEP)                    # select group
    screen = s.screen()
    check("selectsize: the dialog offers size and age",
          "Size" in screen and "Newer than" in screen, screen)
    s.send(b"\t", wait=STEP)                   # to the size field
    s.send(b">100k", wait=STEP)
    s.send(b"\t", wait=STEP)                   # to the age field
    s.send(b"7d", wait=STEP)
    s.send(b"\r", wait=STEP * 2)
    check("selectsize: one entry matched both limits",
          wait_for(s, "1 selected"), s.screen())
    # the marked total names the file that was marked: the big one that
    # is not forty days old
    check("selectsize: and it is the big recent one",
          wait_until(s, lambda: "200000" in s.screen().replace(",", "")), s.screen())
    s.quit()
    shutil.rmtree(root)


def test_visits():
    """Where rcmd has been is remembered between sessions, and the
    hotlist's recent half is ranked by how often you go there."""
    root, play, home = sandbox()
    for name in ("often", "just-once"):
        os.makedirs(os.path.join(play, name))

    s = Session(play, home, args=(play, play))
    s.send(b"\x13just\r", wait=STEP)   # quick search: Enter goes in
    s.send(BACKSPACE, wait=STEP)
    for _ in range(2):                         # and twice into often
        s.send(b"\x13often\r", wait=STEP)   # quick search: Enter goes in
        s.send(BACKSPACE, wait=STEP)
    s.quit()

    # a new session, which has only the state file to go on
    s = Session(play, home, args=(play, play))
    s.send(ALT_UP, wait=STEP * 2)
    screen = s.screen()
    check("visits: the hotlist offers where we have been",
          "play/often" in screen and "play/just-once" in screen, screen)
    # the hotlist names whole paths; the listing behind it, bare names
    lines = screen.splitlines()
    often = next(i for i, l in enumerate(lines) if "play/often" in l)
    once = next(i for i, l in enumerate(lines) if "play/just-once" in l)
    check("visits: the busier one is higher", often < once,
          f"often at {often}, once at {once}")

    # C-s narrows the list by what you type, and Enter goes there. The
    # filter reads whole paths: what is typed has a "-", which a temp
    # directory's random name never has, or the sandbox itself could
    # match and leave more than the one row
    s.send(b"\x13", wait=STEP)
    s.send(b"t-onc", wait=STEP)
    check("visits: the search field shows what was typed",
          wait_for(s, "search: t-onc"), s.screen())
    s.send(b"\r", wait=STEP * 2)
    check("visits: Enter went to the one row left",
          wait_for(s, os.path.join(play, "just-once")))
    s.quit()
    shutil.rmtree(root)


def test_restore_other_dir():
    """The other panel starts where it was left, as mc's does; the
    active one starts where the shell is."""
    root, play, home = sandbox()
    away = os.path.join(play, "away")
    os.makedirs(away)

    s = Session(play, home, args=(play, play))
    s.send(b"\t", wait=STEP)                   # to the right panel
    s.send(b"\x13away\r", wait=STEP)   # quick search: Enter goes in
    s.send(b"\t", wait=STEP)                   # back to the left panel
    s.quit()

    # no directories on the command line: the left panel is the cwd and
    # the right one is where it was
    s = Session(play, home)
    screen = s.screen()
    check("restore: the other panel came back", away in screen, screen)
    s.quit()

    # a second directory on the command line still wins
    s = Session(play, home, args=(play, play))
    check("restore: an argument beats the saved directory",
          away not in s.screen(), s.screen())
    s.quit()

    # quit from the right panel: each directory is kept for its own side
    s = Session(play, home, args=(play, away))
    s.send(b"\t", wait=STEP)
    s.quit()
    s = Session(root, home)
    check("restore: the right panel's directory stays on the right",
          away in s.screen(), s.screen())
    s.quit()

    # and the left one comes back too when asked
    s = Session(play, home, args=(away, play))
    s.quit()
    cfg = os.path.join(home, ".config", "rcmd", "config.toml")
    text = open(cfg).read()
    open(cfg, "w").write("restore_left_dir = true\n" + text)
    s = Session(root, home)
    check("restore: the left panel comes back when set to",
          away in s.screen(), s.screen())
    s.quit()
    shutil.rmtree(root)


def ended_by(s, timeout=10):
    """The signal rcmd died of, 0 for an exit of its own, None if it is
    still there after `timeout` (it is killed then)."""
    deadline = time.time() + timeout
    while time.time() < deadline:
        pid, status = os.waitpid(s.pid, os.WNOHANG)
        if pid:
            return os.WTERMSIG(status) if os.WIFSIGNALED(status) else 0
        time.sleep(0.05)
    os.kill(s.pid, signal.SIGKILL)
    os.waitpid(s.pid, 0)
    return None


def test_termination_saves_the_session():
    """SIGTERM, SIGHUP and a closed terminal end rcmd as F10 does: the
    state is saved, -P written, the terminal put back - at the panels,
    on the shell's screen and while a command runs."""
    def state_of(home):
        path = os.path.join(home, ".local", "state", "rcmd", "state.toml")
        return open(path).read() if os.path.exists(path) else ""

    for how in ("term", "hup", "close"):
        root, play, home = sandbox()
        away = os.path.join(play, "away")
        os.makedirs(away)
        pwd = os.path.join(root, "pwd")
        s = Session(play, home, args=("-P", pwd, play, away))
        s.buf = b""
        if how == "close":
            os.close(s.fd)
        else:
            os.kill(s.pid, signal.SIGTERM if how == "term" else signal.SIGHUP)
            s.drain(STEP * 4, settle=0)
        died = ended_by(s)
        want = signal.SIGTERM if how == "term" else signal.SIGHUP
        check(f"end {how}: rcmd dies of the signal", died == want, str(died))
        check(f"end {how}: the state is saved", away in state_of(home), state_of(home))
        check(f"end {how}: -P is written",
              os.path.exists(pwd) and open(pwd).read() == play)
        if how != "close":
            check(f"end {how}: the alternate screen is left", b"\x1b[?1049l" in s.buf)
            os.close(s.fd)
        shutil.rmtree(root)

    # a command has the terminal: it is hung up on, and rcmd leaves too,
    # even when the command does not listen
    for how, cmd in (("a command", "echo up; sleep 60"),
                     ("a deaf command", "trap '' HUP TERM; echo up; sleep 6; sleep 6")):
        root, play, home = sandbox()
        away = os.path.join(play, "away")
        os.makedirs(away)
        s = Session(play, home, args=(play, away))
        s.buf = b""
        s.send(cmd.encode() + b"\r")
        deadline = time.time() + 10
        while b"\nup" not in s.buf and time.time() < deadline:
            s.drain(STEP)
        os.kill(s.pid, signal.SIGTERM)
        s.drain(STEP * 4, settle=0)
        died = ended_by(s, timeout=8)
        check(f"end under {how}: rcmd dies of the signal", died == signal.SIGTERM, str(died))
        check(f"end under {how}: the state is saved", away in state_of(home), state_of(home))
        os.close(s.fd)
        shutil.rmtree(root)

    # ...and at "Press Enter", with no subshell to run the command in
    root, play, home = sandbox()
    away = os.path.join(play, "away")
    os.makedirs(away)
    s = Session(play, home, args=(play, away), subshell=False)
    s.send(b"true\r")
    deadline = time.time() + 10
    while b"Press Enter" not in s.buf and time.time() < deadline:
        s.drain(STEP)
    os.kill(s.pid, signal.SIGTERM)
    s.drain(STEP * 4, settle=0)
    died = ended_by(s)
    check("end at Press Enter: rcmd dies of the signal", died == signal.SIGTERM, str(died))
    check("end at Press Enter: the state is saved", away in state_of(home))
    os.close(s.fd)
    shutil.rmtree(root)

    # nohup's ignored hangup stays ignored
    root, play, home = sandbox()
    s = Session(play, home, exec_argv=["/bin/sh", "-c", "trap '' HUP; exec rcmd"])
    os.kill(s.pid, signal.SIGHUP)
    s.drain(STEP * 4, settle=0)
    check("end: an ignored hangup stays ignored", os.waitpid(s.pid, os.WNOHANG)[0] == 0)
    # ...but with its terminal gone there is nobody to stay for: it used
    # to spin on reading it
    os.close(s.fd)
    died = ended_by(s)
    check("end: rcmd leaves a terminal that has closed", died == 0, str(died))
    shutil.rmtree(root)


def test_sync():
    """F9 > Command > Synchronize: compare, then a plan that says which
    way each difference goes, and copies it."""
    root, play, home = sandbox()
    left, right = os.path.join(play, "left"), os.path.join(play, "right")
    os.makedirs(left)
    os.makedirs(right)
    open(os.path.join(left, "only_left.txt"), "w").write("left\n")
    open(os.path.join(right, "only_right.txt"), "w").write("right\n")
    open(os.path.join(left, "both.txt"), "w").write("old\n")
    open(os.path.join(right, "both.txt"), "w").write("newer here\n")
    # make the right-hand copy the newer one beyond the 2 s slack
    old_time = time.time() - 60
    os.utime(os.path.join(left, "both.txt"), (old_time, old_time))
    open(os.path.join(left, "same.txt"), "w").write("identical\n")
    open(os.path.join(right, "same.txt"), "w").write("identical\n")

    s = Session(left, home, args=(left, right))
    s.send(b"\x1b[20~", wait=STEP)  # F9
    s.send(b"c", wait=STEP)                   # Command menu
    s.send(b"z", wait=STEP)                   # Synchroni&ze
    check("sync: it asks how to compare", wait_until(s, lambda: "compare how" in s.screen().lower()), s.screen())
    s.send(b"q", wait=STEP * 2)               # Quick
    screen = s.screen()
    check("sync: the plan lists the differences", "Synchronize directories" in screen, screen)
    check("sync: only-on-one-side rows are there",
          "only_left.txt" in screen and "only_right.txt" in screen, screen)
    check("sync: the newer side wins", "newer on the right" in screen, screen)
    # same.txt is in both listings behind the dialog, so the proof it
    # is not in the plan is the count: three rows, not four
    check("sync: an identical file is not in the plan", "3 of 3 on" in screen, screen)

    s.send(b"\r", wait=STEP * 4)
    check("sync: it ran", wait_for(s, "done -"))
    s.quit()
    check("sync: the left-only file went right",
          os.path.exists(os.path.join(right, "only_left.txt")))
    check("sync: the right-only file went left",
          os.path.exists(os.path.join(left, "only_right.txt")))
    check("sync: the newer copy won without asking",
          open(os.path.join(left, "both.txt")).read() == "newer here\n")

    # and a row switched off with Space is not copied at all
    open(os.path.join(left, "both.txt"), "w").write("mine again, and longer\n")
    s = Session(left, home, args=(left, right))
    s.send(b"\x1b[20~", wait=STEP)             # F9
    s.send(b"cz", wait=STEP)
    s.send(b"q", wait=STEP * 2)
    check("sync: the second plan has the one difference",
          wait_for(s, "1 of 1 on"), s.screen())
    s.send(b" ", wait=STEP)                    # skip it
    check("sync: Space switches the row off", wait_for(s, "0 of 1 on"), s.screen())
    s.send(b"\r", wait=STEP * 2)
    check("sync: nothing to do is said, not done",
          wait_for(s, "nothing left switched on"))
    s.quit()
    check("sync: and the file was left alone",
          open(os.path.join(left, "both.txt")).read() == "mine again, and longer\n")
    shutil.rmtree(root)


def test_syncdeep():
    """PLAN5 S6: synchronize walks both trees, can make one side a mirror
    of the other, shows a row's two files with F3, and works with a
    server on one side."""
    root, play, home = sandbox()
    left, right = os.path.join(play, "left"), os.path.join(play, "right")
    for side in (left, right):
        os.makedirs(os.path.join(side, "sub", "deep"))
        open(os.path.join(side, "same.txt"), "w").write("same\n")
    open(os.path.join(left, "sub", "deep", "changed.txt"), "w").write("one\n")
    open(os.path.join(right, "sub", "deep", "changed.txt"), "w").write("three\n")
    open(os.path.join(left, "sub", "new.txt"), "w").write("new\n")
    os.makedirs(os.path.join(right, "extra"))
    open(os.path.join(right, "extra", "only.txt"), "w").write("only\n")

    s = Session(left, home, args=(left, right))
    s.send(b"\x1b[20~", wait=STEP)
    s.send(b"cz", wait=STEP)
    s.send(b"q", wait=STEP * 3)
    scr = s.screen()
    check("syncdeep: the plan reaches into the trees",
          "sub/deep/changed.txt" in scr and "sub/new.txt" in scr, scr)
    check("syncdeep: a directory only one side has is one row",
          "extra/" in scr and "only.txt" not in scr, scr)

    # F3 on the changed file: its two versions, then back to the plan
    s.send(DOWN, wait=STEP)                  # extra/ -> sub/deep/changed.txt
    s.send(F3, wait=STEP * 2)
    check("syncdeep: F3 shows the pair", wait_for(s, "difference(s)")
          and "three" in s.screen(), s.screen())
    s.send(b"q", wait=STEP)
    check("syncdeep: and the plan is back", wait_for(s, "Synchronize directories"),
          s.screen())

    # m: the right becomes a mirror of the left
    s.send(b"m", wait=STEP)
    check("syncdeep: mirror says what goes",
          wait_until(s, lambda: "mirror -->" in s.screen() and "only on the right - goes" in s.screen()),
          s.screen())
    s.send(b"\r", wait=STEP * 4)
    check("syncdeep: it ran", wait_for(s, "done -"))
    check("syncdeep: the new file went right",
          os.path.exists(os.path.join(right, "sub", "new.txt")))
    check("syncdeep: the changed one was replaced",
          open(os.path.join(right, "sub", "deep", "changed.txt")).read() == "one\n")
    check("syncdeep: and what the mirror did not have went (to the trash)",
          not os.path.exists(os.path.join(right, "extra")))
    s.quit()

    # a server on the right
    remote = os.path.join(root, "remote")
    os.makedirs(remote)
    open(os.path.join(remote, "server_only.txt"), "w").write("from the server\n")
    local = os.path.join(root, "local")
    os.makedirs(local)
    open(os.path.join(local, "local_only.txt"), "w").write("from here\n")
    server = subprocess.Popen(
        ["python3", os.path.join(os.path.dirname(os.path.abspath(__file__)),
                                 "ftp_server.py"), remote],
        stdout=subprocess.PIPE,
    )
    try:
        line = server.stdout.readline().decode().split()
        port = line[1]
        s = Session(local, home, args=(local, local))
        s.send(b"\t", wait=STEP)
        s.send(f"cd ftp://tester@127.0.0.1:{port}/\r".encode(), wait=STEP * 2)
        wait_for(s, "password")
        s.send(b"secret\r", wait=STEP)
        check("syncdeep: the right panel is on the server",
              wait_for(s, "ftp://tester@127.0.0.1"))
        s.send(b"\x1b[20~", wait=STEP)
        s.send(b"cz", wait=STEP)
        s.send(b"q", wait=STEP * 3)
        check("syncdeep: a plan against a server",
              wait_for(s, "server_only.txt") and "local_only.txt" in s.screen(),
              s.screen())
        s.send(b"\r", wait=STEP * 4)
        check("syncdeep: it ran against the server", wait_for(s, "done -"))
        check("syncdeep: uploaded", os.path.exists(os.path.join(remote, "local_only.txt")))
        check("syncdeep: downloaded",
              os.path.exists(os.path.join(local, "server_only.txt")))
        s.quit()
    finally:
        server.terminate()
        server.wait()
    shutil.rmtree(root)


def test_undo():
    """F6 puts a file somewhere else; C-x u puts it back, and a second
    C-x u is the redo."""
    root, play, home = sandbox()
    os.makedirs(os.path.join(play, "out"))
    open(os.path.join(play, "note.txt"), "w").write("kept\n")

    s = Session(play, home, args=(play, os.path.join(play, "out")))
    s.send(b"\x13note\r", wait=STEP)          # quick search -> note.txt
    s.send(F6, wait=STEP)
    s.send(b"\x15" + os.path.join(play, "out").encode() + b"/\r", wait=STEP * 3)
    check("undo: the move ran", wait_for(s, "done -"))
    check("undo: it moved", os.path.exists(os.path.join(play, "out", "note.txt"))
          and not os.path.exists(os.path.join(play, "note.txt")))

    s.send(b"\x18", wait=STEP)                # C-x
    s.send(b"u", wait=STEP)
    check("undo: it asks first", wait_for(s, "Put"), s.screen())
    s.send(b"\r", wait=STEP * 3)
    check("undo: the undo ran", wait_for(s, "done -"))
    check("undo: the file came back", os.path.exists(os.path.join(play, "note.txt"))
          and not os.path.exists(os.path.join(play, "out", "note.txt")))

    # the undo is itself a move, so undoing it is a redo
    s.send(b"\x18u", wait=STEP)
    s.send(b"\r", wait=STEP * 3)
    check("undo: the redo ran", wait_for(s, "done -"))
    check("undo: and it went back out",
          os.path.exists(os.path.join(play, "out", "note.txt")))

    # nothing left to undo once the log is spent... it is spent by use,
    # so a fresh session has nothing
    s.quit()
    s = Session(play, home, args=(play, os.path.join(play, "out")))
    s.send(b"\x18u", wait=STEP * 2)
    check("undo: a fresh session has nothing to undo",
          wait_for(s, "nothing to undo"))
    s.quit()
    shutil.rmtree(root)


def trash_infos(home):
    """The .trashinfo names in the sandbox's home trash."""
    info = os.path.join(home, ".local", "share", "Trash", "info")
    return sorted(os.listdir(info)) if os.path.isdir(info) else []


def test_trash():
    """PLAN5 S5: trash:// lists what F8 threw away and says where from;
    F6 puts back, F8 deletes for good, and C-x u takes an F8 back."""
    root, play, home = sandbox()
    name = "doomed-%d.txt" % os.getpid()
    doomed = os.path.join(play, name)
    open(doomed, "w").write("still here\n")
    s = Session(play, home, args=(play, play))

    # F8, then C-x u takes it back out of the trash
    s.send(b"\x13" + name[:6].encode() + b"\r", wait=STEP)
    s.send(F8, wait=STEP)
    s.send(b"\r", wait=STEP * 3)
    check("trash: F8 threw it away", not os.path.exists(doomed))
    s.send(b"\x18u", wait=STEP)
    check("trash: C-x u lists what it can undo",
          wait_until(s, lambda: "out of the trash" in s.screen() and name in s.screen()), s.screen())
    s.send(b"\r", wait=STEP * 3)
    check("trash: and Enter took it back out",
          wait_for(s, "done -") and os.path.exists(doomed))

    # into the trash panel: it says where a thing came from
    s.send(b"\x12", wait=STEP)              # Ctrl+R: the file is back
    s.send(b"\x13" + name[:6].encode() + b"\r", wait=STEP)
    s.send(F8, wait=STEP)
    s.send(b"\r", wait=STEP * 3)
    check("trash: thrown away again", not os.path.exists(doomed))
    s.send(b"\t", wait=STEP)                # the other panel
    s.send(b"cd trash://\r", wait=STEP * 2)
    check("trash: the panel opens on it", wait_for(s, "trash:///"), s.screen())
    check("trash: it lists what was thrown away", wait_until(s, lambda: name in s.screen()), s.screen())
    s.send(b"\x13" + name[:6].encode() + b"\r", wait=STEP)
    check("trash: the line under it says where it came from",
          wait_for(s, "from /tmp/"), s.screen()[-600:])

    # F6 puts it back where it came from
    s.send(b"\x1b[17~", wait=STEP)          # F6
    check("trash: F6 asks to put it back", wait_for(s, "Put"), s.screen())
    s.send(b"\r", wait=STEP * 3)
    check("trash: and did", wait_for(s, "done -") and os.path.exists(doomed))
    check("trash: which emptied the trash of it", trash_infos(home) == [],
          str(trash_infos(home)))

    # F8 in the trash is for good
    s.send(b"\t", wait=STEP)
    s.send(b"\x12", wait=STEP)
    s.send(b"\x13" + name[:6].encode() + b"\r", wait=STEP)
    s.send(F8, wait=STEP)
    s.send(b"\r", wait=STEP * 3)
    s.send(b"\t", wait=STEP)
    s.send(b"\x12", wait=STEP)              # the trash panel again
    check("trash: in the trash once more", trash_infos(home) != [])
    s.send(b"\x13" + name[:6].encode() + b"\r", wait=STEP)
    s.send(F8, wait=STEP)
    check("trash: F8 there says it is for good", wait_for(s, "for good"), s.screen())
    s.send(b"y", wait=STEP * 3)
    check("trash: and it is gone for good",
          trash_infos(home) == [] and not os.path.exists(doomed),
          str(trash_infos(home)))
    s.quit()
    shutil.rmtree(root)


def test_shellpanel():
    """PLAN5 S7: docker://, podman://, k8s://, adb:// and sudo:// are
    panels on a shell a local command reaches - here a docker that runs
    what it is given right here, which is all the transport needs."""
    root, play, home = sandbox()
    bin_dir = os.path.join(root, "bin")
    os.makedirs(bin_dir)
    fake = os.path.join(bin_dir, "docker")
    open(fake, "w").write("#!/bin/sh\n# docker exec -i NAME sh -c CMD\nshift 3\nexec \"$@\"\n")
    os.chmod(fake, 0o755)
    box = os.path.join(root, "box")
    os.makedirs(box)
    open(os.path.join(box, "in the box.txt"), "w").write("inside\n")
    open(os.path.join(play, "upload.txt"), "w").write("going in\n")
    env = {"PATH": bin_dir + ":" + os.environ["PATH"]}
    s = Session(play, home, args=(play, play), env=env)
    s.send(b"\t", wait=STEP)
    s.send(f"cd docker://web{box}\r".encode(), wait=STEP * 2)
    # "docker://web" is in the connecting message too: wait for what
    # only the panel on the container can show
    check("shellpanel: the panel is in the container",
          wait_for(s, "in the box.txt") and "docker://web" in s.screen(), s.screen())
    s.send(b"\x13in the\r", wait=STEP)
    s.send(F3, wait=STEP * 2)
    check("shellpanel: F3 reads through it", wait_for(s, "inside"), s.screen())
    s.send(b"q", wait=STEP)
    # F5 out, F5 in
    s.keys(F5, b"\r", wait=STEP * 3)
    check("shellpanel: copied out", wait_for(s, "done -")
          and os.path.exists(os.path.join(play, "in the box.txt")))
    s.send(b"\t", wait=STEP)
    s.send(b"\x13upload\r", wait=STEP)
    s.keys(F5, b"\r", wait=STEP * 3)
    check("shellpanel: copied in",
          open(os.path.join(box, "upload.txt")).read() == "going in\n"
          if os.path.exists(os.path.join(box, "upload.txt")) else False)
    s.quit()
    shutil.rmtree(root)


def test_palette():
    """PLAN5 S7: Alt+X lists every action by name, with its menu label
    and its key, finds one by a few letters, and runs it."""
    root, play, home = sandbox()
    other = os.path.join(root, "other")
    os.makedirs(other)
    s = Session(play, home, args=(play, other))
    s.send(b"\x1bx", wait=STEP)
    scr = s.screen()
    check("palette: Alt+X opens it", "Command palette" in scr, scr)
    s.send(b"swap", wait=STEP)
    scr = s.screen()
    check("palette: a few letters find the action",
          "swap-panels" in scr and "ctrl+u" in scr.lower(), scr)
    s.send(b"\r", wait=STEP * 2)
    title = s.screen().split("\n")[0]
    check("palette: Enter runs it - the panels swapped",
          title.find("other") < title.find("play"), title)
    s.quit()
    shutil.rmtree(root)


def test_gitactions():
    """PLAN6 T6: stage the file under the cursor, and switch branch from
    a list - both through the palette."""
    if shutil.which("git") is None:
        print("SKIP gitactions (no git)")
        return
    root, play, home = sandbox()
    env = {**os.environ, "HOME": home, "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@x",
           "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@x"}
    git = lambda *a: subprocess.run(["git", *a], cwd=play, env=env, check=True,
                                    capture_output=True, text=True).stdout
    git("init", "-q")
    open(os.path.join(play, "tracked.txt"), "w").write("one\n")
    git("add", "tracked.txt")
    git("commit", "-q", "-m", "first")
    git("branch", "feature")
    open(os.path.join(play, "tracked.txt"), "w").write("two\n")
    s = Session(play, home)
    s.send(b"\x13tracked", wait=STEP)
    s.send(b"\x1bx", wait=STEP)
    s.send(b"git-stage\r", wait=STEP * 2)
    check("git: staged from the palette", wait_for(s, "staged 1"), s.screen())
    check("git: the index has it", "M  tracked.txt" in git("status", "--short"),
          git("status", "--short"))
    git("commit", "-q", "-m", "second")
    s.send(b"\x1bx", wait=STEP)
    s.send(b"git-branch\r", wait=STEP * 2)
    scr = s.screen()
    check("git: the branches are listed", "Switch branch" in scr and "feature" in scr, scr)
    s.send(b"f\r", wait=STEP * 2)
    check("git: switched", wait_for(s, "on feature now"), s.screen())
    check("git: the work tree followed",
          open(os.path.join(play, "tracked.txt")).read() == "one\n")
    s.quit()
    shutil.rmtree(root)


def test_gutter():
    """PLAN6 T7: with line numbers on, a line changed since the file was
    opened is marked in the gutter, and saving clears the mark."""
    root, play, home = sandbox()
    cfg = os.path.join(home, ".config", "rcmd", "config.toml")
    os.makedirs(os.path.dirname(cfg), exist_ok=True)
    open(cfg, "w").write("edit_line_numbers = true\n")
    open(os.path.join(play, "notes.txt"), "w").write("alpha\nbeta\ngamma\n")
    s = Session(play, home)
    s.send(b"\x13notes", wait=STEP)
    s.send(F4, wait=STEP * 2)
    s.send(DOWN + b"Z", wait=STEP)
    scr = s.screen()
    check("gutter: the changed line is marked", re.search(r"2 ~Zbeta", scr) is not None, scr)
    check("gutter: the others are not", re.search(r"1  alpha", scr) is not None, scr)
    s.send(F2, wait=STEP * 2)
    scr = s.screen()
    check("gutter: saving clears the mark", re.search(r"2  Zbeta", scr) is not None, scr)
    s.send(F10, wait=STEP)
    s.quit()
    shutil.rmtree(root)


def test_clickconfirm():
    """PLAN6 T9: the buttons of a confirmation take a click - here the
    No of a delete, which leaves the file, then the Yes."""
    root, play, home = sandbox()
    target = os.path.join(play, "doomed.txt")
    open(target, "w").write("x\n")
    s = Session(play, home)
    s.send(b"\x13doomed", wait=STEP)

    def button(label):
        # where the dialog drew it: the row and column of "[ Label ]"
        for row, line in enumerate(s.screen().split("\n")):
            at = line.find("[ " + label)
            if at >= 0:
                return click(at + 3, row + 1)
        return b""

    s.send(F8, wait=STEP * 2)
    s.send(button("No"), wait=STEP * 2)
    check("clickconfirm: No closes the question and keeps the file",
          os.path.exists(target) and "[ Yes" not in s.screen(), s.screen())
    s.send(F8, wait=STEP * 2)
    s.send(button("Yes"), wait=STEP * 3)
    wait_for(s, "done", timeout=5)
    check("clickconfirm: Yes deletes it", not os.path.exists(target), s.screen())

    # chmod: a click flips a bit, and a click on Set applies it
    script = os.path.join(play, "run.sh")
    open(script, "w").write("#!/bin/sh\n")
    os.chmod(script, 0o644)
    s.send(b"\x12", wait=STEP)
    s.send(b"\x13run", wait=STEP)
    s.send(b"\x18c", wait=STEP * 2)
    for row, line in enumerate(s.screen().split("\n")):
        at = line.find("[ ] exec    owner")
        if at >= 0:
            s.send(click(at + 2, row + 1), wait=STEP)
            break
    check("clickconfirm: a click flips a chmod bit", wait_for(s, "octal 744"), s.screen())
    s.send(button("Set"), wait=STEP * 2)
    check("clickconfirm: Set is a click too",
          os.stat(script).st_mode & 0o777 == 0o744, oct(os.stat(script).st_mode))
    s.quit()
    shutil.rmtree(root)


def test_calc():
    """PLAN7 U5: `= expr` on the command line is worked out in place -
    the answer on the status line and on the command line, never run."""
    root, play, home = sandbox()
    s = Session(play, home)
    s.send(b"= 2*(3+4) + 0x10\r", wait=STEP * 2)
    scr = s.screen()
    check("calc: the answer is on the status line", "= 30  (0x1e)" in scr, scr)
    check("calc: and on the command line to go on from", "$ = 30" in scr, scr)
    s.send(b" / 4\r", wait=STEP * 2)
    check("calc: going on from it", wait_for(s, "= 7.5"), s.screen())
    s.send(b"\x1b", wait=STEP)                 # Esc Esc clears the line
    s.send(b"\x1b", wait=STEP)
    s.send(b"= 1 / 0\r", wait=STEP * 2)
    check("calc: nonsense says so", wait_for(s, "division by zero"), s.screen())
    s.quit()
    shutil.rmtree(root)


def test_scrollbar():
    """PLAN7 U4: a listing longer than the panel draws a scrollbar on
    its right edge, and a click at the bar's foot goes to the end."""
    root, play, home = sandbox()
    for n in range(80):
        open(os.path.join(play, f"file{n:02}.txt"), "w").write("x")
    s = Session(play, home)
    rows = s.screen().split("\n")
    thumb = [(r, line.find("█")) for r, line in enumerate(rows) if "█" in line]
    check("scrollbar: a long listing draws one", bool(thumb), s.screen())
    if thumb:
        col = thumb[0][1]
        # the track runs down from the thumb to the frame's separator
        foot = thumb[0][0]
        while len(rows[foot + 1]) > col and rows[foot + 1][col] in "│█":
            foot += 1
        s.send(click(col + 1, foot + 1), wait=STEP * 2)
        check("scrollbar: a click at its foot goes to the end",
              "file79.txt" in status_line(s), status_line(s))
    s.quit()
    shutil.rmtree(root)


def test_flatview():
    """PLAN7 U2: Ctrl+B lists every file under the panel's directory in
    one listing, and Ctrl+B again puts the directory back."""
    root, play, home = sandbox()
    os.makedirs(os.path.join(play, "sub", "deeper"))
    open(os.path.join(play, "top.txt"), "w").write("t")
    open(os.path.join(play, "sub", "mid.txt"), "w").write("m")
    open(os.path.join(play, "sub", "deeper", "low.txt"), "w").write("l")
    s = Session(play, home)
    s.send(b"\x02", wait=STEP * 2)
    wait_for(s, "match(es)")
    scr = s.screen()
    check("flatview: every file, relative paths as names",
          "sub/deeper/low.txt" in scr and "sub/mid.txt" in scr and "top.txt" in scr, scr)
    left = "\n".join(line[:COLS // 2] for line in scr.split("\n"))
    check("flatview: files only - no directory rows",
          "/sub" not in left and "flat:" in left, left)
    s.send(b"\x02", wait=STEP * 2)
    scr = s.screen()
    check("flatview: Ctrl+B again is the directory",
          "sub/mid.txt" not in scr and "flat:" not in scr, scr)
    s.quit()
    shutil.rmtree(root)


def test_diskusage():
    """PLAN7 U1: disk usage mode sizes every directory, lists biggest
    first with a bar each, and goes back to the order it replaced."""
    root, play, home = sandbox()
    for name, size in (("aaa-small", 1000), ("zzz-big", 400_000)):
        os.makedirs(os.path.join(play, name, "inner"))
        open(os.path.join(play, name, "inner", "blob"), "wb").write(b"x" * size)
    open(os.path.join(play, "mid.bin"), "wb").write(b"y" * 100_000)
    s = Session(play, home)
    s.send(b"\x1bx", wait=STEP)
    s.send(b"disk-usage\r", wait=STEP * 2)
    # the files show their sizes at once and mid.bin the whole bar; the
    # directories are summed after, and the order is right once zzz-big
    # has the bar
    deadline = time.time() + 10
    while time.time() < deadline and not any(
            "zzz-big" in l and "[##########]" in l for l in s.screen().split("\n")):
        s.drain(0.2)
    left = [line[:COLS // 2] for line in s.screen().split("\n")]
    # listing rows carry a bar; the status line names a directory too
    names = [l for l in left if "[" in l and ("zzz-big" in l or "mid.bin" in l
                                               or "aaa-small" in l)]
    check("diskusage: the header says Usage", any("Usage" in l for l in left), "\n".join(left))
    check("diskusage: biggest first, files among directories",
          len(names) == 3 and "zzz-big" in names[0] and "mid.bin" in names[1],
          "\n".join(names))
    check("diskusage: the biggest has the whole bar", "[##########]" in names[0] if names else False,
          "\n".join(names))
    s.send(b"\x1bx", wait=STEP)
    s.send(b"disk-usage\r")
    wait_until(s, lambda: "Command palette" not in s.screen()
               and any("Modify time" in l[:COLS // 2] for l in s.screen().split("\n")))
    left = [line[:COLS // 2] for line in s.screen().split("\n")]
    names = [l for l in left if ("zzz-big" in l or "aaa-small" in l) and "bytes in" not in l]
    check("diskusage: off, the order it replaced is back",
          any("Modify time" in l for l in left) and len(names) == 2 and "aaa-small" in names[0],
          "\n".join(left))
    s.quit()
    shutil.rmtree(root)


def test_nestedarchive():
    """PLAN7 U0: Enter on an archive inside an archive opens it, and ..
    at its top comes back to it where it was."""
    import io
    root, play, home = sandbox()
    inner = io.BytesIO()
    with zipfile.ZipFile(inner, "w") as z:
        z.writestr("deep.txt", "at the bottom\n")
    with zipfile.ZipFile(os.path.join(play, "outer.zip"), "w") as z:
        z.writestr("box/inner.zip", inner.getvalue())
    s = Session(play, home)
    s.send(b"\x13outer", wait=STEP)
    s.send(b"\r", wait=STEP * 2)                 # into outer.zip
    s.send(b"\x13box", wait=STEP)
    s.send(b"\r", wait=STEP * 2)                 # into box/
    s.send(b"\x13inner", wait=STEP)
    s.send(b"\r", wait=STEP * 2)                 # into inner.zip
    scr = s.screen()
    check("nestedarchive: the inner archive opens",
          "deep.txt" in scr and "inner.zip://" in scr.split("\n")[0], scr)
    s.send(HOME_K + b"\r", wait=STEP * 2)        # .. at its top
    scr = s.screen()
    check("nestedarchive: .. comes back to it in the outer one",
          "outer.zip://box" in scr.split("\n")[0] and "inner.zip" in status_line(s), scr)
    s.quit()
    shutil.rmtree(root)


def test_duplicates():
    """PLAN7 U3: find duplicates lists files with a twin, group by group,
    every copy but the first marked - F8 then keeps one of each."""
    root, play, home = sandbox()
    os.makedirs(os.path.join(play, "sub"))
    for name in ("a.txt", "sub/b.txt", "sub/c.txt"):
        open(os.path.join(play, name), "w").write("the same words\n")
    open(os.path.join(play, "alone.txt"), "w").write("nobody else\n")
    s = Session(play, home)
    s.send(b"\x1bx", wait=STEP)
    s.send(b"find-duplicates\r", wait=STEP * 2)
    wait_for(s, "match(es)")
    scr = s.screen()
    left = "\n".join(line[:COLS // 2] for line in scr.split("\n"))
    check("duplicates: the three copies are listed, the loner is not",
          "a.txt" in left and "sub/b.txt" in left and "sub/c.txt" in left
          and "alone.txt" not in left, left)
    check("duplicates: all but one are marked", "in 2 file(s)" in scr, scr)
    s.send(F8, wait=STEP * 2)
    s.send(b"y", wait=STEP * 3)
    wait_for(s, "done", timeout=5)
    left_over = [n for n in ("a.txt", "sub/b.txt", "sub/c.txt")
                 if os.path.exists(os.path.join(play, n))]
    check("duplicates: F8 keeps one of each", left_over == ["a.txt"], left_over)
    s.quit()
    shutil.rmtree(root)


def test_processes():
    """PLAN7 U7: proc:// lists the running processes; Enter says how one
    was started, F3 shows its environment, F8 ends it with SIGTERM and
    Shift+F8 with SIGKILL, each after asking."""
    root, play, home = sandbox()
    # a process of a name nothing else has: the kernel names it after
    # the file it was started from, a link to python here
    naps = []
    for name in ("rcmdnapa", "rcmdnapb"):
        os.symlink(sys.executable, os.path.join(play, name))
        naps.append(subprocess.Popen(
            [os.path.join(play, name), "-c", "import time; time.sleep(300)"],
            env={"PATH": os.environ.get("PATH", ""), "RCMD_NAP": "marker-" + name}))
    s = Session(play, home)
    s.send(b"\x1bx", wait=STEP)
    s.send(b"processes\r", wait=STEP * 2)
    first = f"rcmdnapa {naps[0].pid}"
    s.send(b"\x13rcmdnapa", wait=STEP)
    s.send(b"\x1b", wait=STEP)
    scr = s.screen()
    left = "\n".join(line[:COLS // 2] for line in scr.split("\n"))
    check("processes: listed as name and pid, with the process columns",
          first in left and "CPU%" in left and "Started" in left, left)
    s.send(b"\r", wait=STEP)
    check("processes: Enter says how it was started",
          wait_for(s, "time.sleep(300)"), s.screen())
    s.send(F3, wait=STEP * 2)
    check("processes: F3 shows the environment",
          wait_for(s, "RCMD_NAP=marker-rcmdnapa"), s.screen())
    s.send(b"q", wait=STEP)
    s.send(F8, wait=STEP)
    check("processes: F8 asks first", wait_for(s, "SIGTERM"), s.screen())
    s.send(b"y", wait=STEP * 3)
    try:
        code = naps[0].wait(timeout=5)
    except subprocess.TimeoutExpired:
        code = None
    check("processes: F8 sent SIGTERM", code == -signal.SIGTERM, code)
    s.send(b"\x12", wait=STEP * 2)             # C-r: reaped now, not a zombie
    check("processes: the ended one leaves the listing", first not in s.screen(), s.screen())
    s.send(b"\x13rcmdnapb", wait=STEP)
    s.send(b"\x1b", wait=STEP)
    s.send(SF8, wait=STEP)
    check("processes: Shift+F8 asks to kill", wait_for(s, "SIGKILL"), s.screen())
    s.send(b"y", wait=STEP * 3)
    try:
        code = naps[1].wait(timeout=5)
    except subprocess.TimeoutExpired:
        code = None
    check("processes: Shift+F8 sent SIGKILL", code == -signal.SIGKILL, code)
    for nap in naps:
        if nap.poll() is None:
            nap.kill()
    s.quit()
    shutil.rmtree(root)


def test_sortgroups():
    """PLAN7 U6: [[sort_group]] pins masks ahead of the listing or
    behind it whatever the key, and sort-groups turns them off."""
    root, play, home = sandbox()
    cfg = os.path.join(home, ".config", "rcmd", "config.toml")
    os.makedirs(os.path.dirname(cfg), exist_ok=True)
    open(cfg, "w").write(
        '[[sort_group]]\nmatch = "*.rs"\n\n'
        '[[sort_group]]\nmatch = "*.o"\nplace = "last"\n')
    for name in ("a.o", "b.txt", "z.rs", "c.txt"):
        open(os.path.join(play, name), "w").write(name)

    def order(s):
        left = [line[:COLS // 2] for line in s.screen().split("\n")]
        names = []
        for line in left:
            for name in ("a.o", "b.txt", "c.txt", "z.rs"):
                if f" {name} " in line or line.startswith(f"│ {name}"):
                    names.append(name)
        return names

    s = Session(play, home)
    s.send(b"\x12", wait=STEP)
    check("sortgroups: *.rs first, *.o last",
          order(s) == ["z.rs", "b.txt", "c.txt", "a.o"], order(s))
    s.send(b"\x1bx", wait=STEP)
    s.send(b"sort-groups\r", wait=STEP * 2)
    check("sortgroups: off, the names alone decide",
          order(s) == ["a.o", "b.txt", "c.txt", "z.rs"], order(s))
    s.quit()
    shutil.rmtree(root)


def test_briefcolumns():
    """Left and Right in a listing of several columns go a column
    across, as mc's do - with lynx-like motion on too, where they
    would otherwise leave or enter a directory."""
    root, play, home = sandbox()
    cfg = os.path.join(home, ".config", "rcmd", "config.toml")
    os.makedirs(os.path.dirname(cfg), exist_ok=True)
    open(cfg, "w").write('lynx = true\nlisting = "brief"\nbrief_columns = 2\n')
    for n in range(60):
        os.makedirs(os.path.join(play, f"d{n:02}"))
    s = Session(play, home)
    title = s.screen().split("\n")[0]
    s.send(RIGHT, wait=STEP)
    scr = s.screen()
    mini = [l for l in scr.split("\n") if "d" in l and "drwx" in l]
    check("briefcolumns: Right goes a column across, not into d00",
          scr.split("\n")[0] == title and mini and "d00" not in mini[0], scr)
    s.send(LEFT, wait=STEP)
    check("briefcolumns: Left comes back, not up a directory",
          wait_until(s, lambda: s.screen().split("\n")[0] == title and "UP--DIR" in s.screen()), s.screen())
    s.quit()
    shutil.rmtree(root)


def test_sortgroupdialog():
    """Sort groups made in the dialog: the categories ticked and put in
    order, a group from the cursor's extension, the Kind column naming
    them, and the state file keeping them."""
    root, play, home = sandbox()
    names = ("a.jpg", "b.PNG", "c.txt", "clip.mkv", "book.epub", "data.XYZ")
    for name in names:
        open(os.path.join(play, name), "w").write(name)

    def left(s):
        # the listing only: the line under it repeats the cursor's name
        lines = [line[:COLS // 2] for line in s.screen().split("\n")]
        end = next((i for i, l in enumerate(lines) if l.startswith("├")), len(lines))
        return lines[:end]

    def order(s):
        found = []
        for line in left(s):
            for name in names:
                if f" {name} " in line or line.startswith(f"│ {name}"):
                    found.append(name)
        return found

    def kind(s, name):
        # what stands under the Kind heading on the entry's row
        lines = left(s)
        at = next((l.find("Kind") for l in lines if "Kind" in l), -1)
        line = next((l for l in lines if f" {name} " in l), "")
        return line[at - 2:at + 6].strip() if at >= 0 and line else None

    s = Session(play, home)
    s.send(b"\x1bx", wait=STEP)
    s.send(b"edit-sort-groups\r", wait=STEP * 2)
    scr = s.screen()
    check("sortgroupdialog: the categories are offered",
          " Group by kind of file " in scr and "@pictures" in scr and "@ebooks" in scr, scr)
    # Pictures on; Ebooks on and moved above it
    s.send(b" ", wait=STEP)
    s.send(DOWN * 3, wait=STEP)
    s.send(b" ", wait=STEP)
    s.send(b"\x1b[1;3A" * 3, wait=STEP)
    s.send(b"\r", wait=STEP * 2)
    check("sortgroupdialog: ebooks, pictures, then the rest",
          order(s) == ["book.epub", "a.jpg", "b.PNG", "c.txt", "clip.mkv", "data.XYZ"],
          order(s))
    check("sortgroupdialog: a Kind column names the groups",
          kind(s, "book.epub") == "Ebooks"
          and kind(s, "b.PNG") == "Pictures" and kind(s, "c.txt") == "",
          [kind(s, n) for n in names])
    s.send(HOME_K + DOWN * 2, wait=STEP)
    check("sortgroupdialog: the line under the panel names the cursor's group",
          wait_for(s, "a.jpg  [Pictures]"), s.screen())
    # Cancel keeps what there was: untick Ebooks, Tab to the buttons,
    # Right to Cancel, Enter
    s.send(b"\x1bx", wait=STEP)
    s.send(b"edit-sort-groups\r", wait=STEP * 2)
    check("sortgroupdialog: the dialog has OK and Cancel",
          wait_for(s, "[ OK ] [ Cancel ]"), s.screen())
    s.send(b" \t" + RIGHT + b"\r", wait=STEP * 2)
    check("sortgroupdialog: Cancel changes nothing",
          wait_until(s, lambda: order(s)[:3] == ["book.epub", "a.jpg", "b.PNG"]), order(s))
    # and with the mouse: a click on Cancel closes it, nothing changed
    s.send(b"\x1bx", wait=STEP)
    s.send(b"edit-sort-groups\r", wait=STEP * 2)
    s.send(b" ", wait=STEP)
    lines = s.screen().split("\n")
    at = next((i for i, l in enumerate(lines) if "[ Cancel ]" in l), None)
    if at is not None:
        s.send(click(lines[at].index("[ Cancel ]") + 3, at + 1), wait=STEP * 2)
    check("sortgroupdialog: a click on Cancel closes it",
          "Group by kind of file" not in s.screen()
          and order(s)[:3] == ["book.epub", "a.jpg", "b.PNG"], s.screen())
    # the switch: this panel by name alone, the groups kept for later
    s.send(b"\x1bx", wait=STEP)
    s.send(b"edit-sort-groups\r", wait=STEP * 2)
    s.send(UP + b" \r", wait=STEP * 2)
    check("sortgroupdialog: the switch turns them off for the panel",
          wait_until(s, lambda: order(s)[:3] == ["a.jpg", "b.PNG", "book.epub"]), order(s))
    s.send(b"\x1bx", wait=STEP)
    s.send(b"edit-sort-groups\r", wait=STEP * 2)
    s.send(UP + b" \r", wait=STEP * 2)
    check("sortgroupdialog: ...and back on",
          wait_until(s, lambda: order(s)[:3] == ["book.epub", "a.jpg", "b.PNG"]), order(s))
    # + on the last file: a group of its extension as it is spelled,
    # after the others
    s.send(END, wait=STEP)
    s.send(b"\x1bx", wait=STEP)
    s.send(b"edit-sort-groups\r", wait=STEP * 2)
    s.send(b"+", wait=STEP)
    s.send(b"\r", wait=STEP * 2)
    check("sortgroupdialog: + grouped the cursor's extension",
          order(s)[:4] == ["book.epub", "a.jpg", "b.PNG", "data.XYZ"]
          and kind(s, "data.XYZ") == "XYZ", order(s))
    s.quit()
    state = open(os.path.join(home, ".local", "state", "rcmd", "state.toml")).read()
    check("sortgroupdialog: the state file keeps the groups",
          state.index('"@ebooks"') < state.index('"@pictures"') < state.index('"*.XYZ,*.xyz"'),
          state)
    # the next start has them without the dialog
    s = Session(play, home)
    check("sortgroupdialog: a new start lists in the groups",
          order(s)[:4] == ["book.epub", "a.jpg", "b.PNG", "data.XYZ"], order(s))
    s.quit()
    shutil.rmtree(root)


def test_reloadconfig():
    """config.toml saved in the editor edit-config opened is read again
    and what it changed applies at once; a file that does not parse
    changes nothing and says where; reload-config reads an edit made
    anywhere else."""
    root, play, home = sandbox()
    cfg = os.path.join(home, ".config", "rcmd", "config.toml")
    for name in ("a.o", "b.txt", "z.rs"):
        open(os.path.join(play, name), "w").write(name)

    def order(s):
        lines = [line[:COLS // 2] for line in s.screen().split("\n")]
        end = next((i for i, l in enumerate(lines) if l.startswith("├")), len(lines))
        found = []
        for line in lines[:end]:
            for name in ("a.o", "b.txt", "z.rs"):
                if f" {name} " in line:
                    found.append(name)
        return found

    s = Session(play, home)
    s.send(b"\x1bx", wait=STEP)
    s.send(b"edit-config\r", wait=STEP * 2)
    # at the end: the harness's own subshell line is at the top, and a
    # table above it would take it in
    s.send(b"\x1b[1;5F", wait=STEP)
    s.send(b'\r[[sort_group]]\rmatch = "*.rs"\r', wait=STEP)
    s.send(F2, wait=STEP * 2)
    check("reloadconfig: the save says what it applied",
          wait_for(s, "config reloaded - sort_group changed"), s.screen())
    s.send(F10, wait=STEP * 2)
    check("reloadconfig: the listing is grouped without a restart",
          order(s) == ["z.rs", "a.o", "b.txt"], order(s))

    # a typo: nothing of the file is applied, and the note says where
    s.send(b"\x1bx", wait=STEP)
    s.send(b"edit-config\r", wait=STEP * 2)
    s.send(b"theme = [\r", wait=STEP)
    s.send(F2, wait=STEP * 2)
    # where, and then why - in the parser's words, which change with it
    check("reloadconfig: a file that does not parse says where",
          wait_until(s, lambda: re.search(r"config: line \d+, column \d+: \w", s.screen()) is not None), s.screen())
    s.send(F10, wait=STEP * 2)
    check("reloadconfig: ...and the groups it had stand",
          order(s) == ["z.rs", "a.o", "b.txt"], order(s))

    # written by another program, read on asking
    open(cfg, "w").write('[[sort_group]]\nmatch = "*.o"\n')
    s.send(b"\x1bx", wait=STEP)
    s.send(b"reload-config\r", wait=STEP * 2)
    check("reloadconfig: reload-config reads an edit made elsewhere",
          order(s) == ["a.o", "b.txt", "z.rs"] and "config reloaded" in s.screen(),
          (order(s), s.screen()))
    s.quit()
    shutil.rmtree(root)


def test_disks():
    """PLAN8 D0: disks:// lists the mounted disks with their type, size,
    free space and a bar, and not the kernel's filesystems; F3 describes
    one, Enter opens it in the other panel, and nothing on the list is
    deleted."""
    root, play, home = sandbox()
    s = Session(play, home)
    # the menus are the panel's own: no CPU where there are no processes
    s.keys(b"\x1b[20~", b"s", wait=STEP)
    check("disks: a directory's sort order has no CPU",
          wait_for(s, " Sort order ") and "( ) Size" in s.screen()
          and "( ) CPU" not in s.screen(),
          s.screen())
    s.send(b"\x1b", wait=STEP)
    s.send(b"\x1b", wait=STEP)
    s.send(b"\x1bx", wait=STEP)
    s.send(b"disks\r", wait=STEP * 3)
    wait_for(s, "Mount point")
    s.keys(b"\x1b[20~", b"s", wait=STEP)
    check("disks: the disks' sort order sorts by what a disk has",
          wait_for(s, " Sort order ") and "( ) Size" in s.screen()
          and "( ) Modify time" not in s.screen() and "Group by kind" not in s.screen(),
          s.screen())
    s.send(b"\x1b", wait=STEP)
    s.send(b"\x1b", wait=STEP)
    lines = [line[:COLS // 2] for line in s.screen().split("\n")]
    rootrow = next((l for l in lines if l.startswith("│ / ")), "")
    check("disks: the palette's exact name opens the list",
          "disks://" in lines[0] and "Mount point" in lines[1], s.screen())
    check("disks: / is a row with its size and how full",
          "%" in rootrow and "[" in rootrow, rootrow)
    # 913.8G, not 935681M
    check("disks: sizes are read at a glance",
          re.search(r" \d+\.\dG ", rootrow) is not None, rootrow)
    s.send(b"\x1bx", wait=STEP)
    s.send(b"listing-long\r", wait=STEP * 2)
    check("disks: the long listing has no permissions, owner or group",
          "Perms" not in s.screen() and "Mount point" in s.screen(), s.screen())
    s.send(b"\x1bx", wait=STEP)
    s.send(b"listing-full\r", wait=STEP * 2)
    # hidden files are shown here, and still: disks, not the kernel's
    check("disks: only disks - no /proc, no tmpfs, no snaps",
          "/proc " not in s.screen() and "tmpfs" not in s.screen(), s.screen())
    s.send(HOME_K, wait=STEP)
    s.send(F3, wait=STEP * 2)
    check("disks: F3 describes the volume",
          wait_until(s, lambda: "mount point: /" in s.screen() and "inodes:" in s.screen()), s.screen())
    s.send(b"q", wait=STEP)
    s.send(b"\r", wait=STEP * 2)
    right = [line[COLS // 2:] for line in s.screen().split("\n")]
    check("disks: Enter opens it in the other panel",
          wait_until(s, lambda: right[0].startswith("┌ / ") and "in the other panel" in s.screen()), s.screen())
    s.send(F8, wait=STEP)
    check("disks: nothing is deleted from the list",
          wait_for(s, "only looked at"), s.screen())
    s.quit()
    shutil.rmtree(root)


def test_contextmenus():
    """The menus offer what the panel can do: git's entries in a work
    tree only, and on disks:// and proc:// a File menu of what those
    lists answer to rather than a dozen refusals."""
    root, play, home = sandbox()
    s = Session(play, home)

    def menu(right):
        s.send(b"\x1b[20~" + RIGHT * right, wait=STEP)
        scr = s.screen()
        s.send(b"\x1b", wait=STEP)
        return scr

    check("contextmenus: no git outside a work tree",
          "Git: stage" not in menu(2) and "Compare files" in menu(2), menu(2))
    if shutil.which("git"):
        subprocess.run(["git", "init", "-q", play], check=True)
        check("contextmenus: git's entries in a work tree",
              "Git: stage" in menu(2), menu(2))
    s.send(b"\x1bx", wait=STEP)
    s.send(b"disks\r", wait=STEP * 3)
    scr = menu(1)
    check("contextmenus: a disk's File menu is View, not a dozen refusals",
          "View" in scr and "Copy..." not in scr and "Make directory" not in scr, scr)
    s.send(b"\x1bx", wait=STEP)
    s.send(b"processes\r", wait=STEP * 3)
    wait_for(s, "Started")
    scr = menu(1)
    check("contextmenus: a process's File menu ends it, and says so",
          "End process (SIGTERM)" in scr and "Kill process" in scr
          and "Delete (trash)" not in scr and "Copy..." not in scr, scr)
    s.quit()
    shutil.rmtree(root)


def test_kittykeys():
    """PLAN5 S7: in a terminal that has the kitty keyboard protocol, rcmd
    turns it on - and an Esc is an Esc at once, with no prefix to wait
    out - and turns it off again on the way out."""
    root, play, home = sandbox()
    s = Session(play, home, env={"TERM": "xterm-kitty"}, kitty=True)
    check("kittykeys: the flags are pushed", b"\x1b[>1u" in s.buf, repr(s.buf[-300:]))
    s.send(F7, wait=STEP)
    check("kittykeys: a dialog is up", wait_for(s, "Create directory"), s.screen())
    s.send(b"\x1b[27u", wait=0.2, settle=0.1)   # Esc, as kitty sends it
    scr = s.screen()
    check("kittykeys: Esc closed it at once", "Create directory" not in scr
          and "ESC-" not in scr, scr)
    s.quit()
    check("kittykeys: and popped on the way out", b"\x1b[<1u" in s.buf or b"\x1b[<u" in s.buf,
          repr(s.buf[-300:]))
    shutil.rmtree(root)

    # a terminal that does not answer is never waited on
    root, play, home = sandbox()
    s = Session(play, home, env={"TERM": "xterm-kitty"})
    check("kittykeys: no answer, no flags", b"\x1b[>1u" not in s.buf)
    s.quit()
    shutil.rmtree(root)


def test_uservfs():
    """PLAN5 S7: a [[vfs]] rule makes a kind of file enterable, read
    through a list command and a copyout command - mc's extfs."""
    root, play, home = sandbox()
    cfg = os.path.join(home, ".config", "rcmd", "config.toml")
    os.makedirs(os.path.dirname(cfg), exist_ok=True)
    open(cfg, "w").write(
        "[[vfs]]\n"
        "match = \"*.box\"\n"
        "list = \"cat %f\"\n"
        "copyout = \"printf 'member %p' > %t\"\n")
    open(os.path.join(play, "thing.box"), "w").write(
        "-rw-r--r-- 1 u g 20 2024-01-01 00:00 inner/one.txt\n"
        "-rw-r--r-- 1 u g 9 Jan 01 2024 top.txt\n")
    s = Session(play, home)
    s.send(b"\x13thing\r", wait=STEP * 2)   # quick search: Enter goes in
    scr = s.screen()
    check("uservfs: Enter goes into the file",
          "inner" in scr and "top.txt" in scr and "thing.box" in scr, scr)
    s.send(b"\x13inner\r", wait=STEP)   # quick search: Enter goes in
    check("uservfs: and into its directories", wait_for(s, "one.txt"), s.screen())
    s.send(b"\x13one\r", wait=STEP)
    s.send(F3, wait=STEP * 2)
    check("uservfs: F3 reads a member through copyout",
          wait_for(s, "member inner/one.txt"), s.screen())
    s.send(b"q", wait=STEP)
    s.send(HOME_K + b"\r", wait=STEP)          # .. in inner
    s.send(HOME_K + b"\r", wait=STEP)          # .. at the top: back out
    check("uservfs: .. at the top comes back out", "Modify time" in s.screen()
          and "top.txt" not in s.screen(), s.screen())
    s.quit()
    shutil.rmtree(root)


def test_connections():
    """PLAN5 S7: saved connections, with the password in the keyring -
    here a stand-in secret-tool - and never in rcmd's own files."""
    root, play, home = sandbox()
    bindir = os.path.join(root, "bin")
    os.makedirs(bindir)
    fake = os.path.join(bindir, "secret-tool")
    open(fake, "w").write("""#!/bin/sh
dir="$HOME/.fake-keyring"; mkdir -p "$dir"
for a; do last="$a"; done
f="$dir/$(printf %s "$last" | tr '/:@' '___')"
case "$1" in
  store) cat > "$f" ;;
  lookup) [ -f "$f" ] && cat "$f" || exit 1 ;;
  clear) rm -f "$f" ;;
esac
""")
    os.chmod(fake, 0o755)
    remote_dir = os.path.join(root, "remote")
    os.makedirs(remote_dir)
    open(os.path.join(remote_dir, "on-the-server.txt"), "w").write("x\n")
    server = subprocess.Popen(
        ["python3", os.path.join(os.path.dirname(os.path.abspath(__file__)),
                                 "ftp_server.py"), remote_dir],
        stdout=subprocess.PIPE,
    )
    try:
        port = server.stdout.readline().decode().split()[1]
        url = f"ftp://tester@127.0.0.1:{port}/"
        env = {"PATH": bindir + ":" + os.environ["PATH"]}
        renv = dict(os.environ, HOME=home, XDG_RUNTIME_DIR=home)
        renv.pop("XDG_CONFIG_HOME", None)
        s = Session(play, home, env=env)
        subprocess.run([BIN, "--remote", "action connections"], env=renv, timeout=10)
        check("connections: the list opens", wait_for(s, "Connections"), s.screen())
        s.send(INSERT, wait=STEP)
        s.send(b"\x15" + f"srv {url}".encode() + b"\r", wait=STEP)
        check("connections: saved under its name", wait_for(s, "srv"), s.screen())
        s.send(b"k", wait=STEP)
        check("connections: k has the keyring keep its password",
              wait_for(s, "[keyring]"), s.screen())
        s.send(b"\r", wait=STEP * 2)
        check("connections: the first time, it asks",
              wait_for(s, "kept in the keyring"), s.screen())
        s.send(b"secret\r", wait=STEP)
        check("connections: connected", wait_for(s, "on-the-server.txt"), s.screen())
        check("connections: and the keyring has it",
              wait_for(s, "keyring keeps the password"), s.screen())
        s.quit()
        state = open(os.path.join(home, ".config", "rcmd", "state.toml")).read() \
            if os.path.exists(os.path.join(home, ".config", "rcmd", "state.toml")) else ""
        state += "".join(open(os.path.join(dp, f)).read()
                         for dp, _, fs in os.walk(os.path.join(home, ".local"))
                         for f in fs if f.endswith(".toml"))
        check("connections: the password is in no file of rcmd's",
              "srv" in state and "secret" not in state, state[:400])

        s = Session(play, home, env=env)
        subprocess.run([BIN, "--remote", "action connections"], env=renv, timeout=10)
        wait_for(s, "Connections")
        s.send(b"\r", wait=STEP * 2)
        check("connections: the next time, the keyring answers",
              wait_for(s, "on-the-server.txt") and "password" not in s.screen().lower(),
              s.screen())
        s.quit()
    finally:
        server.terminate()
        server.wait()
    shutil.rmtree(root)


def test_editdrag():
    """PLAN5 S8: dragging with the left button selects in the editor -
    in a terminal with button tracking as in the window."""
    root, play, home = sandbox()
    path = os.path.join(play, "words.txt")
    open(path, "w").write("hello world\n")
    s = Session(play, home, args=("-e", path))
    check("editdrag: the editor is up", wait_for(s, "hello world"), s.screen())
    # SGR mouse: press on the h (column 1, the first text row is row 2),
    # drag to just past "hello ", let go - then Delete takes the selection
    s.send(b"\x1b[<0;1;2M", wait=0.1, settle=0.05)
    s.send(b"\x1b[<32;4;2M", wait=0.1, settle=0.05)
    s.send(b"\x1b[<32;7;2M", wait=0.1, settle=0.05)
    s.send(b"\x1b[<0;7;2m", wait=STEP)
    s.send(b"\x1b[3~", wait=STEP)            # Delete
    check("editdrag: the dragged-over text went", "world" in s.screen()
          and "hello" not in s.screen(), s.screen())
    s.send(b"\x1b[12~", wait=STEP)           # F2 saves
    check("editdrag: and the file says so", open(path).read() == "world\n",
          repr(open(path).read()))
    s.send(b"\x1b[21~", wait=STEP)
    s.quit()
    shutil.rmtree(root)


def test_extract():
    """PLAN5 S9: Alt+F6 unpacks the archive under the cursor into the
    other panel, in a directory named after it."""
    import tarfile
    root, play, home = sandbox()
    other = os.path.join(root, "other")
    os.makedirs(other)
    src = os.path.join(root, "src")
    os.makedirs(os.path.join(src, "inner"))
    open(os.path.join(src, "top.txt"), "w").write("top\n")
    open(os.path.join(src, "inner", "deep.txt"), "w").write("deep\n")
    with tarfile.open(os.path.join(play, "bundle.tar.gz"), "w:gz") as tar:
        tar.add(os.path.join(src, "top.txt"), "top.txt")
        tar.add(os.path.join(src, "inner"), "inner")
    s = Session(play, home, args=(play, other))
    s.send(b"\x13bundle", wait=STEP)
    s.send(b"\x1b[17;3~", wait=STEP * 3)       # Alt+F6
    check("extract: it ran", wait_for(s, "done -"), s.screen())
    out = os.path.join(other, "bundle")
    check("extract: into a directory named after it",
          os.path.isfile(os.path.join(out, "top.txt"))
          and open(os.path.join(out, "inner", "deep.txt")).read() == "deep\n",
          str(os.listdir(other)))
    s.send(b"\x1b[17;3~", wait=STEP * 3)       # again: a new name, not an overwrite
    wait_for(s, "done -")
    check("extract: a second time goes beside the first",
          os.path.isdir(os.path.join(other, "bundle-1")), str(os.listdir(other)))
    s.quit()
    shutil.rmtree(root)


def test_pack():
    """M-F5 packs into an archive that is not there yet: the name says
    the container, and the other panel's directory is where it lands."""
    root, play, home = sandbox()
    os.makedirs(os.path.join(play, "out"))
    os.makedirs(os.path.join(play, "src"))
    open(os.path.join(play, "src", "one.txt"), "w").write("first\n")
    open(os.path.join(play, "src", "two.txt"), "w").write("second\n")
    open(os.path.join(play, "loose.txt"), "w").write("alone\n")

    s = Session(play, home, args=(play, os.path.join(play, "out")))
    s.send(b"\x13src", wait=STEP)            # quick search -> src; M-F5 ends it
    s.send(ALT_F5, wait=STEP)
    screen = s.screen()
    check("pack: the dialog names what it is packing", "Pack" in screen, screen)
    check("pack: it offers the other panel and a tarball name",
          "out/src.tar.gz" in screen.replace(" ", ""), screen)

    # take the offer of the directory but ask for a zip instead
    s.send(b"\x15" + os.path.join(play, "out", "box.zip").encode() + b"\r",
           wait=STEP * 3)
    check("pack: the job ran", wait_for(s, "done -"))
    with zipfile.ZipFile(os.path.join(play, "out", "box.zip")) as z:
        names = sorted(z.namelist())
        body = z.read("src/one.txt").decode()
    check("pack: the tree went in",
          names == ["src/", "src/one.txt", "src/two.txt"], names)
    check("pack: with its contents", body == "first\n")

    # two marked entries, and the default container this time
    s.send(HOME_K, wait=STEP)
    s.send(b"\x13loose", wait=STEP)
    s.send(INSERT, wait=STEP)                # mark loose.txt
    s.send(b"\x13src", wait=STEP)
    s.send(INSERT, wait=STEP)                # and src
    s.send(ALT_F5, wait=STEP)
    check("pack: two marked entries are named as two", wait_for(s, "2 items"))
    s.send(b"\x15" + os.path.join(play, "out", "both.tar.gz").encode() + b"\r",
           wait=STEP * 3)
    check("pack: the second job ran", wait_for(s, "done -"))

    # PLAN6 T5: a .tar.zst, stored, the level set with M-0 on the form
    s.send(HOME_K, wait=STEP)
    s.send(b"\x13src", wait=STEP)
    s.send(ALT_F5, wait=STEP)
    check("pack: the form offers a level", wait_for(s, "M-0..M-9"), s.screen())
    s.send(b"\x1b0", wait=STEP)
    check("pack: M-0 sets it", wait_for(s, "level 0"), s.screen())
    zst = os.path.join(play, "out", "src.tar.zst")
    s.send(b"\x15" + zst.encode() + b"\r", wait=STEP * 3)
    check("pack: the .tar.zst job ran", wait_for(s, "done -"))
    if shutil.which("zstd"):
        listing = subprocess.run(f"zstd -dc '{zst}' | tar tf -", shell=True,
                                 capture_output=True, text=True).stdout.split()
        check("pack: zstd and tar read it back",
              sorted(n.rstrip("/") for n in listing) == ["src", "src/one.txt", "src/two.txt"],
              listing)
    s.quit()
    with tarfile.open(os.path.join(play, "out", "both.tar.gz")) as t:
        names = sorted(m.name for m in t.getmembers() if m.isfile())
    check("pack: both entries went in",
          names == ["loose.txt", "src/one.txt", "src/two.txt"], names)
    shutil.rmtree(root)


def test_pack_failed_finish_keeps_the_archive():
    """Adding to a zip whose last bytes - the central directory - do not
    fit on the disk is a failed pack: the error is asked about and the
    archive is what it was, not a zip with no directory (PLAN11 D1.2).
    The disk is a file-size limit just under the finished archive's
    size, measured by packing the same thing once without one."""
    root, play, home = sandbox()
    out = os.path.join(play, "out")
    os.makedirs(out)
    open(os.path.join(play, "new.bin"), "wb").write(os.urandom(64 * 1024))

    def original(path):
        with zipfile.ZipFile(path, "w", zipfile.ZIP_STORED) as z:
            z.writestr("keep.txt", "kept\n" * 1000)
        return open(path, "rb").read()

    def pack_into(name, fsize=None):
        s = Session(play, home, args=(play, out), fsize=fsize)
        s.send(b"\x13new.b", wait=STEP)
        s.send(ALT_F5, wait=STEP)
        check(f"pack fail: the dialog for {name}", wait_for(s, "Pack"), s.screen())
        s.send(b"\x15" + os.path.join(out, name).encode() + b"\r", wait=STEP * 3)
        return s

    measured = os.path.join(out, "measure.zip")
    original(measured)
    s = pack_into("measure.zip")
    check("pack fail: the measuring pack ran", wait_for(s, "done -"))
    s.quit()
    size = os.path.getsize(measured)
    with zipfile.ZipFile(measured) as z:
        check("pack fail: the measuring pack added to the zip",
              sorted(z.namelist()) == ["keep.txt", "new.bin"], z.namelist())

    box = os.path.join(out, "box.zip")
    before = original(box)
    s = pack_into("box.zip", fsize=size - 8)
    check("pack fail: the failed finish is asked about",
          wait_for(s, "Skip all") and "archive" in s.screen(), s.screen())
    s.send(b"\x1b", wait=STEP * 2)
    check("pack fail: the archive is as it was",
          wait_until(s, lambda: open(box, "rb").read() == before))
    check("pack fail: no temp file is left beside it",
          sorted(os.listdir(out)) == ["box.zip", "measure.zip"], os.listdir(out))
    s.quit()
    shutil.rmtree(root)


def test_ftp_failed_transfer_keeps_the_source():
    """A move whose transfer the server fails is not a move: a STOR that
    ends 452 (no room) and a RETR that ends 426 (aborted) ask about the
    error, and the file they were moving is still there (PLAN11 D1.1).
    An overwrite whose copy will not go in keeps the old file (D1.3)."""
    root, play, home = sandbox()
    remote = os.path.join(root, "remote")
    os.makedirs(remote)
    open(os.path.join(remote, "abort-data.bin"), "wb").write(b"r" * 4096)
    open(os.path.join(play, "full-report.txt"), "wb").write(b"u" * 4096)

    server = subprocess.Popen(
        ["python3", os.path.join(os.path.dirname(os.path.abspath(__file__)),
                                 "ftp_server.py"), remote],
        stdout=subprocess.PIPE,
    )
    try:
        line = server.stdout.readline().decode().split()
        assert line and line[0] == "READY", "ftp server failed to start"
        port = line[1]

        s = Session(play, home)
        s.send(f"cd ftp://tester@127.0.0.1:{port}/\r".encode(), wait=STEP * 2)
        check("ftp fail: password prompt", wait_for(s, "password"))
        s.send(b"secret\r", wait=STEP)
        check("ftp fail: connected", wait_for(s, "abort-data.bin"))

        # F6 up to a server whose disk is full
        s.send(b"\t", wait=STEP)             # -> the local panel
        s.send(b"\x13full-rep\r", wait=STEP)
        s.keys(F6, f"\x15ftp://tester@127.0.0.1:{port}/\r".encode(), wait=STEP * 2)
        check("ftp fail: a refused upload is asked about",
              wait_for(s, "Skip all") and "452" in s.screen(), s.screen())
        s.send(b"\x1b", wait=STEP * 2)       # abort
        check("ftp fail: the refused upload's source is kept",
              os.path.isfile(os.path.join(play, "full-report.txt")))
        check("ftp fail: no half file is left on the server",
              not os.path.exists(os.path.join(remote, "full-report.txt")),
              os.listdir(remote))

        # F5 over a file there, the new copy refused its place: the old
        # one stays and the copy is gone (PLAN11 D1.3)
        open(os.path.join(play, "stuck-notes.txt"), "w").write("new\n")
        open(os.path.join(remote, "stuck-notes.txt"), "w").write("old\n")
        s.send(b"\x12", wait=STEP)           # reload: stuck-notes.txt
        s.send(b"\x13stuck-n\r", wait=STEP)
        s.keys(F5, f"\x15ftp://tester@127.0.0.1:{port}/\r".encode(), wait=STEP * 2)
        check("ftp fail: the overwrite is asked", wait_for(s, "Overwrite"), s.screen())
        s.send(b"\r", wait=STEP * 2)         # Overwrite is the default
        check("ftp fail: a refused rename is asked about",
              wait_for(s, "Skip all") and "550" in s.screen(), s.screen())
        s.send(b"\x1b", wait=STEP * 2)
        check("ftp fail: the old file on the server is kept",
              wait_until(s, lambda: os.path.isfile(os.path.join(remote, "stuck-notes.txt")))
              and open(os.path.join(remote, "stuck-notes.txt")).read() == "old\n",
              os.listdir(remote))
        check("ftp fail: nothing staged is left beside it",
              not [n for n in os.listdir(remote) if ".rcmd-" in n], os.listdir(remote))

        # F6 down from a server that aborts the download
        s.send(b"\t", wait=STEP)             # -> the remote panel
        s.send(b"\x13abort-d\r", wait=STEP)
        s.keys(F6, b"\x15" + play.encode() + b"\r", wait=STEP * 2)
        check("ftp fail: an aborted download is asked about",
              wait_for(s, "Skip all") and "426" in s.screen(), s.screen())
        s.send(b"\x1b", wait=STEP * 2)
        check("ftp fail: the aborted download's source is kept",
              os.path.isfile(os.path.join(remote, "abort-data.bin")))
        check("ftp fail: no half file is left here",
              not os.path.exists(os.path.join(play, "abort-data.bin")),
              os.listdir(play))
        s.quit()
    finally:
        server.kill()


def test_ftp():
    """ftp:// browsing, download, upload, and the writes FTP can do."""
    root, play, home = sandbox()
    remote = os.path.join(root, "remote")
    os.makedirs(os.path.join(remote, "docs"))
    open(os.path.join(remote, "server.txt"), "w").write("from the ftp server\n")
    open(os.path.join(remote, "docs", "deep.txt"), "w").write("further in\n")
    open(os.path.join(play, "upload.txt"), "w").write("to the ftp server\n")

    server = subprocess.Popen(
        ["python3", os.path.join(os.path.dirname(os.path.abspath(__file__)),
                                 "ftp_server.py"), remote],
        stdout=subprocess.PIPE,
    )
    try:
        line = server.stdout.readline().decode().split()
        assert line and line[0] == "READY", "ftp server failed to start"
        port = line[1]

        s = Session(play, home)
        s.send(f"cd ftp://tester@127.0.0.1:{port}/\r".encode(), wait=STEP * 2)
        check("ftp: password prompt", wait_for(s, "password"))
        s.send(b"secret\r", wait=STEP)
        # connecting takes as long as it takes: wait for the panel to
        # say it is there rather than for a fixed number of seconds
        check("ftp: connected", wait_for(s, "ftp://tester@127.0.0.1"))
        scr = s.screen()
        check("ftp: listing", "server.txt" in scr and "docs" in scr)

        # F3 on a remote file reads it through the data connection
        s.send(b"\x13server\r", wait=STEP)
        s.send(F3, wait=STEP * 2)
        check("ftp: F3 views a remote file", wait_for(s, "from the ftp server"))
        s.send(b"q", wait=STEP)

        # F5 downloads into the other panel
        s.keys(F5, b"\x15" + play.encode() + b"\r", wait=STEP * 3)
        downloaded = os.path.join(play, "server.txt")
        check("ftp: download",
              wait_for(s, "done -")
              and os.path.isfile(downloaded)
              and open(downloaded).read() == "from the ftp server\n")

        # F7 makes a directory on the server
        s.send(F7, wait=STEP)
        s.send(b"made-remotely\r", wait=STEP * 2)
        check("ftp: remote mkdir", os.path.isdir(os.path.join(remote, "made-remotely")))

        # upload from the local panel back to the server
        s.send(b"\t", wait=STEP)             # -> the local panel
        s.send(b"\x12", wait=STEP)           # reload so upload.txt is listed
        s.send(b"\x13upload\r", wait=STEP)
        s.keys(
            F5,
            f"\x15ftp://tester@127.0.0.1:{port}/\r".encode(),
            wait=STEP * 4,
        )
        uploaded = os.path.join(remote, "upload.txt")
        check("ftp: upload",
              wait_for(s, "done -")
              and os.path.isfile(uploaded)
              and open(uploaded).read() == "to the ftp server\n")

        # F8 on the server deletes there, with no trash to fall back on
        s.send(b"\t", wait=STEP)             # -> the remote panel
        s.send(b"\x12", wait=STEP)
        s.send(b"\x13upload\r", wait=STEP)
        s.send(F8, wait=STEP)
        check("ftp: delete asks about the server", wait_for(s, "from the server?"))
        s.send(b"y", wait=STEP * 3)
        check("ftp: remote delete", wait_for(s, "done -") and not os.path.exists(uploaded))

        # C-x a lists the connection as a remote one
        s.send(b"\x18a", wait=STEP)
        scr = s.screen()
        check("ftp: listed in the active VFS list, as ftp",
              "Active VFS" in scr and "ftp://tester@127.0.0.1" in scr
              and "│ ftp " in scr and "sftp" not in scr, scr)
        s.send(b"\x1b", wait=STEP)

        # a password written into the URL connects, and is not kept:
        # the command history goes to the state file in plain text
        s.send(f"cd ftp://tester:secret@127.0.0.1:{port}/docs\r".encode(), wait=STEP * 2)
        check("ftp: a password in the URL connects", wait_for(s, "deep.txt"))
        s.quit()
        state = open(os.path.join(home, ".local", "state", "rcmd", "state.toml")).read()
        check("ftp: the history keeps the URL without the password",
              "secret" not in state and f"ftp://tester@127.0.0.1:{port}/docs" in state,
              state)
    finally:
        server.kill()
        server.wait()
    shutil.rmtree(root)


def test_viewsearch():
    """MC's viewer search dialog: the pattern, plus the four answers
    that change what it means. The file is long enough that every hit
    is off screen to begin with, so "found" means the viewer moved."""
    root, play, home = sandbox()
    lines = [f"filler {n}" for n in range(500)]
    lines[100] = "second LINE here"
    lines[101] = "lining up"
    lines[102] = "last line"
    lines[250] = "abc regexy"
    lines[450] = "a.c literally"
    open(os.path.join(play, "text.txt"), "w").write("\n".join(lines) + "\n")

    s = Session(play, home)
    s.send(b"\x13text\r", wait=STEP)
    s.send(F3, wait=STEP * 2)
    check("viewsearch: viewer opens", wait_for(s, "filler 0"))

    def dialog():
        s.send(F7, wait=STEP * 2)
        return s.screen()

    def set_kind(want):
        """The cursor is on the kind row; Space cycles it. Waiting for
        the redraw before pressing again matters: a Space too many
        cycles past what was asked for."""
        for _ in range(4):
            if wait_for(s, want, timeout=0.8):
                return True
            s.send(b" ", wait=STEP)
        return want in s.screen()

    scr = dialog()
    check("viewsearch: the dialog opens", "Search" in scr)
    check("viewsearch: the kind is offered", "Normal" in scr)
    check("viewsearch: case is offered", "Case sensitive" in scr)
    check("viewsearch: whole words is offered", "Whole words" in scr)
    check("viewsearch: backwards is offered", "Backwards" in scr)

    # a plain search ignores case, and the hit is 100 lines down
    s.send(b"LINE\r", wait=STEP * 2)
    check("viewsearch: found ignoring case", wait_for(s, "second LINE here"), s.screen())

    # whole words: "lin" is inside "lining" but is not a word
    dialog()
    s.send(b"\x15lin", wait=STEP * 2)
    s.send(b"\t\t\t ", wait=STEP * 2)  # -> whole words, tick
    check("viewsearch: whole words ticked", wait_for(s, "[x] Whole words"))
    s.send(b"\r", wait=STEP * 2)
    check("viewsearch: whole words found nothing", wait_for(s, "not found"))
    dialog()
    s.send(b"\t\t\t ", wait=STEP * 2)  # untick it again
    check("viewsearch: whole words unticked", wait_for(s, "[ ] Whole words"))
    # Enter, not Esc: Esc throws the dialog's answers away, and the
    # searches below want this one kept
    s.send(b"\r", wait=STEP * 2)
    check("viewsearch: without it lin matches lining", wait_for(s, "lining up"))

    # "a.c" as a regular expression matches "abc" first, 200 lines
    # before the line that holds "a.c" literally
    dialog()
    s.send(b"\x15a.c", wait=STEP * 2)
    s.send(b"\t", wait=STEP * 2)
    check("viewsearch: the kind can be set", set_kind("Regular expression"))
    s.send(b"\r", wait=STEP * 2)
    scr = s.screen()
    check("viewsearch: the regex matched abc",
          "abc regexy" in scr and "a.c literally" not in scr)

    # the same pattern taken literally matches only the later line
    dialog()
    s.send(b"\t", wait=STEP * 2)
    check("viewsearch: back to a literal pattern", set_kind("Normal"))
    s.send(b"\r", wait=STEP * 2)
    scr = s.screen()
    check("viewsearch: the literal matched a.c",
          "a.c literally" in scr and "abc regexy" not in scr)

    # hexadecimal: the bytes of "abc". A search runs forward from where
    # the viewer is, so go back to the top first
    s.send(HOME_K, wait=STEP)
    dialog()
    s.send(b"\x15616263", wait=STEP * 2)
    s.send(b"\t", wait=STEP * 2)
    check("viewsearch: hexadecimal can be chosen", set_kind("Hexadecimal"))
    s.send(b"\r", wait=STEP * 2)
    check("viewsearch: hex found the bytes", wait_for(s, "abc regexy"))

    # backwards, from there, back to the first hit
    dialog()
    s.send(b"\x15LINE", wait=STEP * 2)
    s.send(b"\t", wait=STEP * 2)
    check("viewsearch: back to normal", set_kind("Normal"))
    s.send(b"\t\t\t ", wait=STEP * 2)  # -> backwards, tick
    check("viewsearch: backwards ticked", wait_for(s, "[x] Backwards"))
    s.send(b"\r", wait=STEP * 2)
    check("viewsearch: backwards walked up the file",
          wait_for(s, "second LINE here"))

    # a broken regex says so instead of quietly finding nothing
    dialog()
    s.send(b"\x15a(b", wait=STEP * 2)
    s.send(b"\t", wait=STEP * 2)
    check("viewsearch: regex again", set_kind("Regular expression"))
    s.send(b"\r", wait=STEP * 2)
    check("viewsearch: a bad regex is reported", wait_for(s, "regex parse error"))
    s.send(b"q", wait=STEP)
    s.quit()
    shutil.rmtree(root)


def test_viewgoto():
    """Getting around a file: the goto prompt's three forms, the ten
    numbered marks, and the ruler."""
    root, play, home = sandbox()
    # 500 lines of exactly ten bytes, so an offset and a line line up
    body = "".join(f"line {n:04}\n" for n in range(500))
    open(os.path.join(play, "text.txt"), "w").write(body)
    s = Session(play, home)
    s.send(b"\x13text\r", wait=STEP)
    s.send(F3, wait=STEP * 2)
    check("viewgoto: viewer opens", wait_for(s, "line 0000"))

    # a bare number is a line
    s.send(F5, wait=STEP)
    check("viewgoto: the prompt says what it takes", wait_for(s, "Goto"))
    s.send(b"\x15201\r", wait=STEP * 2)
    check("viewgoto: went to the line", wait_for(s, "line 0200"))

    # a trailing b is a byte offset - 3000 bytes in is line 300
    s.send(F5, wait=STEP)
    s.send(b"\x153000b\r", wait=STEP * 2)
    check("viewgoto: an offset in bytes", wait_for(s, "line 0300"))

    # and hex says the same thing
    s.send(F5, wait=STEP)
    s.send(b"\x150x3e8\r", wait=STEP * 2)   # 1000 -> line 100
    check("viewgoto: an offset in hex", wait_for(s, "line 0100"))

    # a trailing percent is a share of the file
    s.send(F5, wait=STEP)
    s.send(b"\x1550%\r", wait=STEP * 2)
    check("viewgoto: halfway through", wait_for(s, "line 0250"))

    # nonsense says so rather than jumping somewhere
    s.send(F5, wait=STEP)
    s.send(b"\x15nowhere\r", wait=STEP * 2)
    check("viewgoto: nonsense is refused", wait_for(s, "not a line"))

    # marks: set one here, wander off, come back
    s.send(b"m", wait=STEP)
    check("viewgoto: a mark wants a digit", wait_for(s, "press a digit"))
    s.send(b"3", wait=STEP)
    check("viewgoto: the mark was set", wait_for(s, "mark 3 set"))
    s.send(HOME_K, wait=STEP)
    check("viewgoto: moved away", wait_for(s, "line 0000"))
    s.send(b"r3", wait=STEP * 2)
    check("viewgoto: the mark brought us back", wait_for(s, "line 0250"))
    s.send(b"r7", wait=STEP * 2)
    check("viewgoto: an unset mark says so", wait_for(s, "mark 7 is not set"))

    # the ruler
    s.send(b"\x1br", wait=STEP * 2)          # Alt+R
    check("viewgoto: the ruler appears", wait_for(s, "----+----10"))
    s.send(b"\x1br", wait=STEP * 2)
    check("viewgoto: and goes away again", "----+----10" not in s.screen())

    s.send(b"q", wait=STEP)
    s.quit()
    shutil.rmtree(root)


def test_viewhex():
    """PLAN5 S0: goto and search inside the hex view. `hex_top` counts
    rows of sixteen and a goto used to hand it the byte offset itself,
    landing sixteen times too far; a search used to leave hex mode."""
    root, play, home = sandbox()
    # ten bytes a line, so an offset is easy to name
    body = "".join(f"line {n:04}\n" for n in range(500))
    open(os.path.join(play, "text.txt"), "w").write(body)
    s = Session(play, home)
    s.send(b"\x13text\r", wait=STEP)
    s.send(F3, wait=STEP * 2)
    s.send(F4, wait=STEP * 2)
    check("viewhex: hex mode", wait_for(s, "00000000  6C 69 6E 65"), s.screen())

    # 1000 bytes in sits on the row that starts at 0x3E0
    s.send(F5, wait=STEP)
    s.send(b"\x150x3e8\r", wait=STEP * 2)
    scr = s.screen()
    check("viewhex: goto lands on the offset's row", "000003E0  " in scr, scr)

    # "line 0321" is at 3210, on the row at 0xC80, and the view stays hex
    s.send(F7, wait=STEP * 2)
    s.send(b"\x15line 0321\r", wait=STEP * 2)
    scr = s.screen()
    check("viewhex: the search found it in hex", "00000C80  " in scr, scr)
    check("viewhex: and stayed in hex", "line 0321\n" not in scr and "6C 69 6E 65" in scr, scr)

    s.send(b"q", wait=STEP)
    s.quit()
    shutil.rmtree(root)


def test_viewfiles():
    """The rest of reading a file in the viewer: nroff formatting, the
    [[view]] filter swapped in and out under the same file, and the next
    and previous file without leaving."""
    root, play, home = sandbox()
    cfgdir = os.path.join(home, ".config", "rcmd")
    os.makedirs(cfgdir)
    open(os.path.join(cfgdir, "config.toml"), "w").write(
        '[[view]]\n'
        'match = "*.dat"\n'
        'run = "tr a-z A-Z < %f"\n'
    )
    open(os.path.join(play, "a.dat"), "w").write("alpha content\n")
    open(os.path.join(play, "b.dat"), "w").write("bravo content\n")
    # what nroff writes: "_\bN" is an underlined N, "N\bN" a bold one
    def under(word):
        return "".join("_\b" + c for c in word)
    body = [under("NAME")] + ["filler %02d" % n for n in range(60)]
    body += [under("SYNOPSIS")]
    open(os.path.join(play, "page.man"), "w").write("\n".join(body) + "\n")
    s = Session(play, home)

    # F3 runs the [[view]] filter, F6 takes it back out again
    s.send(b"\x13a.dat\r", wait=STEP)
    s.send(F3, wait=STEP * 2)
    check("viewfiles: the filter ran", wait_for(s, "ALPHA CONTENT"))
    check("viewfiles: the title says it is parsed", wait_for(s, "[parsed]"))
    s.send(F6, wait=STEP * 2)
    scr = s.screen()
    check("viewfiles: F6 shows the raw file",
          "alpha content" in scr and "ALPHA CONTENT" not in scr, scr)
    check("viewfiles: and offers to parse it again", "6Parse" in scr)
    s.send(F6, wait=STEP * 2)
    check("viewfiles: F6 puts the filter back", wait_for(s, "ALPHA CONTENT"))

    # C-f / C-b step through the panel without leaving the viewer
    s.send(b"\x06", wait=STEP * 2)
    check("viewfiles: C-f is the next file", wait_for(s, "BRAVO CONTENT"))
    s.send(b"\x02", wait=STEP * 2)
    check("viewfiles: C-b is the previous one", wait_for(s, "ALPHA CONTENT"))
    s.send(b"\x02", wait=STEP * 2)
    check("viewfiles: there is nothing before it", wait_for(s, "no previous file"))

    # the overstrikes: bytes until F8 says they are formatting
    s.send(b"\x06\x06", wait=STEP * 3)     # -> b.dat -> page.man
    scr = s.screen()
    check("viewfiles: the overstrikes show as what they are",
          "_\u00b7N" in scr and "NAME" not in scr, scr)
    s.send(b"\x06", wait=STEP * 2)
    check("viewfiles: and there is nothing after it", wait_for(s, "no next file"))
    s.send(F8, wait=STEP * 2)
    scr = s.screen()
    check("viewfiles: F8 reads them as formatting",
          "NAME" in scr and "_\u00b7N" not in scr, scr)

    # the search reads what the screen shows, not the bytes under it
    s.send(b"/", wait=STEP)
    s.send(b"SYNOPSIS\r", wait=STEP * 2)
    check("viewfiles: found the formatted word", wait_for(s, "SYNOPSIS"))
    s.send(F8, wait=STEP * 2)
    check("viewfiles: unformatted again", wait_for(s, "_\u00b7S"))

    # how you were reading it survives the step to another file
    s.send(F2, wait=STEP)                   # wrap
    check("viewfiles: wrap is on", wait_for(s, "[wrap]"))
    s.send(b"\x02", wait=STEP * 2)
    scr = s.screen()
    check("viewfiles: the next file is read the same way",
          "[wrap]" in scr and "BRAVO CONTENT" in scr, scr)

    s.send(b"q", wait=STEP)
    s.quit()
    shutil.rmtree(root)


def test_hexedit():
    """PLAN4 S4: the hex view takes a cursor, typed bytes and a save -
    and says so before it drops anything."""
    root, play, home = sandbox()
    target = os.path.join(play, "bytes.bin")
    open(target, "wb").write(b"hello world\n")
    s = Session(play, home)
    s.send(b"\x13bytes\r", wait=STEP)
    s.send(F3, wait=STEP * 2)
    s.send(F4, wait=STEP)                   # hex mode
    check("hexedit: the hex view", wait_for(s, "68 65 6C 6C 6F"))

    # F2 in hex mode is mc's Edit, not Wrap
    s.send(F2, wait=STEP)
    scr = s.screen()
    check("hexedit: the cursor is on", "[edit @00000000]" in scr, scr)
    check("hexedit: and the bar offers the way back", "2View" in scr)

    # a letter that is not a hex digit is refused, not obeyed: "q" here
    # is a byte that is not, and must not close the viewer
    s.send(b"q", wait=STEP)
    scr = s.screen()
    check("hexedit: q is not the quit key here",
          "hex digits here" in scr and "bytes.bin" in scr, scr)

    # two digits make a byte, and the file stays as it was until F6
    s.send(b"48", wait=STEP)                # 0x48 = "H"
    scr = s.screen()
    check("hexedit: the typed byte shows where it will land",
          "48 65 6C 6C 6F" in scr and "1 unwritten" in scr, scr)
    check("hexedit: the file is untouched until then",
          open(target, "rb").read() == b"hello world\n")
    s.send(F6, wait=STEP * 2)
    check("hexedit: F6 wrote it", wait_for(s, "1 bytes written"))
    check("hexedit: and the byte landed",
          open(target, "rb").read() == b"Hello world\n",
          open(target, "rb").read())

    # Tab moves to the text column, where a character is itself
    s.send(b"\t", wait=STEP)
    s.send(b"E", wait=STEP)
    check("hexedit: the text column takes the character",
          wait_for(s, "45 6C 6C 6F"), s.screen())
    s.send(F6, wait=STEP * 2)
    check("hexedit: written too", open(target, "rb").read() == b"HEllo world\n")

    # leaving with bytes unwritten asks first. Tab first: in the text
    # column every printable key is a byte, "q" included, which is why
    # Esc is the way out of editing before "q" can mean quit again
    s.send(b"\t", wait=STEP)
    # PLAN5 S9: the inspector reads the bytes under the cursor, and a
    # byte change is one Ctrl+Z from gone
    scr = s.screen()
    check("hexedit: the inspector reads both ways",
          "LE  u8" in scr and "BE  u8" in scr, scr)
    s.send(b"7A", wait=STEP)
    s.send(b"\x1a", wait=STEP)              # Ctrl+Z
    check("hexedit: Ctrl+Z takes the change back", wait_for(s, "6C 6C 6F"), s.screen())
    s.send(b"7A", wait=STEP)                # "z" over the first "l"
    check("hexedit: the hex column again", wait_for(s, "7A 6C 6F"), s.screen())
    s.send(b"\x1b\x1b", wait=STEP * 2)      # Esc: stop editing
    s.send(b"q", wait=STEP * 2)
    scr = s.screen()
    check("hexedit: quitting asks about them", "Unwritten bytes" in scr, scr)
    s.send(b"d", wait=STEP * 2)             # discard
    scr = s.screen()
    check("hexedit: discarded closes the viewer", "Modify time" in scr, scr)
    check("hexedit: and wrote nothing",
          open(target, "rb").read() == b"HEllo world\n")
    s.quit()
    shutil.rmtree(root)


def test_find():
    """The pre-4.0 shape, now behind find_window = false: matches
    stream straight into the panel as a panelized listing."""
    root, play, home = sandbox()
    cfgdir = os.path.join(home, ".config", "rcmd")
    os.makedirs(cfgdir)
    open(os.path.join(cfgdir, "config.toml"), "w").write("find_window = false\n")
    os.makedirs(os.path.join(play, "sub"))
    open(os.path.join(play, "needle-top.txt"), "w").write("x\n")
    open(os.path.join(play, "sub", "needle-deep.txt"), "w").write("x\n")
    open(os.path.join(play, "sub", "other.txt"), "w").write("x\n")
    # a gitignored tree: skipped by default, searched when toggled off
    gitted = bool(shutil.which("git"))
    if gitted:
        os.makedirs(os.path.join(play, "junk"))
        open(os.path.join(play, "junk", "needle-hidden.txt"), "w").write("x\n")
        open(os.path.join(play, ".gitignore"), "w").write("junk/\n")
        subprocess.run(["git", "-C", play, "init", "-q"], check=True)

    def find(keys):
        # F9 -> Command -> Find file...
        # (Help, User menu, Quick search, Hotlist, Directory tree, Find)
        s.keys(
            b"\x1b[20~",                 # F9
            b"\x1b[C" * 2,               # Left -> File -> Command
            DOWN * 5,                    # -> Find file...
            b"\r",                       # open find dialog
            b"\x15",                     # Ctrl+U clears the "*" prefill
            keys,
            b"\r",            # search
            wait=STEP,
        )
        # the walk runs on its own thread: wait for it to say what it
        # found rather than for a number of seconds
        wait_for(s, "match(es)")

    s = Session(play, home)
    find(b"needle*")
    scr = s.screen()
    check("find: results panelized", "find: needle*" in scr)
    check("find: nested match with rel path", "sub/needle-deep.txt" in scr)
    check("find: match count", "2 match(es)" in scr)
    check("find: non-match absent", "other.txt" not in scr.replace("sub/other", ""))
    if gitted:
        check("find: gitignored tree skipped", "needle-hidden" not in scr)
        # Up from the Filename field wraps through Start at and the
        # buttons to the last switch, Inside archives, and one more up
        # is the gitignore one
        find(b"needle*" + UP * 4 + b" ")
        scr = s.screen()
        check("find: unticked finds ignored", "junk/needle-hidden.txt" in scr)
        check("find: unticked count", "3 match(es)" in scr)
    s.quit()
    shutil.rmtree(root)


def test_compare():
    root, play, home = sandbox()
    left = os.path.join(play, "left")
    right = os.path.join(play, "right")
    os.makedirs(left)
    os.makedirs(right)
    for d in (left, right):
        open(os.path.join(d, "same.txt"), "w").write("identical\n")
        os.utime(os.path.join(d, "same.txt"), (1_700_000_000, 1_700_000_000))
    open(os.path.join(left, "only-left.txt"), "w").write("l\n")
    open(os.path.join(left, "differs.txt"), "w").write("short\n")
    open(os.path.join(right, "differs.txt"), "w").write("much longer content\n")
    # same size and date, different bytes: only a thorough compare can
    # tell these two apart
    for d, text in ((left, "aaaa\n"), (right, "bbbb\n")):
        open(os.path.join(d, "sneaky.txt"), "w").write(text)
        os.utime(os.path.join(d, "sneaky.txt"), (1_700_000_000, 1_700_000_000))
    s = Session(play, home, args=(left, right))

    s.keys(b"\x18", b"d", wait=STEP * 2)      # Ctrl+X d
    scr = s.screen()
    check("compare: the modes are offered",
          "Quick" in scr and "Size only" in scr and "Thorough" in scr, scr)
    s.send(b"\r", wait=STEP * 2)              # Quick, the default
    scr = s.screen()
    check("compare: difference count", "2 difference(s) marked" in scr, scr)
    check("compare: marked summary shown", "file(s)" in scr)

    # size only forgives the date but still sees the size
    s.keys(b"\x18", b"d", wait=STEP)
    s.send(b"s", wait=STEP * 2)
    check("compare: size only agrees here", wait_for(s, "2 difference(s) marked"))

    # thorough reads them, and finds the pair the listing could not
    s.keys(b"\x18", b"d", wait=STEP)
    s.send(b"t", wait=STEP * 2)
    check("compare: thorough found the sneaky pair",
          wait_for(s, "3 difference(s) marked"), s.screen())
    s.quit()
    shutil.rmtree(root)


def test_watch():
    root, play, home = sandbox()
    open(os.path.join(play, "first.txt"), "w").write("x\n")
    s = Session(play, home)
    check("watch: baseline renders", wait_for(s, "first.txt"))
    open(os.path.join(play, "appeared.txt"), "w").write("y\n")
    deadline = time.time() + 8
    while time.time() < deadline and "appeared.txt" not in s.screen():
        s.drain(0.5)
    check("watch: external create auto-reloads", wait_for(s, "appeared.txt"))
    s.quit()
    shutil.rmtree(root)


def test_watchshared():
    """Both panels on one directory share one inotify watch. The panel
    that left took the watch with it, and the other stopped reloading."""
    root, play, home = sandbox()
    os.makedirs(os.path.join(play, "sub"))
    s = Session(play, home)                 # both panels on play
    s.keys(DOWN, b"\r", wait=STEP * 2)      # the left one goes into sub
    open(os.path.join(play, "appeared.txt"), "w").write("y\n")
    check("watchshared: the panel that stayed still reloads",
          wait_for(s, "appeared.txt", timeout=8), s.screen())
    s.quit()
    shutil.rmtree(root)


def test_specialfiles():
    """A FIFO lists as what it is: mc's | before its name, and in the
    info pane its kind and ls's p in its permissions - where it was
    one more regular file, -rw-r--r--."""
    root, play, home = sandbox()
    os.mkfifo(os.path.join(play, "pipe"))
    s = Session(play, home)
    check("specialfiles: mc's mark", wait_for(s, "|pipe"), s.screen())
    s.send(b"\x18")                    # Ctrl+X ...
    s.send(b"i")                       # ... i -> info pane
    s.send(END, wait=STEP * 2)         # cursor -> pipe
    scr = s.screen()
    check("specialfiles: the info pane names it", "FIFO" in scr and "prw" in scr, scr)
    s.quit()
    shutil.rmtree(root)


def test_specialopen():
    """F3, F4 and the quick view on a FIFO say they will not, where
    they opened it and waited for a writer that never came, the whole UI
    with them: each message is the UI still answering after the last."""
    root, play, home = sandbox()
    os.mkfifo(os.path.join(play, "pipe"))
    s = Session(play, home)
    s.send(END, wait=STEP * 2)         # cursor -> pipe
    s.send(F3)
    check("specialopen: F3 refuses a FIFO", wait_for(s, "cannot view a FIFO"), s.screen())
    s.send(b"\x1b[14~")               # F4
    check("specialopen: F4 refuses a FIFO", wait_for(s, "cannot edit a FIFO"), s.screen())
    s.send(b"\x18")                    # Ctrl+X ...
    s.send(b"q")                       # ... q -> quick view of the pipe
    check("specialopen: quick view refuses it too",
          wait_for(s, "cannot view a FIFO"), s.screen())
    s.quit()
    shutil.rmtree(root)


def test_preservesetuid():
    """F5 with Preserve, following a link to a setuid program someone
    else owns: the copy is the copier's, so not setuid - where it came
    out a setuid program of the copier's own."""
    import stat
    src = None
    for cand in ("/usr/bin/passwd", "/usr/bin/sudo", "/bin/su", "/usr/bin/su"):
        real = os.path.realpath(cand)
        try:
            st = os.stat(real)
        except OSError:
            continue
        if st.st_mode & stat.S_ISUID and st.st_uid != os.geteuid() and os.access(real, os.R_OK):
            src = real
            break
    if src is None:
        print("SKIP preservesetuid: no readable setuid program owned by another user")
        return
    root, play, home = sandbox()
    other = os.path.join(root, "other")
    os.makedirs(other)
    os.symlink(src, os.path.join(play, "prog"))
    s = Session(play, home, args=(play, other))
    s.send(DOWN, wait=STEP)                  # onto prog
    s.send(F5, wait=STEP)
    s.keys(
        DOWN * 2,                            # -> Follow links
        b" ",
    )
    check("preservesetuid: follow links on, preserve on",
          wait_until(s, lambda: "[x] Follow links" in s.screen() and "[x] Preserve attributes" in s.screen()),
          s.screen()[:600])
    s.send(b"\r", wait=STEP * 3)
    copied = os.path.join(other, "prog")
    deadline = time.time() + 10
    while time.time() < deadline and not os.path.exists(copied):
        s.drain(0.2)
    mode = os.stat(copied).st_mode if os.path.exists(copied) else None
    check("preservesetuid: the program was copied",
          mode is not None and stat.S_ISREG(os.lstat(copied).st_mode), str(mode))
    check("preservesetuid: the copy is not setuid",
          mode is not None and not mode & stat.S_ISUID, oct(mode or 0))
    s.quit()
    shutil.rmtree(root)


def test_insertname():
    """Alt+Enter puts the cursor's name on the command line as a word
    the shell takes as it is. A ~ at a word's start names a home
    directory: ~root went in bare and echo printed /root."""
    root, play, home = sandbox()
    open(os.path.join(play, "~root"), "w").write("x\n")
    s = Session(play, home)
    s.send(DOWN, wait=STEP)                  # onto ~root
    s.send(b"echo ", wait=STEP)
    s.send(b"\x1b\r", wait=STEP)            # Alt+Enter: the name
    s.send(b"> said.txt\r", wait=STEP * 2)
    said = os.path.join(play, "said.txt")
    deadline = time.time() + 10
    while time.time() < deadline and not (os.path.exists(said) and open(said).read()):
        s.drain(0.2)
    got = open(said).read().strip() if os.path.exists(said) else None
    check("insertname: echo printed the name, not a home", got == "~root", repr(got))
    s.send(b"\r", wait=STEP)                # past "Press Enter to return"
    s.quit()
    shutil.rmtree(root)


def test_dirsize():
    root, play, home = sandbox()
    os.makedirs(os.path.join(play, "sub"))
    open(os.path.join(play, "sub", "a"), "w").write("12345")
    open(os.path.join(play, "sub", "b"), "w").write("1234567")
    s = Session(play, home)
    s.keys(
        DOWN,                        # -> sub
        b"\x00",      # Ctrl+Space
        wait=STEP * 2,
    )
    deadline = time.time() + 8
    while time.time() < deadline and "12 bytes in 2 file(s)" not in s.screen():
        s.drain(0.5)
    check("dirsize: recursive size reported", wait_for(s, "12 bytes in 2 file(s)"))
    s.quit()
    shutil.rmtree(root)


ALT_LEFT, ALT_RIGHT, ALT_UP = b"\x1b[1;3D", b"\x1b[1;3C", b"\x1b[1;3A"


def click(col, row):
    """SGR left-button press+release at 1-based (col, row)."""
    return b"\x1b[<0;%d;%dM\x1b[<0;%d;%dm" % (col, row, col, row)


def wheel(col, row, down=True):
    return b"\x1b[<%d;%d;%dM" % (65 if down else 64, col, row)


def test_history():
    root, play, home = sandbox()
    os.makedirs(os.path.join(play, "one"))
    os.makedirs(os.path.join(play, "two"))
    s = Session(play, home)
    s.keys(b"cd one\r", b"cd ../two\r")
    check("history: cd landed", wait_until(s, lambda: play + "/two" in s.screen()))
    s.send(ALT_LEFT)
    check("history: back", wait_until(s, lambda: play + "/one" in s.screen()))
    s.send(ALT_LEFT)
    scr = s.screen()
    check(
        "history: back to start",
        play + "/one" not in scr and play + "/two" not in scr,
    )
    s.send(ALT_RIGHT)
    check("history: forward", wait_until(s, lambda: play + "/one" in s.screen()))
    # M-H lists the history newest first, * on the current stop
    s.send(b"\x1bH", wait=STEP)
    scr = s.screen()
    check("history: M-H opens the list", "Directory history" in scr)
    check("history: M-H marks the current stop", "*" + play + "/one" in scr, scr)
    s.send(b"\x1b[A", wait=STEP)        # Up: the newer stop, two
    s.send(b"\r", wait=STEP)
    check("history: M-H Enter goes there", play + "/two" in s.screen()
          and "Directory history" not in s.screen())
    s.send(ALT_LEFT)                     # the cursor moved: back is one again
    check("history: M-H moved the cursor, back lands on one", wait_until(s, lambda: play + "/one" in s.screen()))
    s.send(ALT_UP)
    check("history: alt+up opens hotlist", wait_for(s, "Directory hotlist"))
    # recent directories (R3): visited dirs listed below the pinned ones
    check("history: hotlist lists recent dirs", wait_until(s, lambda: "Recent:" in s.screen()
          and play + "/two" in s.screen()))
    # the recent half is ranked by frecency now, not by arrival, so the
    # way to a particular one is C-s and its name
    s.send(b"\x13two", wait=STEP)
    s.send(b"\r", wait=STEP)
    check("history: recent entry cds", play + "/two" in s.screen()
          and "Directory hotlist" not in s.screen())
    s.quit()
    shutil.rmtree(root)


def test_quickview():
    root, play, home = sandbox()
    open(os.path.join(play, "poem.txt"), "w").write("roses are red\nviolets too\n")
    open(os.path.join(play, "prose.txt"), "w").write("second file content\n")
    s = Session(play, home)
    s.keys(
        b"\x18",                     # Ctrl+X ...
        b"q",                        # ... Q -> quick view
        DOWN,                        # -> poem.txt
    )
    scr = s.screen()
    check(
        "quickview: preview follows cursor",
        "Quick view" in scr and "roses are red" in scr,
    )
    s.send(DOWN)                        # -> prose.txt
    check("quickview: switches file", wait_for(s, "second file content"))
    s.keys(
        b"\t",                       # focus the preview
        F4,               # R4: hex mode
        wait=STEP,
    )
    check("quickview: hex dump",           # "se" of "second" in hex
          wait_until(s, lambda: "00000000  73 65" in s.screen()))
    s.send(F4, wait=STEP)               # back to text
    check("quickview: hex off", "00000000" not in s.screen())
    s.keys(
        b"\t",                       # focus back to the listing
        b"\x18q",                    # toggle off
    )
    check("quickview: toggles off", "Quick view" not in s.screen())
    s.quit()
    shutil.rmtree(root)


def test_mouse():
    root, play, home = sandbox()
    os.makedirs(os.path.join(play, "subdir"))
    open(os.path.join(play, "subdir", "inner.txt"), "w").write("x\n")
    open(os.path.join(play, "file1.txt"), "w").write("alpha\nbeta\n")
    s = Session(play, home, args=(play, os.path.join(play, "subdir")))

    # wheel scrolls the hovered (left) panel's cursor: .. -> file1.txt
    s.send(wheel(10, 4))
    check("mouse: wheel moves cursor", "file1.txt" in status_line(s))
    # click focuses the right panel and puts the cursor on the row
    s.send(click(62, 4))
    check("mouse: click focuses+selects", "inner.txt" in status_line(s))
    # keybar: the "9 PullDn" button opens the menu (on Left, as in MC);
    # the ten boxes share the width, so box 9 starts at 8/10 of it
    s.send(click(COLS * 8 // 10 + 2, 30))
    check("mouse: keybar opens menu", wait_for(s, "Brief listing"))
    # menu bar: switch to Command, whose title x comes from the bar itself
    titles = s.screen().split("\n")[0]
    s.send(click(titles.index("Command") + 1, 1))
    check("mouse: menu bar switches", wait_for(s, "Find file..."))
    s.send(click(100, 15))              # outside: closes the menu
    check("mouse: click outside closes menu", "Find file..." not in s.screen())
    # editor: a click places the cursor (line 2, past the end of "beta")
    s.send(click(10, 5))                # focus left panel, cursor file1.txt
    s.send(F4, wait=STEP * 2)
    s.send(click(6, 3))
    check("mouse: editor click sets cursor", wait_for(s, "2:5"))
    s.send(F10, wait=STEP * 2)
    # double-click enters a directory
    s.send(click(10, 4) + click(10, 4))
    check("mouse: double-click enters", wait_until(s, lambda: play + "/subdir" in s.screen()))
    s.quit()
    shutil.rmtree(root)


def test_sortclick():
    """R4: clicking a column header sorts by it, again reverses."""
    root, play, home = sandbox()
    open(os.path.join(play, "aaa.txt"), "w").write("x" * 4000)
    open(os.path.join(play, "zzz.txt"), "w").write("tiny\n")
    s = Session(play, home)

    def row(n):
        return s.screen().split("\n")[n]

    check("sortclick: name order first", "aaa.txt" in row(3) and "zzz.txt" in row(4))
    s.send(click(42, 2), wait=STEP)     # Size header (left panel)
    check("sortclick: size ascending", "zzz.txt" in row(3))
    s.send(click(42, 2), wait=STEP)     # same header again: reverse
    check("sortclick: size reversed", "aaa.txt" in row(3))
    s.send(click(10, 2), wait=STEP)     # Name header restores name order
    check("sortclick: back to name", "aaa.txt" in row(3) and "zzz.txt" in row(4))
    # M-n is sort-by-name as well: again reverses. It used to be eaten
    # as a command-history step even with no history walk under way
    s.send(b"\x1bn", wait=STEP)
    check("sortclick: M-n reverses the name order", "zzz.txt" in row(3), s.screen())
    s.send(b"\x1bn", wait=STEP)
    check("sortclick: M-n again restores it", "aaa.txt" in row(3), s.screen())
    s.quit()
    shutil.rmtree(root)


def option_downs(scr, label):
    """Down presses needed to reach `label` in the options form, counted
    from the first setting. Keeps these tests working as the form grows
    a section at a time."""
    rows = []
    for line in scr.split("\n"):
        text = line.strip()
        if any(mark in text for mark in ("[x]", "[ ]", "(*)", "( )", "(Left/Right)")):
            rows.append(text)
    for i, row in enumerate(rows):
        if label in row:
            return i
    raise AssertionError(f"{label!r} not found in the options form: {rows}")


def status_line(s):
    """The active panel's status row: inside its frame, just above the
    bottom border (4.8.0) - where mc draws its mini status."""
    lines = s.screen().split("\n")
    bottoms = [i for i, l in enumerate(lines) if l.lstrip().startswith("└")]
    return lines[bottoms[-1] - 1] if bottoms else lines[-3]


def header_line(s):
    """The panel column-header row (borders row 0, header row 1)."""
    return s.screen().split("\n")[1]


def test_mcdepth():
    import getpass

    root, play, home = sandbox()
    os.makedirs(os.path.join(play, "docs"))
    open(os.path.join(play, "notes.txt"), "w").write("hello\n")
    s = Session(play, home)
    check("mcdepth: free space in footer", wait_for(s, " free "))

    # info pane on the other panel follows the cursor
    s.send(b"\x18")                    # Ctrl+X ...
    s.send(b"i")                       # ... i -> info pane
    s.send(END)                        # cursor -> notes.txt
    scr = s.screen()
    check("mcdepth: info pane opens", "Inode:" in scr and "regular file" in scr)
    check("mcdepth: info owner resolved", getpass.getuser() in scr)
    # PLAN5 S9: what the filesystem is, and what the file carries
    check("mcdepth: info says where it is mounted",
          "Mounted:" in scr and "Device:" in scr and "Xattrs:" in scr, scr)
    s.send(b"\x18i")                   # off

    # long listing via F9 -> Left (the panel menu F9 opens on)
    s.send(b"\x1b[20~")                # F9
    s.send(DOWN + DOWN + b"\r")        # Brief, Full, *Long*
    check("mcdepth: long listing headers", "Owner" in header_line(s)[:60])
    check("mcdepth: long listing owner", wait_until(s, lambda: getpass.getuser() in s.screen()))

    # active long panel = MC's one-panel view: full width, other hidden
    check("mcdepth: long is one-panel", "Modify time" not in header_line(s))
    s.send(b"\t")                      # Tab to the non-long panel: split is
    hdr = header_line(s)               # back, the long one squeezed but seen
    check("mcdepth: one-panel per-focus", "Owner" in hdr[:60] and "Modify time" in hdr)
    s.send(b"\t")                      # back: one-panel view again
    check("mcdepth: one-panel returns", "Modify time" not in header_line(s))

    # brief listing hides everything but names (left panel only)
    s.send(b"\x1b[20~")
    s.send(b"\r")                      # *Brief*
    hdr = header_line(s)
    check("mcdepth: brief listing", "Size" not in hdr[:60] and "Size" in hdr[60:])

    # Alt+T cycles the format like MC (brief -> full)
    s.send(b"\x1bt")
    check("mcdepth: alt+t cycles listing", "Size" in header_line(s)[:60])

    # Alt+o opens the dir under the cursor in the other panel; Alt+i syncs
    s.send(HOME_K + DOWN)              # cursor -> docs/
    s.send(b"\x1bo")
    check("mcdepth: alt+o", wait_until(s, lambda: play + "/docs" in s.screen()))
    # Ctrl+U swaps the panels (MC), and again swaps back
    s.send(b"\x15")
    check("mcdepth: ctrl+u swaps", wait_until(s, lambda: "/docs" in s.screen().split("\n")[0][:60]))
    s.send(b"\x15")
    s.send(b"\x1bi")
    check("mcdepth: alt+i", play + "/docs" not in s.screen())

    # panel options form, reached via MC-style menu hotkey letters:
    # F9, then "o" (Options title), then "p" (Panel options...)
    s.send(b"\x1b[20~")
    s.send(b"o")
    s.send(b"p")
    check("mcdepth: options form opens", wait_for(s, "Lynx-like motion"))
    for _ in range(option_downs(s.screen(), "Lynx-like motion")):
        s.send(DOWN)                   # -> lynx row
    s.send(b" ")                       # check it
    check("mcdepth: form checkbox", wait_for(s, "[x] Lynx-like motion"))
    s.send(b"\r")                      # OK applies live
    time.sleep(0.5)                    # ... and writes through to disk
    # write-through lands in the state file; config.toml is the user's
    state_path = os.path.join(home, ".local", "state", "rcmd", "state.toml")
    check("mcdepth: options write through", "lynx = true" in open(state_path).read())
    s2 = Session(play, home)           # second instance, soon-stale memory
    s.send(HOME_K + DOWN)              # cursor -> docs/
    s.send(b"\x1b[C")                  # lynx Right enters it
    check("mcdepth: lynx right enters", wait_until(s, lambda: "/docs" in s.screen().split("\n")[0][:60]))
    s.send(b"\x1b[D")                  # lynx Left goes to the parent
    check("mcdepth: lynx left up", "/docs" not in s.screen().split("\n")[0][:60])
    s.send(b"\x1b[20~")
    s.send(b"o")
    s.send(b"p", wait=STEP)
    for _ in range(option_downs(s.screen(), "Lynx-like motion")):
        s.send(DOWN)
    s.send(b" " + b"\r")               # uncheck, OK
    s.send(HOME_K + DOWN)
    s.send(b"\x1b[C")                  # Right is a no-op once more
    check("mcdepth: lynx toggles off", "/docs" not in s.screen().split("\n")[0][:60])
    # the second instance never saw the toggles; its exit must save only
    # panel state, not clobber the options another instance applied
    s2.quit()
    check("mcdepth: exit does not clobber", "lynx = false" in open(state_path).read())
    s.quit()
    shutil.rmtree(root)


def test_escmeta():
    root, play, home = sandbox()
    open(os.path.join(play, "read.me"), "w").write("esc meta works\n")
    s = Session(play, home)
    # Esc then 9 (separate writes, so crossterm sees a lone Esc) = F9.
    # The follow-up must land inside esc_timeout_ms (250 ms by default),
    # so these sends drain briefly instead of a full STEP.
    s.send(b"\x1b", wait=0.05)
    s.send(b"9")
    check("escmeta: Esc 9 opens the menu", wait_for(s, "Brief listing"), s.screen())
    # Esc Esc = a real Escape: closes the menu
    s.send(b"\x1b", wait=0.05)
    s.send(b"\x1b")
    check("escmeta: Esc Esc escapes", "Brief listing" not in s.screen())
    # Esc 3 on a file = F3 viewer
    s.send(DOWN)                       # cursor -> read.me
    s.send(b"\x1b", wait=0.05)
    s.send(b"3")
    check("escmeta: Esc 3 views", wait_for(s, "esc meta works"), s.screen())
    s.send(b"q")
    # Esc t = Alt+T (cycle listing: full -> long)
    s.send(b"\x1b", wait=0.05)
    s.send(b"t")
    check("escmeta: Esc t is Alt+T", "Owner" in header_line(s)[:60])
    s.quit()

    # esc_timeout_ms raises the window for people who type the prefix by
    # hand: at MC's 1000 ms a half-second gap still reaches F9
    cfgdir = os.path.join(home, ".config", "rcmd")
    os.makedirs(cfgdir, exist_ok=True)
    cfg = os.path.join(cfgdir, "config.toml")
    open(cfg, "w").write("esc_timeout_ms = 1000\n" + open(cfg).read())
    s = Session(play, home)
    s.send(b"\x1b", wait=STEP)         # a slow, deliberate follow-up
    s.send(b"9")
    check("escmeta: esc_timeout_ms widens the window",
          wait_for(s, "Brief listing"))
    s.send(b"\x1b", wait=0.05)
    s.send(b"\x1b")
    s.quit()
    shutil.rmtree(root)


def test_aliases():
    """R3 MC alias batch: M-c, M-y, S-F4, S-F5, C-x t/p, C-l."""
    root, play, home = sandbox()
    os.makedirs(os.path.join(play, "sub"))
    open(os.path.join(play, "aaa-first.txt"), "w").write("x\n")
    s = Session(play, home)

    s.send(b"\x1bc", wait=STEP)             # M-c
    check("aliases: M-c opens quick cd", wait_for(s, "Quick cd"))
    s.send(b"sub\r", wait=STEP)
    check("aliases: quick cd lands", wait_until(s, lambda: play + "/sub" in s.screen()))
    s.send(b"\x1by", wait=STEP)             # M-y = history back
    check("aliases: M-y goes back", play + "/sub" not in s.screen())

    s.send(b"\x1b[14;2~", wait=STEP)        # Shift+F4
    check("aliases: S-F4 prompts for a name", wait_for(s, "Edit new file"))
    s.send(b"fresh.txt\r", wait=STEP)
    s.send(b"hello")
    s.send(F2, wait=STEP)                   # save
    s.send(F10, wait=STEP * 2)              # close the editor
    fresh = os.path.join(play, "fresh.txt")
    check("aliases: S-F4 created the file",
          os.path.isfile(fresh) and open(fresh).read() == "hello")

    s.send(END)                             # -> fresh.txt (last entry)
    s.send(b"\x1b[15;2~", wait=STEP)        # Shift+F5
    check("aliases: S-F5 in-place dialog", wait_for(s, "in place"))
    s.keys(
        b"\x15",                         # clear the prefilled name
        b"fresh-copy.txt\r",
        wait=STEP * 3,
    )
    copy = os.path.join(play, "fresh-copy.txt")
    check("aliases: in-place copy", os.path.isfile(copy)
          and open(copy).read() == "hello")

    s.keys(
        END,                             # -> fresh.txt again
        b"echo ",
        b"\x18t",             # C-x t: tagged names
        wait=STEP,
    )
    check("aliases: C-x t pastes the name", wait_for(s, "echo fresh.txt"))
    s.send(b"\x18p", wait=STEP)             # C-x p: panel path
    check("aliases: C-x p pastes the path",
          wait_until(s, lambda: "echo fresh.txt " + play in s.screen()))
    s.send(b"\x0c", wait=STEP)              # C-l repaint
    check("aliases: C-l keeps the screen", wait_for(s, "echo fresh.txt"))
    s.quit()
    shutil.rmtree(root)


def test_cxops():
    """R4: C-x c chmod, C-x o chown, C-x s symlink."""
    import pwd
    root, play, home = sandbox()
    open(os.path.join(play, "target.txt"), "w").write("x\n")
    s = Session(play, home)
    s.send(END)                             # -> target.txt

    s.send(b"\x18c", wait=STEP)             # C-x c
    check("cxops: chmod dialog", wait_for(s, "Chmod"))
    s.keys(
        b"\x15",                         # clear the prefilled mode
        b"600\r",
        wait=STEP * 2,
    )
    mode = os.stat(os.path.join(play, "target.txt")).st_mode & 0o777
    check("cxops: chmod applied", mode == 0o600, f"mode {oct(mode)}")

    s.send(b"\x18o", wait=STEP)             # C-x o
    check("cxops: chown dialog", wait_for(s, "Chown"))
    # the lists open on the entry's own owner, so Set is a no-op chown
    s.keys(
        b"\t" * 3,                       # users -> groups -> recurse -> Set
        b"\r",
        wait=STEP * 2,
    )
    check("cxops: chown self ok", "chown: 1 item(s)" in status_line(s), status_line(s))

    s.send(b"\x18s", wait=STEP)             # C-x s
    check("cxops: symlink dialog", wait_for(s, "Symlink"))
    s.send(b"\r", wait=STEP * 2)            # accept "target.txt-link"
    link = os.path.join(play, "target.txt-link")
    # C-x s is MC's *absolute* symlink; C-x v is the relative one
    check("cxops: symlink created",
          os.path.islink(link) and os.readlink(link) == os.path.join(play, "target.txt"),
          os.readlink(link) if os.path.islink(link) else "not a link")
    s.quit()
    shutil.rmtree(root)


def test_jobs():
    """R4 job queue: background a job, list it, foreground it, finish.
    A debug build holds every copied file until RCMD_TEST_COPY_GATE
    exists, so the job runs for exactly as long as the test needs.
    (A FIFO did this once; a FIFO is recreated now, not read.)"""
    root, play, home = sandbox()
    dest = os.path.join(play, "dest")
    os.makedirs(dest)
    open(os.path.join(play, "pipe.dat"), "wb").write(b"data!")
    gate = os.path.join(root, "gate")
    s = Session(play, home, args=(play, dest), env={"RCMD_TEST_COPY_GATE": gate})
    s.send(b"\x13pipe\r", wait=STEP)        # quick search -> pipe.dat
    s.keys(
        F5,
        b"\r",            # copy to dest/ - held at the gate
        wait=STEP * 2,
    )
    check("jobs: progress dialog", wait_for(s, "copy 1 item"))
    s.send(b"b", wait=STEP)                 # detach
    check("jobs: status shows background job",
          wait_for(s, "1 job(s) running"))
    s.send(b"\x18j", wait=STEP)             # C-x j
    scr = s.screen()
    check("jobs: list shows it", "Jobs" in scr and "copy 1 item" in scr)
    s.send(b"\r", wait=STEP)                # Enter: foreground again
    check("jobs: foregrounded", wait_for(s, "b - background"))
    s.send(b"b", wait=STEP)                 # detach again
    s.send(F10, wait=STEP)                  # quit must refuse
    check("jobs: quit refused while running", wait_for(s, "still running"))
    open(gate, "w").close()                 # let the copy go
    check("jobs: finishes in background", wait_for(s, "done -"))
    copied = os.path.join(dest, "pipe.dat")
    check("jobs: payload arrived",
          os.path.isfile(copied) and open(copied, "rb").read() == b"data!")
    s.quit()
    shutil.rmtree(root)


def test_bulk_rename():
    """R3: bulk rename - edit names in the editor, preview, apply."""
    root, play, home = sandbox()
    for name in ("aaa.txt", "bbb.txt", "ccc.txt"):
        open(os.path.join(play, name), "w").write(name + "\n")
    s = Session(play, home)
    s.send(b"+")                            # select group dialog
    s.send(b"\r", wait=STEP)                # "*" marks all files
    s.keys(
        b"\x1b[20~",                     # F9 (opens on Left, as in MC)
        b"f",                            # -> File, by its title letter
        b"b",                 # Bulk rename (entry hotkey)
        wait=STEP,
    )
    check("bulk: editor opens with numbered names",
          wait_until(s, lambda: "bulk rename" in s.screen() and "aaa.txt" in s.screen()))
    s.send(END)                             # end of line 1: "0<TAB>aaa.txt"
    s.send(b"\x7f" * 7)                     # backspace away "aaa.txt"
    s.send(b"zzz.txt")
    s.send(DOWN + HOME_K)                   # line 2
    s.send(F8, wait=STEP)                   # editor: delete line (bbb.txt)
    s.send(F2, wait=STEP)                   # save
    s.send(F10, wait=STEP * 2)              # close -> preview
    scr = s.screen()
    check("bulk: preview lists the rename",
          "aaa.txt" in scr and "zzz.txt" in scr and "1 rename(s)" in scr)
    check("bulk: preview lists the delete", "delete bbb.txt" in scr)
    check("bulk: nothing happened yet",
          os.path.isfile(os.path.join(play, "aaa.txt")))
    s.send(b"y", wait=STEP * 3)
    deadline = time.time() + 8
    while time.time() < deadline and os.path.exists(os.path.join(play, "bbb.txt")):
        s.drain(0.3)
    check("bulk: rename applied",
          open(os.path.join(play, "zzz.txt")).read() == "aaa.txt\n"
          and not os.path.exists(os.path.join(play, "aaa.txt")))
    check("bulk: delete applied", not os.path.exists(os.path.join(play, "bbb.txt")))
    check("bulk: untouched file kept",
          open(os.path.join(play, "ccc.txt")).read() == "ccc.txt\n")
    s.quit()
    shutil.rmtree(root)


def test_extensibility():
    root, play, home = sandbox()
    cfgdir = os.path.join(home, ".config", "rcmd")
    os.makedirs(cfgdir)
    open(os.path.join(cfgdir, "config.toml"), "w").write(
        '[[open]]\n'
        'match = "*.txt"\n'
        'run = "cp %f opened_copy"\n'
        '\n'
        '[[open]]\n'
        'regex = "^weird[0-9]+$"\n'
        'directory = "/play$"\n'
        'run = "cp %f regex_copy"\n'
        '\n'
        '[[view]]\n'
        'match = "*.dat"\n'
        'run = "tr a-z A-Z < %f"\n'
        '\n'
        '[[commands]]\n'
        'name = "write marker"\n'
        'run = "echo hello-%d > marker.out"\n'
        '\n'
        '[[commands]]\n'
        'name = "list tagged"\n'
        'run = "echo %t > tagged.out"\n'
        'key = "ctrl+g"\n'
    )
    open(os.path.join(play, "notes.txt"), "w").write("data\n")
    open(os.path.join(play, "weird42"), "w").write("odd\n")
    s = Session(play, home)

    # Enter on a matching file runs the opener (quietly, no pause)
    s.send(b"\x13notes\r", wait=STEP * 3)   # quick search: Enter goes in
    copy = os.path.join(play, "opened_copy")
    check(
        "extensibility: opener ran on Enter",
        os.path.isfile(copy) and open(copy).read() == "data\n",
    )
    # a regex + directory rule, where no glob would do
    s.send(b"\x13weird\r", wait=STEP * 3)   # quick search: Enter goes in
    copy = os.path.join(play, "regex_copy")
    check(
        "extensibility: regex/directory opener ran",
        os.path.isfile(copy) and open(copy).read() == "odd\n",
    )

    # F2 user menu lists commands and runs the selection
    s.send(b"\x1b[12~")                # F2
    scr = s.screen()
    check("extensibility: user menu", "User menu" in scr and "write marker" in scr)
    s.send(b"\r", wait=STEP * 3)       # run "write marker" (pauses)
    if not SUBSHELL:
        s.send(b"\r", wait=STEP * 2)   # return from the pause
    marker = os.path.join(play, "marker.out")
    check(
        "extensibility: %d expanded",
        os.path.isfile(marker) and play in open(marker).read(),
    )

    # a command bound via key = "ctrl+g" sees %t (marked files);
    # listing by now: .., marker.out, notes.txt, opened_copy
    s.keys(
        HOME_K + DOWN + DOWN + INSERT,  # mark notes.txt
        b"\x07",     # Ctrl+G
        wait=STEP * 3,
    )
    if not SUBSHELL:
        s.send(b"\r", wait=STEP * 2)
    tagged = os.path.join(play, "tagged.out")
    wait_file(tagged, "notes.txt")
    check(
        "extensibility: %t + key binding",
        os.path.isfile(tagged) and "notes.txt" in open(tagged).read(),
    )

    # [[view]] filter: F3 shows the command's stdout, Shift+F3 the raw file
    open(os.path.join(play, "message.dat"), "w").write("filtered view content\n")
    s.send(b"\x12", wait=STEP)          # Ctrl+R reload
    s.send(b"\x13message\r", wait=STEP) # quick search -> message.dat
    s.send(F3, wait=STEP * 2)
    check("extensibility: [[view]] filter output",
          wait_for(s, "FILTERED VIEW CONTENT"))
    s.send(b"q")
    s.send(b"\x1b[13;2~", wait=STEP * 2)  # Shift+F3: raw
    check("extensibility: Shift+F3 raw view",
          wait_for(s, "filtered view content"))
    s.send(b"q")
    # M-! asks for a command with the file name already in the field
    s.send(b"\x1b!", wait=STEP)
    check("extensibility: M-! asks for a command",
          wait_until(s, lambda: "Filtered view" in s.screen() and "message.dat" in s.screen()))
    s.send(b"rev ", wait=STEP)
    s.send(b"\r", wait=STEP * 2)
    check("extensibility: M-! shows the command's output",
          wait_for(s, "tnetnoc weiv deretlif"))
    s.send(b"q")
    # a file no rule claims goes to the desktop opener when there is a
    # display - here a fake xdg-open on PATH that leaves a marker
    bindir = os.path.join(root, "bin")
    os.makedirs(bindir)
    fake = os.path.join(bindir, "xdg-open")
    open(fake, "w").write("#!/bin/sh\necho \"$1\" > %s\n" % os.path.join(play, "desktop.out"))
    os.chmod(fake, 0o755)
    open(os.path.join(play, "slides.pdf"), "w").write("%PDF\n")
    saved = dict(os.environ)
    os.environ["PATH"] = bindir + ":" + os.environ["PATH"]
    s.quit()
    s2 = Session(play, home, env={"DISPLAY": ":0"})
    os.environ.clear(); os.environ.update(saved)
    s2.send(b"\x13slides\r", wait=STEP * 3)   # quick search: Enter goes in
    out = os.path.join(play, "desktop.out")
    wait_file(out, "slides.pdf")
    check("extensibility: unclaimed file goes to xdg-open",
          os.path.isfile(out) and "slides.pdf" in open(out).read())
    check("extensibility: the status row says so", "opened with xdg-open" in s2.screen())
    s2.quit()
    shutil.rmtree(root)


def test_runexecutable():
    """Enter on an executable no [[open]] rule claims runs it, as mc
    does, where it went to xdg-open and ran nothing."""
    root, play, home = sandbox()
    # the desktop is there, so a file that went to it would leave a mark
    bindir = os.path.join(root, "bin")
    os.makedirs(bindir)
    desktop = os.path.join(root, "desktop.out")
    fake = os.path.join(bindir, "xdg-open")
    open(fake, "w").write("#!/bin/sh\necho \"$1\" >> %s\n" % desktop)
    os.chmod(fake, 0o755)
    ran = os.path.join(root, "ran.out")
    script = os.path.join(play, "a script.py")
    open(script, "w").write(
        "#!/usr/bin/env python3\nimport os\nprint('script says hi')\n"
        "open(%r, 'a').write(os.getcwd() + '\\n')\n" % ran)
    os.chmod(script, 0o755)
    shell = os.path.join(play, "b.sh")
    open(shell, "w").write("#!/bin/sh\necho sh >> %s\n" % ran)
    os.chmod(shell, 0o755)
    open(os.path.join(play, "c.txt"), "w").write("not a program\n")
    saved = dict(os.environ)
    os.environ["PATH"] = bindir + ":" + os.environ["PATH"]
    s = Session(play, home, env={"DISPLAY": ":0"})
    os.environ.clear(); os.environ.update(saved)

    s.send(b"\x13a script\r", wait=STEP * 3)
    if not SUBSHELL:
        # the harness's screen does not scroll: the pause line is drawn
        # over the output, so the output is looked for in what came
        check("runexecutable: the output stays to be read",
              wait_until(s, lambda: b"script says hi" in s.buf and "Press Enter" in s.screen()), s.screen())
        s.send(b"\r", wait=STEP * 2)
    wait_file(ran, play)
    check("runexecutable: Enter runs an executable in its directory",
          os.path.isfile(ran) and open(ran).read() == play + "\n",
          open(ran).read() if os.path.isfile(ran) else "")
    check("runexecutable: and not the desktop", not os.path.exists(desktop))
    s.send(b"\x1bp", wait=STEP)
    # a space is skipped over rather than drawn, and the harness's
    # screen keeps what was under it
    check("runexecutable: the run is in the command history",
          wait_until(s, lambda: re.search(r"\./'a.script\.py'", s.screen())), s.screen())
    s.send(b"\x1b", wait=STEP)            # clear the command line
    s.send(b"\x1b", wait=STEP)

    # a file without the x bit still goes to the desktop
    s.send(b"\x13c.txt\r", wait=STEP * 3)
    wait_file(desktop, "c.txt")
    check("runexecutable: a plain file still goes to xdg-open",
          os.path.isfile(desktop) and "c.txt" in open(desktop).read())
    s.quit()

    # a rule wins over the mode, and confirm_execute asks first
    os.remove(ran)
    cfg = os.path.join(home, ".config", "rcmd", "config.toml")
    open(cfg, "w").write(
        "confirm_execute = true\n"
        "[[open]]\nmatch = \"*.py\"\nrun = \"echo rule >> %s\"\n" % ran)
    s = Session(play, home)
    s.send(b"\x13b.sh\r", wait=STEP * 2)
    check("runexecutable: confirm_execute asks",
          wait_until(s, lambda: "Execute" in s.screen() and "Run: ./b.sh" in s.screen()), s.screen())
    s.send(b"n", wait=STEP)
    check("runexecutable: No runs nothing", not os.path.exists(ran))
    s.send(b"\r", wait=STEP * 2)
    s.send(b"y", wait=STEP * 3)
    if not SUBSHELL:
        s.send(b"\r", wait=STEP * 2)      # the pause after it
    wait_file(ran, "sh")
    check("runexecutable: Yes runs it",
          os.path.isfile(ran) and open(ran).read() == "sh\n")
    s.send(b"\x13a script\r", wait=STEP * 2)
    s.send(b"y", wait=STEP * 3)
    wait_file(ran, "rule")
    check("runexecutable: an [[open]] rule wins over the x bit",
          os.path.isfile(ran) and open(ran).read() == "sh\nrule\n",
          open(ran).read() if os.path.isfile(ran) else "")
    s.quit()
    shutil.rmtree(root)


def test_brief():
    """PLAN4 S1: MC's brief listing shows names in several columns,
    filled column by column so Down stays "the next file"."""
    root, play, home = sandbox()
    cfgdir = os.path.join(home, ".config", "rcmd")
    os.makedirs(cfgdir)
    open(os.path.join(cfgdir, "config.toml"), "w").write('listing = "brief"\n')
    for i in range(40):
        open(os.path.join(play, "f%02d.txt" % i), "w").write("x\n")
    s = Session(play, home)
    scr = s.screen().split("\n")

    # two columns of names, filled downwards: the top row carries the
    # first entry of each column, not the first two entries
    top = next(line for line in scr if "f00.txt" in line)
    check("brief: two columns", top.count("Name") == 0 and "f00.txt" in top, top)
    header = next(line for line in scr if "Name" in line)
    check("brief: a header per column", header.count("Name") >= 2, header)
    check("brief: filled column by column", "f01.txt" not in top, top)

    # Down moves to the file drawn underneath
    s.send(DOWN)
    check("brief: down is the next file", "f00.txt" in status_line(s), status_line(s))

    # clicking in the second column selects that file
    second = [line for line in scr if "f23.txt" in line]
    check("brief: second column filled", bool(second), str(scr[2:4]))
    col2_x = second[0].index("f23.txt") + 2
    s.send(click(col2_x, 3))
    check("brief: click maps to the right column", "f23.txt" in status_line(s), status_line(s))
    s.quit()
    shutil.rmtree(root)


def test_layout():
    """PLAN4 S1: MC's Layout settings - split direction and size, and the
    optional menu bar / status line / command line / key bar."""
    root, play, home = sandbox()
    cfgdir = os.path.join(home, ".config", "rcmd")
    os.makedirs(cfgdir)
    open(os.path.join(cfgdir, "config.toml"), "w").write(
        'split = "horizontal"\n'
        "split_ratio = 30\n"
        "show_menubar = true\n"
        "show_keybar = false\n"
    )
    open(os.path.join(play, "hello.txt"), "w").write("hi\n")
    s = Session(play, home)
    scr = s.screen().split("\n")

    # the menu bar is drawn across the top, the key bar is gone
    check("layout: menu bar drawn", "File" in scr[0] and "Command" in scr[0], scr[0])
    check("layout: key bar hidden", not any("10Quit" in line for line in scr), scr[-1])

    # horizontal split: the two panel frames are stacked, so the panel
    # border appears on more than the usual two rows
    tops = [i for i, line in enumerate(scr) if line.startswith("\u250c")]
    check("layout: panels stacked", len(tops) == 2, str(tops))
    # ...and the 30% top panel is the shorter of the two
    check("layout: split ratio honoured", tops[1] - tops[0] < ROWS // 2, str(tops))

    # clicking a menu-bar title opens that menu (click() is 1-based, and
    # the title's column comes from the bar itself - Left is first now)
    s.send(click(scr[0].index("File") + 1, 1), wait=STEP)
    check("layout: menu bar is clickable", wait_for(s, "Make directory..."))
    s.send(b"\x1b", wait=STEP)
    s.send(b"\x1b", wait=STEP)

    # switch back to a vertical split from the options form
    s.keys(
        b"\x1b[20~",
        b"o",
        b"p",
        wait=STEP,
    )
    check("layout: form has a Layout section", wait_for(s, "Layout"), s.screen())
    check("layout: ratio row shows the split", wait_for(s, "30%"), s.screen())
    s.send(b" ", wait=STEP)                 # row 1 = Split radio -> vertical
    s.send(b"\r", wait=STEP)
    scr = s.screen().split("\n")
    tops = [i for i, line in enumerate(scr) if line.startswith("\u250c")]
    check("layout: back to a vertical split", len(tops) == 1, str(tops))
    statepath = os.path.join(home, ".local", "state", "rcmd", "state.toml")
    check("layout: saved to state", 'split = "vertical"' in open(statepath).read())

    # mini status: a per-panel row describing that panel's cursor entry
    s.keys(
        b"\x1b[20~",
        b"o",
        b"p",
        wait=STEP,
    )
    for _ in range(option_downs(s.screen(), "Mini status")):
        s.send(DOWN)
    s.send(b" ")
    s.send(b"\r", wait=STEP)
    s.send(DOWN)                            # active panel -> hello.txt
    framed = [line for line in s.screen().split("\n") if line.startswith("\u2502")]
    # side by side, one screen row carries both minis: the active panel
    # describes hello.txt while the other still sits on ".."
    both = [line for line in framed if "hello.txt" in line and "UP--DIR" in line]
    check("layout: each panel has its own mini status", len(both) == 1, str(framed[-3:]))
    check("layout: mini status shows permissions", "rw" in both[0] if both else False)
    s.quit()
    shutil.rmtree(root)


def test_tree():
    """PLAN4 S1: mc's directory tree. In the Command-menu dialog Enter
    moves *this* panel and closes; in the tree listing mode Enter moves
    the *other* panel and the figure stays put."""
    root, play, home = sandbox()
    for path in ["alpha/one", "alpha/two", "beta/deep", "gamma"]:
        os.makedirs(os.path.join(play, path))
    open(os.path.join(play, "file.txt"), "w").write("x\n")
    s = Session(play, home)

    def figure(screen, left=0, right=COLS):
        """Tree-figure lines inside a column range - the dialog and the
        tree panel both sit on top of a listing that must not be read as
        part of the figure."""
        cut = [ln[left:right] for ln in screen.split("\n")]
        return [ln for ln in cut if "├─" in ln or "└─" in ln]

    def dialog(screen):
        lines = screen.split("\n")
        title = next((ln for ln in lines if "Directory tree" in ln), "")
        start = title.index("┌") if "┌" in title else 0
        return figure(screen, start, start + 60)

    # F9 -> Command -> Directory tree...
    # (Help, User menu, Quick search, Hotlist, *Directory tree*)
    s.keys(
        b"\x1b[20~",
        b"\x1b[C" * 2,
        DOWN * 4 + b"\r",
    )
    scr = s.screen()
    check("tree: dialog opens", "Directory tree" in scr, scr[:120])
    fig = dialog(scr)
    check("tree: figure drawn", len(fig) > 3, str(fig[:2]))
    check("tree: the panel's directory is revealed", any("play" in ln for ln in fig))
    check("tree: its subdirectories are open", any("alpha" in ln for ln in fig))
    check("tree: directories only", not any("file.txt" in ln for ln in fig), str(fig[:3]))

    # F4 flips mc's navigation mode; the hint line names the next one
    s.send(F4)
    check("tree: F4 goes static", wait_for(s, "F4 static"))
    s.send(F4)
    check("tree: F4 goes back to dynamic", wait_for(s, "F4 dynamic"))

    # type-to-search, then Enter takes *this* panel to the selection
    s.send(b"b")
    check("tree: search string shown", wait_for(s, "search: b"))
    s.send(b"\r")
    scr = s.screen()
    check("tree: dialog closed", "Directory tree" not in scr)
    check("tree: Enter cd'd this panel", "play/beta" in scr, scr[:120])
    check("tree: and only this one", scr.count("play/beta") < 3, scr[:240])

    # the listing mode: F9 -> Left (Brief, Full, Long, User, *Tree*)
    s.keys(b"\x1b[20~", DOWN * 4 + b"\r")
    scr = s.screen()
    left_half = [ln[:60] for ln in scr.split("\n")]
    check("tree: listing mode draws the figure", len(figure(scr, 0, 60)) > 3, scr[:120])
    check("tree: no listing header left", "Modify time" not in left_half[1], left_half[1])
    check("tree: the other panel keeps its listing", "Modify time" in scr.split("\n")[1][60:])

    # Enter moves the *other* panel and stays in the tree. The cursor
    # sits on beta (the panel's directory), so Up lands on its sibling.
    s.keys(b"\x1b[A", b"\r")
    scr = s.screen()
    check("tree: mode survives Enter", len(figure(scr, 0, 60)) > 3, scr[:120])
    check("tree: Enter moved the other panel", "play/alpha" in scr.split("\n")[0][60:],
          scr.split("\n")[0][60:])
    check("tree: this panel did not move", "play/beta" in scr.split("\n")[0][:60],
          scr.split("\n")[0][:60])

    # Ctrl+S searches the figure - in a tree view mc keeps plain
    # characters for the command line until the search is switched on.
    # The field sits on the panel's own frame now, not on the status row.
    s.keys(b"\x13", b"g")
    check("tree: Ctrl+S searches the figure", wait_for(s, "Search: g"), s.screen())
    s.keys(
        b"\r",                  # end the search
        b"\r",                  # Enter on the match
    )
    scr = s.screen()
    check("tree: the search landed on gamma", "play/gamma" in scr.split("\n")[0][60:],
          scr.split("\n")[0][60:])
    s.quit()
    shutil.rmtree(root)


def test_userformat():
    """PLAN4 S1: mc's user-defined listing format - `listing = "user"`
    draws whatever `listing_format` asks for, in mc's own little
    language."""
    root, play, home = sandbox()
    cfgdir = os.path.join(home, ".config", "rcmd")
    os.makedirs(cfgdir)
    open(os.path.join(cfgdir, "config.toml"), "w").write(
        'listing = "user"\n'
        'listing_format = "half name | size:7 | type mode:3"\n'
    )
    os.makedirs(os.path.join(play, "subdir"))
    os.chmod(os.path.join(play, "subdir"), 0o750)
    open(os.path.join(play, "one.txt"), "w").write("x" * 300)
    s = Session(play, home)
    scr = s.screen().split("\n")
    header, left = scr[1][:59], [ln[:59] for ln in scr]

    check("userformat: fields become columns",
          "Name" in header and "Size" in header and "T" in header, header)
    check("userformat: | draws a rule", header.count("│") >= 2, header)
    dir_row = next((ln for ln in left if "subdir" in ln), "")
    check("userformat: the octal mode is not clipped", "750" in dir_row, dir_row)
    check("userformat: type marks the directory", "/" in dir_row, dir_row)
    file_row = next((ln for ln in left if "one.txt" in ln), "")
    check("userformat: sizes line up right", "    300" in file_row, file_row)
    s.quit()

    # a field nobody knows costs one column, not the panel
    home2 = os.path.join(root, "home2")
    os.makedirs(os.path.join(home2, ".config", "rcmd"))
    open(os.path.join(home2, ".config", "rcmd", "config.toml"), "w").write(
        'listing = "user"\nlisting_format = "half name colour size"\n'
    )
    s = Session(play, home2)
    check("userformat: an unknown field warns", "colour" in status_line(s), status_line(s))
    check("userformat: and the rest still draws", wait_for(s, "one.txt"))
    s.quit()

    # `full` asks for the whole width, so only the active panel is drawn
    home3 = os.path.join(root, "home3")
    os.makedirs(os.path.join(home3, ".config", "rcmd"))
    open(os.path.join(home3, ".config", "rcmd", "config.toml"), "w").write(
        'listing = "user"\n'
        'listing_format = "full perm space owner space size space name"\n'
    )
    s = Session(play, home3)
    scr = s.screen().split("\n")
    check("userformat: full takes the whole width", scr[0].count("┌") == 1, scr[0])
    check("userformat: and shows its fields", "Perms" in scr[1] and "Owner" in scr[1], scr[1])
    s.quit()
    shutil.rmtree(root)


def test_highlight():
    """PLAN4 S1: MC's filehighlight as TOML - [[highlight]] paints
    entries by name or by kind, first rule wins."""
    root, play, home = sandbox()
    cfgdir = os.path.join(home, ".config", "rcmd")
    os.makedirs(cfgdir)
    open(os.path.join(cfgdir, "config.toml"), "w").write(
        '[[highlight]]\nmatch = "*.tar.gz"\ncolor = "brightred"\n\n'
        '[[highlight]]\nmatch = "*.gz"\ncolor = "green"\n\n'
        '[[highlight]]\ntype = "exe"\ncolor = "magenta"\nbold = true\n\n'
        '[[highlight]]\nmatch = "*.bad"\ncolor = "chartreuse"\n'
    )
    open(os.path.join(play, "archive.tar.gz"), "w").write("x")
    open(os.path.join(play, "data.gz"), "w").write("x")
    open(os.path.join(play, "plain.txt"), "w").write("x")
    open(os.path.join(play, "script.sh"), "w").write("#!/bin/sh\n")
    os.chmod(os.path.join(play, "script.sh"), 0o755)
    s = Session(play, home)

    def sgr(needle):
        """The escape codes still in force where `needle` was drawn -
        screen() strips them, so the raw stream is where colour lives."""
        raw = s.buf.decode("utf-8", "replace")
        i = raw.find(needle)
        return raw[max(0, i - 40):i] if i >= 0 else ""

    # 38;5;N is how ratatui writes a named colour: 9 bright red, 2 green,
    # 5 magenta, 7 the panel's own grey
    check("highlight: a glob rule paints the name", "38;5;9" in sgr("archive.tar.gz"),
          repr(sgr("archive.tar.gz")))
    check("highlight: the first matching rule wins", "38;5;2" not in sgr("archive.tar.gz"),
          repr(sgr("archive.tar.gz")))
    check("highlight: later rules still apply", "38;5;2" in sgr("data.gz"),
          repr(sgr("data.gz")))
    check("highlight: a type rule paints by kind", "38;5;5" in sgr("script.sh"),
          repr(sgr("script.sh")))
    check("highlight: bold is honoured", "\x1b[1m" in sgr("script.sh"), repr(sgr("script.sh")))
    check("highlight: unmatched entries keep the panel colour",
          "38;5;7" in sgr("plain.txt"), repr(sgr("plain.txt")))
    check("highlight: an unknown colour warns", "chartreuse" in status_line(s), status_line(s))
    s.quit()
    shutil.rmtree(root)


def test_panelmenus():
    """PLAN4 S1: mc's menu structure - Left and Right act on their own
    panel whichever one has the focus, with File, Command and Options
    between them."""
    root, play, home = sandbox()
    other = os.path.join(root, "other")
    os.makedirs(other)
    open(os.path.join(play, "left.txt"), "w").write("x\n")
    open(os.path.join(other, "right.txt"), "w").write("hello from the right\n")
    s = Session(play, home, args=(play, other))

    s.send(b"\x1b[20~")                     # F9 opens on the Left menu
    titles = s.screen().split("\n")[0]
    for title in ("Left", "File", "Command", "Options", "Right"):
        check("panelmenus: %s in the bar" % title.lower(), title in titles, titles)

    # an entry letter beats a title letter, so the panel menus leave f,
    # c, o and r alone - the other menus stay one keystroke away
    for letter, entry in ((b"f", "Make directory..."), (b"c", "Find file..."),
                          (b"o", "Panel options...")):
        s.send(letter)
        check("panelmenus: %s reachable by letter" % entry.split()[0].lower(),
              wait_until(s, lambda: entry in s.screen()), s.screen().split("\n")[2])
        s.send(b"\x1b")
        s.send(b"\x1b[20~")

    # Right menu, Brief listing: the right panel loses its columns and
    # the left keeps them, though the left panel is the one with focus
    s.keys(b"r", b"b", wait=STEP)
    hdr = header_line(s)
    check("panelmenus: the right menu hit the right panel",
          "Modify time" not in hdr[60:], hdr[60:])
    check("panelmenus: the left panel is untouched", "Modify time" in hdr[:60], hdr[:60])
    check("panelmenus: focus follows the menu you used",
          wait_until(s, lambda: "/other$" in s.screen().split("\n")[-2]), s.screen().split("\n")[-2])

    # Left menu, Quick view: the *left* panel becomes the preview, so
    # the focus lands on the right one, which is doing the browsing.
    # F9 drops the Right menu now that the right panel has the focus;
    # Right wraps round to Left
    s.send(b"\x1b[20~")
    s.send(RIGHT, wait=STEP)
    s.send(b"q", wait=STEP * 2)
    s.send(DOWN, wait=STEP * 2)             # off ".." and onto the file
    scr = s.screen()
    check("panelmenus: quick view took the left panel",
          "hello from the right" in "".join(ln[:60] for ln in scr.split("\n")), scr[:200])
    check("panelmenus: the browsing panel keeps the focus",
          "/other$" in scr.split("\n")[-2], scr.split("\n")[-2])

    # ...and the same entry again puts the panel back
    s.send(b"\x1b[20~")
    s.keys(RIGHT, b"q", wait=STEP)
    check("panelmenus: quick view toggles back off",
          "hello from the right" not in s.screen(), s.screen()[:200])
    s.quit()
    shutil.rmtree(root)


def test_f9_opens_the_active_panels_menu():
    """F9 drops the menu of the panel with the focus, as mc's does:
    Left from the left panel, Right after a Tab - so its entries act on
    the panel you are in (F9 s s by size), and the sort is there the next
    time."""
    root, play, home = sandbox()
    for name, size in (("a-big", 9000), ("b-small", 10), ("c-mid", 500)):
        open(os.path.join(play, name), "w").write("x" * size)

    def dropdown_column(s):
        row = next((ln for ln in s.screen().split("\n") if "Brief listing" in ln), "")
        return row.find("Brief listing")

    def order(s, right):
        rows = s.screen().split("\n")[3:6]
        half = [ln[61:] if right else ln[:60] for ln in rows]
        return [w for ln in half for w in ln.split() if w[0] in "abc" and "-" in w]

    s = Session(play, home)
    s.send(b"\x1b[20~", wait=STEP)
    check("f9 panel: from the left panel F9 drops Left",
          wait_until(s, lambda: 0 <= dropdown_column(s) < 10), s.screen())
    s.send(b"\x1b", wait=STEP)
    s.send(b"\t", wait=STEP)
    s.send(b"\x1b[20~", wait=STEP)
    check("f9 panel: from the right panel F9 drops Right",
          wait_until(s, lambda: dropdown_column(s) > 30), s.screen())
    s.send(b"s", wait=STEP)
    s.send(b"s", wait=STEP * 2)
    check("f9 panel: F9 s s sorts the right panel by size",
          wait_until(s, lambda: order(s, True) == ["b-small", "c-mid", "a-big"]),
          s.screen())
    check("f9 panel: the left panel keeps its order",
          order(s, False) == ["a-big", "b-small", "c-mid"], s.screen())
    s.quit()
    s = Session(play, home)
    check("f9 panel: the right panel's sort is there the next time",
          wait_until(s, lambda: order(s, True) == ["b-small", "c-mid", "a-big"]),
          s.screen())
    s.quit()
    shutil.rmtree(root)


def test_sort_order_dialog():
    """F9 s is mc's Sort order: one entry in the panel menu, which now
    fits the screen, opening a list of every order and switch with the
    one in use marked; an order's letter sorts and closes, a switch's
    flips and stays, and both are the panel's the next time."""
    root, play, home = sandbox()
    for name, size in (("a-big", 9000), ("b-small", 10), ("c-mid", 500)):
        open(os.path.join(play, name), "w").write("x" * size)

    def order(s):
        rows = s.screen().split("\n")[3:6]
        return [w for ln in rows for w in ln[:60].split() if w[0] in "abc" and "-" in w]

    s = Session(play, home)
    s.send(b"\x1b[20~", wait=STEP)
    scr = s.screen()
    check("sort order: the panel menu has one Sort order entry",
          wait_for(s, "Sort order...") and "Sort by" not in s.screen(), s.screen())
    check("sort order: the whole panel menu is on the screen",
          "Remote link..." in scr and "Rescan" in scr, scr)
    s.send(b"s", wait=STEP)
    check("sort order: F9 s opens the list on the order in use",
          wait_for(s, " Sort order ") and "(*) Name" in s.screen()
          and "[ ] Reverse" in s.screen(), s.screen())
    s.send(b"s", wait=STEP * 2)
    check("sort order: s sorts by size and closes the list, mc's letter",
          wait_until(s, lambda: order(s) == ["b-small", "c-mid", "a-big"])
          and " Sort order " not in s.screen(), (order(s), s.screen()))
    s.keys(b"\x1b[20~", b"s", wait=STEP)
    s.send(b"r", wait=STEP * 2)
    check("sort order: r reverses and the list stays, marked",
          wait_until(s, lambda: order(s) == ["a-big", "c-mid", "b-small"])
          and "[x] Reverse" in s.screen() and "(*) Size" in s.screen(),
          (order(s), s.screen()))
    s.send(b"\x1b", wait=STEP)
    s.send(b"\x1b", wait=STEP)
    check("sort order: Esc closes it", wait_until(s, lambda: " Sort order " not in s.screen()),
          s.screen())
    s.quit()
    s = Session(play, home)
    check("sort order: both are there the next time",
          wait_until(s, lambda: order(s) == ["a-big", "c-mid", "b-small"]), s.screen())
    s.quit()
    shutil.rmtree(root)

def test_brief_columns_have_a_line():
    """The brief listing draws a line between its columns, as mc does:
    a column of directories, each with its leading /, ran into the next
    with one space between."""
    root, play, home = sandbox()
    for i in range(40):
        os.mkdir(os.path.join(play, "dir%02d" % i))
    s = Session(play, home)
    wait_for(s, "dir00")
    s.keys(b"\x1b[20~", b"b", wait=STEP)
    wait_for(s, "/dir30")

    def inside(line):
        # between the left panel's two borders
        return line[1:COLS // 2 - 1]

    rows = [ln for ln in s.screen().split("\n") if "/dir" in inside(ln)]
    check("brief line: two columns of directories",
          any(inside(ln).count("/dir") == 2 for ln in rows), s.screen())
    check("brief line: a line between the columns on every row",
          len(rows) > 5 and all("│" in inside(ln) for ln in rows), s.screen())
    header = next((ln for ln in s.screen().split("\n") if "Name" in inside(ln)), "")
    check("brief line: and in the header", "│" in inside(header), header)
    s.quit()
    shutil.rmtree(root)

def test_plain_copy_keeps_the_mode():
    """F5 with Preserve off gives a new file the source's mode less the
    umask, as cp does: a script copied stays runnable and a private
    file stays private, where both came out 0666 less the umask."""
    root, play, home = sandbox()
    other = os.path.join(root, "other")
    os.makedirs(other)
    for name, mode in (("run.sh", 0o755), ("secret", 0o600)):
        path = os.path.join(play, name)
        open(path, "w").write("x\n")
        os.chmod(path, mode)
    umask = os.umask(0)
    os.umask(umask)
    s = Session(play, home, args=(play, other))
    wait_for(s, "secret")
    # both marked: Insert on each
    s.keys(DOWN, INSERT, INSERT, wait=STEP)
    s.send(F5, wait=STEP)
    s.keys(DOWN, b" ")                     # Preserve attributes off
    check("plain copy: preserve off", wait_for(s, "[ ] Preserve attributes"), s.screen())
    s.send(b"\r", wait=STEP * 3)
    mode = lambda name: os.stat(os.path.join(other, name)).st_mode & 0o777
    wait_until(s, lambda: os.path.exists(os.path.join(other, "secret")))
    check("plain copy: the script stays runnable",
          os.path.exists(os.path.join(other, "run.sh")) and mode("run.sh") == 0o755 & ~umask,
          oct(mode("run.sh")) if os.path.exists(os.path.join(other, "run.sh")) else "missing")
    check("plain copy: the private file stays private",
          os.path.exists(os.path.join(other, "secret")) and mode("secret") == 0o600,
          oct(mode("secret")) if os.path.exists(os.path.join(other, "secret")) else "missing")
    s.quit()
    shutil.rmtree(root)

def test_long_names_keep_their_end():
    """A name too long for its column keeps its start and its end with
    a ~ between, as mc draws it: cut at the end, two names differing
    only near the end - a timestamp, the extension - read the same."""
    root, play, home = sandbox()
    for stamp in ("172615", "172715"):
        open(os.path.join(play, "Vypis_Jan Novak Svoboda_20261212%s.zip" % stamp), "w").close()
    s = Session(play, home)
    wait_for(s, "Vypis")

    def rows():
        return [ln[:COLS // 2] for ln in s.screen().split("\n") if "Vypis" in ln[:COLS // 2]]

    check("long names: the full listing keeps the end",
          len(rows()) == 2 and all("~" in r and "15.zip" in r for r in rows())
          and "2615.zip" in rows()[0] and "2715.zip" in rows()[1], rows())
    s.keys(b"\x1b[20~", b"b", wait=STEP)
    wait_until(s, lambda: "Name" in s.screen() and "│" in s.screen().split("\n")[1][1:COLS // 2 - 1])
    check("long names: so does the brief one",
          len(rows()) == 2 and all("~" in r and "15.zip" in r for r in rows()), rows())
    s.quit()
    shutil.rmtree(root)

def test_title_carries_no_escapes():
    """A directory named with a BEL and an OSC in it - a tarball's, a
    server's - went into the terminal title raw: the BEL ended the
    title and the escape after it was the terminal's to obey (an OSC 52
    sets the clipboard). The title now drops control characters
    (PLAN11 D1.5)."""
    root, play, home = sandbox()
    name = "x\x07\x1b]52;c;aGk=\x07tail"
    os.mkdir(os.path.join(play, name))
    s = Session(play, home)
    wait_for(s, "tail")
    s.buf = b""
    s.keys(DOWN, b"\r", wait=STEP * 2)
    wait_until(s, lambda: b"\x1b]0;" in s.buf and b"tail" in s.buf.split(b"\x1b]0;")[-1])
    titles = [t.split(b"\x07")[0] for t in s.buf.split(b"\x1b]0;")[1:]]
    last = titles[-1] if titles else b""
    check("title: the whole name is in the title", b"tail" in last, titles)
    check("title: no escape inside it", b"\x1b" not in last, titles)
    check("title: no OSC 52 reaches the terminal",
          b"\x1b]52;" not in s.buf, s.buf[-300:])
    s.quit()
    shutil.rmtree(root)

def test_commands_refused_off_this_machine():
    """A command typed on a panel inside an archive ran here, with %f
    the member's name, so `rm %f` took a local file that shared it; %D
    of such a panel was $HOME. Both are refused now, as mc refuses
    them, and the line stays on the command line (PLAN11 D1.7)."""
    root, play, home = sandbox()
    open(os.path.join(play, "README"), "w").write("local\n")
    with tarfile.open(os.path.join(play, "a.tar"), "w") as t:
        info = tarfile.TarInfo("README")
        info.size = 6
        t.addfile(info, io.BytesIO(b"inner\n"))
    s = Session(play, home, args=(play, play))
    s.send(b"\x13a.tar\r", wait=STEP * 2)      # quick search: Enter goes in
    check("refused: in the archive", wait_for(s, "a.tar://"))
    s.send(b"\x13READ\r", wait=STEP)
    s.send(b"rm %f\r", wait=STEP * 3)
    refused = wait_for(s, "not local")
    check("refused: rm %f in an archive is refused", refused)
    if not refused:
        s.send(b"\r", wait=STEP * 2)            # out of the pause after it ran
    check("refused: the local file is kept", os.path.isfile(os.path.join(play, "README")))
    check("refused: the line is kept", "rm %f" in s.screen().split("\n")[-2], s.screen())
    s.send(b"\x7f" * len("rm %f"), wait=STEP)   # rub it out
    # the other panel in the archive: %D of it is refused too
    s.send(b"\t", wait=STEP)
    s.send(b"\x13READ\r", wait=STEP)
    s.send(b"cp %f %D/copied\r", wait=STEP * 3)
    check("refused: %D of an archive panel is refused",
          wait_for(s, "name the other panel"))
    check("refused: nothing copied", not os.path.exists(os.path.join(home, "copied")))
    s.quit()
    shutil.rmtree(root)

def test_f10_in_a_focused_pane_asks():
    """F10 in a focused Quick View or Info pane quit there and then: no
    "Quit rcmd?" with confirm_exit on, no word of an editor's unsaved
    changes. It asks as F10 does anywhere else (PLAN11 D1.8)."""
    root, play, home = sandbox()
    cfgdir = os.path.join(home, ".config", "rcmd")
    os.makedirs(cfgdir)
    open(os.path.join(cfgdir, "config.toml"), "w").write("confirm_exit = true\n")
    open(os.path.join(play, "a.txt"), "w").write("roses are red\n")
    s = Session(play, home)
    for toggle, shown in ((b"\x18q", "Quick view"), (b"\x18i", "Info")):
        s.send(toggle, wait=STEP)
        check("f10 pane: %s open" % shown, wait_for(s, shown))
        s.send(b"\t", wait=STEP)                   # focus the pane
        s.send(b"\x1b[21~", wait=STEP)             # F10
        check("f10 pane: %s asks" % shown, wait_for(s, "Quit rcmd?"))
        s.send(b"n", wait=STEP)
        check("f10 pane: still running after No from %s" % shown,
              os.waitpid(s.pid, os.WNOHANG) == (0, 0))
        s.send(b"\t", wait=STEP)                   # back to the listing
        s.send(toggle, wait=STEP)
    s.send(b"\x1b[21~", wait=STEP)                 # F10, and Yes this time
    wait_for(s, "Quit rcmd?")
    s.send(b"y", wait=STEP)
    s.quit()
    shutil.rmtree(root)

def test_quit_uploads_a_remote_edit():
    """A remote file saved in an editor went up only when the editor
    closed: F4 on a server's file, F2, back to the panels with the
    editor still open, F10 and Yes, and the change never reached the
    server - its scratch copy went with rcmd. Quitting now asks, and
    uploads it (PLAN11 D1.9)."""
    root, play, home = sandbox()
    remote = os.path.join(root, "remote")
    os.makedirs(remote)
    open(os.path.join(remote, "notes.txt"), "w").write("alpha\n")
    server = subprocess.Popen(
        ["python3", os.path.join(os.path.dirname(os.path.abspath(__file__)),
                                 "ftp_server.py"), remote],
        stdout=subprocess.PIPE,
    )
    try:
        line = server.stdout.readline().decode().split()
        assert line and line[0] == "READY", "ftp server failed to start"
        port = line[1]
        s = Session(play, home)
        s.send(f"cd ftp://tester@127.0.0.1:{port}/\r".encode(), wait=STEP * 2)
        check("quit upload: password prompt", wait_for(s, "password"))
        s.send(b"secret\r", wait=STEP)
        check("quit upload: connected", wait_for(s, "notes.txt"))
        s.send(b"\x13notes", wait=STEP)
        s.send(F4, wait=STEP * 2)
        check("quit upload: the editor opens", wait_for(s, "alpha"))
        s.send(b"Z", wait=STEP)
        s.send(F2, wait=STEP * 2)                   # saved, not uploaded
        s.send(b"\x1b`", wait=STEP)
        s.send(b"\x1b[A\r", wait=STEP * 2)         # -> Panels, the editor left open
        s.send(F10, wait=STEP)
        check("quit upload: quitting asks", wait_for(s, "not uploaded yet"))
        s.send(b"y", wait=STEP * 2)
        try:
            os.waitpid(s.pid, 0)
        except ChildProcessError:
            pass
        os.close(s.fd)
        check("quit upload: the change reached the server",
              open(os.path.join(remote, "notes.txt")).read() == "Zalpha\n",
              open(os.path.join(remote, "notes.txt")).read())
    finally:
        server.terminate()
        server.wait()
    shutil.rmtree(root)

def test_long_name_copies():
    """A copy is staged under a hidden name beside its target, the name
    and some 16 bytes more, so a file whose name fits the directory -
    252 bytes, 84 CJK characters - failed to copy with "File name too
    long" (PLAN11 D1.11)."""
    root, play, home = sandbox()
    other = os.path.join(root, "other")
    os.makedirs(other)
    name = "日" * 84
    open(os.path.join(play, name), "w").write("long\n")
    s = Session(play, home, args=(play, other))
    s.send(DOWN, wait=STEP)
    s.send(F5, wait=STEP)
    s.send(b"\r", wait=STEP * 3)
    copied = os.path.join(other, name)
    ok = wait_until(s, lambda: os.path.isfile(copied))
    check("long name: copied", ok and open(copied).read() == "long\n", s.screen())
    check("long name: nothing asked", "too long" not in s.screen(), s.screen())
    check("long name: nothing staged left", os.listdir(other) == [name], os.listdir(other))
    if not ok:
        s.send(b"\x1b", wait=STEP)                 # out of the error question
        s.send(b"\x1b", wait=STEP)
    s.quit()
    shutil.rmtree(root)

def test_archive_rewrite_keeps_mode():
    """A zip changed in place was rewritten into a file of the default
    mode, so a 0600 archive was 0644 once a file went in, and a member
    named ../odd.txt was dropped from it without a word. Both are kept
    now (PLAN11 D1.15)."""
    root, play, home = sandbox()
    out = os.path.join(play, "out")
    os.makedirs(out)
    box = os.path.join(play, "box.zip")
    with zipfile.ZipFile(box, "w") as z:
        z.writestr("keep.txt", "kept\n")
        z.writestr("../odd.txt", "odd\n")
    os.chmod(box, 0o600)
    open(os.path.join(out, "new.txt"), "w").write("new\n")
    s = Session(play, home, args=(out, play))
    s.send(b"\x13new\r", wait=STEP)
    s.keys(F5, b"\x15" + box.encode() + b"://\r", wait=STEP * 4)
    check("archmode: packed", wait_for(s, "done -"), s.screen())
    s.quit()
    with zipfile.ZipFile(box) as z:
        names = z.namelist()
    check("archmode: still 0600", oct(os.stat(box).st_mode & 0o777) == "0o600",
          oct(os.stat(box).st_mode & 0o777))
    check("archmode: the new member is in", "new.txt" in names, names)
    check("archmode: the odd member is kept", "../odd.txt" in names, names)
    shutil.rmtree(root)

def test_move_across_keeps_hard_links():
    """Two names for one file, F6 to another filesystem: the first was
    copied and unlinked, the second then had one link and was copied
    again - two files where there had been one. The second arrives as
    a second name for the first (PLAN11 D1.16)."""
    root, play, home = sandbox()
    here = os.stat(root).st_dev
    elsewhere = next((d for d in ("/dev/shm", "/var/tmp", os.getcwd())
                      if os.path.isdir(d) and os.access(d, os.W_OK)
                      and os.stat(d).st_dev != here), None)
    if elsewhere is None:
        print("SKIP move across (no second filesystem to move to)")
        shutil.rmtree(root)
        return
    other = tempfile.mkdtemp(prefix="rcmd-e2e-other-", dir=elsewhere)
    open(os.path.join(play, "a"), "w").write("one file\n")
    os.link(os.path.join(play, "a"), os.path.join(play, "b"))
    s = Session(play, home, args=(play, other))
    s.send(DOWN, wait=STEP)
    s.send(INSERT + INSERT, wait=STEP)              # mark a and b
    s.send(F6, wait=STEP)
    s.send(b"\r", wait=STEP * 3)
    check("move across: done", wait_for(s, "done -"), s.screen())
    s.quit()
    try:
        a, b = (os.stat(os.path.join(other, n)) for n in ("a", "b"))
        check("move across: one file, two names", a.st_ino == b.st_ino and a.st_nlink == 2,
              (a.st_ino, b.st_ino, a.st_nlink))
        check("move across: the source names are gone", os.listdir(play) == [], os.listdir(play))
    finally:
        shutil.rmtree(other)
        shutil.rmtree(root)

def test_extract_replaces_a_symlink():
    """F5 out of an archive wrote straight into the target, so a
    symlink standing there took the member's bytes through to whatever
    it pointed at. The member is staged and renamed over the link
    (PLAN11 D1.17)."""
    root, play, home = sandbox()
    out = os.path.join(play, "out")
    os.makedirs(out)
    victim = os.path.join(root, "victim")
    open(victim, "w").write("untouched\n")
    os.symlink(victim, os.path.join(out, "notes.txt"))
    open(os.path.join(play, "box.tar.gz"), "wb").write(
        write_targz([("notes.txt", 0o644, b"from the archive\n")]))
    s = Session(play, home, args=(play, out))
    s.send(b"\x13box\r", wait=STEP * 2)
    check("extract link: entered", wait_for(s, "box.tar.gz://"))
    s.send(b"\x13notes\r", wait=STEP)
    s.send(F5, wait=STEP)
    s.send(b"\r", wait=STEP * 2)                    # into out/
    check("extract link: asks to overwrite", wait_for(s, "Overwrite"), s.screen())
    s.send(b"o")
    check("extract link: done", wait_for(s, "done -"), s.screen())
    s.quit()
    target = os.path.join(out, "notes.txt")
    check("extract link: the victim is untouched", open(victim).read() == "untouched\n",
          open(victim).read())
    check("extract link: the link is replaced by the member",
          not os.path.islink(target) and open(target).read() == "from the archive\n")
    shutil.rmtree(root)

def test_backup_replaces_a_planted_link():
    """The editor's backup copied onto name~, writing through a symlink
    someone left there; it is made fresh and renamed into place now
    (PLAN11 D1.20)."""
    root, play, home = sandbox()
    cfgdir = os.path.join(home, ".config", "rcmd")
    os.makedirs(cfgdir)
    open(os.path.join(cfgdir, "config.toml"), "w").write("edit_backups = true\n")
    open(os.path.join(play, "notes.txt"), "w").write("before\n")
    victim = os.path.join(root, "victim")
    open(victim, "w").write("theirs\n")
    os.symlink(victim, os.path.join(play, "notes.txt~"))
    s = Session(play, home)
    s.send(b"\x13notes.txt", wait=STEP)
    s.send(F4, wait=STEP * 2)
    check("backup link: the editor opens", wait_for(s, "before"))
    s.send(b"Z", wait=STEP)
    s.send(F2, wait=STEP * 2)
    s.send(F10, wait=STEP)
    s.quit()
    backup = os.path.join(play, "notes.txt~")
    check("backup link: the victim is untouched", open(victim).read() == "theirs\n",
          open(victim).read())
    check("backup link: the backup is a file of its own",
          not os.path.islink(backup) and open(backup).read() == "before\n")
    check("backup link: saved", open(os.path.join(play, "notes.txt")).read() == "Zbefore\n")
    shutil.rmtree(root)

def test_shell_given_up():
    """A shell that dies as it starts (SHELL=/bin/false, nologin) was
    started again on every tick for ever; one whose rc file execs
    another shell never reports a prompt, and every command waited 30 s
    and was dropped. The first is given up after a few deaths, the
    second after its 30 s, and the command then runs on its own
    (PLAN11 D2.14, D2.6)."""
    root, play, home = sandbox()
    s = Session(play, home, shell="/bin/false", subshell=True)
    check("given up: a shell that keeps dying", wait_for(s, "keeps exiting", timeout=15),
          s.screen())
    s.quit()
    bash = shutil.which("bash")
    if bash is None:
        print("SKIP given up: no bash")
        shutil.rmtree(root)
        return
    open(os.path.join(home, ".bashrc"), "w").write("exec /bin/sh\n")
    s = Session(play, home, shell=bash, subshell=True)
    s.send(b"touch m''ade\r", wait=STEP)
    made = os.path.join(play, "made")
    check("given up: the command runs on its own after the wait",
          wait_until(s, lambda: os.path.exists(made), timeout=45), s.screen())
    s.send(b"\r", wait=STEP * 2)                # out of the one-shot's pause
    check("given up: and says why", wait_for(s, "never reached a prompt", timeout=5)
          or wait_for(s, "one at a time", timeout=5), s.screen())
    s.quit()
    shutil.rmtree(root)

def test_raw_mode_left_behind():
    """With the subshell off, a command that dies in raw mode left the
    terminal so: "Press Enter" waited for a newline that Enter, sent as
    a carriage return, never gave (only Ctrl+J did). The terminal's
    settings go back before the pause (PLAN11 D2.12)."""
    root, play, home = sandbox()
    s = Session(play, home, subshell=False)
    s.send(b"stty raw\r", wait=STEP)
    check("raw left: the pause", wait_for(s, "Press Enter"), s.screen())
    mark = len(s.buf)
    s.send(b"\r", wait=STEP)
    back = at_panels(s, mark)
    check("raw left: Enter returns to rcmd", back, s.screen())
    if not back:
        s.send(b"\n", wait=STEP)                   # what the old code needed
    s.quit()
    shutil.rmtree(root)

def test_slow_cd_waits():
    """The cd rcmd sends ahead of a command waited 2 s for its prompt,
    then the command went anyway; a cd slower than that - direnv, nvm,
    a cd function - came back late, its prompt was taken for the
    command's, and the panels returned while the command still ran.
    The command now waits for the cd's prompt (PLAN11 D2.8)."""
    bash = shutil.which("bash")
    if bash is None:
        print("SKIP slow cd: no bash")
        return
    root, play, home = sandbox()
    os.makedirs(os.path.join(play, "slow"))
    open(os.path.join(home, ".bashrc"), "w").write(
        'cd() { builtin cd "$@" && sleep 3; }\n')
    s = Session(play, home, shell=bash, subshell=True)
    s.send(b"cd slow\r", wait=STEP)             # the panel moves; the shell follows later
    wait_for(s, play + "/slow")
    mark = len(s.buf)
    s.send(b"sleep 1; touch d''one\r")
    check("slow cd: back at the panels", at_panels(s, mark, timeout=20))
    done = os.path.join(play, "slow", "done")
    check("slow cd: the command had finished by then", os.path.exists(done),
          sorted(os.listdir(os.path.join(play, "slow"))))
    ensure_panels(s)
    s.quit()
    shutil.rmtree(root)

def test_overwrite():
    """PLAN4 S2: MC's overwrite prompt - both files on screen, and the
    Append / Reget / Update / Size-differs answers behind it."""
    root, play, home = sandbox()
    other = os.path.join(root, "other")
    os.makedirs(other)
    open(os.path.join(play, "log.txt"), "w").write("second\n")
    open(os.path.join(other, "log.txt"), "w").write("first\n")
    s = Session(play, home, args=(play, other))

    s.send(DOWN)                            # onto log.txt
    s.send(F5, wait=STEP)                   # copy to the other panel
    s.send(b"\r", wait=STEP * 2)            # ...which already has one
    scr = s.screen()
    check("overwrite: the prompt names the file", "File exists" in scr and "log.txt" in scr)
    check("overwrite: both files are on screen",
          "source" in scr and "target" in scr, scr[:200])
    for label in ("Overwrite", "Append", "Reget", "Skip", "All", "Update",
                  "Size differs", "None", "Abort"):
        check("overwrite: %s offered" % label.lower(), "[ %s ]" % label in scr, scr[:400])

    # Append puts the source on the end of what is already there
    s.keys(
        b"\x1b[C",                       # -> Append
        b"\r",
        wait=STEP * 3,
    )
    check("overwrite: append kept both halves",
          open(os.path.join(other, "log.txt")).read() == "first\nsecond\n",
          repr(open(os.path.join(other, "log.txt")).read()))

    # Update: answered once, it compares mtimes - here the target is the
    # newer file, so it stays put
    open(os.path.join(play, "keep.txt"), "w").write("older source\n")
    open(os.path.join(other, "keep.txt"), "w").write("newer target\n")
    os.utime(os.path.join(play, "keep.txt"), (1_000_000, 1_000_000))
    os.utime(os.path.join(other, "keep.txt"), (2_000_000, 2_000_000))
    s.send(b"\x12")                         # Ctrl+R: see the new file
    s.send(HOME_K, wait=STEP)               # ".." , then the first entry
    s.send(DOWN, wait=STEP)
    check("overwrite: on keep.txt", "keep.txt" in status_line(s), status_line(s))
    s.send(F5, wait=STEP)
    s.send(b"\r", wait=STEP * 2)
    check("overwrite: the prompt is back", wait_for(s, "File exists"))
    s.keys(
        b"\x1b[B",                       # Down: onto the "all files" row
        b"\x1b[C",                       # -> Update
        b"\r",
        wait=STEP * 3,
    )
    check("overwrite: update left the newer target alone",
          open(os.path.join(other, "keep.txt")).read() == "newer target\n",
          repr(open(os.path.join(other, "keep.txt")).read()))
    s.quit()
    shutil.rmtree(root)


def test_copyform():
    """PLAN4 S2: MC's copy/move form - the destination, the switches that
    change what a copy does, and a Background button."""
    root, play, home = sandbox()
    other = os.path.join(root, "other")
    os.makedirs(other)
    open(os.path.join(play, "a.txt"), "w").write("hi\n")
    os.utime(os.path.join(play, "a.txt"), (1_000_000, 1_000_000))
    open(os.path.join(play, "b.txt"), "w").write("bye\n")
    s = Session(play, home, args=(play, other))

    s.keys(
        DOWN,                            # onto a.txt
        F5,
        wait=STEP,
    )
    scr = s.screen()
    check("copyform: the form opens", "Copy" in scr and "/other" in scr, scr[:200])
    for label in ("Preserve attributes", "Follow links", "Dive into subdirs",
                  "Stable symlinks", "Verify", "Sync to disk"):
        check("copyform: %s offered" % label.split()[0].lower(), label in scr, scr[:400])
    check("copyform: rcmd's defaults are the careful ones",
          "[x] Preserve attributes" in scr and "[ ] Follow links" in scr, scr[:400])
    check("copyform: OK/Background/Cancel", "[ Background ]" in scr, scr[:400])

    # Cancel really cancels: down to the buttons, along to Cancel, Enter
    # (the form opens on the destination, with six boxes below it;
    # the buttons are OK, Background, Queue, Cancel)
    s.keys(
        DOWN * 7,
        b"\x1b[C" * 3,
        b"\r",
        wait=STEP * 2,
    )
    check("copyform: cancel copied nothing",
          not os.path.exists(os.path.join(other, "a.txt")))

    # Preserve off: the copy gets its own timestamp, not the source's
    s.send(F5, wait=STEP)
    s.keys(
        DOWN,                            # -> Preserve attributes
        b" ",
    )
    check("copyform: space flips the box", wait_for(s, "[ ] Preserve attributes"),
          s.screen()[:400])
    s.send(b"\r", wait=STEP * 3)
    copied = os.path.join(other, "a.txt")
    check("copyform: OK ran the copy", os.path.exists(copied))
    check("copyform: preserve off leaves a fresh mtime",
          os.path.exists(copied) and os.stat(copied).st_mtime > 1_000_000,
          str(os.stat(copied).st_mtime if os.path.exists(copied) else "missing"))

    # Background: the job detaches, the panels come straight back
    s.send(DOWN, wait=STEP)                 # onto b.txt
    if "b.txt" not in status_line(s):
        s.send(DOWN, wait=STEP)
    s.send(F5, wait=STEP)
    s.keys(
        DOWN * 7,
        b"\x1b[C",                       # -> Background
        b"\r",
        wait=STEP * 3,
    )
    scr = s.screen()
    check("copyform: background leaves no dialog up", "[ Background ]" not in scr, scr[:200])
    check("copyform: and the copy still happened",
          os.path.exists(os.path.join(other, "b.txt")))
    s.quit()
    shutil.rmtree(root)


def lsattr_flags(path):
    """The file's FS_IOC_GETFLAGS, or None where the filesystem has none."""
    import array, fcntl
    buf = array.array("i", [0])
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NONBLOCK)
    except OSError:
        return None
    try:
        fcntl.ioctl(fd, 0x80086601, buf, True)
        return buf[0]
    except OSError:
        return None
    finally:
        os.close(fd)


def test_copysafety():
    """PLAN5 S4: a copy says what it skipped and why, keeps holes, and
    chattr sits beside chmod."""
    root, play, home = sandbox()
    other = os.path.join(root, "other")
    os.makedirs(other)
    open(os.path.join(play, "a.txt"), "w").write("new\n")
    open(os.path.join(other, "a.txt"), "w").write("old\n")
    with open(os.path.join(play, "sparse.img"), "wb") as f:
        f.write(b"head")
        f.truncate(32 << 20)
    s = Session(play, home, args=(play, other))

    # Skip on the overwrite prompt: the status points at the report
    s.send(DOWN)                            # onto a.txt
    s.send(F5, wait=STEP)
    s.send(b"\r", wait=STEP * 2)
    check("copysafety: the prompt is up", wait_for(s, "File exists"), s.screen()[:300])
    s.keys(
        b"\x1b[C" * 3,                   # -> Skip
        b"\r",
        wait=STEP * 3,
    )
    check("copysafety: skip left the old file",
          open(os.path.join(other, "a.txt")).read() == "old\n")
    check("copysafety: the status says where the reasons are",
          wait_for(s, "C-x r"), s.screen()[-400:])
    s.send(b"\x18r", wait=STEP * 2)         # Ctrl+X r
    scr = s.screen()
    check("copysafety: the report names the file and why",
          "a.txt" in scr and "already there, not overwritten" in scr, scr[:600])
    s.send(b"q", wait=STEP)

    # a sparse file stays sparse
    s.send(b"\x12", wait=STEP)              # Ctrl+R
    s.send(HOME_K, wait=STEP)
    s.send(DOWN * 2, wait=STEP)
    check("copysafety: on sparse.img", "sparse.img" in status_line(s), status_line(s))
    s.send(F5, wait=STEP)
    s.send(b"\r", wait=STEP * 4)
    copied = os.path.join(other, "sparse.img")
    check("copysafety: the sparse file was copied",
          os.path.exists(copied) and os.path.getsize(copied) == 32 << 20)
    check("copysafety: and its holes stayed holes",
          os.path.exists(copied) and os.stat(copied).st_blocks * 512 < 1 << 20,
          str(os.stat(copied).st_blocks if os.path.exists(copied) else "missing"))

    # chattr: the flags as boxes; d (no dump) needs no root
    target = os.path.join(play, "a.txt")
    if lsattr_flags(target) is None:
        print("  (copysafety: no file flags on this filesystem, chattr skipped)")
    else:
        s.send(HOME_K, wait=STEP)
        s.send(DOWN, wait=STEP)             # onto a.txt
        s.send(b"\x18e", wait=STEP)         # Ctrl+X e
        scr = s.screen()
        check("copysafety: chattr opens", "Chattr" in scr and "no dump" in scr, scr[:600])
        s.keys(
            DOWN * 2,                    # a, i, -> d
            b" ",
        )
        check("copysafety: space flips a flag", wait_for(s, "[x] d no dump"),
              s.screen()[:800])
        s.send(b"\r", wait=STEP * 2)        # Set
        flags = lsattr_flags(target)
        check("copysafety: Set wrote the flag", flags is not None and flags & 0x40,
              str(flags))
    s.quit()
    shutil.rmtree(root)


def test_queue():
    """PLAN5 S5: a paused job waits; a queued one starts when nothing
    else is writing to its device."""
    root, play, home = sandbox()
    other = os.path.join(root, "other")
    os.makedirs(other)
    with open(os.path.join(play, "big.bin"), "wb") as f:
        chunk = b"\x01" * (1 << 20)
        for _ in range(64):
            f.write(chunk)
    open(os.path.join(play, "small.txt"), "w").write("small\n")
    s = Session(play, home, args=(play, other))

    # the big copy, paused the moment it starts, then sent back
    s.send(b"\x13big\r", wait=STEP)
    s.send(F5, wait=STEP)
    s.send(b"\rp", wait=STEP)
    check("queue: p paused the copy", wait_for(s, "paused"), s.screen())
    s.send(b"b", wait=STEP)

    # the small one, queued behind it: same device, so it waits
    s.send(b"\x13small\r", wait=STEP)
    s.send(F5, wait=STEP)
    check("queue: the form has a Queue button", wait_for(s, "[ Queue ]"), s.screen())
    s.keys(
        DOWN * 7,
        b"\x1b[C" * 2,                   # -> Queue
        b"\r",
        wait=STEP * 2,
    )
    check("queue: it says it is queued", wait_for(s, "queued"), s.screen()[-400:])
    time.sleep(1)
    check("queue: and it has not begun",
          not os.path.exists(os.path.join(other, "small.txt")))
    s.send(b"\x18j", wait=STEP)
    check("queue: the jobs list shows both states",
          wait_until(s, lambda: "paused" in s.screen() and "queued" in s.screen()), s.screen())

    # going on with the first lets the second through after it
    s.send(HOME_K + b"p", wait=STEP)
    s.send(b"\x1b", wait=STEP)
    for _ in range(40):
        if os.path.exists(os.path.join(other, "small.txt")):
            break
        time.sleep(0.25)
    check("queue: the queued copy ran once the device was free",
          os.path.exists(os.path.join(other, "small.txt")))
    check("queue: after the big one finished",
          os.path.getsize(os.path.join(other, "big.bin")) == 64 << 20)
    # the title said how far along, and the end rang: a bell that is
    # not the one closing a title sequence
    check("queue: the title carried the progress",
          re.search(rb"\x1b\]0;\[\d+%\] rcmd", s.buf) is not None)
    time.sleep(STEP * 2)
    bare = re.sub(rb"\x1b\][^\x07\x1b]*(\x07|\x1b\\)", b"", s.buf)
    check("queue: a background job that finished rang the bell", b"\x07" in bare)
    s.quit()
    shutil.rmtree(root)


def test_masks():
    """PLAN4 S2: MC's mask copy/rename - the source mask picks which
    files take part, the destination's wildcards rename them."""
    root, play, home = sandbox()
    other = os.path.join(root, "other")
    os.makedirs(other)
    open(os.path.join(play, "foo.tar.gz"), "w").write("tarball\n")
    open(os.path.join(play, "notes.txt"), "w").write("notes\n")
    s = Session(play, home, args=(play, other))

    s.send(b"+")                            # select group...
    s.send(b"\r", wait=STEP)                # ..."*" marks both files
    s.send(F5, wait=STEP)
    check("masks: the form asks for a mask first", wait_for(s, "mask"), s.screen()[:300])
    check("masks: it starts as catch-all", wait_for(s, "mask *"), s.screen()[:300])

    s.keys(
        b"\x1b[A",                       # up to the mask row
        b"\x15",                         # Ctrl+U clears it
        b"*.tar.gz",
        DOWN,                            # back to the destination
        END,
        b"*.tgz",
    )
    scr = s.screen()
    check("masks: both fields show", "*.tar.gz" in scr and "*.tgz" in scr, scr[:300])
    s.send(b"\r", wait=STEP * 3)

    check("masks: the match was renamed on the way",
          os.path.exists(os.path.join(other, "foo.tgz")),
          str(sorted(os.listdir(other))))
    check("masks: under its new name only",
          not os.path.exists(os.path.join(other, "foo.tar.gz")))
    check("masks: and the rest was left alone",
          not os.path.exists(os.path.join(other, "notes.txt")),
          str(sorted(os.listdir(other))))
    s.quit()
    shutil.rmtree(root)


def test_chmod():
    """PLAN4 S2: MC's chmod window - twelve bits as check boxes, the
    octal beside them, and its three ways of spending them."""
    root, play, home = sandbox()
    for name, mode in (("a.sh", 0o754), ("b.sh", 0o600)):
        open(os.path.join(play, name), "w").write("#!/bin/sh\n")
        os.chmod(os.path.join(play, name), mode)
    s = Session(play, home)

    s.keys(
        DOWN,                            # onto a.sh
        b"\x18c",             # Ctrl+X c
        wait=STEP,
    )
    wait_for(s, "Permissions")                 # not a fixed wait: it raced under load
    wait_for(s, "[ ] write   group")
    scr = s.screen()
    check("chmod: the matrix opens", "Chmod" in scr and "Permissions" in scr, scr[:200])
    check("chmod: the file section names what changes",
          "a.sh" in scr and "owner" in scr, scr[:400])
    check("chmod: it starts from the file's own mode", "0754" in scr, scr[:400])
    check("chmod: the bits are drawn", "[x] read    owner" in scr and
          "[ ] write   group" in scr, scr[:600])

    # Space on a bit rewrites the octal: 0754 + group write = 0774
    # (the dialog opens on the octal field, so the bits are above it)
    s.keys(
        b"\x1b[A" * 5,                   # -> write   group
        b" ",
    )
    check("chmod: space flips a bit", wait_for(s, "[x] write   group"), s.screen()[:600])
    check("chmod: and the octal follows", wait_for(s, "octal 774"), s.screen()[:600])
    s.send(b"\r", wait=STEP * 2)             # Set
    check("chmod: Set applied it",
          oct(os.stat(os.path.join(play, "a.sh")).st_mode & 0o777) == "0o774",
          oct(os.stat(os.path.join(play, "a.sh")).st_mode & 0o777))

    # typing an octal moves the boxes the other way
    s.send(b"\x18c", wait=STEP)             # opens on the octal field
    s.keys(
        b"\x15",                         # Ctrl+U clears it
        b"640",
    )
    check("chmod: the octal moves the boxes", wait_for(s, "[ ] exec    owner"),
          s.screen()[:600])
    s.send(b"\r", wait=STEP * 2)
    check("chmod: and Set wrote that mode",
          oct(os.stat(os.path.join(play, "a.sh")).st_mode & 0o777) == "0o640")

    # "Clear marked" takes the *checked* bits off every marked file and
    # leaves each file's other bits alone. a.sh is 0640, b.sh is 0600,
    # and the boxes come from the cursor entry - b.sh - so 0600 comes
    # off both: b.sh empties, a.sh keeps the group-read bit it alone had
    s.keys(
        HOME_K,
        DOWN + INSERT + INSERT,          # mark a.sh and b.sh
        b"\x18c",
        wait=STEP,
    )
    check("chmod: the boxes come from the cursor entry", wait_for(s, "0600"),
          s.screen()[:400])
    s.keys(
        DOWN * 2,                        # -> past recurse, to the buttons
        b"\x1b[C" * 2,                   # -> Clear marked
        b"\r",
        wait=STEP * 3,
    )
    a = os.stat(os.path.join(play, "a.sh")).st_mode & 0o777
    b = os.stat(os.path.join(play, "b.sh")).st_mode & 0o777
    check("chmod: clear marked cleared only those bits",
          a == 0o040 and b == 0o000, "%o %o" % (a, b))
    s.quit()
    shutil.rmtree(root)


def test_chown():
    """PLAN4 S2: MC's chown window - the system's users and groups as
    two pick lists, with the entry's own owner preselected."""
    import getpass
    root, play, home = sandbox()
    open(os.path.join(play, "target.txt"), "w").write("x\n")
    s = Session(play, home)
    me = getpass.getuser()

    s.keys(
        DOWN,                            # onto target.txt
        b"\x18o",             # Ctrl+X o
        wait=STEP,
    )
    scr = s.screen()
    check("chown: the window opens", "Chown" in scr, scr[:200])
    check("chown: both lists are headed", "User" in scr and "Group" in scr, scr[:400])
    # the user column, read straight off the screen: the lists scroll to
    # centre the entry's own owner, so what is visible is around "me"
    lines = scr.split("\n")
    head = next(ln for ln in lines if "User" in ln and "Group" in ln)
    at = head.index("User")
    column = [ln[at:at + 16].strip() for ln in lines[lines.index(head) + 1:]][:12]
    names = [n for n in column if n]
    check("chown: the user column lists accounts", len(names) >= 5, str(names))
    check("chown: with the entry's own owner among them", me in names, str(names))
    check("chown: the file section names what changes",
          "target.txt" in scr and me in scr, scr[:600])
    check("chown: it says how many entries", "1 item(s)" in scr, scr[:600])

    # Tab walks user list -> group list -> buttons, and Esc backs out
    s.send(b"\t" * 3)                       # users -> groups -> recurse -> buttons
    check("chown: tab reaches the buttons", wait_for(s, "[ Set ]"), s.screen()[:600])
    s.send(b"\x1b", wait=STEP)
    check("chown: esc closed it", "Chown" not in s.screen())

    # Set with the entry's own owner is a no-op chown that still runs
    s.send(b"\x18o", wait=STEP)
    s.keys(b"\t" * 3, b"\r", wait=STEP * 2)
    check("chown: Set ran", "chown: 1 item(s)" in status_line(s), status_line(s))
    s.quit()
    shutil.rmtree(root)


def test_confirmations():
    """PLAN4 S2: MC's confirmation set - dropping a hotlist entry and
    Enter running an opener now ask, and both are toggles."""
    root, play, home = sandbox()
    cfgdir = os.path.join(home, ".config", "rcmd")
    os.makedirs(cfgdir)
    open(os.path.join(cfgdir, "config.toml"), "w").write(
        'confirm_execute = true\n\n'
        '[[open]]\nmatch = "*.run"\nrun = "touch ran.marker"\n'
    )
    open(os.path.join(play, "thing.run"), "w").write("x\n")
    s = Session(play, home)

    # the hotlist: 'a' adds this directory (asking what to call it),
    # 'd' now asks before dropping
    s.send(b"\x1c", wait=STEP)              # Ctrl+\ hotlist
    s.send(b"a", wait=STEP)
    s.send(b"\r", wait=STEP)                # accept the offered label
    check("confirm: hotlist entry added", wait_for(s, "play"), s.screen()[:400])
    s.send(b"d")
    scr = s.screen()
    check("confirm: dropping asks first", "Hotlist" in scr and "Drop" in scr, scr[:400])
    s.send(b"n", wait=STEP)                 # No puts the hotlist back
    check("confirm: no keeps the entry",
          wait_until(s, lambda: "Directory hotlist" in s.screen() and "play" in s.screen()), s.screen()[:400])
    s.keys(b"d", b"y", wait=STEP)
    scr = s.screen()
    check("confirm: yes dropped it and came back",
          "Directory hotlist" in scr and "empty" in scr, scr[:400])
    s.send(b"\x1b", wait=STEP)

    # Enter on a file with an opener asks before running it
    s.keys(DOWN, b"\r", wait=STEP)
    check("confirm: execute asks", wait_until(s, lambda: "Execute" in s.screen() and "touch" in s.screen()),
          s.screen()[:400])
    s.send(b"n", wait=STEP)
    check("confirm: no did not run it",
          not os.path.exists(os.path.join(play, "ran.marker")))
    s.send(b"\r", wait=STEP)
    s.send(b"y", wait=STEP * 4)
    check("confirm: yes ran it",
          wait_until(s, lambda: os.path.exists(os.path.join(play, "ran.marker"))),
          str(sorted(os.listdir(play))))

    # and both are in the options form
    s.keys(
        b"\x1b[20~",
        b"o",
        b"p",
        wait=STEP,
    )
    scr = s.screen()
    check("confirm: the form offers both toggles",
          "hotlist entry" in scr and "Enter runs a file" in scr, scr[:600])
    s.send(b"\x1b", wait=STEP)
    s.quit()
    shutil.rmtree(root)


def test_links():
    """PLAN4 S2: MC's four link commands - C-x l hard, C-x s absolute,
    C-x v relative, C-x C-s to change where a link points."""
    root, play, home = sandbox()
    open(os.path.join(play, "orig.txt"), "w").write("payload\n")
    s = Session(play, home)
    s.send(DOWN)                            # onto orig.txt

    # C-x v: a relative symlink, named by the form's second row
    s.send(b"\x18v", wait=STEP)
    scr = s.screen()
    check("links: the form names both halves",
          "points at" in scr and "named" in scr, scr[:400])
    check("links: relative keeps it short", "points at orig.txt" in scr, scr[:400])
    s.keys(
        b"\x15",                         # Ctrl+U over the suggested name
        b"rel.txt",
        b"\r",
        wait=STEP * 2,
    )
    rel = os.path.join(play, "rel.txt")
    check("links: relative symlink created",
          os.path.islink(rel) and os.readlink(rel) == "orig.txt",
          os.readlink(rel) if os.path.islink(rel) else "missing")

    # C-x l: a hard link - a real file sharing the original's inode
    s.keys(
        HOME_K,
        DOWN,                 # back onto orig.txt
        wait=STEP,
    )
    if "orig.txt" not in status_line(s):
        s.send(DOWN, wait=STEP)
    s.send(b"\x18l", wait=STEP)
    check("links: the hard link form opens", wait_for(s, "Hard link"), s.screen()[:300])
    s.keys(
        b"\x15",
        b"hard.txt",
        b"\r",
        wait=STEP * 2,
    )
    hard = os.path.join(play, "hard.txt")
    check("links: hard link created",
          os.path.exists(hard) and not os.path.islink(hard))
    check("links: and it is the same file",
          os.path.exists(hard) and
          os.stat(hard).st_ino == os.stat(os.path.join(play, "orig.txt")).st_ino)

    # C-x C-s: change where the relative link points
    s.send(HOME_K, wait=STEP)
    for _ in range(6):
        if "rel.txt" in status_line(s):
            break
        s.send(DOWN, wait=STEP)
    check("links: on the symlink", "rel.txt" in status_line(s), status_line(s))
    s.send(b"\x18\x13", wait=STEP)          # C-x C-s
    scr = s.screen()
    check("links: edit shows the current target",
          "Edit symlink" in scr and "orig.txt" in scr, scr[:300])
    s.keys(
        b"\x15",
        b"hard.txt",
        b"\r",
        wait=STEP * 2,
    )
    check("links: the link was retargeted",
          os.path.islink(rel) and os.readlink(rel) == "hard.txt",
          os.readlink(rel) if os.path.islink(rel) else "missing")
    s.quit()
    shutil.rmtree(root)


def test_recursive_attrs():
    """PLAN4 S2: MC's advanced chown - a recursive chmod/chown runs as a
    job, and reaches everything under the directory."""
    root, play, home = sandbox()
    os.makedirs(os.path.join(play, "tree/sub"))
    open(os.path.join(play, "tree/sub/deep.txt"), "w").write("x\n")
    os.chmod(os.path.join(play, "tree/sub/deep.txt"), 0o644)
    s = Session(play, home)

    s.send(DOWN)                            # onto tree/
    s.send(b"\x18c", wait=STEP)             # Ctrl+X c, on the octal field
    s.keys(
        b"\x15",
        b"750",
        DOWN,                            # -> recurse into directories
    )
    check("recattrs: the box is there", wait_for(s, "recurse into directories"),
          s.screen()[:600])
    s.send(b" ")
    check("recattrs: and it ticks", wait_for(s, "[x] recurse into directories"),
          s.screen()[:600])
    s.keys(
        DOWN,                            # -> the buttons
        b"\r",            # Set
        wait=STEP * 4,
    )

    deep = os.path.join(play, "tree/sub/deep.txt")
    check("recattrs: the change reached the bottom",
          oct(os.stat(deep).st_mode & 0o777) == "0o750",
          oct(os.stat(deep).st_mode & 0o777))
    check("recattrs: and the directory itself",
          oct(os.stat(os.path.join(play, "tree")).st_mode & 0o777) == "0o750")

    # the chown window carries the same switch
    s.send(b"\x18o", wait=STEP)
    check("recattrs: chown offers it too", wait_for(s, "recurse into directories"),
          s.screen()[:600])
    s.keys(
        b"\t" * 2,                       # -> the recurse row
        b" ",
    )
    check("recattrs: space ticks it", wait_for(s, "[x] recurse into directories"),
          s.screen()[:600])
    s.send(b"\x1b", wait=STEP)
    s.quit()
    shutil.rmtree(root)


def test_mcimport():
    """PLAN4 S0: `rcmd --import-mc DIR` converts mc's menu, mc.ext and
    keymap into an rcmd config fragment on stdout, warning on stderr
    about anything it cannot express."""
    root, play, home = sandbox()
    mcdir = os.path.join(home, "mc")
    os.makedirs(mcdir)
    open(os.path.join(mcdir, "menu"), "w").write(
        "# menu\n"
        "shell_patterns=0\n"
        "+ f \\.tar\\.gz$\n"
        "a\tExtract here\n"
        "\ttar xzf %f\n"
    )
    open(os.path.join(play, "keep.tar.gz"), "w").write("x\n")
    open(os.path.join(mcdir, "mc.ext"), "w").write(
        "shell/.md\n"
        "\tOpen=glow %f\n"
        "\tView=%view{ascii} cat %f\n"
        "type/^ELF\n"
        "\tOpen=objdump -d %f\n"
    )
    open(os.path.join(mcdir, "mc.keymap"), "w").write(
        "[panel]\nCopy = f5; ctrl-c\nShowHidden = alt-dot\n"
    )
    proc = subprocess.run([BIN, "--import-mc", mcdir], capture_output=True, text=True)
    out, err = proc.stdout, proc.stderr
    check("mcimport: exits cleanly", proc.returncode == 0, err)
    check("mcimport: menu entry became a command",
          '[[commands]]' in out and "Extract here" in out and "tar xzf %f" in out, out)
    check("mcimport: mc.ext became an opener", 'match = "*.md"' in out and "glow %f" in out, out)
    check("mcimport: View became a [[view]] rule", "[[view]]" in out and "cat %f" in out, out)
    check("mcimport: keymap converted", '"f5" = "copy"' in out and '"alt+." =' in out, out)
    check("mcimport: type/ matchers come through", 'type = "^ELF"' in out, out)
    check("mcimport: config.toml untouched",
          not os.path.exists(os.path.join(home, ".config", "rcmd", "config.toml")))

    # what it prints must be loadable as an rcmd config
    cfgdir = os.path.join(home, ".config", "rcmd")
    os.makedirs(cfgdir, exist_ok=True)
    open(os.path.join(cfgdir, "config.toml"), "w").write(out)
    s = Session(play, home)
    check("mcimport: output loads as a config", wait_for(s, "Modify time"))
    check("mcimport: the condition came across as `when`",
          'when = "f *.tar.gz"' in out, out)
    s.send(b"\x13keep\r", wait=STEP)        # the entry's condition wants a tarball
    s.send(b"\x1b[12~", wait=STEP)          # F2 user menu
    check("mcimport: imported command is in the F2 menu", wait_for(s, "Extract here"), s.screen())
    s.send(b"\x1b", wait=STEP)
    s.send(b"\x1b", wait=STEP)
    s.quit()
    shutil.rmtree(root)


def test_keycontexts():
    """PLAN4 S0: [keys.viewer] / [keys.editor] rebind inside the viewer
    and the editor; bare [keys] entries still bind in the panel."""
    root, play, home = sandbox()
    cfgdir = os.path.join(home, ".config", "rcmd")
    os.makedirs(cfgdir)
    open(os.path.join(cfgdir, "config.toml"), "w").write(
        '[keys]\n'
        '"ctrl+y" = "swap-panels"\n'
        '\n'
        '[keys.viewer]\n'
        '"ctrl+w" = "wrap"\n'
        '"ctrl+k" = "quit"\n'
        '\n'
        '[keys.editor]\n'
        '"ctrl+q" = "quit"\n'
    )
    long_line = "viewer " + "wide " * 40
    open(os.path.join(play, "wide.txt"), "w").write(long_line + "\n")
    s = Session(play, home)

    # panel context still works from the bare table
    s.keys(
        DOWN,                            # cursor -> wide.txt
        F3,
        wait=STEP,
    )
    check("keycontexts: viewer opened", wait_for(s, "viewer wide"))
    # Ctrl+W now wraps, and the default F2 still does too
    s.send(b"\x17", wait=STEP)               # Ctrl+W
    wrapped = s.screen()
    check("keycontexts: [keys.viewer] rebind works",
          wrapped.count("wide wide") > 1, wrapped[-200:])
    s.send(b"\x0b", wait=STEP)               # Ctrl+K = quit (rebound)
    check("keycontexts: rebound quit leaves the viewer",
          wait_for(s, "Modify time"))

    # editor: Ctrl+Q quits (rebound), F2 still saves
    s.send(b"\x1b[14~", wait=STEP * 2)       # F4 edit
    check("keycontexts: editor opened", wait_for(s, "wide.txt"))
    s.send(b"\x11", wait=STEP * 2)           # Ctrl+Q
    check("keycontexts: rebound editor quit", wait_for(s, "Modify time"))
    s.quit()
    shutil.rmtree(root)


def test_options():
    """PLAN4 S0: one grouped options dialog with MC's setting surface,
    including the confirmation toggles."""
    root, play, home = sandbox()
    open(os.path.join(play, "gone.txt"), "w").write("x\n")
    s = Session(play, home)

    # F9 o p reaches the form; it now has sections
    s.keys(
        b"\x1b[20~",
        b"o",
        b"p",
        wait=STEP,
    )
    scr = s.screen()
    check("options: form opens with sections",
          "Confirmation" in scr and "Shell and editor" in scr and "Panel" in scr)
    check("options: confirmation toggles present",
          "Ask before deleting" in scr and "Ask before quitting" in scr)

    # walk to "Ask before deleting" and switch it off, then OK
    for _ in range(option_downs(s.screen(), "Ask before deleting")):
        s.send(DOWN)
    scr = s.screen()
    check("options: cursor skips the headings", "[x] Ask before deleting" in scr, scr)
    s.send(b" ", wait=STEP)
    check("options: toggle flips the box", wait_for(s, "[ ] Ask before deleting"))
    s.send(b"\r", wait=STEP)                # OK applies and writes through

    statepath = os.path.join(home, ".local", "state", "rcmd", "state.toml")
    st = open(statepath).read()
    check("options: written to state", "confirm_delete = false" in st)
    # only what the form changed: an untouched key stays the config's,
    # so an edit there later is not shadowed (4.10.2)
    check("options: untouched keys stay out of the state",
          "show_hidden" not in st and "mouse" not in st and "subshell" not in st, st)

    # the free-space figure in the footer is a Layout checkbox
    check("options: free space shown by default", wait_for(s, " free "))
    s.keys(b"\x1b[20~", b"o", b"p", wait=STEP)
    for _ in range(option_downs(s.screen(), "Free space")):
        s.send(DOWN)
    check("options: free space row", wait_for(s, "[x] Free space"), s.screen())
    s.send(b" ", wait=STEP)
    s.send(b"\r", wait=STEP)
    check("options: free space off leaves the footer", " free " not in s.screen())
    check("options: free space written to state",
          "show_free_space = false" in open(statepath).read())

    # with the question off, F8 deletes straight away (no dialog)
    s.keys(
        HOME_K + DOWN,                   # cursor -> gone.txt
        F8,
        wait=STEP * 3,
    )
    check("options: confirm_delete off deletes at once",
          not os.path.exists(os.path.join(play, "gone.txt")))

    # turn "Ask before quitting" on and check F10 asks
    s.keys(
        b"\x1b[20~",
        b"o",
        b"p",
        wait=STEP,
    )
    for _ in range(option_downs(s.screen(), "Ask before quitting")):
        s.send(DOWN)
    scr = s.screen()
    check("options: reached the quit toggle", "[ ] Ask before quitting" in scr, scr)
    s.send(b" ")
    s.send(b"\r", wait=STEP)
    s.send(b"\x1b[21~", wait=STEP)          # F10
    check("options: confirm_exit asks", wait_for(s, "Quit rcmd?"))
    s.send(b"y", wait=STEP * 2)             # ...and Yes really quits
    try:
        os.waitpid(s.pid, 0)
    except ChildProcessError:
        pass
    os.close(s.fd)
    check("options: confirm_exit yes quits", True)
    shutil.rmtree(root)


def test_keysbatch():
    """PLAN4 S0 small keys: M-h history (persisted), M-p/M-n, M-a, cd -,
    C-x !, command-line macros, and the shortened Esc timeout."""
    root, play, home = sandbox()
    os.makedirs(os.path.join(play, "one"))
    os.makedirs(os.path.join(play, "two"))
    open(os.path.join(play, "marker.txt"), "w").write("x\n")
    s = Session(play, home)

    # command-line macros: %d expands to the panel directory
    s.send(b"echo %d > macro.out\r", wait=STEP * 3)
    if not SUBSHELL:
        s.send(b"\r", wait=STEP * 2)
    out = os.path.join(play, "macro.out")
    check(
        "keys: %d expands on the command line",
        os.path.isfile(out) and play in open(out).read(),
    )

    # cd - returns to the previous directory
    s.send(b"cd one\r")
    check("keys: cd landed", wait_until(s, lambda: play + "/one" in s.screen()))
    s.send(b"cd -\r")
    check("keys: cd - goes back", play + "/one" not in s.screen() and play in s.screen())

    # M-a pastes the panel path onto the command line
    s.send(b"\x1ba", wait=STEP)
    check("keys: M-a pastes the path", wait_until(s, lambda: play in s.screen().split("\n")[-2]))

    # a lone Esc clears the line within the 250 ms timeout (was 1 s).
    # assert on text rcmd itself painted: the harness ignores the
    # clear-screen sequence, so stale shell output on that row is not
    # a reliable thing to test against.
    s.send(b"zzmarkerzz", wait=STEP)
    check("keys: typing reaches the line", wait_for(s, "zzmarkerzz"))
    s.send(b"\x1b", wait=STEP)          # single Esc, no follow-up key
    check("keys: lone Esc clears the line", "zzmarkerzz" not in s.screen())

    # M-p walks history backwards (same as C-p)
    s.send(b"\x1bp", wait=STEP)
    check("keys: M-p recalls history", wait_until(s, lambda: "cd -" in s.screen().split("\n")[-2]))
    s.send(b"\x1b", wait=STEP)

    # M-h lists the history and Enter puts an entry back on the line
    s.send(b"\x1bh", wait=STEP)
    check("keys: M-h opens the history", wait_for(s, "Command history"))
    s.send(b"\r", wait=STEP)
    check("keys: M-h picks an entry", wait_until(s, lambda: "cd -" in s.screen().split("\n")[-2]))
    s.send(b"\x1b", wait=STEP)

    # C-x ! panelizes a command's output
    s.send(b"\x18!", wait=STEP)
    check("keys: C-x ! opens panelize", wait_for(s, "Panelize"))
    s.send(b"echo marker.txt\r", wait=STEP * 2)
    check("keys: C-x ! panelized", wait_for(s, "cmd: echo marker.txt"))
    s.send(b"\x12", wait=STEP)          # Ctrl+R restores the listing
    s.quit()

    # history survived the session, in the state file (written as rcmd
    # goes down, which is not always before waitpid returns)
    statepath = os.path.join(home, ".local", "state", "rcmd", "state.toml")
    wait_file(statepath, "cmd_history")
    st = open(statepath).read()
    check("keys: history persisted to state", "cmd_history" in st and "cd one" in st, st)

    s = Session(play, home)
    s.send(b"\x1bh", wait=STEP)
    check("keys: history restored next run", wait_for(s, "cd one"))
    # Enter closes the dialog by picking a line. (A lone Esc would arm
    # the meta prefix for a second and swallow quit()'s F10.)
    s.send(b"\r", wait=STEP)
    s.quit()
    shutil.rmtree(root)


def test_brokenstate():
    """A state.toml that does not parse is the user's to mend: rcmd says
    so and starts, and nothing it saves on the way - a command's history,
    the panels on exit - is written over it with the defaults."""
    root, play, home = sandbox()
    statedir = os.path.join(home, ".local", "state", "rcmd")
    os.makedirs(statedir)
    statepath = os.path.join(statedir, "state.toml")
    broken = 'theme = "dark"\ncmd_history = ["kept"]\nhotlist = [ { label = "x"\n'
    open(statepath, "w").write(broken)
    s = Session(play, home)
    check("brokenstate: the warning shows", wait_for(s, "state: TOML parse error"), s.screen())
    if SUBSHELL:                                 # a command for the history
        s.send(b"true\r", wait=STEP * 4)
    else:
        s.send(b"true\r", wait=STEP * 2)        # runs, then the pause
        s.send(b"\r", wait=STEP * 2)
    s.quit()                                     # and the session saved on exit
    check("brokenstate: the file is left as it was", open(statepath).read() == broken,
          open(statepath).read())
    shutil.rmtree(root)


def test_configstate():
    """PLAN4 S0: config.toml is the user's and never rewritten; everything
    rcmd changes lives in $XDG_STATE_HOME/rcmd/state.toml."""
    root, play, home = sandbox()
    cfgdir = os.path.join(home, ".config", "rcmd")
    os.makedirs(cfgdir)
    cfgpath = os.path.join(cfgdir, "config.toml")
    open(cfgpath, "w").write(
        "# hand-written config: this comment must survive\n"
        'theme = "mc"\n'
        "show_hidden = false\n"
        'sort_key = "mtime"\n'
        "\n"
        "[[hotlist]]\n"
        'label = "home"\n'
        'path = "%s"\n' % home
    )
    open(os.path.join(play, "visible.txt"), "w").write("x\n")
    open(os.path.join(play, ".secret"), "w").write("x\n")
    s = Session(play, home)
    # the harness prepends its own subshell line before rcmd ever starts
    written = open(cfgpath).read()
    statepath = os.path.join(home, ".local", "state", "rcmd", "state.toml")

    # nothing is written until something changes: the 4.0 migration
    # that seeded state.toml from the config is gone (4.5.0)
    check("config/state: no state file at startup", not os.path.isfile(statepath))

    # the config still drives behaviour (hidden files stay hidden)
    scr = s.screen()
    check(
        "config/state: config still applies",
        "visible.txt" in scr and ".secret" not in scr,
    )

    # a hotlist edit goes to state, never to the user's file
    s.send(ALT_UP, wait=STEP)              # hotlist (Ctrl+\ equivalent)
    # the pinned entry points at $HOME, so it renders abbreviated as ~
    check(
        "config/state: hotlist read from config",
        wait_until(s, lambda: "Directory hotlist" in s.screen() and "home" in s.screen()),
        s.screen()[-400:],
    )
    s.send(b"a", wait=STEP)                # add the current directory
    s.send(b"\r", wait=STEP)               # accept the offered label
    s.send(b"\r", wait=STEP)               # Enter on a row closes the dialog
    s.quit()

    st = open(statepath).read()
    check("config/state: hotlist saved to state", play in st, st)
    check(
        "config/state: user config untouched",
        open(cfgpath).read() == written and "must survive" in open(cfgpath).read(),
    )

    # second run: state wins, and the added hotlist entry is still there
    s = Session(play, home)
    s.send(ALT_UP, wait=STEP)
    check("config/state: state survives a restart", wait_until(s, lambda: play in s.screen()))
    s.send(b"\r", wait=STEP)
    s.quit()
    shutil.rmtree(root)


def test_git():
    if not shutil.which("git"):
        print("SKIP git: no git binary")
        return
    root, play, home = sandbox()

    def git(*args):
        subprocess.run(
            ["git", "-C", play, "-c", "user.email=t@e2e", "-c", "user.name=t", *args],
            capture_output=True,
            check=True,
        )

    git("init", "-b", "main", ".")
    open(os.path.join(play, "tracked.txt"), "w").write("one\n")
    open(os.path.join(play, ".gitignore"), "w").write("*.log\n")
    git("add", ".")
    git("commit", "-m", "init")
    open(os.path.join(play, "tracked.txt"), "w").write("two\n")   # M
    open(os.path.join(play, "fresh.txt"), "w").write("x\n")       # ?
    open(os.path.join(play, "build.log"), "w").write("x\n")       # !
    os.makedirs(os.path.join(play, "emptydir"))                   # nothing
    cfgdir = os.path.join(home, ".config", "rcmd")
    os.makedirs(cfgdir, exist_ok=True)
    open(os.path.join(cfgdir, "config.toml"), "w").write("git = true\n")  # off by default since 4.10

    s = Session(play, home)
    connected = wait_for(s, "[main]", timeout=10)
    check("git: an empty directory is unmarked", "!/emptydir" not in s.screen(), s.screen())
    scr = s.screen()
    check("git: branch in the title", connected)
    check("git: modified mark", "M tracked.txt" in scr)
    check("git: untracked mark", "? fresh.txt" in scr)
    check("git: ignored mark", "! build.log" in scr)
    check("git: clean file unmarked", "M .gitignore" not in scr)
    s.quit()
    shutil.rmtree(root)


F2, F4, F6, F10 = b"\x1b[12~", b"\x1b[14~", b"\x1b[17~", b"\x1b[21~"


def test_editor():
    root, play, home = sandbox()
    path = os.path.join(play, "notes.txt")
    open(path, "w").write("alpha\nbeta\n")
    s = Session(play, home)
    s.keys(
        DOWN,                        # -> notes.txt
        F4,           # internal editor
        wait=STEP * 2,
    )
    check("editor: opens with content",
          wait_until(s, lambda: "alpha" in s.screen() and "notes.txt" in s.screen()))
    s.send(b"\x1b[1;5F")                # Ctrl+End -> end of buffer
    s.send(b"gamma")
    check("editor: modified flag", wait_for(s, "[+]"))
    s.send(F2, wait=STEP * 2)           # save
    check("editor: saved note", wait_for(s, "saved"))
    s.send(F10, wait=STEP * 2)          # quit (no confirm - just saved)
    check("editor: file written", open(path).read() == "alpha\nbeta\ngamma")

    # replace all via F4-in-editor, then quit-confirm discard path
    s.send(F4, wait=STEP * 2)
    s.keys(
        F4,                          # replace prompt
        b"beta\r",                   # pattern
        b"BETA\r",                   # replacement -> confirm dialog
    )
    check("editor: replace asks", wait_for(s, "Replace?"))
    s.send(b"a", wait=STEP)             # All
    check("editor: replaced note", wait_for(s, "1 replaced"))
    s.keys(
        F2,                          # save the replacement
        F10,
        wait=STEP * 2,
    )
    check("editor: replace-all wrote", "BETA" in open(path).read())

    # R4: $1 capture groups in the replacement
    s.send(F4, wait=STEP * 2)
    s.send(F4)                          # replace prompt
    s.send(b"(BET)(A)\r")               # pattern with two groups
    s.send(b"$2-$1\r")                  # replacement using both
    s.send(b"a", wait=STEP)             # All
    s.keys(
        F2,                          # save
        F10,
        wait=STEP * 2,
    )
    check("editor: capture groups", "A-BET" in open(path).read())

    # R4: F5/F6 block ops - duplicate the first line, then cut one copy
    s.send(F4, wait=STEP * 2)
    s.keys(
        b"\x1b[1;5H",               # Ctrl+Home: the editor reopens where
                                     # it was left, and line 1 is wanted
        F5,                          # no selection: duplicate line 1
        F6,                          # cut the duplicate (clipboard)
        b"\x16",                     # Ctrl+V pastes it back
        F2,
        F10,
        wait=STEP * 2,
    )
    check("editor: F5 duplicated the line",
          open(path).read().count("alpha") == 2)

    # R4: Alt+W soft-wrap - the tail of a long line becomes visible
    long_path = os.path.join(play, "wide.txt")
    open(long_path, "w").write("HEAD" + "x" * 150 + "WRAPTAIL\n")
    s.send(b"\x12", wait=STEP)          # Ctrl+R reload the panel
    s.send(b"\x1bs")                    # quick search...
    s.send(b"wide\r", wait=STEP)        # ...to wide.txt
    s.send(F4, wait=STEP * 2)
    check("editor: long line clipped", "WRAPTAIL" not in s.screen())
    s.send(b"\x1bw", wait=STEP)         # Alt+W wrap on
    check("editor: soft-wrap shows the tail", wait_for(s, "WRAPTAIL"))
    s.send(b"\x1bw", wait=STEP)         # wrap off again
    check("editor: wrap toggles back", "WRAPTAIL" not in s.screen())
    s.send(F10, wait=STEP * 2)

    s.send(b"\x1bs")                    # back to notes.txt
    s.send(b"notes\r", wait=STEP)
    s.send(F4, wait=STEP * 2)           # reopen
    s.keys(
        b"junk",                     # modify
        F10,                         # quit -> unsaved-changes dialog
    )
    check("editor: quit confirms", wait_for(s, "Unsaved changes"))
    s.send(b"d", wait=STEP * 2)         # discard
    check("editor: discard kept file", "junk" not in open(path).read())
    s.quit()
    shutil.rmtree(root)


def wait_for_exit(s, timeout=10):
    """A standalone personality ends with its screen: the process is
    gone, not sitting in the panels somebody never asked for."""
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            done, _ = os.waitpid(s.pid, os.WNOHANG)
        except ChildProcessError:
            done = s.pid
        if done:
            try:
                os.close(s.fd)
            except OSError:
                pass
            return True
        s.drain(0.2)
    s.quit()
    return False


def wait_for(s, needle, timeout=10):
    deadline = time.time() + timeout
    while time.time() < deadline and needle not in s.screen():
        s.drain(0.3)
    return needle in s.screen()


def wait_until(s, ready, timeout=10):
    """wait_for for a condition other than a string on the screen:
    `ready` is asked again as the screen changes, until it holds or
    the time is up, and its last answer is returned."""
    deadline = time.time() + timeout
    while not ready() and time.time() < deadline:
        s.drain(0.3)
    return ready()


def sftp_python():
    """An interpreter that can run the paramiko test server, if any."""
    for py in ("python3.12", "python3.11", "python3", sys.executable):
        path = shutil.which(py)
        if path and subprocess.run(
            [path, "-c", "import paramiko"], capture_output=True
        ).returncode == 0:
            return path
    return None


def test_sftp():
    if os.environ.get("RCMD_E2E_SFTP") == "0":
        print("SKIP sftp (RCMD_E2E_SFTP=0)")
        return
    py = sftp_python()
    if py is None:
        print("SKIP sftp (no python with paramiko - pip install paramiko)")
        return
    root, play, home = sandbox()
    remote = os.path.join(root, "remote")
    os.makedirs(remote)
    open(os.path.join(remote, "server.txt"), "w").write("from the server\n")
    open(os.path.join(play, "upload.txt"), "w").write("to the server\n")
    # a known_hosts of the user's own: accepting a key appends to it,
    # the comment stays (PLAN11 D1.12)
    khfile = os.path.join(home, ".ssh", "known_hosts")
    os.makedirs(os.path.dirname(khfile))
    open(khfile, "w").write("# my hosts, by hand\n")

    probe = socket.socket()
    probe.bind(("127.0.0.1", 0))
    port = probe.getsockname()[1]
    probe.close()
    server = subprocess.Popen(
        [py, os.path.join(os.path.dirname(os.path.abspath(__file__)), "sftp_server.py"),
         str(port)],
        env={**os.environ, "RCMD_SFTP_PASSWORD": "secret"},
        stdout=subprocess.PIPE,
    )
    try:
        assert server.stdout.readline().strip() == b"READY", "sftp server failed to start"

        s = Session(play, home)
        s.send(f"cd sftp://tester@127.0.0.1:{port}{remote}\r".encode(), wait=STEP * 2)
        check("sftp: host key dialog", wait_for(s, "Unknown host"))
        s.send(b"y")                        # trust & save
        check("sftp: password prompt", wait_for(s, "SSH authentication"))
        s.send(b"secret\r", wait=STEP * 2)
        connected = wait_for(s, "server.txt", timeout=15)
        check("sftp: connected and listed", wait_until(s, lambda: connected and "sftp://tester@" in s.screen()))

        s.keys(
            END,                         # -> server.txt
            F5,
            b"\r",        # download into local panel dir
            wait=STEP * 4,
        )
        downloaded = os.path.join(play, "server.txt")
        check(
            "sftp: download via F5",
            wait_for(s, "done -")
            and os.path.isfile(downloaded)
            and open(downloaded).read() == "from the server\n",
        )

        s.keys(
            b"\t",                       # -> local panel
            END,                         # -> upload.txt
            F5,                          # dest prefilled with the sftp URL
            b"\r",
            wait=STEP * 4,
        )
        uploaded = os.path.join(remote, "upload.txt")
        check(
            "sftp: upload via F5",
            wait_for(s, "done -")
            and os.path.isfile(uploaded)
            and open(uploaded).read() == "to the server\n",
        )

        s.keys(
            b"\t",                       # -> remote panel
            HOME_K + DOWN,               # .. -> server.txt
            F4,           # edit a scratch copy internally
            wait=STEP * 2,
        )
        check("sftp: remote edit opens", wait_for(s, "from the server"), s.screen())
        s.send(b"X")                        # prepend a byte
        s.send(F2, wait=STEP)               # save the scratch copy
        s.send(F10, wait=STEP * 3)          # close -> upload back
        deadline = time.time() + 8
        remote_file = os.path.join(remote, "server.txt")
        while time.time() < deadline and open(remote_file).read() != "Xfrom the server\n":
            s.drain(0.3)
        check("sftp: edit uploaded back", open(remote_file).read() == "Xfrom the server\n")

        s.keys(F7, b"made-remotely\r", wait=STEP * 3)
        check("sftp: remote mkdir", os.path.isdir(os.path.join(remote, "made-remotely")))

        s.keys(
            END,                         # -> upload.txt on the server
            F8,
        )
        check("sftp: delete asks server-side", wait_for(s, "from the server?"))
        s.send(b"y", wait=STEP * 4)
        deadline = time.time() + 8
        while time.time() < deadline and os.path.exists(uploaded):
            s.drain(0.3)
        check("sftp: remote delete", not os.path.exists(uploaded))

        # R4: Ctrl+Space directory size over sftp (dir made server-side
        # only now, so the earlier position-coupled steps stay put)
        os.makedirs(os.path.join(remote, "deep"))
        open(os.path.join(remote, "deep", "one.bin"), "w").write("x" * 10)
        open(os.path.join(remote, "deep", "two.bin"), "w").write("y" * 6)
        s.send(b"\x12", wait=STEP)          # Ctrl+R reload the listing
        s.send(b"\x13deep", wait=STEP)    # quick search -> deep/
        s.send(b"\x00", wait=STEP)          # Ctrl+Space
        check("sftp: remote dir size", wait_for(s, "deep: 16 bytes in 2 file(s)"))

        # PLAN6 T1: the server hangs up; the next listing dials again,
        # with the password it was given the first time, asking nothing
        server.send_signal(signal.SIGUSR1)
        time.sleep(0.5)
        open(os.path.join(remote, "after-drop.txt"), "w").write("back\n")
        s.send(b"\x12", wait=STEP)          # Ctrl+R reload the listing
        check("sftp: a dropped connection comes back by itself",
              wait_for(s, "after-drop.txt", timeout=15)
              and "SSH authentication" not in s.screen(),
              s.screen())

        # PLAN7 U0: an archive on the server opens through a local copy
        with zipfile.ZipFile(os.path.join(remote, "bundle.zip"), "w") as z:
            z.writestr("from-the-zip.txt", "zipped on a server\n")
        s.send(b"\x12", wait=STEP)
        s.send(b"\x13bundle", wait=STEP)
        s.send(b"\r", wait=STEP * 3)
        scr = s.screen()
        # (the title is the server's long path, cut before the zip)
        check("sftp: a zip on the server opens",
              "from-the-zip.txt" in scr and "server.txt" not in scr.split("\n")[2][:60], scr)
        s.send(HOME_K + b"\r", wait=STEP * 2)
        check("sftp: and .. is the server again",
              wait_until(s, lambda: "sftp://tester@" in s.screen().split("\n")[0]), s.screen())

        # a listing leaves where a link points unasked, and the line
        # under the panel asks for the cursor's; a copy still gets it
        os.symlink("server.txt", os.path.join(remote, "pointer"))
        s.send(b"\x12", wait=STEP)
        s.send(b"\x13pointer", wait=STEP)
        s.send(b"\x1b", wait=STEP)
        check("sftp: a link's target shows once asked",
              wait_for(s, "-> server.txt", timeout=6), s.screen())
        s.send(F5 + b"\r", wait=STEP * 3)
        copied = os.path.join(play, "pointer")
        wait_for(s, "done -")
        check("sftp: a copied link keeps its target",
              os.path.islink(copied) and os.readlink(copied) == "server.txt",
              os.path.islink(copied) and os.readlink(copied))

        known = open(khfile).read()
        check("sftp: host key saved", "[127.0.0.1]:%d " % port in known, known)
        check("sftp: known_hosts keeps its comment",
              known.startswith("# my hosts, by hand\n"), known)
        s.quit()
    finally:
        server.terminate()
        server.wait()
    shutil.rmtree(root)


def test_fish():
    """fish://: a panel on a server's shell rather than its SFTP
    subsystem - the same SSH connection, a different thing done with
    it."""
    if os.environ.get("RCMD_E2E_SFTP") == "0":
        print("SKIP fish (RCMD_E2E_SFTP=0)")
        return
    py = sftp_python()
    if py is None:
        print("SKIP fish (no python with paramiko - pip install paramiko)")
        return
    root, play, home = sandbox()
    remote = os.path.join(root, "remote")
    os.makedirs(os.path.join(remote, "docs"))
    open(os.path.join(remote, "server.txt"), "w").write("through the shell\n")
    open(os.path.join(remote, "two words.txt"), "w").write("spaces survive\n")
    open(os.path.join(play, "upload.txt"), "w").write("sent over fish\n")

    probe = socket.socket()
    probe.bind(("127.0.0.1", 0))
    port = probe.getsockname()[1]
    probe.close()
    server = subprocess.Popen(
        [py, os.path.join(os.path.dirname(os.path.abspath(__file__)),
                          "sftp_server.py"), str(port)],
        env={**os.environ, "RCMD_SFTP_PASSWORD": "secret"},
        stdout=subprocess.PIPE,
    )
    try:
        assert server.stdout.readline().strip() == b"READY", "ssh server failed to start"

        s = Session(play, home)
        s.send(f"cd fish://tester@127.0.0.1:{port}{remote}\r".encode(), wait=STEP * 2)
        check("fish: host key dialog", wait_for(s, "Unknown host"))
        s.send(b"y")
        check("fish: password prompt", wait_for(s, "SSH authentication"))
        s.send(b"secret\r", wait=STEP)
        # logging in takes as long as it takes: wait for the panel to
        # say it is there rather than for a fixed number of seconds
        check("fish: connected", wait_for(s, "fish://tester@127.0.0.1"))
        scr = s.screen()
        check("fish: listing", "server.txt" in scr and "docs" in scr)
        # ls -l could not promise this one; NUL-separated records can
        check("fish: a name with a space in it", "two words.txt" in scr)

        s.send(b"\x13server\r", wait=STEP)
        s.send(F3, wait=STEP * 2)
        check("fish: F3 reads through the shell", wait_for(s, "through the shell"))
        s.send(b"q", wait=STEP)

        s.keys(F5, b"\x15" + play.encode() + b"\r", wait=STEP * 3)
        downloaded = os.path.join(play, "server.txt")
        check("fish: download",
              wait_for(s, "done -")
              and os.path.isfile(downloaded)
              and open(downloaded).read() == "through the shell\n")

        s.send(F7, wait=STEP)
        s.send(b"made-over-fish\r", wait=STEP * 2)
        check("fish: remote mkdir", os.path.isdir(os.path.join(remote, "made-over-fish")))

        s.send(b"\t", wait=STEP * 2)
        s.send(b"\x12", wait=STEP)
        s.send(b"\x13upload\r", wait=STEP)
        s.keys(
            F5,
            f"\x15fish://tester@127.0.0.1:{port}{remote}\r".encode(),
            wait=STEP * 4,
        )
        uploaded = os.path.join(remote, "upload.txt")
        check("fish: upload",
              wait_for(s, "done -")
              and os.path.isfile(uploaded)
              and open(uploaded).read() == "sent over fish\n")

        s.send(b"\t", wait=STEP * 2)
        s.send(b"\x12", wait=STEP)
        s.send(b"\x13upload\r", wait=STEP)
        s.send(F8, wait=STEP)
        check("fish: delete asks about the server", wait_for(s, "from the server?"))
        s.send(b"y", wait=STEP * 3)
        check("fish: remote delete",
              wait_for(s, "done -") and not os.path.exists(uploaded))

        # PLAN11 D1.4: a directory that can be written and entered but
        # not read lists as empty, and a file already in it was taken
        # for absent and overwritten unasked
        blind = os.path.join(remote, "blind")
        os.makedirs(blind)
        open(os.path.join(blind, "upload.txt"), "w").write("old\n")
        os.chmod(blind, 0o333)
        try:
            s.send(b"\t", wait=STEP * 2)        # -> the local panel
            s.send(b"\x13upload\r", wait=STEP)
            s.keys(F5, f"\x15fish://tester@127.0.0.1:{port}{blind}\r".encode(), wait=STEP * 3)
            check("fish: a target it cannot see is asked about",
                  wait_for(s, "Skip all") and "cannot" in s.screen(), s.screen())
            s.send(b"\x1b", wait=STEP * 2)    # abort
            os.chmod(blind, 0o755)
            check("fish: the file there is not overwritten unasked",
                  open(os.path.join(blind, "upload.txt")).read() == "old\n")
            s.send(b"\t", wait=STEP * 2)        # back to the server's panel
        finally:
            os.chmod(blind, 0o755)

        # PLAN6 T1: dropped, and back on the next command
        server.send_signal(signal.SIGUSR1)
        time.sleep(0.5)
        open(os.path.join(remote, "after-drop.txt"), "w").write("back\n")
        s.send(b"\x12", wait=STEP)
        check("fish: a dropped connection comes back by itself",
              wait_for(s, "after-drop.txt", timeout=15)
              and "SSH authentication" not in s.screen(),
              s.screen())
        s.quit()
    finally:
        server.kill()
        server.wait()
    shutil.rmtree(root)


def test_sftp_proxy():
    """PLAN6 T2: a host whose ~/.ssh/config says ProxyCommand - pulled
    in through an Include - is reached through that command, its
    standard input and output being the connection."""
    if os.environ.get("RCMD_E2E_SFTP") == "0":
        print("SKIP sftp proxy (RCMD_E2E_SFTP=0)")
        return
    py = sftp_python()
    if py is None or shutil.which("nc") is None:
        print("SKIP sftp proxy (no paramiko python or no nc)")
        return
    root, play, home = sandbox()
    remote = os.path.join(root, "remote")
    os.makedirs(remote)
    open(os.path.join(remote, "proxied.txt"), "w").write("came the long way\n")
    probe = socket.socket()
    probe.bind(("127.0.0.1", 0))
    port = probe.getsockname()[1]
    probe.close()
    marker = os.path.join(home, "proxy-used")
    script = os.path.join(home, "proxy.sh")
    open(script, "w").write(f"#!/bin/sh\necho \"$@\" > {marker}\nexec nc \"$1\" \"$2\"\n")
    os.chmod(script, 0o755)
    ssh = os.path.join(home, ".ssh")
    os.makedirs(os.path.join(ssh, "config.d"), exist_ok=True)
    open(os.path.join(ssh, "config"), "w").write("Include config.d/*\n")
    open(os.path.join(ssh, "config.d", "proxied"), "w").write(
        f"Host viaproxy\n    HostName 127.0.0.1\n    Port {port}\n"
        f"    User tester\n    ProxyCommand {script} %h %p\n")
    server = subprocess.Popen(
        [py, os.path.join(os.path.dirname(os.path.abspath(__file__)), "sftp_server.py"),
         str(port)],
        env={**os.environ, "RCMD_SFTP_PASSWORD": "secret"},
        stdout=subprocess.PIPE,
    )
    try:
        assert server.stdout.readline().strip() == b"READY", "sftp server failed to start"
        s = Session(play, home)
        s.send(f"cd sftp://viaproxy{remote}\r".encode(), wait=STEP * 2)
        check("sftp proxy: host key dialog", wait_for(s, "Unknown host"), s.screen())
        s.send(b"y")
        check("sftp proxy: password prompt", wait_for(s, "SSH authentication"))
        s.send(b"secret\r", wait=STEP * 2)
        check("sftp proxy: listed through the ProxyCommand",
              wait_for(s, "proxied.txt", timeout=15)
              and os.path.exists(marker)
              and open(marker).read().split() == ["127.0.0.1", str(port)],
              s.screen())
        s.quit()
    finally:
        server.terminate()
        server.wait()
    shutil.rmtree(root)


def test_sudo():
    """PLAN6 T3: sudo:// when sudo wants a password - asked in a dialog,
    handed to sudo -S -v once, a wrong one asked again. The sudo here is
    a script on PATH that wants "hunter2" and then runs what it is
    given - and says so in Czech, as sudo does under a Czech locale:
    whether to ask is told by its exit status, not its words."""
    root, play, home = sandbox()
    target = os.path.join(root, "guarded")
    os.makedirs(target)
    open(os.path.join(target, "secret.txt"), "w").write("root's\n")
    bindir = os.path.join(root, "bin")
    os.makedirs(bindir)
    stamp = os.path.join(root, "sudo-ok")
    fake = os.path.join(bindir, "sudo")
    open(fake, "w").write(f"""#!/bin/sh
if [ "$1" = "-S" ]; then
    read pw
    [ "$pw" = hunter2 ] && {{ touch {stamp}; exit 0; }}
    echo "Sorry, try again." >&2; exit 1
fi
shift
[ -e {stamp} ] || {{ echo "sudo: je vyžadováno heslo" >&2; exit 1; }}
[ "$1" = "-v" ] && exit 0
[ "$1" = "-u" ] && shift 2
exec "$@"
""")
    os.chmod(fake, 0o755)
    s = Session(play, home, env={"PATH": bindir + ":" + os.environ["PATH"]})
    s.send(f"cd sudo://{target}\r".encode(), wait=STEP * 2)
    check("sudo: asks for the password", wait_for(s, "[sudo] password"), s.screen())
    s.send(b"wrong\r", wait=STEP * 2)
    check("sudo: a wrong one is asked again", wait_for(s, "[sudo] password"), s.screen())
    s.send(b"hunter2\r", wait=STEP * 2)
    check("sudo: listed once sudo took it",
          wait_for(s, "secret.txt", timeout=10) and "sudo://" in s.screen(),
          s.screen())
    s.quit()
    shutil.rmtree(root)


def test_sftp_auth():
    """R2: passphrase-protected key + keyboard-interactive auth."""
    if os.environ.get("RCMD_E2E_SFTP") == "0":
        print("SKIP sftp-auth (RCMD_E2E_SFTP=0)")
        return
    py = sftp_python()
    if py is None:
        print("SKIP sftp-auth (no python with paramiko - pip install paramiko)")
        return
    keygen = shutil.which("ssh-keygen")
    if keygen is None:
        print("SKIP sftp-auth (no ssh-keygen)")
        return
    root, play, home = sandbox()
    remote = os.path.join(root, "remote")
    os.makedirs(remote)
    open(os.path.join(remote, "server.txt"), "w").write("from the server\n")

    # an encrypted PEM key in the sandbox home - rcmd must ask for its
    # passphrase instead of falling through to password auth
    sshdir = os.path.join(home, ".ssh")
    os.makedirs(sshdir)
    key = os.path.join(sshdir, "id_ecdsa")
    subprocess.run(
        [keygen, "-q", "-t", "ecdsa", "-m", "PEM", "-N", "opensesame", "-f", key],
        check=True,
    )

    def serve(auth, extra_env=None):
        probe = socket.socket()
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
        probe.close()
        server = subprocess.Popen(
            [py, os.path.join(os.path.dirname(os.path.abspath(__file__)),
                              "sftp_server.py"), str(port)],
            env={**os.environ, "RCMD_SFTP_AUTH": auth, **(extra_env or {})},
            stdout=subprocess.PIPE,
        )
        assert server.stdout.readline().strip() == b"READY", "sftp server failed to start"
        return server, port

    server, port = serve("pubkey", {"RCMD_SFTP_PUBKEY": key + ".pub"})
    try:
        s = Session(play, home)
        s.send(f"cd sftp://tester@127.0.0.1:{port}{remote}\r".encode(), wait=STEP * 2)
        check("sftp auth: host key dialog", wait_for(s, "Unknown host"))
        s.send(b"y")
        check("sftp auth: passphrase prompt", wait_for(s, "passphrase for"))
        s.send(b"wrong\r", wait=STEP * 2)    # rejected - the prompt returns
        s.send(b"opensesame\r")
        check("sftp auth: key connected after retry",
              wait_for(s, "server.txt", timeout=15))
        s.quit()
    finally:
        server.terminate()
        server.wait()

    server, port = serve("interactive")
    try:
        s = Session(play, home)
        s.send(f"cd sftp://tester@127.0.0.1:{port}{remote}\r".encode(), wait=STEP * 2)
        check("sftp auth: interactive host key", wait_for(s, "Unknown host"))
        s.send(b"y")
        # server sends two prompts in one round; each gets its own dialog
        # (and no passphrase prompt - publickey is not on offer)
        check("sftp auth: first challenge", wait_for(s, "Word one:"))
        check("sftp auth: no passphrase detour", "passphrase" not in s.screen())
        s.send(b"fish\r")
        check("sftp auth: second challenge", wait_for(s, "Word two:"))
        s.send(b"chips\r")
        check("sftp auth: interactive connected",
              wait_for(s, "server.txt", timeout=15))
        s.quit()
    finally:
        server.terminate()
        server.wait()
    shutil.rmtree(root)


def test_scale():
    if os.environ.get("RCMD_E2E_SCALE") == "0":
        print("SKIP scale (RCMD_E2E_SCALE=0)")
        return
    root, play, home = sandbox()
    big = os.path.join(play, "big")
    os.makedirs(big)
    for i in range(100_000):
        os.close(os.open(os.path.join(big, f"f{i:06}.dat"), os.O_CREAT | os.O_WRONLY, 0o644))
    t_start = time.time()
    s = Session(big, home)
    deadline = time.time() + 90
    while time.time() < deadline and "f000000.dat" not in s.screen():
        s.drain(1.0)
    check("scale: 100k listing loads", wait_for(s, "f000000.dat"))
    print(f"     (100k load visible after {time.time() - t_start:.1f}s)")
    s.send(END, wait=1.0)
    deadline = time.time() + 15
    while time.time() < deadline and "f099999.dat" not in s.screen():
        s.drain(0.5)
    check("scale: End reaches last of 100k", wait_for(s, "f099999.dat"))
    s.quit()
    shutil.rmtree(root)


def at_panels(s, start, timeout=15):
    """Wait until rcmd is back on its own screen. Which screen is up
    cannot be read from screen(): that renders every byte the pty ever
    carried, and knows nothing about the alternate screen the panels
    live on - so the key bar the panels drew before handing the
    terminal to a shell is still "on screen" while the shell owns it.
    Entering the alternate screen is the thing to wait for."""
    return wait_buf(s, b"\x1b[?1049h", timeout=timeout, start=start)


def wait_file(path, needle=None, timeout=10):
    """Wait for a file to exist (and hold `needle`). A command that
    runs in the subshell finishes when it finishes: the screen is back
    long before its output is on disk."""
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            text = open(path).read()
            if needle is None or needle in text:
                return True
        except OSError:
            pass
        time.sleep(0.1)
    return False


def ensure_panels(s, timeout=15):
    """Get back to rcmd's own screen, whichever one is up now. Whether
    a dead shell hands the terminal back by itself depends on the
    shell, so asking "are we there yet" beats assuming either way: a
    Ctrl+O sent to panels that are already up walks into the shell."""
    deadline = time.time() + timeout
    while time.time() < deadline:
        if s.buf.rfind(b"\x1b[?1049h") > s.buf.rfind(b"\x1b[?1049l"):
            return True
        s.send(b"\x0f", wait=STEP, settle=0)
    return False


def wait_buf(s, needle, timeout=40, start=0):
    """Poll the raw pty stream for `needle` (slow shells, loaded CI)."""
    deadline = time.time() + timeout
    while time.time() < deadline and needle not in s.buf[start:]:
        s.drain(0.3)
    return needle in s.buf[start:]


def test_editmenu():
    """PLAN4 S4: the editor's F9 menu bar and the options behind it -
    tab size, filled tabs, autoindent and backspace through tabs."""
    root, play, home = sandbox()
    path = os.path.join(play, "code.txt")
    open(path, "w").write("abc\n")
    s = Session(play, home)
    s.send(b"\x13code\r", wait=STEP)
    s.send(F4, wait=STEP * 2)
    check("editmenu: the editor opens", wait_for(s, "abc"))

    # F9 is mc's menu bar, over the title row while it is open
    F9 = b"\x1b[20~"
    s.send(F9, wait=STEP)
    scr = s.screen()
    check("editmenu: the bar is there",
          "File" in scr and "Edit" in scr and "Search" in scr and "Options" in scr, scr)
    check("editmenu: and the File menu is open", "Save" in scr and "F2" in scr, scr)
    s.send(b"\x1b\x1b", wait=STEP)
    # ("Save" is no test of that: the key bar underneath says 2Save)
    check("editmenu: Esc closes it", "Options" not in s.screen(), s.screen())

    # the title letters pick a menu, the entry letters run an entry
    s.send(F9, wait=STEP)
    s.send(b"o", wait=STEP)                 # -> Options
    check("editmenu: the Options menu", wait_for(s, "Soft"), s.screen())
    s.send(b"g", wait=STEP)                 # -> General...
    scr = s.screen()
    check("editmenu: the options form", "Editor options" in scr and "Tab size" in scr, scr)

    # tab size 8 -> 4, then tick the two switches that need it
    s.send(b"\x1b[D" * 4, wait=STEP)        # Left: 8 -> 4
    check("editmenu: tab size nudged", wait_until(s, lambda: "Tab size" in s.screen() and " 4 " in s.screen()))
    s.send(b"\x1b[B", wait=STEP)            # -> Fill tabs with spaces
    s.send(b" ", wait=STEP)
    s.send(b"\x1b[B\x1b[B", wait=STEP)      # -> Backspace through tabs
    s.send(b" ", wait=STEP)
    scr = s.screen()
    check("editmenu: both switches ticked",
          scr.count("[x]") >= 3, scr)       # autoindent was already on
    s.send(b"\r", wait=STEP * 2)            # OK
    check("editmenu: saved", wait_for(s, "options saved"))

    # a Tab is now four spaces, and one Backspace takes all four
    s.send(b"\t", wait=STEP)
    scr = s.screen()
    check("editmenu: Tab filled to the stop", "    abc" in scr and "1:5" in scr, scr)
    s.send(BACKSPACE, wait=STEP)
    scr = s.screen()
    check("editmenu: Backspace took the whole stop", "1:1" in scr, scr)

    # and the setting outlived the dialog
    state = os.path.join(home, ".local", "state", "rcmd", "state.toml")
    check("editmenu: written to the state file",
          os.path.exists(state) and "edit_tab_size = 4" in open(state).read(),
          open(state).read() if os.path.exists(state) else "no state file")

    # Options > Syntax picks the highlighting by hand
    s.send(b"\x1b[20~", wait=STEP)          # F9
    s.send(b"oy", wait=STEP * 2)            # Options > Syntax...
    # the list names every syntax, so its first opening reads rcmd's
    # own (Lean) too: wait for the screen
    shown = wait_for(s, "Plain text")
    scr = s.screen()
    check("editmenu: the syntax list", shown and "Syntax" in scr, scr)
    s.send(b"\x1b[H", wait=STEP)            # Home -> plain text
    s.send(b"\r", wait=STEP * 2)
    check("editmenu: the choice is named back",
          wait_for(s, "Plain text (no highlighting)"))
    check("editmenu: and the list closed", "Syntax" not in s.screen(), s.screen())

    s.send(F10, wait=STEP * 2)
    s.send(b"d", wait=STEP * 2)             # discard the edit
    s.quit()
    shutil.rmtree(root)


def test_editlossy():
    """F4 on a file that is not UTF-8 shows U+FFFD where its bytes did
    not decode. Saving that over the file used to write U+FFFD in their
    place - every accented letter of a Latin-1 file gone for one typo.
    The editor says so on opening, and F2 leaves the file alone."""
    root, play, home = sandbox()
    path = os.path.join(play, "latin1.txt")
    data = b"caf\xe9 cr\xe8me\n"
    open(path, "wb").write(data)
    s = Session(play, home)
    s.keys(DOWN, F4, wait=STEP * 2)
    check("editlossy: the note says why", wait_for(s, "did not decode"), s.screen())
    s.send(b"x")
    s.send(F2, wait=STEP * 2)
    check("editlossy: F2 is refused", wait_for(s, "save failed"), s.screen())
    check("editlossy: the file keeps its bytes", open(path, "rb").read() == data,
          repr(open(path, "rb").read()))
    s.send(F10, wait=STEP * 2)
    s.send(b"d", wait=STEP * 2)         # discard
    s.quit()
    shutil.rmtree(root)


def test_editanchors():
    """Replace All of ^ comments out each line once. The search ran on
    the rest of the line, where ^ matched again after every insertion,
    and the line filled up to the million-match cap."""
    root, play, home = sandbox()
    path = os.path.join(play, "lines.txt")
    # no final newline: the editor counts the empty line after one as a
    # line of its own, and ^ would rightly match it too
    open(path, "w").write("one\ntwo\nthree")
    s = Session(play, home)
    s.keys(DOWN, F4, wait=STEP * 2)
    check("editanchors: opens", wait_for(s, "three"), s.screen())
    s.keys(
        F4,                          # replace prompt
        b"^\r",                      # pattern
        b"# \r",                     # replacement -> confirm dialog
    )
    check("editanchors: replace asks", wait_for(s, "Replace?"), s.screen())
    s.send(b"a", wait=STEP * 2)         # All
    check("editanchors: three replaced", wait_for(s, "3 replaced"), s.screen())
    s.keys(F2, F10, wait=STEP * 2)
    check("editanchors: each line once", open(path).read() == "# one\n# two\n# three",
          repr(open(path).read()[:80]))
    s.quit()
    shutil.rmtree(root)


def test_editkeys():
    """PLAN4 S4: goto line, bookmarks, the line-number gutter, the ~
    backup and mc's Ctrl+U undo."""
    root, play, home = sandbox()
    path = os.path.join(play, "long.txt")
    open(path, "w").write("".join("line %02d\n" % n for n in range(40)))
    s = Session(play, home)
    s.send(b"\x13long\r", wait=STEP)
    s.send(F4, wait=STEP * 2)
    check("editkeys: the editor opens", wait_for(s, "line 00"))

    # Alt+L goes to a line
    s.send(b"\x1bl", wait=STEP)
    check("editkeys: the goto prompt", wait_for(s, "Go to line"), s.screen())
    s.send(b"\x1530\r", wait=STEP * 2)     # C-u clears the field, then 30
    scr = s.screen()
    check("editkeys: went there", "30:1" in scr and "line 29" in scr, scr)

    # Alt+N draws the line numbers, Alt+K bookmarks this line
    s.send(b"\x1bn", wait=STEP)
    check("editkeys: the gutter", wait_until(s, lambda: " 30 " in s.screen() or " 30*" in s.screen()), s.screen())
    s.send(b"\x1bk", wait=STEP)
    check("editkeys: bookmark set", wait_for(s, "bookmark on line 30"))
    check("editkeys: and marked in the gutter", wait_for(s, "30*"), s.screen())

    # away and back again
    s.send(b"\x1bl", wait=STEP)
    s.send(b"\x151\r", wait=STEP * 2)
    check("editkeys: back at the top", wait_for(s, "1:1"))
    s.send(b"\x1bj", wait=STEP * 2)         # next bookmark
    check("editkeys: the bookmark brought us back", wait_for(s, "30:1"), s.screen())
    s.send(b"\x1bj", wait=STEP)
    check("editkeys: and there is no other", wait_for(s, "no bookmark that way"))

    # a line inserted above moves the bookmark with the text
    s.send(b"\x1bl", wait=STEP)
    s.send(b"\x151\r", wait=STEP * 2)
    s.send(b"\r", wait=STEP)                # split line 1 in two
    s.send(b"\x1bj", wait=STEP * 2)
    check("editkeys: the bookmark followed the text", wait_for(s, "31:1"), s.screen())

    # Ctrl+U is mc's undo
    s.send(b"\x15", wait=STEP)
    check("editkeys: C-u undid the split", "[+]" not in s.screen(), s.screen())

    # backups: tick the option, then save
    s.send(b"\x1b[20~", wait=STEP)          # F9
    s.send(b"og", wait=STEP)                 # Options > General
    s.send(b"\x1b[B" * 6, wait=STEP)        # -> Keep a file~ backup
    s.send(b" \r", wait=STEP * 2)
    check("editkeys: options saved", wait_for(s, "options saved"))
    s.send(b"x", wait=STEP)                  # a change worth saving
    s.send(F2, wait=STEP * 2)
    backup = path + "~"
    check("editkeys: the backup holds what was there",
          os.path.exists(backup) and open(backup).read().startswith("line 00"),
          os.listdir(play))
    check("editkeys: and the file has the change", "x" in open(path).read().split("\n")[0])

    s.send(F10, wait=STEP * 2)
    s.quit()
    shutil.rmtree(root)


def test_screens():
    """PLAN4 S4: several editors and viewers open at once, with mc's
    screen list behind M-` to move between them."""
    root, play, home = sandbox()
    a = os.path.join(play, "alpha.txt")
    b = os.path.join(play, "bravo.txt")
    open(a, "w").write("alpha content\n")
    open(b, "w").write("bravo content\n")
    s = Session(play, home)
    s.send(b"\x13alpha\r", wait=STEP)
    s.send(F4, wait=STEP * 2)
    check("screens: the editor opens", wait_for(s, "alpha content"))

    # M-` lists what is open, with the panels as the first row
    s.send(b"\x1b`", wait=STEP)
    scr = s.screen()
    check("screens: the list", "Screens" in scr and "Panels" in scr, scr)
    check("screens: the editor is in it", "Edit" in scr and "alpha.txt" in scr, scr)
    s.send(b"\x1b[A\r", wait=STEP * 2)      # Up -> Panels, Enter
    check("screens: back at the panels", wait_for(s, "Modify time"), s.screen())

    # a viewer beside it - the editor is still open, not replaced
    s.send(b"\x13bravo\r", wait=STEP)
    s.send(F3, wait=STEP * 2)
    check("screens: the viewer opens", wait_for(s, "bravo content"))
    s.send(b"\x1b`", wait=STEP)
    scr = s.screen()
    check("screens: both are listed",
          "alpha.txt" in scr and "bravo.txt" in scr and "View" in scr, scr)

    # switch back to the editor, and it is where it was
    s.send(b"\x1b[A\r", wait=STEP * 2)      # Up -> the editor row
    scr = s.screen()
    check("screens: the editor came back", "alpha content" in scr and "2Save" in scr, scr)
    s.send(F10, wait=STEP * 2)              # close it (nothing to save)
    check("screens: closing lands on the panels", wait_for(s, "Modify time"), s.screen())
    s.send(b"\x1b`", wait=STEP)
    scr = s.screen()
    # (the panel lists alpha.txt of course, and the key bar says 4Edit:
    # what must be gone is the "Edit  <path>" row of the Screens box)
    check("screens: and it left the list", ("Edit  " + a) not in scr, scr)
    s.send(b"\x1b[B\r", wait=STEP * 2)      # Down -> the viewer, Enter
    check("screens: the viewer was still there", wait_for(s, "bravo content"))
    s.send(b"q", wait=STEP * 2)

    # quitting with an editor open elsewhere says so
    s.send(b"\x13alpha\r", wait=STEP)
    s.send(F4, wait=STEP * 2)
    s.send(b"zz", wait=STEP)
    s.send(b"\x1b`", wait=STEP)
    s.send(b"\x1b[A\r", wait=STEP * 2)      # -> Panels
    s.send(F10, wait=STEP * 2)              # quit
    scr = s.screen()
    check("screens: quitting counts the unsaved editor",
          "unsaved changes" in scr, scr)
    s.send(b"n", wait=STEP)
    check("screens: and n keeps rcmd running", wait_for(s, "Modify time"))
    check("screens: the file was not written", open(a).read() == "alpha content\n")

    # leave nothing unsaved behind, or F10 would ask again on the way
    # out and s.quit() would wait for an answer that never comes
    s.send(b"\x1b`", wait=STEP)
    s.send(b"\x1b[B\r", wait=STEP * 2)      # -> the editor
    s.send(F10, wait=STEP * 2)
    s.send(b"d", wait=STEP * 2)             # discard
    s.quit()
    shutil.rmtree(root)


def test_charset():
    """PLAN4 S5: M-e reads a file in the codepage it was written in -
    in the viewer, and in the editor where it is written back too."""
    root, play, home = sandbox()
    path = os.path.join(play, "koi.txt")
    # "Привет" in KOI8-R: six bytes, and not valid UTF-8
    open(path, "wb").write("Привет\n".encode("koi8-r"))
    s = Session(play, home)
    s.send(b"\x13koi\r", wait=STEP)

    # the viewer: nonsense until the codepage is named
    s.send(F3, wait=STEP * 2)
    check("charset: unreadable as UTF-8", "Привет" not in s.screen())
    s.send(b"\x1be", wait=STEP)             # M-e
    scr = s.screen()
    check("charset: the codepage list", "Codepage" in scr and "KOI8-R" in scr, scr)
    s.send(b"k", wait=STEP)                 # jump to the first "K..."
    s.send(b"\r", wait=STEP * 2)
    scr = s.screen()
    check("charset: the viewer reads it", "Привет" in scr, scr)
    check("charset: and the title says so", "[KOI8-R (Russian)]" in scr, scr)
    s.send(b"q", wait=STEP)

    # the editor: same key, and saving writes the codepage back
    s.send(F4, wait=STEP * 2)
    check("charset: the editor is lossy too", "Привет" not in s.screen())
    s.send(b"\x1be", wait=STEP)
    s.send(b"k\r", wait=STEP * 2)
    check("charset: the editor reads it", wait_for(s, "Привет"), s.screen())
    s.send(END, wait=STEP)                  # re-reading put us at the top
    s.send(b"!", wait=STEP)                 # a change worth saving
    s.send(F2, wait=STEP * 2)
    s.send(F10, wait=STEP * 2)
    raw = open(path, "rb").read()
    check("charset: written back in KOI8-R",
          raw == "Привет!\n".encode("koi8-r"), raw)

    # changing the codepage re-reads, so it refuses to drop an edit
    s.send(F4, wait=STEP * 2)
    s.send(b"zz", wait=STEP)
    s.send(b"\x1be", wait=STEP)
    s.send(b"\r", wait=STEP * 2)            # UTF-8, on an unsaved buffer
    check("charset: refuses to lose the edit", wait_for(s, "save first"))
    s.send(b"\x1b\x1b", wait=STEP)
    s.send(F10, wait=STEP * 2)
    s.send(b"d", wait=STEP * 2)             # discard
    check("charset: nothing was written", open(path, "rb").read() == raw)

    s.quit()
    shutil.rmtree(root)


def test_panelcharset():
    """PLAN4 S5: a panel reads its filenames in the codepage it is told
    to - names that are not UTF-8 at all, which is the case that made
    the setting necessary."""
    root, play, home = sandbox()
    # a name written by a machine that spoke KOI8-R: bytes, and not a
    # valid UTF-8 string. Python writes it as bytes for the same reason.
    raw = "Привет".encode("koi8-r")
    with open(os.path.join(play.encode(), raw + b".txt"), "wb") as f:
        f.write(b"hello\n")
    open(os.path.join(play, "plain.txt"), "w").write("hi\n")
    s = Session(play, home)
    scr = s.screen()
    check("panelcharset: unreadable as UTF-8",
          "Привет" not in scr and "plain.txt" in scr, scr)

    # M-e names the codepage, and the name is a name again
    s.send(b"\x1be", wait=STEP)
    check("panelcharset: the picker", wait_for(s, "Character set"), s.screen())
    s.send(b"k\r", wait=STEP * 2)           # first "K..." = KOI8-R
    scr = s.screen()
    check("panelcharset: the name reads", "Привет.txt" in scr, scr)
    check("panelcharset: the title says which", "[KOI8-R (Russian)]" in scr, scr)

    # and it is still the same file: view it
    # the terminal sends what you type as UTF-8; the panel's codepage
    # is what the name is spelled in on disk, not what the keyboard says
    s.send(b"\x13" + "При".encode() + b"\r", wait=STEP)
    s.send(F3, wait=STEP * 2)
    check("panelcharset: opens the file it names", wait_for(s, "hello"), s.screen())
    s.send(b"q", wait=STEP)

    # a name typed on that panel is written in that codepage too, so
    # what is created is what the panel then shows
    s.send(b"\x1b[17~", wait=STEP)          # F7 mkdir
    s.send("Мир".encode() + b"\r", wait=STEP * 2)
    made = os.listdir(play.encode())
    check("panelcharset: the new name is in the codepage",
          "Мир".encode("koi8-r") in made, made)
    check("panelcharset: and the panel shows it", wait_for(s, "Мир"), s.screen())

    s.quit()
    shutil.rmtree(root)


def test_selectdialog():
    """PLAN4 S6: mc's select / unselect / filter dialog - files only,
    case sensitive, and shell patterns or a regular expression."""
    root, play, home = sandbox()
    os.makedirs(os.path.join(play, "sub"))
    for name in ("Alpha.TXT", "beta.txt", "gamma.md"):
        open(os.path.join(play, name), "w").write(name + "\n")
    s = Session(play, home)

    s.send(b"+", wait=STEP)
    scr = s.screen()
    check("selectdialog: the switches are there",
          "Files only" in scr and "Case sensitive" in scr
          and "Shell patterns" in scr, scr)

    # case sensitive is on, so "*.txt" is not "*.TXT"
    s.send(b"\x15*.txt\r", wait=STEP * 2)
    check("selectdialog: case sensitive means case", wait_for(s, "1 selected"))

    # ...and unticking it makes it both
    s.send(b"-", wait=STEP)                 # unselect group, to start clean
    s.send(b"\x15*\r", wait=STEP * 2)
    s.send(b"+", wait=STEP)
    s.send(b"\x15*.txt", wait=STEP)
    # pattern, Size, Newer than, Files only, Case sensitive
    s.send(b"\t\t\t\t ", wait=STEP)           # -> Case sensitive, off
    check("selectdialog: the box unticked", wait_for(s, "[ ] Case sensitive"), s.screen())
    s.send(b"\r", wait=STEP * 2)
    check("selectdialog: now it is both", wait_for(s, "2 selected"))

    # a regular expression instead of a glob
    s.send(b"-", wait=STEP)
    s.send(b"\x15*\r", wait=STEP * 2)
    s.send(b"+", wait=STEP)
    s.send(b"\x15^beta", wait=STEP)
    s.send(b"\t\t\t\t\t ", wait=STEP)         # -> Shell patterns, off = regex
    s.send(b"\r", wait=STEP * 2)
    check("selectdialog: the regex matched one", wait_for(s, "1 selected"))

    # a broken one is reported rather than swallowed
    s.send(b"+", wait=STEP)
    s.send(b"\x15(", wait=STEP)
    s.send(b"\t\t\t\t\t ", wait=STEP)
    s.send(b"\r", wait=STEP * 2)
    check("selectdialog: a broken regex says so", wait_for(s, "regex parse error"))
    s.send(b"\x1b\x1b", wait=STEP)

    # the filter is the same form: it hides what does not match, and
    # says what it is filtering by
    s.send(b"\x06", wait=STEP)              # Ctrl+F
    s.send(b"\x15*.md\r", wait=STEP * 2)
    scr = s.screen()
    # both panels start in the same directory and only this one is
    # filtered, so the count is what says it worked
    check("selectdialog: the filter hid the rest",
          scr.count("gamma.md") == 2 and scr.count("beta.txt") == 1, scr)
    check("selectdialog: and the panel says why", "filter: *.md" in scr, scr)
    check("selectdialog: directories stay", "sub" in scr, scr)
    s.send(b"\x06", wait=STEP)
    s.send(b"\x15*\r", wait=STEP * 2)
    check("selectdialog: cleared again", wait_for(s, "beta.txt"))

    s.quit()
    shutil.rmtree(root)


def forget_find(home):
    """Drop the remembered find from the state file, so the next Alt+F7
    opens on the defaults rather than on the last question asked."""
    path = os.path.join(home, ".local", "state", "rcmd", "state.toml")
    if not os.path.exists(path):
        return
    out, skipping = [], False
    for line in open(path).read().splitlines(keepends=True):
        if line.startswith("["):
            skipping = line.strip() == "[find]"
        if not skipping:
            out.append(line)
    open(path, "w").write("".join(out))


def test_finddialog():
    """PLAN4 S6: mc's Find File options - a start directory, content by
    whole words, by regular expression, in every codepage, and hidden
    files skipped."""
    root, play, home = sandbox()
    cfgdir = os.path.join(home, ".config", "rcmd")
    os.makedirs(cfgdir)
    open(os.path.join(cfgdir, "config.toml"), "w").write("find_window = false\n")
    os.makedirs(os.path.join(play, "deep"))
    os.makedirs(os.path.join(play, ".hidden"))
    open(os.path.join(play, "a1.txt"), "w").write("the magic word\n")
    open(os.path.join(play, "a2.txt"), "w").write("magically\n")
    open(os.path.join(play, "deep", "b1.txt"), "w").write("nothing here\n")
    open(os.path.join(play, ".hidden", "secret.txt"), "w").write("magic\n")
    # a file written by a machine that spoke KOI8-R
    open(os.path.join(play, "koi.txt"), "wb").write("Привет".encode("koi8-r"))
    s = Session(play, home)

    # the rows below the content field, in order: 1-4 the ignore,
    # size, newer and depth fields, then the switches - 5 Shell
    # patterns, 6 Case sensitive name, 7 Case sensitive content,
    # 8 Whole words, 9 Regular expression, 10 All charsets, 11 First
    # hit, 12 Find recursively, 13 Skip hidden
    def find(keys, wait=STEP):
        # each question here starts from the defaults
        forget_find(home)
        s.keys(
            b"\x1b[20~",                     # F9
            b"\x1b[C" * 2,                   # -> Command
            DOWN * 5,                        # -> Find file...
            b"\r",                           # open the dialog
            wait=STEP,
        )
        s.keys(keys, b"\r", wait=wait)
        # the walk runs on its own thread
        wait_for(s, "match(es)")

    s.send(b"\x1b[20~"); s.send(b"\x1b[C" * 2); s.send(DOWN * 5)
    s.send(b"\r", wait=STEP)
    scr = s.screen()
    check("finddialog: the switches are there",
          "Whole words" in scr and "All charsets" in scr
          and "Follow symlinks" in scr and "Start at" in scr, scr)
    check("finddialog: it starts where the panel is", play in scr, scr)
    s.send(b"\x1b\x1b", wait=STEP)

    # whole words: "magic" is not "magically", so a2.txt drops out
    # while the hidden file - which does say the word - stays
    find(b"\x15*.txt\t" + b"magic" + DOWN * 8 + b" ")
    scr = s.screen()
    check("finddialog: whole words dropped the longer word",
          "2 match(es)" in scr, scr)
    # the other panel lists the directory too, so the count is what
    # says which panel the name is in
    check("finddialog: and kept the two that say it",
          scr.count("a1.txt") == 2 and scr.count("a2.txt") == 1
          and "secret.txt" in scr, scr)

    # a regular expression over the content
    find(b"\x15*.txt\t" + b"^magic\\w+$" + DOWN * 9 + b" ")
    scr = s.screen()
    check("finddialog: the regex found the other",
          "1 match(es)" in scr and scr.count("a2.txt") == 2, scr)

    # all charsets finds the word as another machine spelled it
    find(b"\x15*\t" + "Привет".encode() + DOWN * 10 + b" ")
    scr = s.screen()
    check("finddialog: found it in KOI8-R",
          "1 match(es)" in scr and scr.count("koi.txt") == 2, scr)

    # skip hidden leaves the dotted tree alone
    find(b"\x15*.txt\t" + b"magic")
    check("finddialog: the hidden file is found by default",
          wait_for(s, ".hidden/secret.txt"), s.screen())
    find(b"\x15*.txt\t" + b"magic" + DOWN * 13 + b" ")
    check("finddialog: hidden skipped", "secret.txt" not in s.screen(), s.screen())

    # a start directory of its own
    find(UP + b"\x15" + os.path.join(play, "deep").encode() + b"\t\x15*.txt")
    scr = s.screen()
    check("finddialog: searched where it was told",
          "1 match(es)" in scr and scr.count("b1.txt") == 1, scr)

    s.quit()
    shutil.rmtree(root)


def test_fields():
    """PLAN5 S1: one text field for every form - a shell's line-editing
    keys, a history in every field with M-h listing it, completion in a
    field, a paste that is text rather than keys, and a find that opens
    on the last question asked."""
    root, play, home = sandbox()
    os.makedirs(os.path.join(play, "alpha-dir"))
    os.makedirs(os.path.join(play, "alpine"))
    open(os.path.join(play, "notes.txt"), "w").write("x\n")
    dest = os.path.join(root, "dest")
    os.makedirs(dest)
    s = Session(play, home)

    def field():
        """The text of the Create directory field: the first line of
        text inside the dialog's frame, under its title."""
        lines = s.screen().split("\n")
        for row, line in enumerate(lines):
            if "┌ Create directory" in line:
                left = line.index("┌ Create directory")
                for below in lines[row + 1:row + 4]:
                    inner = below[left + 1:].split("│")[0].strip()
                    if inner:
                        return inner
        return ""

    # the line-editing keys, in a dialog
    s.send(F7, wait=STEP)
    s.send(b"one two three", wait=STEP)
    s.send(b"\x17", wait=STEP)                # C-w: the last word
    check("fields: C-w cut a word", field() == "one two", s.screen())
    s.send(b"\x1bb", wait=STEP)               # M-b: back to "two"
    s.send(b"\x0b", wait=STEP)                # C-k: kill to the end
    check("fields: M-b and C-k", field() == "one", s.screen())
    s.send(b"\x05\x19", wait=STEP)            # C-e, C-y: yank it back
    check("fields: C-y yanked it back", field() == "one two", s.screen())
    s.send(b"\x15made\r", wait=STEP * 2)
    check("fields: and the form still submits",
          wait_until(s, lambda: os.path.isdir(os.path.join(play, "made"))))

    # M-h lists a field's history; Enter puts the pick in the field
    s.send(F7, wait=STEP)
    s.send(b"\x1bh", wait=STEP)
    check("fields: M-h lists the history", wait_until(s, lambda: "History" in s.screen() and "made" in s.screen()),
          s.screen())
    s.send(b"\r", wait=STEP)
    check("fields: the pick is in the field", field() == "made", s.screen())

    # M-Tab completes in a field; two candidates open a list
    s.send(b"\x15al\x1b\t", wait=STEP)
    scr = s.screen()
    check("fields: M-Tab lists the candidates",
          "Complete" in scr and "alpha-dir" in scr and "alpine" in scr, scr)
    s.send(b"\r", wait=STEP)
    check("fields: the pick completes the word", field() == "alpha-dir/", s.screen())
    s.send(b"\x1b\x1b", wait=STEP)

    # the F5 destination is remembered now, not only Shift+F5's
    s.send(b"\x13notes\r", wait=STEP)
    s.send(F5, wait=STEP)
    s.send(b"\x15" + dest.encode() + b"\r", wait=STEP * 3)
    check("fields: the copy went through",
          wait_file(os.path.join(dest, "notes.txt"), "x"))
    s.send(F5, wait=STEP)
    s.send(b"\x15\x1bp", wait=STEP)
    check("fields: M-p offers F5's last destination", wait_until(s, lambda: dest in s.screen()), s.screen())
    s.send(b"\x1b\x1b", wait=STEP)

    # a paste is text: its line break runs nothing, its + selects nothing
    s.send(b"\x1b[200~+echo pasted\necho twice\x1b[201~", wait=STEP)
    scr = s.screen()
    check("fields: the paste landed on the command line",
          "+echo pasted echo twice" in scr, scr)
    check("fields: and neither ran nor selected", "Select group" not in scr, scr)
    s.send(b"\x15", wait=STEP)

    # a find opens on the last question asked, in the next session too
    s.send(b"\x1b[20~"); s.send(b"\x1b[C" * 2); s.send(DOWN * 5)
    s.send(b"\r", wait=STEP)
    s.send(b"\x15*.txt\tneedle\r", wait=STEP * 2)
    wait_for(s, "match(es)")
    s.send(b"\x1b\x1b", wait=STEP)
    s.quit()
    s = Session(play, home)
    s.send(b"\x1b[20~"); s.send(b"\x1b[C" * 2); s.send(DOWN * 5)
    s.send(b"\r", wait=STEP)
    scr = s.screen()
    check("fields: find reopens on the last question",
          "*.txt" in scr and "needle" in scr, scr)
    s.send(b"\x1b\x1b", wait=STEP)
    s.quit()
    shutil.rmtree(root)


def test_findhits():
    """PLAN5 S2: a content find says where - file, line and text, every
    hit or the first - and the window can mark and copy; View walks the
    hits with M-.; a panelized list outlives a copy; the fuzzy finder
    goes by a few letters; depth and size narrow the walk."""
    root, play, home = sandbox()
    os.makedirs(os.path.join(play, "sub", "deep"))
    open(os.path.join(play, "a.txt"), "w").write("one\nneedle two\nthree\nneedle four\n")
    open(os.path.join(play, "b.txt"), "w").write("needle\n")
    open(os.path.join(play, "sub", "deep", "frobnicate.txt"), "w").write("x" * 5000)
    dest = os.path.join(root, "dest")
    os.makedirs(dest)
    s = Session(play, home)

    def find(keys):
        forget_find(home)
        s.keys(b"\x1b[20~", b"\x1b[C" * 2, DOWN * 5, b"\r", wait=STEP)
        s.keys(keys, b"\r", wait=STEP)
        wait_for(s, "match(es)")

    # every hit, not the first: First hit is the 11th row under content
    find(b"\x15*.txt\tneedle" + DOWN * 11 + b" ")
    scr = s.screen()
    check("findhits: each hit is a row with its line",
          "a.txt:2: needle two" in scr and "a.txt:4: needle four" in scr
          and "b.txt:1: needle" in scr, scr)
    check("findhits: three results", "3 match(es)" in scr, scr)

    # mark two rows and copy them from the window, no Panelize first
    s.send(HOME_K, wait=STEP)
    s.send(INSERT, wait=STEP)
    s.send(INSERT, wait=STEP)
    s.send(F5, wait=STEP)
    check("findhits: F5 opens the copy form", wait_for(s, "to:"), s.screen())
    s.send(b"\x15" + dest.encode() + b"\r", wait=STEP * 3)
    check("findhits: the marked files were copied",
          wait_file(os.path.join(dest, "a.txt")))

    # View lands on the hit - far down a long file, so only if it went
    # there - and M-. walks on to the next result
    filler = [f"filler {n}" for n in range(300)]
    filler[250] = "needle far"
    open(os.path.join(play, "c.log"), "w").write("\n".join(filler) + "\n")
    open(os.path.join(play, "d.log"), "w").write("needle far again\n")
    find(b"\x15*.log\tneedle far")
    s.send(HOME_K, wait=STEP)
    # the results come in the order the directory lists them, so c.log
    # is either row: view it, and walk towards d.log from there - M-.
    # when it is the first result, M-, when it is the second
    d_first = "d.log" in [l for l in s.screen().split("\n") if ".log:" in l][0]
    if d_first:
        s.send(DOWN, wait=STEP)
    step, other, end = ((b"\x1b,", "result 1 of 2", "first") if d_first
                        else (b"\x1b.", "result 2 of 2", "last"))
    s.send(F3, wait=STEP * 2)

    def at_hit():
        shown = [l.strip() for l in s.screen().split("\n")]
        return "needle far" in shown and "filler 0" not in shown
    # the first F3 of a debug build on a loaded machine (the suite at
    # -j N) can take longer than the wait above
    deadline = time.time() + 10
    while not at_hit() and time.time() < deadline:
        s.drain(0.3)
    check("findhits: View went to the hit's line", at_hit(), s.screen())
    s.send(step, wait=STEP * 2)
    scr = s.screen()
    check("findhits: M-. / M-, went on to the other file's hit",
          "needle far again" in scr and other in scr, scr)
    s.send(step, wait=STEP)
    check("findhits: and knows when there are no more",
          wait_until(s, lambda: f"that was the {end} result" in s.screen()), s.screen())
    # and the other key walks back to c.log's hit, so both are held
    back, here = ((b"\x1b.", "result 2 of 2") if d_first
                  else (b"\x1b,", "result 1 of 2"))
    s.send(back, wait=STEP * 2)
    scr = s.screen()
    check("findhits: the other way walks back",
          "needle far again" not in scr and "needle far" in scr and here in scr, scr)
    s.send(b"q", wait=STEP)

    # Panelize, then a copy job: the list is still there afterwards
    find(b"\x15*.txt")
    s.send(b"p", wait=STEP * 2)               # Panelize
    check("findhits: panelized", wait_for(s, "find:"), s.screen())
    s.send(b"\x13b.txt\r", wait=STEP)
    s.send(F5, wait=STEP)
    s.send(b"\x15" + dest.encode() + b"/b2.txt\r", wait=STEP * 3)
    wait_file(os.path.join(dest, "b2.txt"))
    check("findhits: the panelized list outlived the job",
          wait_until(s, lambda: "find:" in s.screen() and "sub/deep/frobnicate.txt" in s.screen()), s.screen())
    s.send(b"\x12", wait=STEP)               # Ctrl+R: back to the directory
    check("findhits: Ctrl+R still leaves it", "find:" not in s.screen(), s.screen())

    # depth 1 is the start alone; a size keeps the big one only
    find(b"\x15*.txt" + DOWN * 5 + b"1")
    check("findhits: depth 1 stays at the top",
          "2 match(es)" in s.screen() and "frobnicate" not in s.screen(), s.screen())
    s.send(b"q", wait=STEP)
    find(b"\x15*.txt" + DOWN * 3 + b">1k")
    check("findhits: a size keeps the big file",
          wait_until(s, lambda: "1 match(es)" in s.screen() and "frobnicate" in s.screen()), s.screen())
    s.send(b"q", wait=STEP)

    # the fuzzy finder: a few letters, and Enter goes there
    s.send(b"\x1b/", wait=STEP * 2)
    s.send(b"frob", wait=STEP * 2)
    scr = s.screen()
    check("findhits: the fuzzy finder ranks it", "Fuzzy find" in scr and "frobnicate" in scr, scr)
    s.send(b"\r", wait=STEP * 2)
    scr = s.screen()
    check("findhits: and Enter went there",
          "sub/deep" in scr.split("\n")[0] and "Fuzzy find" not in scr, scr)
    s.quit()
    shutil.rmtree(root)


def test_firstrun():
    """PLAN5 S3: what a fresh install gets right - a lone .gz reads as
    its text and a tarball as its listing; version sort, mixed
    directories; each panel keeps its own sort; the viewer's N, wrap and
    count; `rcview -` reads a pipe; the editor keeps mixed line endings,
    remembers where it was, and indents a block with Tab."""
    import gzip
    root, play, home = sandbox()
    cfgdir = os.path.join(home, ".config", "rcmd")
    os.makedirs(cfgdir)
    open(os.path.join(cfgdir, "config.toml"), "w").write(
        '[keys]\n"alt+v" = "sort-version"\n"alt+x" = "sort-mix"\n')
    with gzip.open(os.path.join(play, "notes.log.gz"), "wb") as out:
        out.write(b"plain words inside the gzip\n")
    for name in ("file10", "file2", "file1"):
        open(os.path.join(play, name), "w").write("x\n")
    os.makedirs(os.path.join(play, "mdir"))
    s = Session(play, home)

    s.send(b"\x13notes\r", wait=STEP)
    s.send(F3, wait=STEP * 2)
    scr = s.screen()
    check("firstrun: a .gz is read as its text",
          "plain words inside the gzip" in scr and "(decompressed)" in scr, scr)
    s.send(b"q", wait=STEP)

    # the left panel's rows only: the right one lists the same directory
    def left():
        return [l.split("│")[1] if l.count("│") > 2 else "" for l in s.screen().split("\n")]

    def at(rows, name):
        return next(i for i, l in enumerate(rows) if name in l)

    # version sort: file2 before file10
    s.send(b"\x1bv", wait=STEP)
    rows = left()
    check("firstrun: version sort puts file2 before file10",
          at(rows, "file2 ") < at(rows, "file10"), s.screen())
    # mixed: the directory sorts among the files, after file10
    s.send(b"\x1bx", wait=STEP)
    rows = left()
    check("firstrun: directories mixed in", at(rows, "mdir") > at(rows, "file10"), s.screen())
    # the other panel keeps its own order, and both survive a restart
    s.quit()
    s = Session(play, home)
    rows = [l.split("│")[1] if l.count("│") > 2 else "" for l in s.screen().split("\n")]
    left = [i for i, l in enumerate(rows) if "mdir" in l]
    check("firstrun: the sort came back after a restart",
          bool(left) and any("file10" in l for l in rows[:left[0]]), s.screen())
    s.quit()

    # the viewer: count, N back, and n wrapping round
    open(os.path.join(play, "hits.txt"), "w").write(
        "".join(f"{'hit' if n % 50 == 0 else 'filler'} {n}\n" for n in range(200)))
    s = Session(play, home)
    s.send(b"\x13hits\r", wait=STEP)
    s.send(F3, wait=STEP * 2)
    s.send(F7, wait=STEP)
    s.send(b"\x15hit\r", wait=STEP * 2)
    check("firstrun: the viewer counts the matches", wait_for(s, "4 lines match"), s.screen())
    for _ in range(3):
        s.send(b"n", wait=STEP)
    s.send(b"n", wait=STEP * 2)
    check("firstrun: n wraps round past the last",
          wait_for(s, "search wrapped around"), s.screen())
    s.send(b"N", wait=STEP * 2)
    check("firstrun: N goes back", wait_for(s, "hit 150"), s.screen())
    s.send(b"q", wait=STEP)
    s.quit()

    # the editor keeps a file's mixed line endings
    mixed = os.path.join(play, "mixed.txt")
    open(mixed, "wb").write(b"one\r\ntwo\nthree\r\n")
    s = Session(play, home)
    s.send(b"\x13mixed\r", wait=STEP)
    s.send(F4, wait=STEP * 2)
    s.send(b"x", wait=STEP)
    s.send(F2, wait=STEP * 2)
    check("firstrun: mixed line endings survive a save",
          open(mixed, "rb").read() == b"xone\r\ntwo\nthree\r\n", repr(open(mixed, "rb").read()))
    # Tab on a selection indents it; the editor then reopens there
    s.send(b"\x1b[1;5H", wait=STEP)           # Ctrl+Home
    s.send(b"\x1b[1;2B", wait=STEP)           # Shift+Down: two lines
    s.send(b"\t", wait=STEP)
    s.send(F2, wait=STEP * 2)
    check("firstrun: Tab indented the selected lines",
          open(mixed, "rb").read().startswith(b"\txone\r\n\ttwo\n"), repr(open(mixed, "rb").read()))
    s.send(b"\x1b[B\x1b[B", wait=STEP)       # from line 2 down to line 4
    s.send(F10, wait=STEP * 2)
    s.send(F4, wait=STEP * 2)
    check("firstrun: the editor reopens where it was left",
          wait_until(s, lambda: " 4:1 " in s.screen().split("\n")[0]), s.screen().split("\n")[0])
    s.send(F10, wait=STEP * 2)
    s.quit()

    # rcview - reads a pipe
    viewer = os.path.join(root, "rcview")
    os.symlink(BIN, viewer)
    s = Session(play, home, exec_argv=["/bin/sh", "-c", f"printf 'from the pipe\\n' | {viewer} -"])
    check("firstrun: rcview - shows what the pipe said",
          wait_for(s, "from the pipe"), s.screen())
    s.send(b"q", wait=STEP)
    shutil.rmtree(root)


def test_leftovers():
    """PLAN5 S3, second half: --print-config and a config error that
    says where and why; F1 opens help at the part about what is on
    screen and / searches it; the right button marks; a form dialog's
    switches click; F7 in the tree makes a directory inside the
    selected one."""
    root, play, home = sandbox()
    for name in ("a.txt", "b.txt"):
        open(os.path.join(play, name), "w").write(name + "\n")

    proc = subprocess.run([BIN, "--print-config"], capture_output=True, text=True)
    lines = [l for l in proc.stdout.splitlines() if l.strip()]
    check("leftovers: --print-config prints every setting, commented",
          proc.returncode == 0 and lines and all(l.startswith("#") for l in lines)
          and any("sort_key" in l for l in lines), proc.stdout[:300])

    cfgdir = os.path.join(home, ".config", "rcmd")
    os.makedirs(cfgdir)
    cfg = os.path.join(cfgdir, "config.toml")
    open(cfg, "w").write("sort_key = \n")
    s = Session(play, home)
    scr = s.screen()
    check("leftovers: a config error names the line and the reason",
          re.search(r"config: line \d+, column \d+: \w", scr) is not None, scr)
    s.quit()
    os.remove(cfg)

    s = Session(play, home)
    s.send(b"\x13a.txt\r", wait=STEP)
    s.send(F3, wait=STEP * 2)
    s.send(b"\x1bOP", wait=STEP * 2)           # F1
    check("leftovers: F1 in the viewer opens its part of the help",
          wait_until(s, lambda: "Viewer (F3)" in "\n".join(s.screen().split("\n")[:4])), s.screen())
    s.send(b"/", wait=STEP)
    s.send(b"hotlist\r", wait=STEP * 2)
    check("leftovers: / searched the help", wait_until(s, lambda: "hotlist" in s.screen().lower()), s.screen())
    s.send(b"q", wait=STEP)
    check("leftovers: closing it lands back in the viewer",
          "a.txt" in s.screen() and "Help - rcmd" not in s.screen(), s.screen())
    s.send(b"q", wait=STEP)

    # the right button marks: two files, and F8 is about two
    s.send(b"\x1b[<2;10;4M\x1b[<2;10;4m", wait=STEP)
    s.send(b"\x1b[<2;10;5M\x1b[<2;10;5m", wait=STEP)
    s.send(F8, wait=STEP)
    check("leftovers: right-click marked two", wait_until(s, lambda: "2 " in s.screen() and "Delete" in s.screen()),
          s.screen())
    s.send(b"\x1b\x1b", wait=STEP)

    # a click ticks a switch in the find dialog
    s.send(b"\x1b[20~"); s.send(b"\x1b[C" * 2); s.send(DOWN * 5)
    s.send(b"\r", wait=STEP)
    rows = s.screen().split("\n")
    at = next(i for i, l in enumerate(rows) if "Whole words" in l)
    col = rows[at].index("[ ] Whole words") + 2
    s.send(click(col, at + 1), wait=STEP)
    check("leftovers: a click ticked Whole words", wait_for(s, "[x] Whole words"), s.screen())
    s.send(b"\x1b\x1b", wait=STEP)

    # the tree: F7 makes the directory inside the selected one
    s.keys(b"\x1b[20~", DOWN * 4 + b"\r")
    s.send(F7, wait=STEP)
    check("leftovers: F7 in the tree prefills the selection",
          wait_until(s, lambda: "Create directory" in s.screen() and play in s.screen()), s.screen())
    s.send(b"made-in-tree\r", wait=STEP * 2)
    check("leftovers: and made it there", os.path.isdir(os.path.join(play, "made-in-tree")))
    s.quit()
    shutil.rmtree(root)


def test_helppages():
    """The help as pages: F1 on the panels opens the contents, Tab
    picks a link and Enter follows it, Backspace comes back, a click
    follows a link, / searches every page, F1 inside the help is the
    page about the help, and the About page says where the files are."""
    root, play, home = sandbox()
    s = Session(play, home)
    s.send(b"\x1bOP", wait=STEP * 2)                     # F1
    top = "\n".join(s.screen().split("\n")[:3])
    check("help pages: F1 on the panels opens the contents",
          "Help - rcmd" in top and "Contents" in top, s.screen())
    s.send(b"\t\t\r", wait=STEP * 2)                     # Using, Panels, Listing
    check("help pages: Tab picks a link and Enter follows it",
          wait_until(s, lambda: "- Listing" in s.screen().split("\n")[0]), s.screen())
    s.send(b"\x7f", wait=STEP)
    check("help pages: Backspace goes back",
          wait_until(s, lambda: "- Contents" in s.screen().split("\n")[0]), s.screen())
    s.send(b"\t\x1b[Z\r", wait=STEP * 2)   # from Listing (kept): on, and back
    check("help pages: Shift+Tab picks the link before",
          wait_until(s, lambda: "- Listing" in s.screen().split("\n")[0]), s.screen())
    s.send(b"\x7f", wait=STEP)
    rows = s.screen().split("\n")
    y = next(i for i, l in enumerate(rows) if l.strip().startswith("About ")) + 1
    s.send(b"\x1b[<0;5;%dM\x1b[<0;5;%dm" % (y, y), wait=STEP * 2)
    check("help pages: a click follows a link, About says where config lives",
          wait_until(s, lambda: "- About" in s.screen().split("\n")[0]
          and os.path.join(home, ".config/rcmd/config.toml") in s.screen()), s.screen())
    s.send(b"/hex edit\r", wait=STEP * 2)
    check("help pages: / searches every page",
          wait_until(s, lambda: "- Viewer" in s.screen().split("\n")[0] and "hex edit" in s.screen()), s.screen())
    s.send(b"\x1bOP", wait=STEP)
    check("help pages: F1 in the help is the page about it",
          wait_until(s, lambda: "- Using the help" in s.screen().split("\n")[0]), s.screen())
    s.send(b"\x1b", wait=STEP * 3)
    check("help pages: Esc closes it", "Help - rcmd" not in s.screen(), s.screen())
    s.quit()
    shutil.rmtree(root)


def test_findcase():
    """Find by content, case ignored, folds beyond ASCII: zluť in any
    case found only the file it was typed as - ŽLUŤOUČKÝ and Žluťoučký
    were not hits."""
    root, play, home = sandbox()
    open(os.path.join(play, "upper.txt"), "w", encoding="utf-8").write("kůň ŽLUŤOUČKÝ\n")
    open(os.path.join(play, "title.txt"), "w", encoding="utf-8").write("Žluťoučký kůň\n")
    open(os.path.join(play, "other.txt"), "w").write("nothing here\n")
    s = Session(play, home)
    forget_find(home)
    s.keys(b"\x1b[20~", b"\x1b[C" * 2, DOWN * 5, b"\r", wait=STEP)
    s.keys(b"\x15*.txt\t" + "žluťoučký".encode(), b"\r", wait=STEP)
    wait_for(s, "match(es)")
    scr = s.screen()
    check("findcase: both spellings are hits",
          "2 match(es)" in scr and "upper.txt" in scr and "title.txt" in scr, scr)
    s.send(b"\x1b", wait=STEP)                # the find window closes
    s.quit()
    shutil.rmtree(root)


def test_findarchives():
    """PLAN6 T8: with Inside archives on, find lists the members of an
    archive it walks past, and Chdir and View go into the archive."""
    root, play, home = sandbox()
    with zipfile.ZipFile(os.path.join(play, "bundle.zip"), "w") as z:
        z.writestr("inner/deep.txt", "found inside the zip\n")
        z.writestr("inner/other.bin", "no\n")
    state = os.path.join(home, ".local", "state", "rcmd")
    os.makedirs(state, exist_ok=True)
    open(os.path.join(state, "state.toml"), "w").write(
        '[find]\nname = "*.txt"\narchives = true\n')
    s = Session(play, home)

    def find():
        s.keys(b"\x1b[20~", b"\x1b[C" * 2, DOWN * 5, b"\r", wait=STEP)
        check("findarchives: the switch is on", wait_for(s, "[x] Inside archives"),
              s.screen())
        s.keys(b"\r", wait=STEP)
        wait_for(s, "match(es)")

    find()
    scr = s.screen()
    check("findarchives: the member is listed through the archive",
          "bundle.zip/inner/deep.txt" in scr and "1 match(es)" in scr, scr)
    s.send(b"\r", wait=STEP * 2)                # Chdir
    scr = s.screen()
    check("findarchives: chdir went into the archive",
          "bundle.zip" in scr.splitlines()[0] and "deep.txt" in scr, scr)
    s.send(b"\x1bc", wait=STEP)
    s.send(play.encode() + b"\r", wait=STEP * 2)
    find()
    s.send(b"v", wait=STEP * 2)                  # View
    check("findarchives: view reads the member",
          wait_for(s, "found inside the zip"), s.screen())
    s.send(F10, wait=STEP)
    s.quit()
    shutil.rmtree(root)


def test_findwindow():
    """PLAN4 S6: mc's find results window - the matches in a list of
    their own, with Chdir, Again, Panelize, View and Edit."""
    root, play, home = sandbox()
    os.makedirs(os.path.join(play, "deep", "deeper"))
    open(os.path.join(play, "top.txt"), "w").write("top\n")
    open(os.path.join(play, "deep", "middle.txt"), "w").write("middle\n")
    open(os.path.join(play, "deep", "deeper", "bottom.txt"), "w").write("bottom\n")
    s = Session(play, home)

    def find(keys, wait=STEP):
        s.keys(
            b"\x1b[20~",                     # F9
            b"\x1b[C" * 2,                   # -> Command
            DOWN * 5,                        # -> Find file...
            b"\r",                           # open the dialog
            wait=STEP,
        )
        s.keys(keys, b"\r", wait=wait)
        # the walk runs on its own thread
        wait_for(s, "match(es)")

    find(b"\x15*.txt")
    scr = s.screen()
    check("findwindow: the window lists the matches",
          "deep/deeper/bottom.txt" in scr and "top.txt" in scr, scr)
    check("findwindow: with the buttons under them",
          "Chdir" in scr and "Panelize" in scr and "Again" in scr, scr)
    check("findwindow: and what it found", "3 match(es)" in scr, scr)
    check("findwindow: the panel is untouched underneath",
          "find:" not in scr.splitlines()[0], scr)

    # Enter on a row is Chdir: the panel goes there, cursor on the file
    s.send(DOWN, wait=STEP)
    s.send(b"\r", wait=STEP * 2)
    scr = s.screen()
    check("findwindow: chdir went to the match", "deep" in scr.splitlines()[0], scr)
    check("findwindow: and the window closed", "Chdir" not in scr, scr)

    # Panelize turns the list into the panel listing (Alt+C back to
    # the top first: Chdir left us wherever the match was)
    s.send(b"\x1bc", wait=STEP)
    s.send(play.encode() + b"\r", wait=STEP * 2)
    find(b"\x15*.txt")
    s.send(b"p", wait=STEP * 2)              # Panelize
    scr = s.screen()
    check("findwindow: panelize made a listing",
          "find: *.txt" in scr and "deep/middle.txt" in scr, scr)

    # Again reopens the dialog with what was asked before
    find(b"\x15*.txt")
    s.send(b"a", wait=STEP * 2)
    scr = s.screen()
    check("findwindow: again asks again", "Find file" in scr and "*.txt" in scr, scr)
    s.send(b"\x1b\x1b", wait=STEP)

    # q closes it and leaves the panel alone
    find(b"\x15*.txt")
    s.send(b"q", wait=STEP * 2)
    check("findwindow: q closed it", "Chdir" not in s.screen())

    s.quit()
    shutil.rmtree(root)


def test_panelize():
    """PLAN4 S6: external panelize - saved commands, and the output
    streaming into the panel as it arrives."""
    root, play, home = sandbox()
    cfgdir = os.path.join(home, ".config", "rcmd")
    os.makedirs(cfgdir)
    open(os.path.join(cfgdir, "config.toml"), "w").write(
        '[[panelize]]\n'
        'name = "text files"\n'
        'run = "ls *.txt"\n'
    )
    for name in ("one.txt", "two.txt", "other.log"):
        open(os.path.join(play, name), "w").write(name + "\n")
    s = Session(play, home)

    # F9 > Left > Panelize command...
    def panelize():
        # F9 opens on the Left menu, whose "Panelize command..." is p
        # ("l" would be Long listing - the panel menu spends it there)
        s.send(b"\x1b[20~", wait=STEP)
        s.send(b"p", wait=STEP)

    panelize()
    scr = s.screen()
    check("panelize: the saved list is there",
          "Saved:" in scr and "text files" in scr and "ls *.txt" in scr, scr)

    # Enter runs the highlighted preset
    s.send(b"\r", wait=STEP * 2)
    check("panelize: the preset ran", wait_for(s, "panelized 2 item(s)"))
    scr = s.screen()
    check("panelize: the listing is its output",
          "one.txt" in scr and "cmd: ls *.txt" in scr, scr)
    check("panelize: and nothing else", scr.count("other.log") == 1, scr)
    s.send(b"\x12", wait=STEP)               # Ctrl+R restores the listing

    # a typed command, saved under a name of its own
    panelize()
    s.send(b"\t", wait=STEP)                 # -> the command field
    s.send(b"\x15echo other.log", wait=STEP)
    s.send(b"\x13", wait=STEP)               # Ctrl+S: save as...
    check("panelize: it asks for a name", wait_for(s, "Save as"), s.screen())
    # the name field keeps its cursor: Left and a letter insert there,
    # not at the end (the cursor used to be reset on every key)
    s.send(b"lgs", wait=STEP)
    s.send(b"\x1b[D\x1b[D", wait=STEP)
    s.send(b"o\r", wait=STEP)
    check("panelize: the new preset is listed", wait_for(s, "logs"), s.screen())
    s.send(b"\r", wait=STEP * 2)
    check("panelize: the typed command ran", wait_for(s, "panelized 1 item(s)"))

    # ...and it outlived the dialog, in the state file
    state = os.path.join(home, ".local", "state", "rcmd", "state.toml")
    wait_file(state, "logs")
    check("panelize: saved to state", "echo other.log" in open(state).read(),
          open(state).read())

    s.quit()
    shutil.rmtree(root)


def test_diff():
    """PLAN4 S6: Compare files - the two cursor files side by side,
    lined up by the diff."""
    root, play, home = sandbox()
    left = os.path.join(play, "left")
    right = os.path.join(play, "right")
    os.makedirs(left)
    os.makedirs(right)
    open(os.path.join(left, "poem.txt"), "w").write(
        "roses are red\nviolets are blue\nthis line goes\nthe end\n")
    open(os.path.join(right, "poem.txt"), "w").write(
        "roses are red\nVIOLETS ARE BLUE\nthe end\nand a new one\n")
    s = Session(play, home, args=(left, right))
    # both cursors start on "..": compare files wants files
    s.send(DOWN, wait=STEP)
    s.send(b"\t", wait=STEP)
    s.send(DOWN, wait=STEP)
    s.send(b"\t", wait=STEP)

    # F9 > Command > Compare files
    s.keys(
        b"\x1b[20~",                          # F9
        b"\x1b[C" * 2,                        # -> Command
        wait=STEP,
    )
    s.send(b"l", wait=STEP * 2)               # Compare fi&les
    scr = s.screen()
    check("diff: both files are shown",
          "roses are red" in scr and "VIOLETS ARE BLUE" in scr, scr)
    check("diff: it says how many differences", "difference(s)" in scr, scr)
    check("diff: a line only one side has shows as a gap", "~~~~" in scr, scr)
    check("diff: the titles name both files", scr.count("poem.txt") >= 2, scr)

    # n walks the differences, q closes
    s.send(b"n", wait=STEP)
    s.send(b"n", wait=STEP)
    check("diff: walked past the last one", wait_for(s, "no more differences"))
    s.send(b"q", wait=STEP * 2)
    check("diff: closed", wait_for(s, "Modify time"))

    # identical files say so
    open(os.path.join(right, "poem.txt"), "w").write(
        open(os.path.join(left, "poem.txt")).read())
    s.send(b"\x12", wait=STEP)                # Ctrl+R reload
    s.send(DOWN, wait=STEP)                   # the reload put us back on ".."
    s.keys(b"\x1b[20~", b"\x1b[C" * 2, wait=STEP)
    s.send(b"l", wait=STEP * 2)
    check("diff: identical files say so", wait_for(s, "identical"))
    s.send(b"q", wait=STEP)

    s.quit()
    shutil.rmtree(root)


def test_diffmerge():
    """PLAN5 S6: the diff takes a hunk from one side into the other and
    saves it, ignores what it is told to, searches, and compares a file
    with what the last commit has of it."""
    root, play, home = sandbox()
    left = os.path.join(play, "left")
    right = os.path.join(play, "right")
    os.makedirs(left)
    os.makedirs(right)
    open(os.path.join(left, "poem.txt"), "w").write(
        "roses are red\nviolets are blue\nthis line goes\nthe end\n")
    open(os.path.join(right, "poem.txt"), "w").write(
        "roses are red\nVIOLETS ARE BLUE\nthe end\nand a new one\n")
    s = Session(play, home, args=(left, right))
    s.send(DOWN, wait=STEP)
    s.send(b"\t", wait=STEP)
    s.send(DOWN, wait=STEP)
    s.send(b"\t", wait=STEP)
    s.keys(b"\x1b[20~", b"\x1b[C" * 2, wait=STEP)
    s.send(b"l", wait=STEP * 2)
    check("diffmerge: two differences", wait_for(s, "2 difference(s)"), s.screen())

    # F5: the left's version of the first hunk goes into the right
    s.send(b"\x1b[15~", wait=STEP * 2)
    check("diffmerge: one difference left after the merge",
          wait_for(s, "1 difference(s)"), s.screen())
    check("diffmerge: the right side is marked changed", wait_for(s, "poem.txt (modified)"),
          s.screen()[:300])
    s.send(b"q", wait=STEP)
    check("diffmerge: quitting with a merge unsaved asks", wait_for(s, "not saved"),
          s.screen()[:300])
    s.send(b"\x1b[12~", wait=STEP * 2)      # F2
    check("diffmerge: F2 saved it",
          open(os.path.join(right, "poem.txt")).read()
          == "roses are red\nviolets are blue\nthis line goes\nthe end\nand a new one\n",
          repr(open(os.path.join(right, "poem.txt")).read()))

    # w: whitespace does not count, and the title says so
    s.send(b"w", wait=STEP * 2)
    check("diffmerge: w shows its flag", wait_for(s, "[-w]"), s.screen()[:300])
    # F7 searches
    s.send(b"\x1b[18~", wait=STEP)
    check("diffmerge: F7 asks what to search", wait_for(s, "Search:"), s.screen()[-300:])
    s.send(b"new one\r", wait=STEP)
    check("diffmerge: and finds it", wait_for(s, "and a new one"), s.screen())
    s.send(b"q", wait=STEP * 2)
    check("diffmerge: closed", wait_for(s, "Modify time"), s.screen())
    s.quit()

    # against HEAD
    repo = os.path.join(play, "repo")
    os.makedirs(repo)
    git = lambda *a: subprocess.run(["git", "-C", repo, *a], capture_output=True,
                                    env=dict(os.environ, HOME=home))
    git("init", "-q")
    git("config", "user.email", "t@example.com")
    git("config", "user.name", "t")
    open(os.path.join(repo, "f.txt"), "w").write("committed line\nsame\n")
    git("add", "f.txt")
    git("commit", "-qm", "c")
    open(os.path.join(repo, "f.txt"), "w").write("edited line\nsame\n")
    s = Session(repo, home)
    s.send(b"\x13f.txt\r", wait=STEP)
    env = dict(os.environ, HOME=home, XDG_RUNTIME_DIR=home)
    env.pop("XDG_CONFIG_HOME", None)
    subprocess.run([BIN, "--remote", "action diff-head"], env=env,
                   capture_output=True, text=True, timeout=10)
    check("diffmerge: HEAD's version on the left",
          wait_for(s, "HEAD:f.txt") and "committed line" in s.screen()
          and "edited line" in s.screen(), s.screen())
    s.send(b"q", wait=STEP)
    s.quit()
    shutil.rmtree(root)


def test_cli():
    """PLAN4 S7: the personalities - `-e` / `-v` and the rcedit /
    rcview / rcdiff argv[0] aliases, each coming up on one screen
    instead of the panels and ending when that screen closes."""
    root, play, home = sandbox()
    a = os.path.join(play, "a.txt")
    b = os.path.join(play, "b.txt")
    open(a, "w").write("roses are red\nviolets are blue\nthe end\n")
    open(b, "w").write("roses are red\nVIOLETS ARE BLUE\nthe end\n")

    # -v FILE: the viewer, no panels behind it
    s = Session(play, home, args=("-v", a))
    scr = s.screen()
    check("cli: -v opens the viewer", "violets are blue" in scr, scr)
    check("cli: -v has no panel listing", "Modify time" not in scr, scr)
    s.send(b"\x1b[21~", wait=STEP * 2)          # F10 closes it...
    check("cli: closing the viewer ends the session", wait_for_exit(s))

    # -e FILE: the editor, and it is the session
    s = Session(play, home, args=("-e", a))
    scr = s.screen()
    check("cli: -e opens the editor", "roses are red" in scr, scr)
    check("cli: -e has no panel listing", "Modify time" not in scr, scr)
    s.send(b"typed ", wait=STEP)
    s.send(b"\x1b[21~", wait=STEP)              # F10 asks about the change
    s.send(b"\r", wait=STEP * 2)                # ...default is Save
    check("cli: the editor saved on the way out",
          open(a).read().startswith("typed roses"))
    check("cli: closing the editor ends the session", wait_for_exit(s))

    # rcedit FILE FILE: one screen each, the first one in front
    s = Session(play, home, args=(a, b), argv0="rcedit")
    scr = s.screen()
    check("cli: rcedit shows the first file", "typed roses" in scr, scr)
    s.send(b"\x1b`", wait=STEP)                 # M-` screen list
    scr = s.screen()
    check("cli: both files are screens",
          scr.count("Edit") >= 2 and "b.txt" in scr, scr)
    s.send(b"\x1b", wait=STEP)
    s.send(b"\x1b[21~", wait=STEP)              # F10 closes the first
    scr = s.screen()
    check("cli: the other file is still open", "VIOLETS" in scr, scr)
    s.send(b"\x1b[21~", wait=STEP * 2)
    check("cli: the last screen ends the session", wait_for_exit(s))

    # rcdiff A B
    s = Session(play, home, args=(a, b), argv0="rcdiff")
    scr = s.screen()
    check("cli: rcdiff lines the files up",
          "VIOLETS ARE BLUE" in scr and "difference(s)" in scr, scr)
    s.send(b"q", wait=STEP * 2)
    check("cli: closing the diff ends the session", wait_for_exit(s))

    # rcview, and an alias with the wrong number of files says so
    s = Session(play, home, args=(b,), argv0="rcview")
    check("cli: rcview opens the viewer", wait_for(s, "VIOLETS ARE BLUE"))
    s.send(b"\x1b[21~", wait=STEP * 2)
    check("cli: rcview ends with its screen", wait_for_exit(s))

    out = subprocess.run([BIN, "--help"], capture_output=True, text=True)
    check("cli: help lists the aliases", "rcdiff FILE1 FILE2" in out.stdout, out.stdout)

    # the flags that override the config for one run
    s = Session(play, home, args=("-b", "-d", "-u", play))
    check("cli: -b -d -u still start the panels", wait_for(s, "Modify time"))
    s.quit()

    log = os.path.join(root, "ftp.log")
    s = Session(play, home, args=("-l", log, "-S", "dark", play))
    check("cli: -S picks a theme", wait_for(s, "Modify time"))
    s.quit()
    check("cli: -l opened the log", os.path.isfile(log) and "session start" in open(log).read())

    # -C paints over the theme, and names a keyword it cannot place
    # rather than dropping it quietly
    s = Session(play, home, args=("-C", "normal=brightgreen,black:markselect=red", play))
    check("cli: -C says what it could not place",
          wait_for(s, "no rcmd equivalent for markselect"), s.screen())
    s.quit()
    shutil.rmtree(root)


def cursor_is(s, name):
    """The status row names the cursor entry - permissions, size, name -
    which is the only place on screen that says where the cursor is
    (the listing shows every name whatever is selected)."""
    for line in s.screen().split("\n"):
        line = line.strip().strip("│ ")
        if line[:1] in "-dl" and line[1:3] in ("rw", "r-", "wx") and line.endswith(name):
            return True
    return False


def test_dialogmanners():
    """PLAN4 S8: mc's underlined button hotkeys (Alt+letter presses one
    from anywhere in the dialog) and the mouse on a list dialog."""
    root, play, home = sandbox()
    for name in ("one.txt", "two.txt"):
        open(os.path.join(play, name), "w").write(name + "\n")
    s = Session(play, home)

    # the button row is drawn with its hotkey underlined
    s.send(b"\x13one\r", wait=STEP)              # cursor -> one.txt
    s.send(F5, wait=STEP)                        # copy dialog
    scr = s.screen()
    check("manners: the copy dialog has its buttons",
          "OK" in scr and "Background" in scr and "Cancel" in scr, scr)
    check("manners: the hotkey is underlined",
          re.search(rb"\x1b\[[0-9;]*4[;m]", s.buf) is not None)
    # Alt+C presses Cancel from the destination field, without typing a c
    s.send(b"\x1bc", wait=STEP)
    # "Copy" is in the key bar whatever happens; the Background button
    # is only ever on the dialog
    check("manners: alt+letter pressed Cancel",
          "Background" not in s.screen(), s.screen())

    # ...and Alt+O accepts. Copy one.txt into a directory made for it.
    os.makedirs(os.path.join(play, "copied"))
    s.send(b"\x12", wait=STEP)                   # Ctrl+R so it is listed
    s.send(b"\x13one\r", wait=STEP)
    s.send(F5, wait=STEP)
    s.send(b"copied/", wait=STEP)                # appended to the offered path
    s.send(b"\x1bo", wait=STEP * 3)              # Alt+O = OK
    check("manners: alt+letter pressed OK",
          os.path.isfile(os.path.join(play, "copied", "one.txt")), s.screen())

    # a click in a list dialog puts the cursor on the row it landed on,
    # and a double-click is the Enter that would have followed
    s.send(b"\x1c", wait=STEP)                   # Ctrl+\ hotlist
    s.send(b"a", wait=STEP)
    s.send(b"\r", wait=STEP)                     # add this directory
    scr = s.screen().split("\n")
    row = next(i for i, line in enumerate(scr) if "play" in line and "Recent" not in line
               and i > 5)
    col = scr[row].index("play") + 1
    s.send(click(col, row + 1), wait=STEP)
    check("manners: a click selects a hotlist row", wait_for(s, "Directory hotlist"))
    s.send(click(col, row + 1), wait=STEP)       # the second half of a double-click
    check("manners: a double-click is Enter",
          "Directory hotlist" not in s.screen(), s.screen())
    s.quit()
    shutil.rmtree(root)


def test_usersyntax():
    """PLAN4 S8: the editor reads user syntax files - .sublime-syntax
    definitions in ~/.config/rcmd/syntax, which is what syntect speaks."""
    root, play, home = sandbox()
    syntax = os.path.join(home, ".config", "rcmd", "syntax")
    os.makedirs(syntax)
    open(os.path.join(syntax, "Widget.sublime-syntax"), "w").write(
        "%YAML 1.2\n---\n"
        "name: Widget Config\n"
        "file_extensions: [widget]\n"
        "scope: source.widget\n"
        "contexts:\n"
        "  main:\n"
        "    - match: '#.*$'\n"
        "      scope: comment.line.widget\n"
        "    - match: '\\b(on|off)\\b'\n"
        "      scope: keyword.control.widget\n"
    )
    open(os.path.join(play, "a.widget"), "w").write("# a comment\nflag on\n")
    s = Session(play, home)
    s.send(b"\x13a.widget\r", wait=STEP)      # quick search -> the file
    s.send(b"\x1b[14~", wait=STEP * 2)        # F4 edit
    # building the syntax set (defaults plus the user folder) is the
    # slowest thing that happens on a first F4, so wait for the screen
    check("usersyntax: the editor opened", wait_for(s, "a comment"), s.screen())
    check("usersyntax: nothing to complain about",
          "syntax:" not in s.screen(), s.screen())
    # the picker lists it, which is the proof it was loaded
    s.keys(b"\x1b[20~", b"\x1b[C" * 3, wait=STEP)   # F9 -> Options (editor menu)
    scr = s.screen()
    s.send(b"\x1b", wait=STEP)
    s.send(b"\x1b[21~", wait=STEP * 2)        # F10 out of the editor
    check("usersyntax: the editor menu opened", "Syntax" in scr or "General" in scr, scr)
    s.quit()

    # ...and a broken one is a warning rather than no highlighting at all
    open(os.path.join(syntax, "Broken.sublime-syntax"), "w").write("not: [valid\n")
    s = Session(play, home)
    s.send(b"\x13a.widget\r", wait=STEP)
    s.send(b"\x1b[14~", wait=STEP * 2)
    check("usersyntax: a broken file is reported, not fatal",
          wait_for(s, "syntax:") and "a comment" in s.screen(), s.screen())
    s.send(b"\x1b[21~", wait=STEP * 2)
    s.quit()
    shutil.rmtree(root)


def test_leansyntax():
    """Lean 4 is built in: a .lean file is coloured with no syntax files
    of the user's, with some (one set of everything then), and a .lean
    syntax of the user's own takes it over."""
    root, play, home = sandbox()
    open(os.path.join(play, "proof.lean"), "w").write(
        "/-- doc -/\ntheorem two : 1 + 1 = 2 := by\n  rfl -- by computation\n")

    def colours():
        s = Session(play, home)
        s.send(b"\x13proof\r", wait=STEP)     # quick search -> proof.lean
        mark = len(s.buf)
        s.send(F3, wait=STEP * 2)
        shown = wait_for(s, "by computation")
        coloured = b"[38;2;" in s.buf[mark:]
        s.send(b"q")
        s.quit()
        return shown, coloured

    shown, coloured = colours()
    check("leansyntax: the viewer shows the file", shown)
    check("leansyntax: built in, a .lean file is coloured", coloured)

    syntax = os.path.join(home, ".config", "rcmd", "syntax")
    os.makedirs(syntax)
    open(os.path.join(syntax, "Widget.sublime-syntax"), "w").write(
        "%YAML 1.2\n---\nname: Widget\nfile_extensions: [widget]\n"
        "scope: source.widget\ncontexts:\n  main: []\n")
    shown, coloured = colours()
    check("leansyntax: still coloured beside the user's syntaxes", shown and coloured)

    # a user's Lean that colours nothing proves theirs is the one used
    open(os.path.join(syntax, "MyLean.sublime-syntax"), "w").write(
        "%YAML 1.2\n---\nname: My Lean\nfile_extensions: [lean]\n"
        "scope: source.mylean\ncontexts:\n  main: []\n")
    shown, coloured = colours()
    check("leansyntax: the user's own .lean syntax wins", shown and not coloured)
    shutil.rmtree(root)


def test_dialogkeys():
    """PLAN4 S8: dialog fields remember what was typed into them
    (M-p / M-n), and [keys.dialog] rebinds OK / Cancel / next-field."""
    root, play, home = sandbox()
    cfgdir = os.path.join(home, ".config", "rcmd")
    os.makedirs(cfgdir)
    open(os.path.join(cfgdir, "config.toml"), "w").write(
        '[keys.dialog]\n'
        '"ctrl+j" = "ok"\n'
        '"ctrl+q" = "cancel"\n'
    )
    s = Session(play, home)

    # two directories made through F7, so the field has a history
    for name in ("alpha", "beta"):
        s.send(F7, wait=STEP)
        s.send(name.encode() + b"\r", wait=STEP * 2)
    check("dialogkeys: both were made",
          os.path.isdir(os.path.join(play, "alpha"))
          and os.path.isdir(os.path.join(play, "beta")))

    # M-p walks back through them, newest first
    s.send(F7, wait=STEP)
    s.send(b"zeta", wait=STEP)
    s.send(b"\x1bn", wait=STEP)
    check("dialogkeys: M-n with no walk leaves the field alone",
          wait_for(s, "zeta"), s.screen())
    s.send(b"\x1bp", wait=STEP)
    check("dialogkeys: M-p offers the last answer", wait_for(s, "beta"), s.screen())
    s.send(b"\x1bp", wait=STEP)
    check("dialogkeys: and the one before that", wait_for(s, "alpha"), s.screen())
    s.send(b"\x1bn", wait=STEP)
    check("dialogkeys: M-n walks forward again", wait_for(s, "beta"), s.screen())
    s.send(b"\x1bn", wait=STEP)
    check("dialogkeys: and past the newest, back to what was typed",
          wait_for(s, "zeta"), s.screen())
    s.send(b"\x1b", wait=STEP)                 # Esc closes without making it

    # the rebound keys: Ctrl+J accepts, Ctrl+Q cancels
    s.send(F7, wait=STEP)
    s.send(b"gamma", wait=STEP)
    s.send(b"\x0a", wait=STEP * 2)             # Ctrl+J = OK
    check("dialogkeys: [keys.dialog] ok accepted it",
          os.path.isdir(os.path.join(play, "gamma")), s.screen())
    s.send(F7, wait=STEP)
    s.send(b"delta", wait=STEP)
    s.send(b"\x11", wait=STEP * 2)             # Ctrl+Q = Cancel
    check("dialogkeys: [keys.dialog] cancel dropped it",
          not os.path.isdir(os.path.join(play, "delta")), s.screen())

    s.quit()
    st = open(os.path.join(home, ".local", "state", "rcmd", "state.toml")).read()
    check("dialogkeys: the field history is in the state file",
          "field_history" in st and "alpha" in st, st)
    shutil.rmtree(root)


def test_learnkeys():
    """PLAN4 S8: mc's Learn keys - which keys arrive, and what rcmd
    calls whatever was pressed."""
    root, play, home = sandbox()
    s = Session(play, home)
    s.keys(b"\x1b[20~", b"o", b"l", wait=STEP)       # F9 > Options > Learn keys
    scr = s.screen()
    check("learnkeys: the dialog opens",
          "Learn keys" in scr and "shift+tab" in scr, scr)
    check("learnkeys: nothing seen yet", "0/" in scr and "seen" in scr, scr)

    s.send(F5, wait=STEP)
    scr = s.screen()
    check("learnkeys: a key that arrived is ticked", "1/" in scr, scr)
    s.send(b"\x1b[1;5D", wait=STEP)                  # Ctrl+Left
    scr = s.screen()
    check("learnkeys: and it names what it saw", "ctrl+left" in scr, scr)
    check("learnkeys: the count follows", "2/" in scr, scr)

    # a key that is not on the list is still named - that is the point
    s.send(b"\x07", wait=STEP)                       # Ctrl+G
    check("learnkeys: an unlisted key is named too",
          wait_for(s, "rcmd sees: ctrl+g"), s.screen())

    s.send(b"\x1b", wait=STEP)
    check("learnkeys: Esc closes it", "Learn keys" not in s.screen(), s.screen())

    # F9 > Command > Edit config file - mc's "edit extension/menu file",
    # of which rcmd has one, and it writes a first one if there is none
    # (the harness wrote one before the start, for its subshell line)
    os.remove(os.path.join(home, ".config", "rcmd", "config.toml"))
    s.keys(b"\x1b[20~", b"\x1b[C" * 2, wait=STEP)
    s.send(b"g", wait=STEP * 2)
    check("learnkeys: the config opens in the editor",
          wait_for(s, "config.toml"), s.screen())
    check("learnkeys: ...and says when it takes effect",
          wait_for(s, "F2 saves and applies what changed"), s.screen())
    s.send(b"\x1b[21~", wait=STEP * 2)               # F10 out of the editor
    cfg = os.path.join(home, ".config", "rcmd", "config.toml")
    check("learnkeys: the config file was created",
          os.path.isfile(cfg))
    # ...with every setting in it to start from, and an example of each
    # list, all commented out
    text = open(cfg).read() if os.path.isfile(cfg) else ""
    check("learnkeys: the first config is a commented template",
          "every setting at its default" in text and "# sort_key = " in text
          and "# [[sort_group]]" in text and "# [keys]" in text, text[:300])
    s.quit()
    shutil.rmtree(root)


def test_usermenu():
    """PLAN4 S8: the user menu gains mc's conditions, submenus, and the
    per-directory .mc.menu."""
    root, play, home = sandbox()
    cfgdir = os.path.join(home, ".config", "rcmd")
    os.makedirs(cfgdir)
    open(os.path.join(cfgdir, "config.toml"), "w").write(
        '[[commands]]\n'
        'name = "for tarballs only"\n'
        'run = "echo %f > tar.out"\n'
        'when = "f *.tar.gz"\n'
        '\n'
        '[[commands]]\n'
        'name = "for anything"\n'
        'run = "echo any > any.out"\n'
        '\n'
        '[[commands]]\n'
        'name = "Tools"\n'
        'entries = [\n'
        '  { name = "inner one", run = "echo inner > inner.out" },\n'
        ']\n'
    )
    open(os.path.join(play, "a.tar.gz"), "w").write("x\n")
    open(os.path.join(play, "b.txt"), "w").write("x\n")
    s = Session(play, home)

    # on a .txt the tarball entry is not offered...
    s.send(b"\x13b.txt\r", wait=STEP)            # quick search -> b.txt
    s.send(b"\x1b[12~", wait=STEP)               # F2
    scr = s.screen()
    check("usermenu: a condition that does not hold hides the entry",
          "for anything" in scr and "for tarballs only" not in scr, scr)
    check("usermenu: a submenu says how many are in it",
          "Tools" in scr and "entries..." in scr, scr)

    # ...and on the tarball it is
    s.send(b"\x1b", wait=STEP)
    s.send(b"\x13a.tar\r", wait=STEP)            # quick search -> a.tar.gz
    s.send(b"\x1b[12~", wait=STEP)
    check("usermenu: a condition that holds shows it",
          wait_for(s, "for tarballs only"), s.screen())

    # a submenu is walked into and back out of
    s.send(END, wait=STEP)                       # -> Tools
    s.send(b"\r", wait=STEP)
    scr = s.screen()
    check("usermenu: the submenu opens", "inner one" in scr and "Tools" in scr, scr)
    s.send(b"\x1b[D", wait=STEP)                 # Left goes back
    check("usermenu: and closes again", wait_for(s, "for anything"), s.screen())
    s.send(END, wait=STEP)
    s.send(b"\r", wait=STEP)
    s.send(b"\r", wait=STEP * 3)                 # run the inner entry
    if not SUBSHELL:
        s.send(b"\r", wait=STEP * 2)
    check("usermenu: the submenu entry ran",
          os.path.isfile(os.path.join(play, "inner.out")))

    # a .mc.menu in the directory is read, in mc's own format
    open(os.path.join(play, ".mc.menu"), "w").write(
        "shell_patterns=0\n"
        "+ f \\.tar\\.gz$\n"
        "l       local tar entry\n"
        "        echo local > local.out\n"
    )
    s.send(b"\x12", wait=STEP)                   # Ctrl+R so the file is listed
    s.send(b"\x13a.tar\r", wait=STEP)            # quick search -> a.tar.gz
    s.send(b"\x1b[12~", wait=STEP)
    scr = s.screen()
    check("usermenu: .mc.menu entries come first",
          "local tar entry" in scr and ".mc.menu" in scr, scr)
    s.send(b"\r", wait=STEP * 3)
    if not SUBSHELL:
        s.send(b"\r", wait=STEP * 2)
    check("usermenu: the local entry ran",
          os.path.isfile(os.path.join(play, "local.out")))
    s.quit()
    shutil.rmtree(root)


def test_hotlist():
    """PLAN4 S8: mc's hotlist - groups to walk into, a label prompt, a
    rename, a reorder and a move between groups."""
    root, play, home = sandbox()
    for name in ("one", "two"):
        os.makedirs(os.path.join(play, name))
    s = Session(play, home)

    def hotlist():
        s.send(b"\x1c", wait=STEP)           # Ctrl+\

    # add two directories, each with a label of its own
    for name in ("one", "two"):
        s.keys(HOME_K, wait=STEP)
        for _ in range(1 + ["one", "two"].index(name)):
            s.send(DOWN)
        s.send(b"\r", wait=STEP)             # enter it
        hotlist()
        s.send(b"a", wait=STEP)
        check(f"hotlist: the label prompt offers a name ({name})",
              wait_until(s, lambda: name in s.screen()), s.screen())
        s.send(BACKSPACE * 20 + b"dir-" + name.encode() + b"\r", wait=STEP)
        s.send(b"\x1b", wait=STEP)           # close the hotlist
        s.send(b"\x1b[A", wait=STEP)         # up a directory... via Alt+Up? no:
        s.keys(HOME_K, b"\r", wait=STEP)     # ".." back to play

    hotlist()
    scr = s.screen()
    check("hotlist: both labels are there",
          "dir-one" in scr and "dir-two" in scr, scr)

    # a group, and a move into it
    s.send(b"g", wait=STEP)
    check("hotlist: the group prompt asks for a name", wait_for(s, "New group"), s.screen())
    s.send(b"Places\r", wait=STEP)
    check("hotlist: the group is listed", wait_for(s, "Places"), s.screen())

    s.send(HOME_K, wait=STEP)                # -> dir-one
    s.send(b"m", wait=STEP)                  # pick it up
    check("hotlist: picking one up says so",
          wait_until(s, lambda: 'moving "dir-one"' in s.screen()), s.screen())
    # it stays in its row until it is put down: dir-one, dir-two, then
    # the group, then rcmd's own recent directories - so two Downs
    s.send(DOWN * 2, wait=STEP)
    s.send(b"\r", wait=STEP)                 # walk into the group
    check("hotlist: the title says where we are", wait_for(s, "Places"), s.screen())
    s.send(b"m", wait=STEP)                  # put it down here
    check("hotlist: it landed in the group", wait_for(s, "dir-one"), s.screen())

    # rename it, then go back up
    s.send(HOME_K, wait=STEP)
    s.send(DOWN, wait=STEP)                  # past ".." to the entry
    s.send(b"e", wait=STEP)
    check("hotlist: rename offers the old name", wait_for(s, "dir-one"), s.screen())
    s.send(BACKSPACE * 20 + b"renamed\r", wait=STEP)
    check("hotlist: renamed", wait_for(s, "renamed"), s.screen())
    s.send(HOME_K, wait=STEP)
    s.send(b"\r", wait=STEP)                 # ".." goes back up
    check("hotlist: back at the top", wait_for(s, "dir-two"), s.screen())
    s.send(b"\x1b", wait=STEP)
    s.quit()

    # and all of it survived into the state file, groups and all
    st = open(os.path.join(home, ".local", "state", "rcmd", "state.toml")).read()
    check("hotlist: the tree is in the state file",
          "Places" in st and "renamed" in st and "dir-two" in st, st)
    shutil.rmtree(root)


def test_hotlist_move_then_esc_keeps_the_entry():
    """m picks a hotlist entry up and only m puts it down: Esc leaves
    it where it was, and so does closing the hotlist - which used to
    lose it, already saved without it (PLAN11 D1.10)."""
    root, play, home = sandbox()
    statedir = os.path.join(home, ".local", "state", "rcmd")
    os.makedirs(statedir)
    open(os.path.join(statedir, "state.toml"), "w").write(
        '[[hotlist]]\nlabel = "keep-me"\npath = "/tmp"\n\n'
        '[[hotlist]]\nlabel = "Places"\n')
    s = Session(play, home)
    s.send(b"\x1c", wait=STEP)                # Ctrl+\\
    check("hotlist move: the hotlist is open", wait_for(s, "keep-me"), s.screen())
    s.keys(HOME_K, b"m", wait=STEP)
    check("hotlist move: m picks it up",
          wait_for(s, 'moving "keep-me"') and "keep-me" in s.screen(), s.screen())
    s.send(b"\x1b", wait=STEP)
    check("hotlist move: Esc leaves it, the hotlist still open",
          wait_until(s, lambda: "moving" not in s.screen()) and "keep-me" in s.screen(),
          s.screen())
    # picked up again, and the hotlist closed with it in hand: Enter
    # on a row goes there and closes it
    s.keys(HOME_K, b"m", wait=STEP)
    wait_for(s, 'moving "keep-me"')
    s.send(b"\r", wait=STEP)
    wait_until(s, lambda: "Places" not in s.screen())
    s.send(b"\x1c", wait=STEP)
    check("hotlist move: closed half way, it is still there",
          wait_for(s, "keep-me"), s.screen())
    s.send(b"\x1b", wait=STEP)
    s.quit()
    st = open(os.path.join(statedir, "state.toml")).read()
    check("hotlist move: and in the state file", "keep-me" in st, st)
    shutil.rmtree(root)

def test_macros():
    """PLAN4 S8: mc's full macro set - %s/%S, %u/%U spending the marks,
    %q from the clipboard file, and %{question} asking first."""
    root, play, home = sandbox()
    cfgdir = os.path.join(home, ".config", "rcmd")
    os.makedirs(cfgdir)
    open(os.path.join(cfgdir, "config.toml"), "w").write(
        '[[commands]]\n'
        'name = "record selected"\n'
        'run = "echo %s > sel.out"\n'
        '\n'
        '[[commands]]\n'
        'name = "spend the marks"\n'
        'run = "echo %u > used.out"\n'
        '\n'
        '[[commands]]\n'
        'name = "paste the clipboard"\n'
        'run = "echo %q > clip.out"\n'
        '\n'
        '[[commands]]\n'
        'name = "ask first"\n'
        'run = "echo %{Say what} > asked.out"\n'
    )
    clip = os.path.join(home, ".cache", "mc", "mcedit")
    os.makedirs(clip)
    open(os.path.join(clip, "mcedit.clip"), "w").write("from-the-clip")
    for name in ("a.txt", "b.txt"):
        open(os.path.join(play, name), "w").write(name + "\n")

    def run_menu(row):
        """F2, walk to a row, run it, and wait out the pause."""
        s.send(b"\x1b[12~", wait=STEP)
        for _ in range(row):
            s.send(DOWN)
        s.send(b"\r", wait=STEP * 3)
        if not SUBSHELL:
            s.send(b"\r", wait=STEP * 2)

    s = Session(play, home)
    # mark both files, then %s hands over the marked ones
    s.keys(HOME_K + DOWN + INSERT + INSERT, wait=STEP)
    run_menu(0)
    sel = os.path.join(play, "sel.out")
    check("macros: %s is the marked files",
          os.path.isfile(sel) and open(sel).read().split() == ["a.txt", "b.txt"],
          os.path.isfile(sel) and open(sel).read())

    # %u hands them over and spends them...
    run_menu(1)
    used = os.path.join(play, "used.out")
    check("macros: %u hands the marks over",
          os.path.isfile(used) and open(used).read().split() == ["a.txt", "b.txt"],
          os.path.isfile(used) and open(used).read())
    # ...so %s now finds none and falls back to the cursor file
    s.keys(HOME_K + DOWN, wait=STEP)          # cursor -> a.txt
    run_menu(0)
    check("macros: the marks were spent, so %s is the cursor file",
          open(sel).read().strip() == "a.txt", open(sel).read())

    # %q is the clipboard file mcedit shares
    run_menu(2)
    clipout = os.path.join(play, "clip.out")
    check("macros: %q reads the clipboard file",
          os.path.isfile(clipout) and open(clipout).read().strip() == "from-the-clip",
          os.path.isfile(clipout) and open(clipout).read())

    # %{question} asks before anything runs
    s.send(b"\x1b[12~", wait=STEP)
    for _ in range(3):
        s.send(DOWN)
    s.send(b"\r", wait=STEP)
    check("macros: %{...} asks", wait_for(s, "Say what"), s.screen())
    s.send(b"answered\r", wait=STEP * 3)
    if not SUBSHELL:
        s.send(b"\r", wait=STEP * 2)
    asked = os.path.join(play, "asked.out")
    check("macros: the answer went into the command",
          os.path.isfile(asked) and open(asked).read().strip() == "answered",
          os.path.isfile(asked) and open(asked).read())
    s.quit()
    shutil.rmtree(root)


def test_lynxarchive():
    """PLAN11 D7.8: lynx-like Right enters directories only, as mc's
    does - an archive is left to Enter."""
    import tarfile

    root, play, home = sandbox()
    os.makedirs(os.path.join(play, "docs"))
    inside = os.path.join(root, "inside.txt")
    open(inside, "w").write("inside\n")
    with tarfile.open(os.path.join(play, "pack.tar.gz"), "w:gz") as tar:
        tar.add(inside, arcname="inside.txt")
    cfg = os.path.join(home, ".config", "rcmd", "config.toml")
    os.makedirs(os.path.dirname(cfg), exist_ok=True)
    open(cfg, "w").write("lynx = true\n")
    s = Session(play, home)
    s.send(b"\x13pack", wait=STEP)
    s.send(b"\x1b", wait=STEP)
    check("lynxarchive: the cursor is on it", cursor_is(s, "pack.tar.gz"), s.screen())
    s.send(b"\x1b[C", wait=STEP * 2)            # Right
    check("lynxarchive: Right stays out of an archive",
          "inside.txt" not in s.screen() and cursor_is(s, "pack.tar.gz"), s.screen())
    s.send(b"\r")
    check("lynxarchive: Enter goes in", wait_for(s, "inside.txt"), s.screen())
    s.send(b"\x1b[D", wait=STEP * 2)            # Left, out of the archive
    check("lynxarchive: Left comes out on it",
          wait_until(s, lambda: cursor_is(s, "pack.tar.gz")), s.screen())
    s.send(b"\x13docs", wait=STEP)
    s.send(b"\x1b", wait=STEP)
    s.send(b"\x1b[C")
    check("lynxarchive: Right enters a directory",
          wait_until(s, lambda: "/docs" in s.screen().split("\n")[0][:60]), s.screen())
    s.quit()
    shutil.rmtree(root)


def test_quicksearch():
    """PLAN4 S8: mc's quick search - a field of its own, matching
    from the start of the name as mc's does (PLAN11 D7.7), with
    wildcards, and keeping what was typed when nothing matches;
    quick_search_anywhere = true matches anywhere in the name."""
    root, play, home = sandbox()
    for name in ("alpha.txt", "beta.log", "gamma.txt", "note-beta.md"):
        open(os.path.join(play, name), "w").write(name + "\n")
    s = Session(play, home)

    s.send(b"\x13", wait=STEP)                  # Ctrl+S opens the field
    check("quicksearch: the field opens", wait_for(s, "Search:"), s.screen())

    # from the start of the name: "beta" reaches beta.log...
    s.send(b"beta", wait=STEP)
    check("quicksearch: matched by prefix", cursor_is(s, "beta.log"), s.screen())
    check("quicksearch: the field shows what was typed",
          wait_for(s, "Search: beta"), s.screen())
    # ...and Ctrl+S again does not take note-beta.md, which only has
    # it in the middle
    s.send(b"\x13", wait=STEP)
    check("quicksearch: a name with it in the middle is not a match",
          cursor_is(s, "beta.log"), s.screen())
    s.send(b"\x1b", wait=STEP)
    s.send(HOME_K, wait=STEP)                   # off beta.log: a miss stays put
    s.send(b"\x13", wait=STEP)
    s.send(b"eta", wait=STEP)
    check("quicksearch: the middle of a name is a miss",
          not cursor_is(s, "beta.log") and not cursor_is(s, "note-beta.md"), s.screen())
    s.send(b"\x1b", wait=STEP)
    s.send(b"\x13", wait=STEP)
    s.send(b"beta", wait=STEP)

    # a character that matches nothing is kept, and says so
    s.send(b"zz", wait=STEP)
    check("quicksearch: a miss keeps the characters",
          wait_for(s, "Search: betazz"), s.screen())
    s.send(BACKSPACE + BACKSPACE, wait=STEP)
    check("quicksearch: backspace takes them back",
          wait_for(s, "Search: beta"), s.screen())
    s.send(b"\x1b", wait=STEP)                  # Esc closes

    # a wildcard switches to glob matching
    s.send(b"\x13", wait=STEP)
    s.send(b"*.log", wait=STEP)
    check("quicksearch: a wildcard globs", cursor_is(s, "beta.log"), s.screen())
    s.send(b"\r", wait=STEP)
    check("quicksearch: Enter closes the field", "Search:" not in s.screen(), s.screen())

    # case folds, unless the search says otherwise
    s.send(b"\x13", wait=STEP)
    s.send(b"GAMMA", wait=STEP)
    check("quicksearch: a capital means it", wait_for(s, "Search: GAMMA"), s.screen())
    check("quicksearch: ...and does not match the lowercase name",
          not cursor_is(s, "gamma.txt"), s.screen())
    s.send(b"\x1b", wait=STEP)

    # F9 > Options turns quick_search_anywhere on, into the state file
    s.keys(b"\x1b[20~", b"o", b"p", wait=STEP)
    label = "Quick search anywhere in the name"
    check("quicksearch: the option is in the form", wait_for(s, label), s.screen())
    for _ in range(option_downs(s.screen(), label)):
        s.send(DOWN)
    s.send(b" ")
    check("quicksearch: the option checks", wait_for(s, "[x] " + label), s.screen())
    s.send(b"\r")
    state_path = os.path.join(home, ".local", "state", "rcmd", "state.toml")
    check("quicksearch: the option is saved",
          wait_until(s, lambda: os.path.isfile(state_path)
                     and "quick_search_anywhere = true" in open(state_path).read()))
    s.quit()

    # ...and a new session has it: a substring, not a prefix
    s = Session(play, home)
    s.send(b"\x13", wait=STEP)
    s.send(b"eta", wait=STEP)
    check("quicksearch: anywhere matches the middle of a name",
          cursor_is(s, "beta.log"), s.screen())
    s.send(b"\x13", wait=STEP)
    check("quicksearch: anywhere steps to the next match",
          cursor_is(s, "note-beta.md"), s.screen())
    s.send(b"\x1b", wait=STEP)
    s.quit()
    shutil.rmtree(root)


def test_skins():
    """PLAN4 S7: skins - a theme that is a file, rcmd's own TOML or an
    mc skin read where mc keeps it, and the Appearance list."""
    root, play, home = sandbox()
    themes = os.path.join(home, ".config", "rcmd", "themes")
    os.makedirs(themes)
    open(os.path.join(themes, "midnight.toml"), "w").write(
        'base = "dark"\ndir_fg = "brightmagenta"\nheader_fg = "#ffcc00"\n')
    open(os.path.join(themes, "typo.toml"), "w").write(
        'dir_fg = "chartreuse"\nno_such_field = "red"\n')
    skins = os.path.join(home, ".local", "share", "mc", "skins")
    os.makedirs(skins)
    open(os.path.join(skins, "sand.ini"), "w").write(
        "[skin]\ndescription=Sand\n\n[Lines]\nhoriz=-\n\n"
        "[core]\n_default_=black;brown\nselected=white;blue\nmarked=yellow;\n\n"
        "[filehighlight]\ndirectory=color33;\nexecutable=rgb050;\n\n"
        "[buttonbar]\nbutton=black;cyan\nhotkey=white;cyan\n")

    s = Session(play, home, args=("-S", "midnight", play))
    scr = s.screen()
    check("skins: a TOML theme loads", "Modify time" in scr and "theme" not in scr, scr)
    s.quit()

    s = Session(play, home, args=("-S", "sand", play))
    scr = s.screen()
    check("skins: an mc skin loads where mc keeps it",
          "Modify time" in scr and "theme" not in scr, scr)
    s.quit()

    s = Session(play, home, args=("-S", "typo", play))
    scr = s.screen()
    check("skins: a colour typo is a warning, not a refusal",
          "Modify time" in scr and "chartreuse" in scr and "no_such_field" in scr, scr)
    s.quit()

    s = Session(play, home, args=("-S", "nosuch", play))
    check("skins: an unknown name says so", wait_for(s, "unknown theme 'nosuch'"))
    s.quit()

    # F9 > Options > Appearance lists what is installed and picks one.
    # What that list holds depends on the machine (mc's own skins are
    # read where they lie), so the checks stay on the three built in.
    s = Session(play, home)
    s.keys(b"\x1b[20~", b"o", b"a", wait=STEP)
    scr = s.screen()
    check("skins: the Appearance list opens",
          "Appearance" in scr and "mc" in scr and "dark" in scr and "bw" in scr, scr)
    s.send(HOME_K, wait=STEP)                # -> mc, the first row
    s.send(DOWN, wait=STEP)                  # -> dark
    s.send(b"\r", wait=STEP)
    check("skins: picking one says so", wait_for(s, "theme: dark"), s.screen())
    s.quit()
    statepath = os.path.join(home, ".local", "state", "rcmd", "state.toml")
    check("skins: the choice outlives the session",
          'theme = "dark"' in open(statepath).read(), open(statepath).read())
    shutil.rmtree(root)


def test_wrapper():
    """PLAN4 S7: the shipped wrappers - the shell follows rcmd's last
    directory out, which is the one thing rcmd cannot do for itself."""
    # rc.sh in zsh, where `status` is read-only, never cd'd, and in
    # bash it left `status` behind (PLAN11 D2.13)
    posix = ". %s; rc; printf '\\nLANDED:%%s\\n' \"$PWD\""
    for shell, script, run in (
        ("/bin/sh", "contrib/rc.sh", posix),
        ("bash", "contrib/rc.sh", posix + "; printf 'LEAK:%%s\\n' \"${status-none}\""),
        ("zsh", "contrib/rc.sh", posix),
        ("fish", "contrib/rc.fish", "source %s; rc; printf '\\nLANDED:%%s\\n' $PWD"),
    ):
        path = shutil.which(shell) or (shell if os.path.exists(shell) else None)
        if not path:
            print(f"SKIP wrapper: {shell} not installed")
            continue
        root, play, home = sandbox()
        os.makedirs(os.path.join(play, "sub"))
        command = run % os.path.join(REPO, script)
        s = Session(play, home, exec_argv=[path, "-c", command])
        check(f"wrapper ({shell}): rcmd started", wait_for(s, "Modify time"))
        s.send(DOWN, wait=STEP)               # -> sub
        s.send(b"\r", wait=STEP)              # enter it
        s.send(b"\x1b[21~", wait=STEP * 2)    # F10
        want = "LANDED:" + os.path.join(play, "sub")
        landed = wait_until(s, lambda: want in s.buf.decode("utf-8", "replace"))
        text = s.buf.decode("utf-8", "replace")
        check(f"wrapper ({shell}): the shell followed rcmd", landed, text[-400:])
        if "LEAK:" in run:
            check(f"wrapper ({shell}): nothing left behind",
                  wait_for(s, "LEAK:none"), text[-200:])
        try:
            os.waitpid(s.pid, 0)
        except ChildProcessError:
            pass
        os.close(s.fd)
        shutil.rmtree(root)


def test_subshell():
    """R1 per-shell scenarios: forced subshell=true in every suite mode."""
    shells = ["/bin/sh"]
    for name in ("bash", "zsh", "fish"):
        path = shutil.which(name)
        if path:
            shells.append(path)
        else:
            print(f"SKIP subshell {name}: not installed")
    for shell in shells:
        name = os.path.basename(shell)
        root, play, home = sandbox()
        os.makedirs(os.path.join(play, "followme"))
        os.makedirs(os.path.join(play, "back\\"))
        os.makedirs(os.path.join(play, "nl\nx"))
        if name == "fish":
            # pre-create so first-run completion generation is skipped
            os.makedirs(os.path.join(home, ".local/share/fish/generated_completions"))
        if name == "zsh":
            # CI runners have group-writable zsh dirs; Ubuntu's global
            # compinit then blocks on an interactive security prompt
            open(os.path.join(home, ".zshenv"), "w").write("skip_global_compinit=1\n")
        status_file = os.path.join(root, "status")
        if name == "bash":
            # a prompt of the user's own that shows the last status, as
            # starship and liquidprompt do (PLAN11 D2.3)
            open(os.path.join(home, ".bashrc"), "w").write(
                "PROMPT_COMMAND='echo \"rc=$?\" >> %s'\n" % status_file)
        s = Session(play, home, shell=shell, subshell=True)

        # a typed command runs in the subshell, panels come right back
        # ('' splits the marker so the echoed command line can't match;
        # rcmd waits out slow shell startups - compinit and the like)
        mark = len(s.buf)
        s.send(b"echo AA''BB\r")
        check(
            f"subshell {name}: typed command ran",
            wait_buf(s, b"AABB", start=mark),
            detail=repr(s.buf[-400:]),
        )
        check(
            f"subshell {name}: auto-returned to panels",
            at_panels(s, mark),
        )

        if name == "bash":
            mark = len(s.buf)
            s.send(b"false\r")
            check(f"subshell {name}: the user's prompt sees the command's status",
                  wait_until(s, lambda: os.path.exists(status_file)
                             and open(status_file).read().splitlines()[-1:] == ["rc=1"]),
                  open(status_file).read() if os.path.exists(status_file) else "")
            check(f"subshell {name}: back at the panels after false", at_panels(s, mark))

        # Ctrl+O into the shell, cd there, Ctrl+O back: the panel
        # follows. settle=0 waits the whole time on these: handing the
        # terminal to another process is not a redraw, and the pause
        # while it happens is not the end of it.
        s.send(b"\x0f", wait=STEP * 2, settle=0)
        s.send(b"cd followme\r", wait=STEP * 2, settle=0)
        mark = len(s.buf)
        s.send(b"\x0f", wait=STEP, settle=0)
        check(f"subshell {name}: back at the panels", at_panels(s, mark))
        check(
            f"subshell {name}: panel follows the shell cwd",
            wait_for(s, play + "/followme", timeout=10),
        )

        # a panel cd syncs back into the shell before the next command
        s.send(b"cd ..\r", wait=STEP * 2)
        mark = len(s.buf)
        s.send(b"echo P''WD=$PWD\r")
        check(
            f"subshell {name}: shell follows the panel cwd",
            wait_buf(s, b"PWD=" + play.encode(), start=mark),
        )

        # a name ending in a backslash: fish read POSIX quoting's 'back\'
        # as an unclosed quote, and the injected cd left it waiting for
        # more (PLAN11 D2.11)
        check(f"subshell {name}: at the panels before back\\", ensure_panels(s))
        s.send(b"cd back\\\r", wait=STEP * 2)
        mark = len(s.buf)
        s.send(b"touch m''arker\r")
        marker = os.path.join(play, "back\\", "marker")
        check(f"subshell {name}: a command runs in a directory named back\\",
              wait_until(s, lambda: os.path.exists(marker)), (os.listdir(play), s.screen()[-600:]))
        check(f"subshell {name}: back at the panels from back\\", at_panels(s, mark))
        s.send(b"cd ..\r", wait=STEP * 2)

        # a word half-typed on the Ctrl+O screen, the cursor moved back
        # before it: ^U alone kept it, and it was appended to the next
        # command (PLAN11 D2.5). Plain sh has no line editor to move in.
        if name != "sh":
            s.send(b"\x0f", wait=STEP * 2, settle=0)
            s.send(b"XYZ\x1b[D\x1b[D\x1b[D", wait=STEP, settle=0)
            mark = len(s.buf)
            s.send(b"\x0f", wait=STEP, settle=0)
            check(f"subshell {name}: back at the panels with XYZ typed", at_panels(s, mark))
            s.send(b"touch h''alf\r")
            check(f"subshell {name}: the half-typed word is cleared",
                  wait_until(s, lambda: os.path.exists(os.path.join(play, "half")))
                  and not os.path.exists(os.path.join(play, "halfXYZ")), os.listdir(play))
            check(f"subshell {name}: back at the panels after half", ensure_panels(s))

        # a directory with a newline in its name: the hook's message
        # ended at the newline, so it came back as two and the panel
        # stayed where it was (PLAN11 D2.16)
        if name != "sh":
            into = {"fish": b"cd (printf 'nl\\nx' | string collect)\r"}.get(
                name, b"cd \"$(printf 'nl\\nx')\"\r")
            s.send(b"\x0f", wait=STEP * 2, settle=0)
            s.send(into, wait=STEP * 2, settle=0)
            mark = len(s.buf)
            s.send(b"\x0f", wait=STEP, settle=0)
            check(f"subshell {name}: back at the panels from nl\\nx", at_panels(s, mark))
            s.send(F7, wait=STEP)
            s.send(b"here\r", wait=STEP * 2)
            check(f"subshell {name}: the panel followed into nl\\nx",
                  wait_until(s, lambda: os.path.isdir(os.path.join(play, "nl\nx", "here"))),
                  sorted(os.listdir(play)))
            s.send(b"cd ..\r", wait=STEP * 2)

        # a program started at the shell's own prompt is not the shell:
        # a command typed at the panels is not typed into it (PLAN11
        # D1.6), and goes in once the program is gone
        caught = os.path.join(play, "caught")
        s.send(b"\x0f", wait=STEP * 2, settle=0)
        s.send(f"cat > {caught}\r".encode(), wait=STEP * 2, settle=0)
        mark = len(s.buf)
        s.send(b"\x0f", wait=STEP, settle=0)
        check(f"subshell {name}: back at the panels over cat", at_panels(s, mark))
        s.send(b"touch t''yped\r", wait=STEP * 2)
        check(f"subshell {name}: a busy shell says so",
              wait_for(s, "already running a command"), s.screen())
        typed = os.path.join(play, "typed")
        check(f"subshell {name}: the command did not go into cat",
              not os.path.exists(typed)
              and not (os.path.exists(caught) and "typed" in open(caught).read()),
              open(caught).read() if os.path.exists(caught) else "")
        s.send(b"\x0f", wait=STEP * 2, settle=0)
        s.send(b"\x04", wait=STEP * 2, settle=0)   # ^D: cat ends
        check(f"subshell {name}: back at the panels after cat", ensure_panels(s))
        s.send(b"\x15touch t''yped\r", wait=STEP * 2)
        check(f"subshell {name}: the command runs once cat is gone",
              wait_until(s, lambda: os.path.exists(typed)), s.screen())

        # C-g's one line per file was typed in whole: the session ended
        # at the first prompt, the rest ran unseen (PLAN11 D2.4)
        for f in ("p1", "p2"):
            open(os.path.join(play, f), "w").write("x\n")
        s.send(b"\x12", wait=STEP)                  # C-r: list them
        for f in (b"p1", b"p2"):
            s.send(b"\x13" + f + b"\r", wait=STEP)
            s.send(INSERT, wait=STEP)
        s.send(b"\x07", wait=STEP)                  # C-g
        wait_for(s, "Apply to each")
        mark = len(s.buf)
        s.send(b"sleep 1; touch %f.done\r")
        check(f"subshell {name}: back at the panels after the C-g script", at_panels(s, mark))
        # (a plain sh has no prompt hook: it reads as ready when it is
        # quiet and holds its terminal, which it can between two lines)
        if name != "sh":
            check(f"subshell {name}: every line ran before the panels came back",
                  all(os.path.exists(os.path.join(play, f + ".done")) for f in ("p1", "p2")),
                  sorted(os.listdir(play)))
        check(f"subshell {name}: at the panels after C-g", ensure_panels(s))

        # a program left running behind Ctrl+O went with rcmd at quit,
        # unasked; quit asks now, as mc does (PLAN11 D2.7)
        s.send(b"\x0f", wait=STEP * 2, settle=0)
        s.send(b"sleep 60\r", wait=STEP * 2, settle=0)
        mark = len(s.buf)
        s.send(b"\x0f", wait=STEP, settle=0)
        check(f"subshell {name}: back at the panels over sleep", at_panels(s, mark))
        s.send(F10, wait=STEP)
        asked = wait_for(s, "still active")
        check(f"subshell {name}: quit asks while the shell is busy", asked, s.screen())
        if not asked:                           # it quit: nothing left to drive
            s.quit()
            shutil.rmtree(root, ignore_errors=True)
            continue
        s.send(b"n", wait=STEP)
        s.send(b"\x0f", wait=STEP * 2, settle=0)
        s.send(b"\x03", wait=STEP * 2, settle=0)  # ^C: sleep ends
        check(f"subshell {name}: back at the panels after sleep", ensure_panels(s))

        # exit respawns the shell (with a note on the output screen)
        s.send(b"\x0f", wait=STEP * 2, settle=0)
        mark = len(s.buf)
        s.send(b"exit\r", settle=0)
        check(f"subshell {name}: exit respawns", wait_buf(s, b"respawned", start=mark))
        # the panels have to be up before F10 goes out, or the shell
        # gets it and there is nobody left to quit
        check(f"subshell {name}: back at the panels to quit", ensure_panels(s))
        s.quit()
        shutil.rmtree(root, ignore_errors=True)


TESTS = [
        test_smoke,
        test_fileops,
        test_cmdline,
        test_viewer,
        test_viewsearch,
        test_viewgoto,
        test_viewhex,
        test_viewfiles,
        test_hexedit,
        test_archive,
        test_cmdarchive,
        test_cpio,
        test_deb,
        test_rpm,
        test_iso,
        test_hostilearchives,
        test_patch,
        test_mbox,
        test_vfslist,
        test_archive_write,
        test_pack,
        test_pack_failed_finish_keeps_the_archive,
        test_extract,
        test_undo,
        test_palette,
        test_gitactions,
        test_gutter,
        test_findcase,
        test_findarchives,
        test_clickconfirm,
        test_calc,
        test_scrollbar,
        test_flatview,
        test_diskusage,
        test_nestedarchive,
        test_duplicates,
        test_sortgroups,
        test_sortgroupdialog,
        test_reloadconfig,
        test_disks,
        test_contextmenus,
        test_briefcolumns,
        test_processes,
        test_editdrag,
        test_uservfs,
        test_kittykeys,
        test_trash,
        test_sync,
        test_syncdeep,
        test_bulkundo,
        test_rclone,
        test_shortcutsandfiles,
        test_checksums,
        test_wipeapply,
        test_panelconveniences,
        test_remote,
        test_protocol,
        test_filtersets,
        test_selectsize,
        test_visits,
        test_restore_other_dir,
        test_termination_saves_the_session,
        test_ftp,
        test_ftp_failed_transfer_keeps_the_source,
        test_connections,
        test_find,
        test_compare,
        test_watch,
        test_watchshared,
        test_specialfiles,
        test_specialopen,
        test_preservesetuid,
        test_insertname,
        test_dirsize,
        test_history,
        test_quickview,
        test_mouse,
        test_sortclick,
        test_mcdepth,
        test_escmeta,
        test_aliases,
        test_bulk_rename,
        test_jobs,
        test_cxops,
        test_extensibility,
        test_runexecutable,
        test_brief,
        test_layout,
        test_tree,
        test_userformat,
        test_highlight,
        test_panelmenus,
        test_f9_opens_the_active_panels_menu,
        test_sort_order_dialog,
        test_brief_columns_have_a_line,
        test_plain_copy_keeps_the_mode,
        test_long_names_keep_their_end,
        test_title_carries_no_escapes,
        test_commands_refused_off_this_machine,
        test_f10_in_a_focused_pane_asks,
        test_quit_uploads_a_remote_edit,
        test_long_name_copies,
        test_archive_rewrite_keeps_mode,
        test_move_across_keeps_hard_links,
        test_extract_replaces_a_symlink,
        test_backup_replaces_a_planted_link,
        test_shell_given_up,
        test_raw_mode_left_behind,
        test_slow_cd_waits,
        test_overwrite,
        test_copyform,
        test_copysafety,
        test_queue,
        test_masks,
        test_chmod,
        test_chown,
        test_confirmations,
        test_links,
        test_recursive_attrs,
        test_mcimport,
        test_keycontexts,
        test_options,
        test_keysbatch,
        test_configstate,
    test_brokenstate,
        test_git,
        test_editor,
        test_editmenu,
        test_editkeys,
        test_editanchors,
        test_editlossy,
        test_screens,
        test_charset,
        test_panelcharset,
        test_selectdialog,
        test_finddialog,
        test_fields,
        test_findhits,
        test_firstrun,
        test_leftovers,
        test_helppages,
        test_findwindow,
        test_panelize,
        test_diff,
        test_diffmerge,
        test_cli,
        test_dialogmanners,
        test_usersyntax,
        test_leansyntax,
        test_dialogkeys,
        test_learnkeys,
        test_usermenu,
        test_hotlist,
        test_hotlist_move_then_esc_keeps_the_entry,
        test_macros,
        test_lynxarchive,
        test_quicksearch,
        test_skins,
        test_wrapper,
        test_subshell,
        test_sftp,
        test_fish,
        test_shellpanel,
        test_sftp_proxy,
        test_sudo,
        test_sftp_auth,
        test_scale,
]


def run_one(test):
    """One test in this process. A test that raises is a failure of
    its own, and the suite goes on to the next."""
    started = time.time()
    try:
        test()
    except Exception:  # noqa: BLE001 - report and continue
        import traceback
        traceback.print_exc(file=sys.stdout)
        check(f"{test.__name__}: ran to the end", False, "raised")
    TIMINGS.append((time.time() - started, test.__name__))


def run_child(test):
    """A test in a process of its own, for -j: (seconds, its output,
    its failed checks). Nothing a test leaves behind - $PATH it set,
    a server it started, a signal handler - reaches the next one, and
    a hang costs only its own slot."""
    started = time.time()
    cmd = [sys.executable, os.path.abspath(__file__), "--one", test.__name__, BIN]
    try:
        proc = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                              stdin=subprocess.DEVNULL, timeout=TEST_TIMEOUT)
        out, code = proc.stdout.decode("utf-8", "replace"), proc.returncode
    except subprocess.TimeoutExpired as err:
        out = (err.stdout or b"").decode("utf-8", "replace")
        out += f"\nFAIL {test.__name__}: no end after {TEST_TIMEOUT}s"
        code = None
    failed = [line[5:].split("  (")[0] for line in out.splitlines()
              if line.startswith("FAIL ")]
    if code and not failed:
        failed.append(f"{test.__name__}: exited {code}")
        out += f"\nFAIL {test.__name__}: exited {code}"
    return time.time() - started, out.rstrip(), failed


def main():
    if not os.path.isfile(BIN):
        print(f"FAIL binary not found: {BIN} (run `cargo build` first)")
        sys.exit(2)
    if ONE:
        by_name = {t.__name__: t for t in TESTS}
        signal.alarm(TEST_TIMEOUT)
        run_one(by_name[ONE])
        sys.exit(1 if FAILURES else 0)
    tests = [t for t in TESTS if not WORDS or any(w in t.__name__ for w in WORDS)]
    if not tests:
        print(f"no test matches {' '.join(WORDS)}", file=sys.stderr)
        sys.exit(2)
    started = time.time()
    jobs = min(JOBS, len(tests))
    if jobs == 1:
        signal.alarm(SUITE_TIMEOUT)
        for test in tests:
            run_one(test)
    else:
        from concurrent.futures import ThreadPoolExecutor, as_completed
        with ThreadPoolExecutor(max_workers=jobs) as pool:
            running = {pool.submit(run_child, t): t for t in tests}
            # each test's lines together, in the order the tests end
            for done in as_completed(running):
                seconds, out, failed = done.result()
                TIMINGS.append((seconds, running[done].__name__))
                if out:
                    print(out, flush=True)
                FAILURES.extend(failed)
    report_timings()
    print(f"wall clock {time.time() - started:.0f}s at -j {jobs}")
    if FAILURES:
        print(f"\n{len(FAILURES)} failure(s): {', '.join(FAILURES)}")
        sys.exit(1)
    print("\nall e2e tests passed")


if __name__ == "__main__":
    main()

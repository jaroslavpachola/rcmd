# rcmd code guide: Rust through a real file manager

Written 2026-12-01 against 4.70.0; the defects at the end were fixed in 4.70.1 to 4.70.11.

## How to read this guide

This guide teaches Rust through rcmd's own code: each section shows the idioms rcmd gets right, with `file:line` references and real excerpts, then lists where the code falls short. The shortcomings feed a plan of seven rounds, C1 to C7, in `docs/PLAN10.md`.

It is written for someone who knows another language and has read the first half of *The Rust Programming Language*. You do not need to know Midnight Commander, but a few of its words recur: a **panel** (one of the two file listings), a **VFS** (a directory that is really an archive or a remote host, such as `archive.zip://` or `sftp://`), a **job** (a copy, move or delete running on its own thread) and the **subshell** (a shell kept alive under the panels, where Ctrl+O shows it).

Read the guide against `master` at 4.70.0 (tag `v4.70.0`) and rustc 1.100.1. Line numbers move: search for the quoted code if a reference has drifted. Counts marked *non-test* leave out `#[cfg(test)]` items.

## The workspace

rcmd is a Cargo workspace of four crates and 68,732 lines of Rust. The root `Cargo.toml` pins every dependency's version in `[workspace.dependencies]`, and each crate takes what it needs with `{ workspace = true }`. A package name and its library name can differ: `rcmd-tui-core` is imported as `rcmd_core`, and `rcmd-tui-edit` as `rcmd_edit`.

| Crate | Owns | Lines (non-test) | Unit tests |
| --- | --- | --- | --- |
| `rcmd-core` | Filesystems and VFS providers, copy/move/delete jobs, archives, sftp/ftp/fish, find, diff, processes, disks. No terminal code. | 28,761 (19,141) | 382 |
| `rcmd-edit` | The editor's buffer (ropey), search and replace, syntect highlighting | 2,610 (1,848) | 38 |
| `rcmd-tui` | The whole application as a library: `App`, `ui::draw`, keymap, config, state, subshell; plus the `rcmd` binary | 33,417 (31,092) | 117 |
| `rcmd-egui` | A window: a ratatui backend that egui paints, key translation, a vt100 pane for Ctrl+O | 3,944 (3,144) | 41 |

Dependencies point one way: `rcmd-egui` uses `rcmd-tui`, which uses `rcmd-core` and `rcmd-edit`. `rcmd-core` knows nothing above it, which is what lets both front ends share it, and what lets its 382 tests run without a terminal.

```text
                 rcmd-egui
       the window: a ratatui backend egui paints
                     |
                     | uses
                     v
                  rcmd-tui
   App, ui::draw, keymap, config, subshell; the rcmd binary
                |                      |
                v                      v
           rcmd-core               rcmd-edit
  filesystems, jobs, archives,   the editor's buffer,
  remotes, find                  search, highlighting
```

The terminal build is the `rcmd` binary inside rcmd-tui; the window is rcmd-egui on top of the same library.

At 4.70.0 the weight sat in a few files: `app/mod.rs` was 7,296 lines, `ui.rs` 6,531, `fsops.rs` 5,963, `app/panel.rs` 3,770 and `archive.rs` 3,249. C3 split the first three into directories (4.70.23 on): `app/` has a file for each part of the application - the watcher, sizes, the clipboard, git, the mouse, remote control, the hotlist, the menus, macros, the forms' state, jobs, the terminal's modes - and `app/mod.rs` keeps `App`, `new`, `run` and `tick` in 1,826 lines; `ui/` has the theme, the panel, the editor, the viewer, the diff, the menus and the dialogs; `fsops/` has copy, the low-level calls, moves, deletes, checksums, transfers between providers, archives and the attribute job, with the job machinery and the tests in `fsops/mod.rs`. `on_dialog_key`, which ran to about 1,400 lines, is a `match` that hands each dialog to a handler of its own; `App` has about 80 fields.

A `file.rs:line` below is as of 4.70.0 (tag `v4.70.0`), where the finding was made. For a file C3 split, look in its directory by the function's name.

### Where it falls short

- Six files are over 3,000 lines. rcmd-tui holds 31k non-test lines under 117 unit tests, so the e2e suite (135 tests) carries most of the checking.
- `resolver = "2"` although edition 2024 would default to 3, no `rust-version`, no `[workspace.lints]`, and `homepage` repeats `repository` in all four manifests (clippy's `redundant_homepage`).
- Dependencies behind their latest: ratatui 0.29 (0.30.2 is out, and 0.29 is what pins unicode-width and so vt100), zip 2.4 (9.9), toml 0.8 (1.2), bzip2 0.4 (0.6 drops the C library, which the static musl build would welcome), notify 8 (9), git2 0.20 (0.21), eframe 0.36 (0.38). jwalk's crates.io page now points to `dua-core`.

## Ownership and borrowing

Most of rcmd is `&mut self` methods on one large `App` (701 of them, non-test), so the interesting ownership code is about getting round that one borrow: taking a field out, splitting `self`, or handing work to a thread that must not keep its owner alive.

### A drop guard that runs a closure once

A VFS provider can fetch ahead (an sftp directory listed before the panel asks). What it fetched has to be cleared on every path, panics included. `crates/rcmd-core/src/vfs.rs:67` makes the clean-up a value:

```rust
/// What a [`FsProvider::prefetch`] left behind, cleared away on drop.
pub struct Prefetched(Option<Box<dyn FnOnce() + Send>>);

impl Drop for Prefetched {
    fn drop(&mut self) {
        if let Some(clear) = self.0.take() {
            clear();
        }
    }
}
```

An `FnOnce` consumes itself when called, but `drop` only gets `&mut self`. Wrapping it in `Option` and calling `take()` moves it out, leaving `None` behind, so it can be called exactly once.

### Weak, so a helper does not keep a connection alive

An sftp or sudo connection is pinged every so often to keep it open. The pinging thread must stop when the panels drop the connection, not keep it alive for ever. `crates/rcmd-core/src/sftp.rs:540`:

```rust
pub(crate) fn keep_alive<T: ?Sized + Send + Sync + 'static>(fs: std::sync::Weak<T>, ping: fn(&T)) {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(KEEPALIVE);
            let Some(fs) = fs.upgrade() else { break };
            ping(&fs);
        }
    });
}
```

`Weak::upgrade` returns `None` once the last `Arc` is gone, and the thread ends. `App.connections` holds `Weak<dyn RemoteFs>` for the same reason: a cache that remembers a connection without owning it.

### Splitting a borrow by destructuring

The window has to call `terminal.draw` with a closure that reads `app`, and both are fields of the same `Gui`. Writing `self.terminal.draw(|f| ui::draw(f, &mut self.app))` borrows `self` twice. Destructuring borrows each field on its own (`crates/rcmd-egui/src/gui.rs:566`):

```rust
// the one line this whole crate exists to be able to write:
// the terminal build's drawing code, unchanged
let Self { app, terminal, .. } = self;
if let Err(err) = terminal.draw(|frame| ui::draw(frame, app)) {
    eprintln!("rcmd-egui: draw failed: {err}");
}
```

### Take, work, put back

A dialog's key handler wants to call any `App` method, but the dialog lives inside `App`. `on_dialog_key` (`crates/rcmd-tui/src/app/dialog.rs:278`) takes it out first:

```rust
pub(super) fn on_dialog_key(&mut self, key: KeyEvent) {
    let Some(mut dialog) = self.dialog.take() else {
        return;
    };
```

While `dialog` is a local, `self` is free to borrow mutably. The same move is made with `self.find.take()`, `self.du.take()` and `self.connect.take()`.

Each dialog's handler is given its dialog and returns what follows, `Next::Show(dialog)` or `Next::Close`; `on_dialog_key` puts a shown one back, once. An arm cannot forget to: one that returns nothing does not compile. `Close` leaves `self.dialog` alone, so an action that opens a dialog of its own - a confirmation, the next form - opens it as it always did, and a debug build asserts that no shown dialog lands on top of one.

### Where it falls short

- **Helpers still put dialogs back themselves.** The handlers return `Next`, but what they call - `find_button`, `sync_row_diff`, the hotlist's moves - may still set `self.dialog` and leave the handler to say `Close`. The type holds the handlers, not everything below them.
- **448 `.clone()` calls** in non-test code, mostly `PathBuf` and `String` handed to callees that only read them. No single site is worth a rewrite; take `&Path` and `&str` when the callee only reads.

## Types that say what they mean

rcmd's best types are small enums that name a decision: what an answer means for every remaining file, what a directory load was for, how a command runs. Its weakest spot is `App`, where a dozen `Option` and `bool` fields stand for states that must not occur together, and only the code's discipline keeps them apart.

### A sticky answer as an enum

When a copy finds the target exists, mc asks once and lets the answer stand for every remaining file. `crates/rcmd-core/src/fsops.rs:225` names the possibilities instead of combining flags:

```rust
/// A sticky answer to "the target exists": mc's All, Update, "If size
/// differs" and None answer every remaining file without asking again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Policy {
    Ask,
    All,
    Newer,
    SizeDiffers,
    None,
}
```

Two bools (`overwrite_all`, `only_newer`) would allow a fifth state, both set, that means nothing. The enum has exactly the states mc has, and a `match` on it must handle each.

### What a load was for decides where the cursor lands

A panel reloads its directory for four reasons, and each puts the cursor somewhere else: stay on the same file, go to the top, land on the directory you came out of. `LoadKind` (`crates/rcmd-core/src/panel.rs:21`) is `Reload`, `Enter`, `GoUp` or `Cd`, and `finish_load` places the cursor in a match that names all four, so a fifth reason would not compile until it said where the cursor goes.

`Exec` (`crates/rcmd-tui/src/app/mod.rs:1981`) does the same for running a command: `Command(String)` pauses for Enter afterwards, `Quiet(String)` does not (editors, `[[open]]` rules), and `Shell` is Ctrl+O. Both front ends branch on it.

### A test where the compiler cannot help

The options form lists every option as a row, and nothing in the type system links the two lists. `crates/rcmd-tui/src/app/mod.rs:7011` checks it instead:

```rust
#[test]
fn every_option_has_a_row_in_the_form() {
    let mut seen = [false; OPT_COUNT];
    for row in OPTION_ROWS {
        match row {
            OptRow::Check(opt, _) | OptRow::Radio(opt, ..) => seen[*opt as usize] = true,
            OptRow::Head(_) | OptRow::Ratio(_) => {}
        }
    }
```

The `match` has no `_` arm either: a new kind of row has to say whether it carries an option.

### Where it falls short

- **`App` keeps its overlays as `Option`s.** `dialog`, `menu`, `help`, `quick_search`, `field_popup`, `find` and `connect` are separate fields, and `dispatch_key` decides who has the keys by asking them in order. They are not exclusive, which is why no one enum holds them: help opens over a dialog and returns to it, and M-h's history list sits on a dialog's field - a stack, a few layers deep. What *is* one of a kind has its type: a panel shows a `Pane` (the quick view or the info pane) or its listing, the compare dialog carries whether Synchronize asked it, and a panel is a `Side`, `Left` or `Right`, which indexes every `[T; 2]` the App keeps per panel.
- **Tuples where a struct belongs.** `du_mode: [Option<(SortKey, bool, bool, bool)>; 2]` (`app/mod.rs:3790`) is "the key, reverse and mix-directories switches", and the call sites cannot tell the three bools apart. The git channel carries `(usize, PathBuf, Option<GitStatus>)`, and `told` is `(String, String, usize)`.
- **`Option<Option<T>>`.** `disks::sizes_of` returns `Vec<Option<Option<Sizes>>>` (`disks/mod.rs:172`) to say "stalled" against "no sizes". `enum Sizes { Known(..), Unknown, Stalled }` would say it in words.
- **Special files have no kind.** `EntryKind` has no FIFO, socket or device, so they are all `File` and `/dev/null` lists as `-rw-rw-rw-` (defect B9).
- **The parent row lives in the data.** `..` is an `Entry` in `entries`, and 41 `is_parent()` checks keep loops from treating it as a file.
- **One `Reply` answers two questions.** The overwrite question and the error question share `Reply` (`fsops.rs:73`), so `ask_error` ends in `_ => Err(Aborted)` for the variants it cannot get.
- **Bools and long argument lists.** `TransferOpts` has seven bools; seven functions carry `#[allow(clippy::too_many_arguments)]` (`transfer_tree`, `transfer_file`, `try_transfer_file`, sync's `walk`, `start_vfs_transfer`, `entry_row`, `editor_line`).
- **Two lists kept in step by hand.** `App::tick` drains 17 sources of background results and then lists 14 of them again in a `busy` OR. A new kind of job has to be added in both places.

## Errors

`rcmd-core` returns `io::Result` almost everywhere (312 non-test sites) and puts its messages in `io::Error::new(kind, text)`, so a caller can still branch on the kind. `anyhow` appears only at the edges, in the binaries, config loading and the subshell. No crate defines an error type of its own.

### Branch on the kind, not the text

A move between filesystems cannot be a rename. The kernel says so with `EXDEV`, which std reports as a kind, and the move turns into a copy (`crates/rcmd-core/src/fsops.rs:2491`):

```rust
Err(err) if err.kind() == io::ErrorKind::CrossesDevices => {
    // becomes a real copy: swap this item's "1" for its file
    // count and add its bytes so the gauge means something
```

`AlreadyExists` is matched the same way in four places. A match guard (`if ...` after the pattern) keeps the other errors falling through to the next arm.

### Rewrite the words, keep the kind

When the program behind a shell connection is missing, "No such file or directory" says nothing useful. `crates/rcmd-core/src/fish.rs:389` rewrites the message and leaves the kind as it was, so code that checks `NotFound` still works:

```rust
.map_err(|err| match err.kind() {
    io::ErrorKind::NotFound => io::Error::new(
        io::ErrorKind::NotFound,
        format!("{} is not installed", self.argv.first().map_or("", |a| a)),
    ),
    _ => err,
})
```

### An error as a question

A copy that hits an unreadable file should not just stop. `Ctx::ask_error` and `with_retry` (`fsops.rs:1384` and `1419`) turn an `io::Error` into a question for the UI thread (Retry, Skip, Skip all, Abort) and wait on a channel for the answer. The job thread never touches the screen; it sends a question and receives a `Reply`.

### A poisoned lock is not a reason to crash

A `Mutex` is poisoned when a thread panics while holding it. `lock().unwrap()` would then panic every later user, which in a UI means the whole program. sftp and ftp take the data anyway with `lock().unwrap_or_else(|p| p.into_inner())`, and the drawing code does the same with an `RwLock`.

### Where it falls short

- **Errors told apart by their words.** sudo:// asks for a password only when `sudo -n` printed "password is required" (`fish.rs:603`). sudo translates that message, so under a non-English locale with sudo's translations installed the panel fails with the translated text instead of asking (defect B5). `reload.rs:23` decides that the config did not parse from a `"config:"` prefix on a warning. An error kind, or a small enum such as `LoadError::Parse`, would not break when the words change.
- **A failed load that is then written back.** `state::load` returns the defaults plus a warning when `state.toml` does not parse, so that a broken file never stops rcmd from starting. `state::update` reads, changes one thing and saves, and it ignores the warning. The first `update` after a bad parse (saving an editor position, a connection, a find) writes the defaults over the file and wipes history, hotlist and connections (defect B1). `save` also writes in place, so a crash or a second instance can leave half a file and set this off.
- **The kind lost at the boundary.** Connection code flattens errors with `.map_err(|err| err.to_string())`, 61 times in core and 31 in tui, so the UI cannot choose a message by kind any more.
- **Allocation aborts skip the panic hook.** Non-test code has no `panic!` and only invariant `expect`s. What can still bring rcmd down is a hostile archive header that asks for a huge allocation: Rust aborts on allocation failure instead of panicking, the panic hook that restores the terminal never runs, and the shell is left in raw mode on the alternate screen (defects B2, B3).
- **Panic hooks stack up.** `exec.rs:102` calls `ratatui::init()` after every command run outside the subshell, and each call chains one more panic hook onto the last. rmut's guide found the same thing.

## Text, paths and parsing

A file manager lives between three kinds of text. A file name on Linux is **bytes**: any sequence without `/` or NUL, not necessarily UTF-8. A `String` is UTF-8, and `len()` and slicing count bytes while a cursor counts **chars**. The screen counts **cells**, where a CJK character or an emoji takes two and a combining accent none. rcmd also reads a great deal of other people's binary formats (rpm, deb, cpio, ISO, zip), and must treat every header in them as hostile.

### Bytes, chars and cells in one function

The command line shows the part of a long command that holds the cursor. `cmdline_window` (`crates/rcmd-tui/src/ui.rs:2375`) has to cut at a byte index, step by grapheme (a user-perceived character, which can be several code points) and measure in cells:

```rust
// by grapheme, measured as the terminal draws it: an emoji family
// is two cells, where its five code points one by one were ten
let at = crate::field::byte_index(value, cursor);
let (head, tail) = value.split_at(at);
let mut start = head.len();
let mut before = 0;
for (i, g) in head.grapheme_indices(true).rev() {
    let w = UnicodeWidthStr::width(g);
    if before + w >= width {
        break;
    }
    start = i;
    before += w;
}
```

`cursor` counts chars, `field::byte_index` turns it into a byte offset that is safe to `split_at`, and `grapheme_indices` (from unicode-segmentation) yields byte offsets with each grapheme. Slicing a `&str` at a byte that is not a char boundary panics, which is why every conversion goes through a helper.

### A name is bytes

`OsStr` and `Path` hold the bytes as they are. `entry.rs:71` asks whether a name is hidden with `self.name.as_encoded_bytes().starts_with(b".")` instead of converting it to a `String`, and cpio keeps a member's name as an `OsString` built from its bytes, so a Latin-1 name in an archive survives the round trip.

### Slice only what you checked

An FTP reply starts with three digits. `crates/rcmd-core/src/ftp.rs:224` parses them with `get(..3)`, which returns `None` instead of panicking when byte 3 is not a char boundary:

```rust
let first = self.read_line()?;
let code: u16 = first
    .get(..3)
    .and_then(|c| c.parse().ok())
    .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "bad FTP reply"))?;
let mut text = first[3..].trim().to_string();
```

By the time `first[3..]` runs, the first three bytes have parsed as digits, so byte 3 is a boundary. This is exactly the bug rmut's SMTP code had and fixed in R108.

### Never trust a path inside an archive

An archive can name a member `../../.bashrc` or `/etc/passwd`. Every member goes through `normalize_rel` (`crates/rcmd-core/src/archive.rs:1702`), which keeps only normal components:

```rust
fn normalize_rel(path: &Path) -> PathBuf {
    path.components()
        .filter_map(|c| match c {
            Component::Normal(part) => Some(part),
            _ => None,
        })
        .collect()
}
```

`Path::components` already understands `.`, `..`, the root and repeated slashes, so the filter is one match. `collect()` into a `PathBuf` works because `PathBuf` implements `FromIterator` of path parts. The rpm and cpio readers do the same for sizes: `rpm.rs:153` refuses more entries or a bigger store than a sane package has, and `cpio.rs:240` caps a name's length, before anything is allocated.

### Where it falls short

- **Hostile archives still get through in three places.** An rpm tag's `count` goes straight into `Vec::with_capacity` (`rpm.rs:202`): a crafted package with count 0xFFFFFFFF aborts rcmd, which was reproduced (defect B2). An ar archive's long-name table is allocated at whatever size its header claims (`ar.rs:67`, B3). An ISO whose directory records point back at an ancestor is walked again and again down to the depth limit of 32, so opening it hangs (`iso.rs:139`, B4).
- **The editor saves what it could not read.** F4 on a file that is not UTF-8 (Latin-1, CP1250) decodes it with `String::from_utf8_lossy` (`rcmd-edit/src/lib.rs:248`) and says nothing. Saving writes U+FFFD in place of every byte it could not decode, so fixing one typo destroys every accented letter (B6). With a codepage set, `encode` turns a character the codepage lacks into `&#8364;`, also silently (B7): encoding\_rs reports it in the third field of the tuple, which the code drops with `.0`.
- **A regex searched on a slice.** The editor's find runs `re.find(&text[from_byte..])` (`rcmd-edit/src/lib.rs:1282`). On a slice, `^` matches at the cut and `\b` sees an edge that is not there; `Regex::find_at(&text, from_byte)` keeps the context. Replace All of `^` with ` #  ` therefore matches again after every insertion and fills the line up to the 1,000,000-match cap (B8).
- **Case-insensitive find folds only ASCII.** `find.rs:220` lowers the haystack a byte at a time and searches for the word as typed and lowered, so "žluťoučký" does not find "ŽLUŤOUČKÝ". `regex::bytes::Regex` with `(?i)` folds Unicode on bytes.
- **Remote names lose their bytes.** The fish/sudo transport quotes `path.to_string_lossy()` (`fish.rs:692`), and FTP listings go through `from_utf8_lossy`, so a remote file whose name is not UTF-8 cannot be opened or deleted there.
- **Copies of one job.** Shell quoting is written four times (`fish.rs:692`, `fish.rs:839`, `extfs.rs:51`, `app/mod.rs:6896`, and the last differs), and a human-readable size three times (`ui.rs:2164`, `ui.rs:2240`, `disks/mod.rs:373`). The disks copy always divides by 1024, so with `si_units` on the disk list and the panels disagree (B11).
- **Replacement groups stop at `$9`.** The editor reads one digit after `$`, so `$10` is group 1 followed by "0" and `${name}` is not supported. `regex::Captures::expand` does both.

## Concurrency

rcmd has no async runtime. Background work runs on `std::thread`s, results come back on `std::sync::mpsc` channels, and cancellation is an `Arc<AtomicBool>`. The UI thread never blocks on a channel: `App::tick` (`app/mod.rs:4065`) drains every receiver with `try_recv` and reports whether anything is still running, and the front end calls it every 50 ms while busy and every 500 ms when idle. There are about 30 `thread::spawn` sites in non-test code.

### A grace window: synchronous when fast, pending when slow

Most directories list in a millisecond, and showing a "loading" state for them would flicker. A slow one (an sftp server, an NFS mount that hangs) must not freeze typing. `request_dir` (`crates/rcmd-core/src/panel.rs:341`) gives the listing a short grace period on its own thread:

```rust
let cancel = Arc::new(AtomicBool::new(false));
let flag = cancel.clone();
let (tx, rx) = mpsc::channel();
thread::spawn(move || {
    let result = prepare_listing(&*fs, &dir, show_hidden, filter.as_ref(), order, charset);
    if !flag.load(AtomicOrdering::Relaxed) {
        let _ = tx.send(result);
    }
});
match rx.recv_timeout(LOAD_GRACE) {
    Ok(Ok(entries)) => {
        self.finish_load(target, entries, &kind);
```

If the listing answers within `LOAD_GRACE`, the panel is filled at once, as if the call had been synchronous. If not, the receiver is parked in a `PendingLoad` and `poll_pending` finishes it from a later tick. Typing on to another directory sets the flag, and the late result is dropped instead of overwriting the newer one. `let _ = tx.send(..)` is deliberate: the receiver may have gone, and that is not an error.

### The job protocol

A copy runs on its own thread and talks to the UI through a `JobHandle`: events (progress, questions) out, replies (overwrite, skip, retry) in, and atomic flags for cancel, pause and hold. A job nobody can answer must not run on, so the handle cancels it when dropped (`crates/rcmd-core/src/fsops.rs:270`):

```rust
/// A job nobody holds a handle to is a job nobody can answer or stop.
impl Drop for JobHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}
```

The same rule works from the other side: `Ctx::progress` cancels the job when a `send` fails, because a failed send means the receiver is gone.

Starting a job already held (queued behind another) uses a `thread_local!` flag (`fsops.rs:278`). The flag belongs to the thread that spawns the job, so nothing else can change it between setting it and spawning.

### The loop body as a function

`App::tick` is the whole loop body except waiting and drawing. That is what lets the egui window drive the same `App` once per frame, where the terminal drives it from `App::run`.

### Where it falls short

- **One watch per path, shared by both panels.** `update_watches` (`app/mod.rs:4450`) calls `unwatch` on the directory a panel leaves. notify keeps one inotify watch per path and does not count its users, so with both panels on the same directory, leaving it in one stops auto-reload in the other (defect B10).
- **A git scan per directory, never cancelled.** Every directory entered starts `thread::spawn(move || git::scan(&dir))` (`app/mod.rs:5525`), and `git_refresh` starts two more after every job. Walking quickly through a large repository piles up concurrent scans. One worker per side, where the newest request replaces any waiting one, would bound it.
- **Waiting by sleeping.** A held or paused job checks its flag every 50 ms; killing a process naps on the UI thread for up to 500 ms in 25 ms steps (`app/panel.rs:3477`); sftp sleeps 100 ms "so the proxy's words are complete" (`sftp.rs:482`), which is a race with a slow proxy. A `Condvar` or a `recv_timeout` on a control channel wakes at once.
- **Quadratic work on the UI thread.** A reload keeps the marks with `marked.retain(|name| entries.iter().any(|e| &e.name == name))` (`panel.rs:417`, `663`, `722`): marked × entries comparisons, 2.5 billion for 50,000 marked files. A `HashSet` of names makes it linear. Sizing directories in the du view re-sorts the whole panel for every size that arrives.
- **Process-wide globals for per-App settings.** `SI_UNITS`, `TIME_FORMATS`, `TAB_SIZE`, `KITTY_KEYS`, the clipboard flags and the theme are statics, because the line renderers are free functions. Two `App`s in one process (or two tests in one test binary) share them.
- **`App::new` reads `state.toml` five times** and `config.toml` once more than it needs to.

## Two front ends, one App

rcmd's design here differs from rmut's. rmut has two `App`s that both drive a shared session. rcmd has **one** `App` and **one** `ui::draw`, and the window is a different terminal underneath them: rcmd-egui implements ratatui's `Backend` trait, keeps the cells ratatui hands it, and paints them with egui. Nearly everything the terminal build does, the window does by the same code.

### A backend that is only a cell store

ratatui computes what changed since the last frame and hands the backend only those cells. A terminal backend turns them into escape sequences. The window's backend just stores them (`crates/rcmd-egui/src/grid.rs:252`):

```rust
impl Backend for EguiBackend {
    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        for (x, y, cell) in content {
            if let Some(i) = self.index(x, y) {
                self.cells[i] = cell.clone();
            }
        }
        Ok(())
    }
```

The generic `I: Iterator<Item = ..>` with a lifetime `'a` means "any iterator of borrowed cells": ratatui lends them for the length of the call, and `clone()` takes a copy the backend owns. egui then paints the grid once per frame, each glyph at its own cell's origin so that a run of text cannot drift off the grid by fractions of a pixel (the module doc explains why).

### Input as data

crossterm's `KeyEvent` is a plain struct of enums, not a handle to a terminal. So `keys.rs` builds `KeyEvent`s from egui's input, and `App::on_key`, the keymap and every user binding run unchanged. The menus work the same way: both fronts draw the same `MENUS` tables, and a click in the window's menu bar calls `App::run_menu_entry`, as Enter in the terminal's dropdown does.

### Where it falls short

- **The frame step is written twice.** The terminal's `App::run` (`app/mod.rs:4338`) and the window's `Gui::ui` (`gui.rs:560`) both tick, draw when dirty, busy or due, take the repaint flag, take a pending command, hold quitting while jobs run, and check for exit. Both write 50 and 500 ms, and both repeat the rule that a command goes to the subshell unless it is `Exec::Quiet`. `App::frame_due()`, `App::poll_interval(busy)` and one `App::route_exec` would leave each front with its own drawing and I/O only.
- **Startup is written twice.** `rcmd-tui/src/main.rs:74-92` and `rcmd-egui/src/main.rs:54-66` make the same six calls (`init_theme`, `set_color_spec`, `set_tab_size`, `set_formats`, `set_user_syntax_dir`, `set_syntax_theme`), and `set_tab_size` is done a second time by `App::new` anyway. One `rcmd_tui::startup::apply_looks(&cfg)` would keep them from drifting.
- **The window's menu tests read your real files.** `menu.rs:279` builds an `App` with `App::new`, which loads `state.toml` and `config.toml` from the real `$HOME`. A developer's hotlist or a broken config changes the test's result. An `App::new_in(dirs)` that takes its paths would let tests hand in a temp directory.

## unsafe and libc

A file manager needs more of the operating system than std offers: a pty for the subshell, process groups and the terminal's foreground group, `statvfs`, users and groups by name, file attributes, reflink copies, extended attributes. rcmd calls `libc` for these, in 74 `unsafe` blocks across rcmd-core and rcmd-tui. rcmd-edit and rcmd-egui have none.

| Area | Where | Calls |
| --- | --- | --- |
| Subshell pty | `subshell.rs:148-175`, `568-667` | `setsid`, `TIOCSCTTY`, `dup2` in `pre_exec`; `openpty`, `read`, `write`, `pipe2`, `fcntl` |
| Running a command | `app/exec.rs:22-97`, `400-403` | `signal(SIG_IGN)`, `setpgid`, `tcsetpgrp`, `waitpid(WUNTRACED)`, `kill(-pid)`, `poll` |
| Free space | `fsops.rs:354`, `mounts.rs:69`, `disks/mod.rs:154`, `app/mod.rs:6570` | `statvfs`, written out four times |
| Users and groups | `users.rs:32-66`, `app/mod.rs:6869-6890`, `ui.rs:2192-2226` | `getpwuid_r`, `getgrgid_r`, `getpwnam_r`, `getgrnam_r`, `getpwent`, `getgrent` |
| File internals | `attrs.rs`, `fsops.rs:2110-2458` | `FS_IOC_GETFLAGS/SETFLAGS`, `FICLONE`, `copy_file_range`, `SEEK_DATA/HOLE`, `fchown`, xattrs |
| Processes, trash, ids | `procs.rs`, `trashcan.rs`, `remote.rs` | `kill`, `sysconf`, `mktime`, `getuid`, `geteuid` |

The calls themselves are sound as far as reading them shows: `pre_exec` closures use only async-signal-safe calls, buffers are sized before the call, and return values are checked in most places.

### Where it falls short

- **Three SAFETY comments for 74 blocks.** The convention is a `// SAFETY:` line above each block saying why the call cannot misbehave (the buffer is this long, the fd is ours and open). Without them a reviewer re-derives every argument. Once they are written, `clippy::undocumented_unsafe_blocks` in `[workspace.lints]` keeps new blocks honest.
- **Blocks wider than the call.** `ui.rs:2192` wraps a whole loop and `app/mod.rs:6869` both branches of an `if`. An `unsafe` block should hold the FFI call and nothing else, so the safe code around it gets the compiler's full checking.
- **What std or one helper now covers.** `subshell.rs:640` creates a pipe with `libc::pipe2`, where `std::io::pipe()` (stable since 1.87) already serves `fsops.rs:3263`. The four `statvfs` copies want one `rcmd_core::statvfs(path) -> io::Result<..>`, and the three files of user and group lookups one `rcmd_core::users` module, the drawing code included.
- **A fixed 4 KB buffer for NSS.** `getgrgid_r` returns `ERANGE` when a group's member list does not fit. Large LDAP or SSSD groups do not fit in 4096 bytes, so their gid shows as a number and chown by group name fails (defect B12). The buffer should grow on `ERANGE`.
- **Results dropped.** `fchown`'s result is discarded at `fsops.rs:2406`, and `signal` is used where `sigaction` would say what happened.

## Testing

rcmd has 578 unit tests, which run in about 6 seconds, and an end-to-end suite of 135 tests that drives the real binary in a pseudo-terminal. The unit tests sit where the logic is pure (parsers, the job protocol, listings, archives). The e2e suite covers the rest, which in practice means most of `App`.

| Crate | Unit tests | Time | Most tested |
| --- | --- | --- | --- |
| `rcmd-core` | 382 | 2.8 s | `fsops.rs` 74, `archive.rs` 40, `panel.rs` 30, `view.rs` 27 |
| `rcmd-tui` | 117 | 0.7 s | `app/mod.rs` 18, `format.rs` 13, `ui.rs` 12 |
| `rcmd-egui` | 41 | 0.5 s | menus and key translation |
| `rcmd-edit` | 38 | 0.6 s | search, replace, saving |

### A fake provider to make time visible

The grace window in [Concurrency](#concurrency) has two paths, fast and slow, and a real disk only ever takes the fast one. `SlowFs` (`crates/rcmd-core/src/panel.rs:2142`) implements `FsProvider` with a delay, so a test can drive the slow path and check that a cancelled load never lands. Because the panel only knows the trait, a test can hand it any provider.

### Scripted answers to a job

The copy job asks questions on a channel. `fn run(handle: JobHandle, mut replies: Vec<Reply>) -> Outcome` (`fsops.rs:3536`) plays a list of answers against whatever the job asks and records the questions. The whole overwrite and retry protocol is tested this way, with no UI at all.

### A gate instead of a race

An e2e test that wants to cancel a copy halfway needs the copy to be halfway when the key arrives. In a debug build, `test_gate` (`fsops.rs:1960`) holds the copy between two files while `RCMD_TEST_COPY_GATE` names a file that exists. The test removes the file to let it go on. Cancel still works while it waits.

### The e2e suite, and running it in parallel

`tests/e2e/run.py` forks rcmd on a pty at 120 × 30, gives each test its own `$HOME` and `XDG_RUNTIME_DIR`, answers the terminal queries a real terminal would, and reads the screen back from the output. `just e2e` runs it twice, with the subshell off and on.

The tests mostly wait on a screen, so they now run side by side: `run.py -j N` runs N tests at once, each in a Python process of its own, with the CPU count as the default and a 300 s limit per test. `-j 1` runs them one after another in one process, as before, and `run.py sftp git` runs only the tests whose names hold those words. On an 8-core laptop the suite took 432 s one after another and 62 s at `-j 8` (91 s with the subshell on).

Running in parallel showed one weakness in the harness. A `Session` stopped waiting as soon as the pty went quiet, and the terminal set-up arrives before the first frame. On a loaded machine a debug build could stay quiet between the two for longer than the wait, and the test read a blank screen. `Session` now waits for something drawn. One check that read the screen after a fixed second now waits for its text.

### Where it falls short

- **Tests timed by sleeping.** `cancelled_pending_load_never_applies` races a 250 ms delay against a 350 ms sleep (`panel.rs`), and the held and paused job tests sleep twice for 200 ms. Under load they can fail, and they always cost the time. A channel or a gate, like `test_gate`, makes them exact.
- **An environment variable set in a test.** `complete.rs:328` calls `std::env::set_var` while other tests in the same binary may read the environment. Since Rust 2024 that call is `unsafe` for exactly this reason. rmut fixed the same pattern in R108 by passing the value in instead.
- **No `App` fixture.** `app/panel.rs` (3,770 lines) and `app/dialog.rs` (2,292) have no unit tests, and `on_dialog_key` and `run_action` are reachable only from e2e. An `App` built in a temp directory (see the menu tests in [Two front ends](#two-front-ends-one-app)) would let them be tested in-process.

## The defects found

Thirteen defects came out of the read-through. B2 and B8 were reproduced; the others are certain from the code unless the last column but one says otherwise. Each was fixed in round C1 with a test that fails first, as the last column shows; B9's fix covers the listing, and what F3, F4 and F5 should do with a FIFO or a device is still open.

| # | Where | What goes wrong | How sure | Fixed in |
| --- | --- | --- | --- | --- |
| B1 | `rcmd-tui/src/state.rs:398` | When `state.toml` does not parse, the next `update` saves the defaults over it: history, hotlist, connections and visits are gone. `save` writes in place, so a crash or a second instance can leave the half file that sets it off. | certain | 4.70.1 |
| B2 | `rcmd-core/src/rpm.rs:202` | A crafted .rpm asks for a 103 GB `Vec`; rcmd aborts, the panic hook never runs, and the terminal is left raw. | reproduced | 4.70.2 |
| B3 | `rcmd-core/src/ar.rs:67` | An ar/deb long-name table is allocated at the size its header claims, up to 10 GB. | depends on overcommit | 4.70.2 |
| B4 | `rcmd-core/src/iso.rs:139` | An ISO whose directories point back at an ancestor is walked again and again to depth 32: opening it hangs. | certain, crafted file | 4.70.2 |
| B5 | `rcmd-core/src/fish.rs:603` | sudo:// recognises "password is required" in English only; with sudo's translations it fails instead of asking. | not tried: no translations here | 4.70.7 |
| B6 | `rcmd-edit/src/lib.rs:248` | F4 on a non-UTF-8 file decodes it lossily without a word; saving replaces every undecodable byte with U+FFFD. | certain | 4.70.4 |
| B7 | `rcmd-edit/src/lib.rs:322` | With a codepage set, a character it lacks is saved as `&#8364;`, silently. | certain | 4.70.4 |
| B8 | `rcmd-edit/src/lib.rs:1282` | Regex find on a slice: `^` and `\b` match mid-line, and Replace All of `^` fills the line to the 1,000,000 cap. | reproduced | 4.70.3 |
| B9 | `rcmd-core/src/entry.rs:139` | FIFOs, sockets and devices list as `-rw-...` with no type letter or mc mark. | certain | 4.70.6 (listing) |
| B10 | `rcmd-tui/src/app/mod.rs:4450` | Both panels on one directory: leaving it in one stops auto-reload in the other. | certain | 4.70.5 |
| B11 | `rcmd-core/src/disks/mod.rs:373` | Disk sizes always use 1024, whatever `si_units` says. | certain, small | 4.70.8 |
| B12 | `rcmd-core/src/users.rs:32` | A 4 KB NSS buffer: large LDAP groups show as numbers, and chown by their name fails. | likely | 4.70.9 |
| B13 | `rcmd-edit/src/lib.rs:303` | Saving by rename keeps the mode but not the owner, group or hard links: root editing a user's file makes it root's. | certain | 4.70.10 |

Fixing B5 turned up a second dependence on English in the same place: the shell panels' listing script told directories from files by `stat -c %F`, the type's name, which coreutils translates. It reads the mode bits since 4.70.7. The remote-control socket directory's ownership check (C1.13) shipped as 4.70.11.

## What to fix, in order

The findings are planned as seven rounds in `docs/PLAN10.md`, after rmut's R108 to R115. Defects come first because users can hit them; then the lints that stop the next drift; then the shape of the code.

1. **C1, the defects.** B1 to B13 above, plus the remote socket directory's ownership check, each with a test that fails first. Done (4.70.1 to 4.70.16), with the release builds for musl and macOS and what macOS's own unit tests found.
2. **C2, lints and hygiene.** Done but for the window's tests, which wait on C4.4: the e2e suite in parallel; `[workspace.lints]`, resolver 3 and `rust-version` (1.88, the window 1.95); a `// SAFETY:` on every `unsafe`, which a lint now requires; one panic hook; doc comments on their own items; one `statvfs`, one user lookup, one shell quote; named constants; no `set_var` in tests; every release target built on every push.
3. **C3, split the big files.** Done, moves only: `app/mod.rs`, `ui.rs` and `fsops.rs` into directories, and `on_dialog_key` into a handler per dialog.
4. **C4, one frame step for both fronts.** `frame_due`, `poll_interval`, `route_exec` and shared startup in `App`; `App::new_in` for tests in a temp directory.
5. **C5, types that say what they mean.** Done: structs for tuples, typed job replies, the checked writer passed down, one table of background sources, dialog handlers that return what happens next, `Side`, `Pane` and `Carry`.
6. **C6, threads that stop, and the hot paths.** Done: one git scanner per side, linear mark keeping, one sort for disk usage, a job that sleeps until it is told something, a proxy's words waited for, Unicode case folding in find.
7. **C7, dependencies.** Done: ratatui 0.30, zip 9, toml 1, bzip2 0.6 (pure Rust), git2 0.21, eframe 0.38, liblzma for xz2. Held: notify 9, which asks Rust 1.91. jwalk stays until find and dupes are ported to `dua-core`, a different API.

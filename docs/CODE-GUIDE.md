# rcmd code guide: Rust through a real file manager

Written 2026-12-01 against 4.70.0, and re-checked against 4.75.12 on 2026-12-16; the defects at the end were fixed in 4.70.1 to 4.70.11.

## How to read this guide

This guide teaches Rust through rcmd's own code: each section shows the idioms rcmd gets right, with `file:line` references and real excerpts, then lists where the code falls short. The shortcomings found at 4.70.0 fed a plan of seven rounds, C1 to C7, in `docs/PLAN10.md`, which closed on 2026-12-03. What each section still lists is open at 4.75.12; current work is tracked in `docs/PLAN11.md`.

It is written for someone who knows another language and has read the first half of *The Rust Programming Language*. You do not need to know Midnight Commander, but a few of its words recur: a **panel** (one of the two file listings), a **VFS** (a directory that is really an archive or a remote host, such as `archive.zip://` or `sftp://`), a **job** (a copy, move or delete running on its own thread) and the **subshell** (a shell kept alive under the panels, where Ctrl+O shows it).

Read the guide against `master` at 4.75.12 (commit `d323cfe`) and rustc 1.100.1; it was first written against 4.70.0 (tag `v4.70.0`). Line numbers move: search for the quoted code if a reference has drifted. Counts marked *non-test* leave out `#[cfg(test)]` items.

## The workspace

rcmd is a Cargo workspace of four crates and 74,955 lines of Rust. The root `Cargo.toml` pins every dependency's version in `[workspace.dependencies]`, and each crate takes what it needs with `{ workspace = true }`. A package name and its library name can differ: `rcmd-tui-core` is imported as `rcmd_core`, and `rcmd-tui-edit` as `rcmd_edit`.

| Crate | Owns | Lines (non-test) | Unit tests |
| --- | --- | --- | --- |
| `rcmd-core` | Filesystems and VFS providers, copy/move/delete jobs, archives, sftp/ftp/fish, find, diff, processes, disks. No terminal code. | 31,642 (20,530) | 420 |
| `rcmd-edit` | The editor's buffer (ropey), search and replace, syntect highlighting | 2,939 (2,008) | 45 |
| `rcmd-tui` | The whole application as a library: `App`, `ui::draw`, keymap, config, state, subshell; plus the `rcmd` binary | 36,230 (32,887) | 149 |
| `rcmd-egui` | A window: a ratatui backend that egui paints, key translation, a vt100 pane for Ctrl+O | 4,144 (3,199) | 45 |

Dependencies point one way: `rcmd-egui` uses `rcmd-tui`, which uses `rcmd-core` and `rcmd-edit`. `rcmd-core` knows nothing above it, which is what lets both front ends share it, and what lets its 420 tests run without a terminal.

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

At 4.70.0 the weight sat in a few files: `app/mod.rs` was 7,296 lines, `ui.rs` 6,531, `fsops.rs` 5,963, `app/panel.rs` 3,770 and `archive.rs` 3,249. C3 split the first three into directories (4.70.23 on): `app/` has a file for each part of the application - the watcher, sizes, the clipboard, git, the mouse, remote control, the hotlist, the menus, macros, the forms' state, jobs, the terminal's modes - and `app/mod.rs` keeps `App`, `new`, `run` and `tick` (1,826 lines after the split); `ui/` has the theme, the panel, the editor, the viewer, the diff, the menus and the dialogs; `fsops/` has copy, the low-level calls, moves, deletes, checksums, transfers between providers, archives and the attribute job, with the job machinery and the tests in `fsops/mod.rs`. `on_dialog_key`, which ran to about 1,400 lines, is a `match` that hands each dialog to a handler of its own; `App` has 78 fields. At 4.75.12 the largest files are `fsops/mod.rs` (3,988 lines, three quarters of them tests), `app/panel.rs` (3,754), `archive.rs` (3,352), `app/dialog.rs` (2,575) and `app/mod.rs` (2,493, about 700 of them tests).

A `file.rs:line` below is as of 4.75.12, except in [The defects found](#the-defects-found-at-4700), which keeps the places of 4.70.0, where the findings were made.

### Where it falls short

- **Big files, and the biggest untested.** Three files are over 3,000 lines. `fsops/mod.rs` is mostly its tests and `archive.rs` half, but `app/panel.rs` is 3,754 lines of code with no unit test. rcmd-tui holds 33k non-test lines under 149 unit tests, so the e2e suite (165 tests) carries most of the checking.
- **Two dependencies held back.** notify stays at 8, as 9 asks Rust 1.91 and rcmd-tui targets 1.88. jwalk's crates.io page points to `dua-core`, which is another API, not jwalk's next version: moving find and dupes onto it is a port of its own (PLAN10 C7). The manifest (resolver 3, `rust-version`, `[workspace.lints]`) and the other dependencies were brought up to date in C2.2 and C7.

## Ownership and borrowing

Most of rcmd is `&mut self` methods on one large `App` (about 750 of them, non-test), so the interesting ownership code is about getting round that one borrow: taking a field out, splitting `self`, or handing work to a thread that must not keep its owner alive.

### A drop guard that runs a closure once

A VFS provider can fetch ahead (an sftp directory listed before the panel asks). What it fetched has to be cleared on every path, panics included. `crates/rcmd-core/src/vfs.rs:67` and `:79` make the clean-up a value:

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

An sftp or sudo connection is pinged every so often to keep it open. The pinging thread must stop when the panels drop the connection, not keep it alive for ever. `crates/rcmd-core/src/sftp.rs:562`:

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

The window has to call `terminal.draw` with a closure that reads `app`, and both are fields of the same `Gui`. Writing `self.terminal.draw(|f| ui::draw(f, &mut self.app))` borrows `self` twice. Destructuring borrows each field on its own (`crates/rcmd-egui/src/gui.rs:576`):

```rust
// the one line this whole crate exists to be able to write:
// the terminal build's drawing code, unchanged
let Self { app, terminal, .. } = self;
if let Err(err) = terminal.draw(|frame| ui::draw(frame, app)) {
    eprintln!("rcmd-egui: draw failed: {err}");
}
```

### Take, work, put back

A dialog's key handler wants to call any `App` method, but the dialog lives inside `App`. `on_dialog_key` (`crates/rcmd-tui/src/app/dialog.rs:297`) takes it out first:

```rust
pub(super) fn on_dialog_key(&mut self, key: KeyEvent) {
    let Some(mut dialog) = self.dialog.take() else {
        return;
    };
```

While `dialog` is a local, `self` is free to borrow mutably. The same move is made with `self.find.take()`, `self.du.take()` and `self.connect.take()`.

Each dialog's handler is given its dialog and returns what follows, `Next::Show(dialog)` or `Next::Close`; `on_dialog_key` puts a shown one back, once. An arm cannot forget to: one that returns nothing does not compile. `Close` leaves `self.dialog` alone, so an action that opens a dialog of its own - a confirmation, the next form - opens it as it always did, and a debug build asserts that no shown dialog lands on top of one.

### Where it falls short

- **Helpers still put dialogs back themselves.** The handlers return `Next`, but what they call - `find_button` (`app/search.rs:114`), `sync_row_diff` (`app/panel.rs:1738`), the hotlist's new entry and its delete (`finish_hotlist_label`, `app/hotlist.rs:206`; `confirm_yes`, `app/dialog.rs:2544`) - may still set `self.dialog` and leave the handler to say `Close`. The type holds the handlers, not everything below them.
- **About 480 `.clone()` calls** in non-test code, mostly `PathBuf` and `String` handed to callees that only read them. No single site is worth a rewrite; take `&Path` and `&str` when the callee only reads.

## Types that say what they mean

rcmd's best types are small enums that name a decision: what an answer means for every remaining file, what a directory load was for, how a command runs. Its weakest spot is `App`, whose overlays are separate `Option` fields that only the code's discipline keeps in order.

### A sticky answer as an enum

When a copy finds the target exists, mc asks once and lets the answer stand for every remaining file. `crates/rcmd-core/src/fsops/mod.rs:289` names the possibilities instead of combining flags:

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

`Exec` (`crates/rcmd-tui/src/app/mod.rs:145`) does the same for running a command: `Command(String)` pauses for Enter afterwards, `Quiet(String)` does not (editors, `[[open]]` rules), and `Shell` is Ctrl+O. Both front ends branch on it.

### A test where the compiler cannot help

The options form lists every option as a row, and nothing in the type system links the two lists. `crates/rcmd-tui/src/app/mod.rs:2289` checks it instead:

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

- **`App` keeps its overlays as `Option`s.** `dialog`, `menu`, `help`, `quick_search`, `field_popup`, `find` and `connect` are separate fields (`app/mod.rs:689-740`), and `dispatch_key` (`app/mod.rs:1514`) decides who has the keys by asking them in order. They are not exclusive, which is why no one enum holds them: help opens over a dialog and returns to it, and M-h's history list sits on a dialog's field - a stack, a few layers deep. What *is* one of a kind has its type: a panel shows a `Pane` (the quick view or the info pane) or its listing, the compare dialog carries whether Synchronize asked it, and a panel is a `Side`, `Left` or `Right`, which indexes every `[T; 2]` the App keeps per panel.
- **A special file is a `File` with a note.** B9's fix put FIFOs, sockets and devices in `EntryStat::special` (`entry.rs:33`) rather than in `EntryKind`, because code all over compares against `EntryKind::File` (160 sites when B9 was fixed) and what each should do with a FIFO is its own question. A site that matches on the kind treats a device as a file unless it asks, as `FileView::open`, F3 and F4 do.
- **The parent row lives in the data.** `..` is an `Entry` in `entries` (`Entry::parent`, `entry.rs:122`), and 42 `is_parent()` checks keep loops from treating it as a file.

## Errors

`rcmd-core` returns `io::Result` almost everywhere (326 non-test sites) and puts its messages in `io::Error::new(kind, text)`, so a caller can still branch on the kind. `anyhow` appears only at the edges, in the binaries, config loading and the subshell. No crate defines an error type of its own.

### Branch on the kind, not the text

A move between filesystems cannot be a rename. The kernel says so with `EXDEV`, which std reports as a kind, and the move turns into a copy (`crates/rcmd-core/src/fsops/moves.rs:99`):

```rust
Err(err) if err.kind() == io::ErrorKind::CrossesDevices => {
    // becomes a real copy: swap this item's "1" for its file
    // count and add its bytes so the gauge means something
```

`AlreadyExists` is matched the same way. A match guard (`if ...` after the pattern) keeps the other errors falling through to the next arm.

### Rewrite the words, keep the kind

When the program behind a shell connection is missing, "No such file or directory" says nothing useful. `crates/rcmd-core/src/fish.rs:410` rewrites the message and leaves the kind as it was, so code that checks `NotFound` still works:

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

A copy that hits an unreadable file should not just stop. `Ctx::ask_error` and `with_retry` (`fsops/mod.rs:488` and `524`) turn an `io::Error` into a question for the UI thread (Retry, Skip, Skip all, Abort) and wait on a channel for the answer. The job thread never touches the screen; it sends a question and receives an `ErrorReply`, on a channel of its own beside the overwrite question's `ExistsReply`, so `ask_error` matches every answer it can get and nothing else.

### A poisoned lock is not a reason to crash

A `Mutex` is poisoned when a thread panics while holding it. `lock().unwrap()` would then panic every later user, which in a UI means the whole program. sftp and ftp take the data anyway with `lock().unwrap_or_else(|p| p.into_inner())`, and the drawing code does the same with an `RwLock`.

### Where it falls short

- **A warning told apart by its words.** `reload_config` decides that `config.toml` did not parse from a `"config:"` prefix (`app/reload.rs:24`) on what `config::load_at` hands back: every warning joined into one string (`config.rs:778`). The check works because the config's warning comes first. With only `state.toml` broken it passes, the fresh load lacks the options the state file holds, and the reload puts them back to the config's values (PLAN11 D4.10). A small enum such as `LoadWarning::Config(..)` would say which file failed without the words.
- **A refused save that says nothing.** Since B1's fix `state::update_at` refuses to write over a `state.toml` it could not read, and says why. Most callers report that, but four drop it with `let _ =`: forgetting a connection, its keyring switch and saving one (`app/connect.rs:143`, `155`, `198`), and the file history (`app/panel.rs:1395`). The file is left as it was, and the user is not told (PLAN11 D4.4).
- **The kind lost at the boundary.** Connecting returns `Result<_, String>`: sftp's dial, host-key check and authentication (`sftp.rs:486`, `611`, `705`), and the `Dialed` of fish and ftp (`fish.rs:131`, `ftp.rs:146`). By then the `io::ErrorKind` is gone, so the UI cannot choose a message, or a retry, by kind.

## Text, paths and parsing

A file manager lives between three kinds of text. A file name on Linux is **bytes**: any sequence without `/` or NUL, not necessarily UTF-8. A `String` is UTF-8, and `len()` and slicing count bytes while a cursor counts **chars**. The screen counts **cells**, where a CJK character or an emoji takes two and a combining accent none. rcmd also reads a great deal of other people's binary formats (rpm, deb, cpio, ISO, zip), and must treat every header in them as hostile.

### Bytes, chars and cells in one function

The command line shows the part of a long command that holds the cursor. `cmdline_window` (`crates/rcmd-tui/src/ui/panel.rs:1502`) has to cut at a byte index, step by grapheme (a user-perceived character, which can be several code points) and measure in cells:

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

`OsStr` and `Path` hold the bytes as they are. `entry.rs:147` asks whether a name is hidden with `self.name.as_encoded_bytes().starts_with(b".")` instead of converting it to a `String`, and cpio keeps a member's name as an `OsString` built from its bytes, so a Latin-1 name in an archive survives the round trip.

### Slice only what you checked

An FTP reply starts with three digits. `crates/rcmd-core/src/ftp.rs:232` parses them with `get(..3)`, which returns `None` instead of panicking when byte 3 is not a char boundary:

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

An archive can name a member `../../.bashrc` or `/etc/passwd`. Every member goes through `normalize_rel` (`crates/rcmd-core/src/archive.rs:1729`), which keeps only normal components:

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

`Path::components` already understands `.`, `..`, the root and repeated slashes, so the filter is one match. `collect()` into a `PathBuf` works because `PathBuf` implements `FromIterator` of path parts. The rpm and cpio readers do the same for sizes: `rpm.rs:153` refuses more entries or a bigger store than a sane package has, and `cpio.rs:241` caps a name's length, before anything is allocated.

### Where it falls short

- **Remote names lose their bytes.** fish and sudo read a listing's names as bytes but quote them for the next command with `path.to_string_lossy()` (`fish.rs:732`), and FTP sends every name through `to_string_lossy` (`ftp.rs:665` and on) and reads its listings with `from_utf8_lossy` (`ftp.rs:511`, `527`). A remote file whose name is not UTF-8 lists, but cannot be opened or deleted there.
- **One rule written four times.** How wide a tab and a control character are is worked out in `ui/viewer.rs:484` and `:559`, `ui/diff.rs:141` and `rcmd_edit::cell_width` (`rcmd-edit/src/lib.rs:137`), and the editor's drawing repeats it (`ui/editor.rs:153`). All of them test `< 0x20`, so DEL and the C1 controls count as one cell, which ratatui does not draw, and what follows shifts left (PLAN11 D3.5). One helper would fix it once.
- **Replacement groups stop at `$9`.** The editor reads one digit after `$` (`expand_replacement`, `rcmd-edit/src/lib.rs:1578`), so `$10` is group 1 followed by "0" and `${name}` is not supported. `regex::Captures::expand` does both.

## Concurrency

rcmd has no async runtime. Background work runs on `std::thread`s, results come back on `std::sync::mpsc` channels, and cancellation is an `Arc<AtomicBool>`. The UI thread never blocks on a channel: `App::tick` (`app/mod.rs:1139`) drains every receiver with `try_recv` and reports whether anything is still running, and the front end calls it as often as `App::poll_interval` says: every 50 ms while busy and every 500 ms when idle (`BUSY_POLL`, `IDLE_POLL`). There are about 30 `thread::spawn` sites in non-test code.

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

A copy runs on its own thread and talks to the UI through a `JobHandle`: events (progress, questions) out, replies (overwrite, skip, retry) in, and atomic flags for cancel, pause and hold. A job nobody can answer must not run on, so the handle cancels it when dropped (`crates/rcmd-core/src/fsops/mod.rs:386`):

```rust
/// A job nobody holds a handle to is a job nobody can answer or stop.
impl Drop for JobHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}
```

The same rule works from the other side: `Ctx::progress` cancels the job when a `send` fails, because a failed send means the receiver is gone.

Starting a job already held (queued behind another) uses a `thread_local!` flag (`fsops/mod.rs:392`). The flag belongs to the thread that spawns the job, so nothing else can change it between setting it and spawning.

### The loop body as a function

`App::tick` is the whole loop body except waiting and drawing. That is what lets the egui window drive the same `App` once per frame, where the terminal drives it from `App::run`. `tick` takes in each source from one table, `SOURCES` (`app/mod.rs:71`), a pair of functions per source: one takes in what arrived, the other says whether it is still going. A new kind of background work is added in one place.

The rest of the frame step is the App's too, since 4.71.0: `App::frame_due` and `App::poll_interval` (`app/mod.rs:1382`, `1389`) say when to draw and how long to wait, and `App::route_exec` (`app/mod.rs:1399`) says whether a command goes to the subshell or a child of its own. Each front keeps only its own drawing and I/O. Startup's looks are one call for both, `rcmd_tui::startup::apply_looks` (`startup.rs:14`).

### Where it falls short

- **A wait that still sleeps on the UI thread.** After a signal on `proc://`, `send_signal` naps in 25 ms steps for up to 500 ms (`END_WAIT`, `app/panel.rs:3452`) until the processes have ended. They are not rcmd's children, so there is nothing to wait on short of Linux's `pidfd_open` or macOS's kqueue, and PLAN10 C6.4 kept the poll on purpose.
- **Opening an archive blocks the UI thread.** `Panel::enter_archive` (`rcmd-core/src/panel.rs:895`) builds the `ArchiveFs`, which indexes the whole archive, on the caller's thread, before the listing's grace window starts. A multi-gigabyte `.tar.xz`, or an archive listed by 7z, freezes the screen with no way to cancel (PLAN11 D5.1).
- **Process-wide statics for per-App settings.** These are statics: the editor's `TAB_SIZE`, `SHOW_WHITESPACE` and `MARGIN` (`ui/editor.rs:15-20`), the panels' `SI_UNITS` and `TIME_FORMATS` (`ui/panel.rs:1296`), the theme's `THEME`, `SPEC`, `SYNTAX_THEME` and `HIGHLIGHT` (`ui/theme.rs:204`, `334`, `335`, `365`), the clipboard's `HOSTED_CLIPBOARD` and `CLIPBOARD_OUT` (`app/clipboard.rs:9`, `11`), and in rcmd-edit `USER_SYNTAX`, `USER_SYNTAX_WARNING` and `CHOSEN` (`highlight.rs:25`, `27`, `141`). The line renderers that read them are free functions called deep inside `ui::draw`, and some of them are read outside drawing too: the editor's cursor maths (`app/mod.rs:1707`, `app/editor.rs:1640-1690`, `app/mouse.rs:49`, all through `ui::tab_size`), the free space in the connections list (`app/connect.rs:283`, `ui::size_base`), and the window's palette (`rcmd-egui/src/gui.rs:671`, `ui::base_colors`). Two `App`s in one process, or two tests in one test binary, share them: `App::new_in` calls `ui::set_editor_look` (`app/mod.rs:993`), so building a second App changes the first one's editor. `KITTY_KEYS` (`app/term.rs:8`) is a fact about the process's terminal, which the panic hook resets without an App, and belongs where it is. Moving the rest into a struct of looks the App owns and hands to the renderers is planned for after PLAN11's D3 (its "Not in this plan"), and CLAUDE.md asks that no new per-App setting become a static.
- **The editor draws tabs at the global width, not the file's.** A file's `.editorconfig` `indent_size`, or else `tab_width`, goes into `ed.prefs.tab_size` (`editorconfig.rs:34`), but drawing and the cursor maths read the global `TAB_SIZE`, which is `edit_tab_size` from the config. A tab-indented file whose `.editorconfig` says `tab_width = 4` still shows 8-wide tabs, and Tab with fill on (`rcmd-edit/src/lib.rs:987`) pads to a stop worked out at the file's width on a line drawn at the global one. Giving `Prefs` the display width and drawing with the buffer's own would also retire `TAB_SIZE` (PLAN11 D3.10).

## Two front ends, one App

rcmd's design here differs from rmut's. rmut has two `App`s that both drive a shared session. rcmd has **one** `App` and **one** `ui::draw`, and the window is a different terminal underneath them: rcmd-egui implements ratatui's `Backend` trait, keeps the cells ratatui hands it, and paints them with egui. Nearly everything the terminal build does, the window does by the same code.

### A backend that is only a cell store

ratatui computes what changed since the last frame and hands the backend only those cells. A terminal backend turns them into escape sequences. The window's backend just stores them (`crates/rcmd-egui/src/grid.rs:252`):

```rust
impl Backend for EguiBackend {
    type Error = io::Error;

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

- **The window reads the theme once.** `Gui::new` turns `ui::base_colors` into its palette once (`rcmd-egui/src/gui.rs:113`), and the backend and egui's visuals keep it. A theme picked in Appearance, or a config reload, recolours the cells but leaves the window's own background and the colour of a reset cell as they were (PLAN11 D3.8).
- **The window asks for the menus every frame.** `rcmd-egui/src/menu.rs:60` calls `App::menus()` on each frame to shape the bar to the panels, and that asks `git::in_work_tree` for both panels (`app/menus.rs:354`), which stats `.git` in every ancestor. On a hung NFS mount the window stalls with it (PLAN11 D5.6).

## unsafe and libc

A file manager needs more of the operating system than std offers: a pty for the subshell, process groups and the terminal's foreground group, `statvfs`, users and groups by name, file attributes, reflink copies, extended attributes. rcmd calls `libc` for these, in 88 `unsafe` blocks across rcmd-core and rcmd-tui (77 outside tests). rcmd-edit and rcmd-egui have none.

| Area | Where | Calls |
| --- | --- | --- |
| Subshell pty | `subshell.rs:224-341`, `582-902` | `setsid`, `TIOCSCTTY`, `dup2` in `pre_exec`; `openpty`, `read`, `write`, `ioctl` for the window size and the foreground group, `kill`, `fcntl` |
| Running a command | `app/exec.rs:46-77`, `424-521` | `sigaction`, `setpgid`, `tcsetpgrp`, `tcgetattr`, `tcsetattr`, `waitpid(WUNTRACED)`, `kill(-pid)`, `poll` |
| Free space | `mounts.rs:54` | `statvfs`, once, as `rcmd_core::statvfs` |
| Users and groups | `users.rs` | `getpwuid_r`, `getgrgid_r`, `getpwnam_r`, `getgrnam_r`, `getpwent`, `getgrent` |
| File internals | `attrs.rs`, `fsops/lowlevel.rs`, `fsops/copy.rs:408-616` | `FS_IOC_GETFLAGS/SETFLAGS`, `FICLONE`, `copy_file_range`, `SEEK_DATA/HOLE`, `mknod`, `fchown`, xattrs |
| Processes, trash, ids | `procs.rs`, `trashcan.rs`, `remote.rs`, `fish.rs` | `kill`, `sysconf`, `mktime`, `getuid`, `geteuid` |

The calls themselves are sound as far as reading them shows: `pre_exec` closures use only async-signal-safe calls, buffers are sized before the call, and return values are checked in most places. Every block has a `// SAFETY:` comment above it saying why the call cannot misbehave, and `clippy::undocumented_unsafe_blocks` in `[workspace.lints]` fails CI on a block without one.

### Where it falls short

What this section listed at 4.70.0 - three `// SAFETY:` comments for 74 blocks, blocks wider than their call, `pipe2`, four `statvfs` copies and three files of user lookups, a fixed NSS buffer, `fchown`'s result dropped and `signal` for `sigaction` - was fixed in PLAN10 C2.3 and C2.6 (4.70.17 for `fchown`), and the NSS buffer as B12 in 4.70.9.

## Testing

rcmd has 659 unit tests, which run in about 13 seconds, and an end-to-end suite of 165 tests that drives the real binary in a pseudo-terminal. The unit tests sit where the logic is pure (parsers, the job protocol, listings, archives). The e2e suite covers the rest, which in practice means most of `App`.

| Crate | Unit tests | Time | Most tested |
| --- | --- | --- | --- |
| `rcmd-core` | 420 | 3.0 s | `fsops/mod.rs` 84, `archive.rs` 41, `panel.rs` 31, `view.rs` 28 |
| `rcmd-tui` | 149 | 7.7 s | `app/mod.rs` 23, `subshell.rs` 17, `ui/mod.rs` 13, `format.rs` 13 |
| `rcmd-egui` | 45 | 1.2 s | key translation, selection, the Ctrl+O pane, menus |
| `rcmd-edit` | 45 | 0.9 s | search, replace, saving |

### A fake provider to make time visible

The grace window in [Concurrency](#concurrency) has two paths, fast and slow, and a real disk only ever takes the fast one. `SlowFs` (`crates/rcmd-core/src/panel.rs:2170`) implements `FsProvider` with a delay, so a test can drive the slow path and check that a cancelled load never lands. Because the panel only knows the trait, a test can hand it any provider.

### Scripted answers to a job

The copy job asks questions on a channel. `fn run(handle: JobHandle, mut replies: Vec<Reply>) -> Outcome` (`fsops/mod.rs:1000`) plays a list of answers against whatever the job asks and records the questions. The whole overwrite and retry protocol is tested this way, with no UI at all.

### A gate instead of a race

An e2e test that wants to cancel a copy halfway needs the copy to be halfway when the key arrives. In a debug build, `test_gate` (`fsops/copy.rs:292`) holds the copy between two files while `RCMD_TEST_COPY_GATE` names a file that exists. The test removes the file to let it go on. Cancel still works while it waits.

### The e2e suite, and running it in parallel

`tests/e2e/run.py` forks rcmd on a pty at 120 × 30, gives each test its own `$HOME` and `XDG_RUNTIME_DIR`, answers the terminal queries a real terminal would, and reads the screen back from the output. `just e2e` runs it twice, with the subshell off and on.

The tests mostly wait on a screen, so they now run side by side: `run.py -j N` runs N tests at once, each in a Python process of its own, with the CPU count as the default and a 300 s limit per test. `-j 1` runs them one after another in one process, as before, and `run.py sftp git` runs only the tests whose names hold those words. On an 8-core laptop the suite, then 135 tests, took 432 s one after another and 62 s at `-j 8` (91 s with the subshell on).

Running in parallel showed one weakness in the harness. A `Session` stopped waiting as soon as the pty went quiet, and the terminal set-up arrives before the first frame. On a loaded machine a debug build could stay quiet between the two for longer than the wait, and the test read a blank screen. `Session` now waits for something drawn. One check that read the screen after a fixed second now waits for its text.

### Where it falls short

- **Tests that wait out a delay.** `cancelled_pending_load_never_applies` (`rcmd-core/src/panel.rs:2223`) races a 250 ms delay against a 350 ms sleep, and `a_held_job_waits_and_a_paused_one_stops` sleeps twice for 200 ms (`fsops/mod.rs:1754`, `1760`). Under load they could fail, and they always cost the time. They wait to see that something does *not* happen, which only time shows, so PLAN10 C6.5 kept them on purpose.
- **Few tests use the App fixture.** `App::new_in` (`app/mod.rs:877`) builds an `App` in a temp directory, and about a dozen tests in `app/mod.rs` build one, most through `app_in` (`app/mod.rs:1794`), to run actions by name and draw the screen. `app/panel.rs` (3,754 lines) and `app/dialog.rs` (2,575) still have no tests of their own; `run_action` and most dialog handlers are reached only from the e2e suite.
- **No end-to-end suite for the window.** `tests/e2e/run.py` drives the terminal build. rcmd-egui has 45 unit tests, the menu tests among them on `App::new_in`, but nothing drives the window itself, so a fix there (4.75.11, 4.75.12) ships with a unit test and no check in the UI.

## The defects found at 4.70.0

This section is history: the defects the 4.70.0 read-through found, all fixed by 4.70.15, with the places they were at in 4.70.0. Thirteen defects came out of the read-through. B2 and B8 were reproduced; the others are certain from the code unless the last column but one says otherwise. Each was fixed in round C1 with a test that fails first, as the last column shows. B9's listing was fixed in 4.70.6, and what F3, F4 and F5 do with a FIFO or a device in 4.70.15.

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

The 4.70.0 findings were planned as seven rounds in `docs/PLAN10.md`, after rmut's R108 to R115: defects first because users can hit them, then the lints that stop the next drift, then the shape of the code. PLAN10 closed on 2026-12-03; its last release was 4.71.0.

1. **C1, the defects.** Done (4.70.1 to 4.70.16): B1 to B13 above and the remote socket directory's ownership check, each with a test that fails first, with the release builds for musl and macOS and what macOS's own unit tests found.
2. **C2, lints and hygiene.** Done (by 4.71.0, the window's tests with C4): the e2e suite in parallel; `[workspace.lints]`, resolver 3 and `rust-version` (1.88, the window 1.95); a `// SAFETY:` on every `unsafe`, which a lint now requires; one panic hook; doc comments on their own items; one `statvfs`, one user lookup, one shell quote; named constants; no `set_var` in tests; every release target built on every push. The two human-size formats stay apart on purpose.
3. **C3, split the big files.** Done (from 4.70.23), moves only: `app/mod.rs`, `ui.rs` and `fsops.rs` into directories, and `on_dialog_key` into a handler per dialog.
4. **C4, one frame step for both fronts.** Done (4.71.0): `frame_due`, `poll_interval`, `route_exec` and `startup::apply_looks`; `App::new_in` for tests in a temp directory, which reads the state file once.
5. **C5, types that say what they mean.** Done: structs for tuples, typed job replies, the checked writer passed down, one table of background sources, dialog handlers that return what happens next, `Side`, `Pane` and `Carry`. No `Overlay` enum, as the overlays are not exclusive.
6. **C6, threads that stop, and the hot paths.** Done (4.70.21 to 4.70.23): one git scanner per side, linear mark keeping, one sort for disk usage, a job that sleeps until it is told something, a proxy's words waited for, Unicode case folding in find. Kept on purpose: the kill wait's poll and the two tests that wait out a delay.
7. **C7, dependencies.** Done (4.70.19, 4.70.20): ratatui 0.30, zip 9, toml 1, bzip2 0.6 (pure Rust), git2 0.21, eframe 0.38, liblzma for xz2. Held: notify 9, which asks Rust 1.91. jwalk stays until find and dupes are ported to `dua-core`, a different API.

A second read-through, at 4.72.0, became `docs/PLAN11.md`, where current work is tracked. Its D1 (data loss and security) is done (4.72.1 to 4.74.17), D2 (the shell integration) is done through 4.75.12 but for D2.1, D2.15, D2.17 and D2.18, and D7.1 to D7.6 (where mc does better) are done. D3 to D6 - text on the screen, state and config, blocking and memory, the smaller ones - are open, and hold most of what the sections above still list.

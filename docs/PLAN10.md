# rcmd 10 - code health

**Status:** drafted 2026-12-01, from a read-through of the whole
workspace for the code guide ("rcmd code guide: Rust through a real
file manager", a Claude doc). Built: C1.1 (4.70.1), C1.2-C1.4 (4.70.2), C1.6 (4.70.3), C1.5 (4.70.4), C1.8 (4.70.5), C1.7's listing (4.70.6), C1.9 (4.70.7), C1.10 (4.70.8), C1.11 (4.70.9), C1.12 (4.70.10), C1.13 (4.70.11), C1.14 (4.70.12-4.70.14), C2.1, C1.7's rest (4.70.15), C2.2, C1.15 (4.70.16), C2.9, C2.3 (the fchown 4.70.17), C2.4, C2.5, C2.6's quoting (4.70.18), C2.8's completion, C2.7, C7 (4.70.19, 4.70.20) but notify and jwalk, C6.6 (4.70.21), C6.2 and C6.3 (4.70.22), C6.1, C6.4 (4.70.23), C3 (all four), C4 (4.71.0), C2.8's rest, C5 (all seven).
Done (2026-12-03): C1 to C7 - but for what each item
says it left (notify held, jwalk kept, no `Overlay` in C5.1, C6.4's kill wait, C6.5 kept on
purpose, C2.6's sizes on purpose). Nothing is left but those. Released: v4.70.18 and
v4.71.0, with binaries for Linux (glibc and static) and macOS (arm and
Intel).
**Baseline:** 4.70.0 (tag v4.70.0).

No features. The defects the read-through found, then the checks that
stop the next drift, then the shape of the code: big files split, the
two front ends sharing their frame step, types that say what they mean,
threads that do not pile up, and the dependencies brought current. The
rounds mirror rmut's R108-R115.

The same markers as before: **[run]** (seen happen), **[read]** (read
in the code), **[audit]** (a count or a tool's report).

## Standing constraints (unchanged)

- Keyboard-first; MC hands stay unbroken.
- `rcmd-core` stays TUI-free; threads + mpsc, no async.
- Every phase ends pty-verified, subshell on *and* off.
- A phase that touches `fsops.rs` ships with a test that fails before
  the change.
- C3 is moves only: `git diff --stat` shows moves and `use` lines,
  and nothing a user can see changes.

## Phases

### C1 - the defects

Each with a test that fails first. Bug fixes, so each ships as a patch
release when it is ready; the round need not ship at once.

- **C1.1 state.toml wiped by a bad parse** (B1) [read] - DONE
  (2026-12-01, 4.70.1). `state::load`
  returns the defaults plus a warning when the file does not parse;
  `state::update` (state.rs:398) ignores the warning and saves the
  defaults with its one change - history, hotlist, connections, edit
  positions and visits gone, by any `update` (an editor position, a
  connection, the find memory). `update` refuses to write when `load`
  warned (the warning still shows). `save` writes a temp file and
  renames it, so a crash or a second instance cannot leave half a
  file; the same for rcmd-egui's settings.rs:110. Test: a state file
  with a syntax error survives an `update` byte for byte.
- **C1.2 a crafted .rpm aborts rcmd** (B2) [run] - DONE
  (2026-12-01, 4.70.2). rpm.rs:202 takes
  `count` from an index entry into `Vec::with_capacity`; count =
  0xFFFFFFFF asks for 103 GB, and the abort skips the panic hook, so
  the terminal stays raw. Cap the capacity by what is left of the
  store (each string is at least its NUL). Test with the crafted
  header.
- **C1.3 ar's long-name table** (B3) [read] - DONE
  (2026-12-01, 4.70.2). ar.rs:67 allocates the
  `//` member at its header's size, up to 10 GB. Cap it (16 MB is far
  past any real archive) or read through `take()`. archive.rs:297's
  `with_capacity(member.size())` from a zip's central directory gets
  the same cap.
- **C1.4 an ISO that loops** (B4) [read] - DONE
  (2026-12-01, 4.70.2). iso.rs:139 recurses with
  only `MAX_DEPTH = 32`; a directory record pointing back at an
  ancestor's extent is walked fan-out^32 times. A `HashSet<u32>` of
  extents visited. Test with a two-directory image whose child points
  at the root.
- **C1.5 the editor's lossy open and save** (B6, B7) [read] - DONE
  (2026-12-01, 4.70.4). F4 on a
  file that is not UTF-8 (rcmd-edit lib.rs:248) decodes it lossily and
  says nothing; saving writes U+FFFD for every byte it could not
  decode. Opening says so and opens read-only, or asks for a codepage
  to read it in. With a codepage
  set, `encode` turns a character the codepage lacks into `&#NNNN;`;
  check `had_errors` and refuse the save with a message naming the
  character. Tests: a Latin-1 file is refused a plain save; € in a
  koi8-r buffer is refused.
- **C1.6 regex find on a slice** (B8) [run] - DONE
  (2026-12-01, 4.70.3). rcmd-edit lib.rs:1282
  and 1300 search `&text[from..]` and `&text[..upto]`, so `^`, `$`
  and `\b` match at the cut. `find_at(&text, from)`, and the backward
  wrap through `find_iter` up to `upto`. Replace All (app/editor.rs:875)
  steps one char past an empty match. Tests: find-next on `^foo` from
  mid-line; Replace All of `^` with `# ` prefixes each line once.
- **C1.7 special files as plain files** (B9) [read] - DONE
  (2026-12-01, 4.70.6, the listing; 2026-12-03, 4.70.15, the rest). entry.rs:139 classifies FIFOs, sockets and
  devices as `File`, and `perm_string` drops the type bits:
  `/dev/null` lists as `-rw-rw-rw-`. Shipped as `EntryStat::special`
  (`Special::Fifo`, `Socket`, `CharDevice`, `BlockDevice`) rather than
  new `EntryKind`s: 160 sites compare against `EntryKind::File`, copy
  among them, and what they should do with a FIFO is its own question.
  The type letter, mc's marks (`|`, `=`, `-`, `+`) and the info pane's
  kind, from local, sftp, ftp, fish and extfs listings.
  Then F3, F4 and F5. F3, the filtered view and the quick view on a
  FIFO opened it, which waits for a writer, and froze rcmd [run]; F4
  read it the same way. `FileView::open` refuses a FIFO, a socket and
  a character device before it opens anything (`Special::viewable`),
  and F3 and the filtered view refuse them before a filter command
  runs; a block device is still viewed, which the hex view is for.
  F4 refuses every special file, as mc does (4.70.15). F5 already
  made a FIFO or device again at the target (`make_node`, 83a5e30),
  and `LocalFs::open_read` refuses what is not a regular file, so a
  transfer to a remote panel and a thorough compare ask or report
  rather than wait.
- **C1.8 one panel unwatches the other** (B10) [read] - DONE
  (2026-12-01, 4.70.5).
  `update_watches` (app/mod.rs:4450) unwatches the directory a panel
  leaves; notify keeps one inotify watch per path, so with both panels
  there the other stops reloading. Unwatch only when the other panel
  is not on that path. Test: both panels on one directory, the left
  one leaves, a file created there shows in the right.
- **C1.9 sudo:// and the locale** (B5) [read] - DONE (2026-12-01,
  4.70.7). fish.rs:603 knows a password is wanted from the English
  "password is required". Decided by `sudo -n true`'s exit status.
  Found on the way: the listing script told directories from files by
  `stat -c %F`, which coreutils translates; the type comes from `%f`'s
  mode bits now.
- **C1.10 disk sizes and si_units** (B11) [read] - DONE
  (2026-12-01, 4.70.8), as `disks::human_in(n, base)`; the single
  human-size function is still C2.6's. disks/mod.rs:373
  always divides by 1024. One human-size function (C2.6) taking the
  base.
- **C1.11 NSS buffers** (B12) [read] - DONE
  (2026-12-01, 4.70.9): `users::with_buffer`, and the name-to-id
  lookups moved there from app/mod.rs (`uid_of`, `gid_of`); ui.rs's
  `getpwent` lists are C2.6's still. users.rs:32-66 and
  app/mod.rs:6869-6890 use a fixed 4096-byte buffer; a big LDAP group
  returns ERANGE and shows as a number. Grow on ERANGE, starting at
  `sysconf(_SC_GETGR_R_SIZE_MAX)`.
- **C1.12 saving loses the owner and hard links** (B13) [read] - DONE
  (2026-12-01, 4.70.10).
  rcmd-edit's save (lib.rs:303) renames a temp file into place,
  copying the mode only. Root editing a user's file makes it root's,
  and a hard-linked file is split. `fchown` the temp file to the
  original owner when running as root, and write in place when
  `nlink > 1`.
- **C1.13 the remote socket directory** [read] - DONE
  (2026-12-01, 4.70.11). remote.rs:69-79 makes
  `/tmp/rcmd-<uid>` without checking an existing one's owner, and
  `set_permissions` follows a planted symlink. `symlink_metadata`, and
  refuse one that is not a directory owned by us.
- **C1.14 the release builds** [ci] - DONE (2026-12-02, 4.70.12 to
  4.70.14). The v4.70.0 release built only the glibc Linux binary.
  musl: three ioctl requests typed `c_ulong`, glibc's, where musl's
  ioctl takes a `c_int`; they are `libc::Ioctl` (4.70.12). macOS:
  rcmd-core called Linux-only functions unconditionally - the ext2
  flag ioctls, FICLONE, `copy_file_range`, the `l*xattr` family - and
  passed a `u64` to `major`/`minor`, which take macOS's `i32` dev_t.
  The xattr calls are one set in attrs.rs, written per platform; the
  flags, the reflink and `copy_file_range` are Linux's, and macOS
  copies sparse files by SEEK_DATA or else through the plain loop
  (4.70.13). rcmd-tui's `openpty` passed `*const` pointers, glibc's
  types, where macOS's takes `*mut` (4.70.14). The Intel macOS job
  ran on `macos-13`, a runner GitHub
  retired, and sat queued until it timed out; it runs on
  `macos-15-intel`. Nothing here builds for macOS, so the release
  dry-run (`gh workflow run Release`) is the check (C2.9).

- **C1.15 the unit tests on macOS** [ci] - DONE (2026-12-03,
  4.70.16). The macOS CI job had stopped at clippy since before
  4.70.0, so its unit tests had never run. Once they did, eight
  failed. Defects: the fish commands put `--` after the first operand
  (`chmod 644 -- f`), which BSD's chmod and chown read as a file name;
  `set_mtime`'s fallback asked GNU's `date -d @`, so a BSD host got
  1970; the listing asked only GNU's `stat -c`, so a BSD host lost
  every mode and time (`stat -f '%z|%m|%Xp'` after it now). A BSD
  long-named symbol table (`#1/20` holding `__.SYMDEF SORTED`, as
  macOS writes it) and GNU's `/SYM64/` were listed as members. The
  FTP data connection asked the control socket for its peer, which
  macOS answers with EINVAL once the server has dropped it; the
  address is kept from the connect. p7zip 17 reads `@name` as a list
  file even after `--`; a member is named through `-i!`. A cancelled
  unpack killed only the tool, and Homebrew's 7z is a script around
  the real one, which went on writing; the tool runs in its own
  process group and the cancel ends the group. Tests only: group 0 is
  `wheel` on macOS; macOS's `ar` writes text files as a bare symbol
  table, so the two tests that build with it skip there; the DA1 test
  looks for the part of the reply that bash's line editor leaves.
  Checked on a macOS runner from a throwaway branch.

### C2 - lints and hygiene

- **C2.1 e2e in parallel** - DONE. `run.py -j N` (and `just e2e -j
  N`) runs the tests N at once, each in a process of its own, the CPU
  count by default, with a 300 s limit per test; `-j 1` runs them in
  one process as before, and `run.py sftp git` only the tests with
  those words in their names. 135 tests on 8 cores: 432 s one after
  another, 62 s at -j 8 (91 s with the subshell on) [run]. A `Session`
  now waits for its first frame, which a loaded machine could delay
  past the settle, and viewsearch's case check waits for its hit.
- **C2.2 the manifest** - DONE (2026-12-03). `rust-version` is 1.88
  for rcmd-core, rcmd-edit and rcmd-tui (time, plist and darling ask
  it, and the let chains), 1.95 for rcmd-egui (egui's); checked with
  both toolchains, after one `if let` guard in ui.rs's
  `entry_summary` became a match on the pair. The four lints are on
  and their 48 hits fixed by `clippy --fix`; `match_bool` allowed.
  Was: `[workspace.lints]` holding the policy, with
  `[lints] workspace = true` in each crate; `resolver = "3"`;
  `rust-version` set to the oldest toolchain that builds it; drop
  `homepage` (clippy's `redundant_homepage`, four manifests) [audit].
  Lints to start with: `unsafe_op_in_unsafe_fn`,
  `undocumented_unsafe_blocks` (after C2.3),
  `redundant_closure_for_method_calls`,
  `semicolon_if_nothing_returned`, `unnested_or_patterns` (all
  machine-fixable); `match_bool` allowed by name, as the house style.
- **C2.3 unsafe** - DONE (2026-12-03; the fchown 4.70.17). Every block
  has its `// SAFETY:`, and `undocumented_unsafe_blocks` is on, so a
  new one without fails clippy on all three targets. Narrowed: the
  getpwent and getgrent loops (moved to `rcmd_core::users`, C2.6), the
  job-control calls in exec.rs (`set_disposition`, `give_terminal_to`,
  `take_terminal_back`, one call each), `plain_cwd`'s macOS branch.
  exec.rs ignores and restores the terminal signals by `sigaction`,
  whole, where `signal` handed back only the handler. The control pipe
  is `std::io::pipe()`, close-on-exec everywhere, which took the macOS
  branch with it. Was: a `// SAFETY:` on each of the 74 blocks (3 had
  one) [audit], each block narrowed to the FFI call. `preserve_attrs`
  ignored `fchown`'s answer and set the source's whole mode after it,
  and `try_copy_file` set it before: a copy whose owner was not kept
  was setuid anyway, a root copy on a root-squashed NFS a root setuid
  program [run, as a user copying sudo]. The first set leaves 6000
  off; `preserve_attrs` chowns (the group only, for a user, as cp -p
  does), reads back whose the copy is, and puts setuid back only with
  the owner and setgid only with the group (4.70.17).
- **C2.4 the panic hooks** - DONE (2026-12-03). `reenter_terminal`
  takes raw mode and the alternate screen back on the terminal there
  is; main's hook is the only one. Was: exec.rs:102 calls
  `ratatui::init()` after
  every command outside the subshell, and each call chains another
  panic hook [read]. One `released(terminal, f)` helper restores and
  re-enters without installing a hook.
- **C2.5 doc comments on the wrong item** - DONE (2026-12-03): each
  note on the item it describes; the archive-URL one described a
  function gone since, and went with it; `locate`'s doc reads whole
  already. Was [read]: the debounce note on
  `watch_can_fire` (app/mod.rs:4475, it describes `tick_watch`); the
  archive-URL note on `NOTIFY_AFTER` (app/mod.rs:6762); the NSS note on
  `format_size` (ui.rs:2238, gone with C2.6's move); the tab-expansion note on `FileLines`
  (ui.rs:3874); the menu-bar note on `label_len` (ui.rs:4022); the
  overlay note on `save_session` (state.rs:404); the half sentence in
  `locate`'s doc (help.rs:821).
- **C2.6 one of each.** statvfs and the user lookups DONE
  (2026-12-03, with C2.3); shell quoting DONE (2026-12-03, 4.70.18):
  `rcmd_core::shell::quote`, bare only where no shell touches a
  character, for extfs, fish and the command line. The command line's
  own left `~` and `=` bare, which a shell expands at a word's start:
  a file `~root` went in as `/root` [run]: `rcmd_core::statvfs` for the four, and
  `all_users` / `all_groups` in `rcmd_core::users`. Was: `statvfs`
  (fsops.rs:354, mounts.rs:69, disks/mod.rs:154, app/mod.rs:6570) as
  one `rcmd_core::statvfs`; the user and group lookups (users.rs,
  app/mod.rs:6869, ui.rs:2192) in `rcmd_core::users`. **Left:** shell
  quoting (fish.rs:692 and 839, extfs.rs:51,
  app/mod.rs:6896) in one function in rcmd-core; human sizes (ui.rs:2164
  and 2240, disks/mod.rs:373) in one function taking the base [read].
  **Not done, on purpose:** the two formats differ by design - the
  disk list keeps a decimal at any size ("913.8G, not 935681M", an e2e
  check holds it) where the panels drop it from 100 up - and both
  already take the base.
- **C2.7 named constants** - DONE (2026-12-03): `BUSY_POLL` and
  `IDLE_POLL` (the window's repaint takes them too), `WATCH_QUIET`,
  `WATCH_LONGEST`, `DOUBLE_CLICK`, `FREE_SPACE_AGE` (the 3 s was the
  free-space re-check, not git's), `HOLD_POLL`, `FEED_DEADLINE`,
  `HANGUP_GRACE`, `CD_WAIT`, `START_WAIT`, `REPLY_TIMEOUT`, `END_WAIT`,
  the NSS buffer's `FIRST` and `LAST`, `BINARY_SNIFF` (one in
  rcmd-core, one in rcmd-edit, which does not see it). Was: the 50/500 ms poll (app/mod.rs:4358,
  gui.rs:602, shared after C4), the watch debounce 250 ms / 2 s, the
  double-click 500 ms, the git re-check 3 s, the job hold poll 50 ms,
  the subshell deadlines, the remote reply 10 s, the NSS buffer, the
  editor's 8192-byte binary sniff [read].
- **C2.8 the env in tests.** complete.rs DONE (2026-12-03): completion
  reads `$PATH`, the variable names and `$HOME` into an `Env` once, and
  a test builds its own; no test sets a variable now. The egui menu
  tests build their App with `new_in` in a temp directory (2026-12-03). Was: complete.rs:328 `set_var`s while other
  tests read the environment; the completion takes the variables it
  looks at as an argument. rcmd-egui's menu tests (menu.rs:279) build
  an `App` from the real `$HOME`'s config and state; they get a temp
  directory (C4.4).
- **C2.9 every target built on every push** - DONE (2026-12-03). CI's
  `targets` job builds the musl target on Linux and Intel macOS
  across from the arm runner, beside the test job's glibc and arm
  macOS; its `msrv` job checks rcmd-tui on 1.88 and the workspace on
  1.95, the `rust-version`s C2.2 set. Was: the release targets were
  only compiled when a tag was pushed, so musl and macOS broke
  unnoticed for weeks (C1.14). A `check` workflow on push: `cargo
  check` (or build) for the four release targets, clippy on Linux.

### C3 - split the big files

Moves only, one commit each.

- **C3.1 app/mod.rs** - DONE (2026-12-03): 1,826 lines from 7,297, in
  seven commits. watch.rs, du.rs (with `start_du` and the size
  commands from panel.rs), clipboard.rs, repo.rs (git: the scans, the
  refresh, staging, the branch list - named so it is not
  `crate::git`), and `parse_owner_spec` to `rcmd_core::users`; then
  mouse.rs, control.rs (remote control), hotlist.rs (and the visit log
  and file history), menus.rs, macros.rs, forms.rs (the dialogs'
  state, 1,620 lines), jobs.rs, term.rs (the terminal's modes), and
  the viewer's and editor's types and free helpers to viewer.rs and
  editor.rs. Each re-exported where code outside app names it; each
  item private unless another file calls it. Was (7,296 lines) [audit]: `watch.rs` (the watcher,
  debounce, `update_watches`), `git.rs` (scans, refresh, the gutter),
  `du.rs` (sizes, the du view), `clipboard.rs`, `owner.rs` (chown
  parsing, which moves to `rcmd_core::users` in C2.6). mod.rs keeps
  the `App` type, `new`, `run` and `tick`.
- **C3.2 ui.rs** - DONE (2026-12-03): `ui/mod.rs` keeps `draw`, the
  screens and the tests (640 lines); theme.rs (the themes, colour spec,
  highlight rules and their statics), panel.rs (the listing, its frame,
  info and quick view, the formats, the command line), editor.rs,
  viewer.rs, diff.rs, menus.rs (with the key bar and help) and
  dialogs.rs. Was: (6,531) into `ui/{panel,viewer,editor,dialogs,
  menus,theme}.rs`, the theme statics with the theme.
- **C3.3 fsops.rs** - DONE (2026-12-03): `fsops/mod.rs` keeps the job
  machinery (events, replies, handles, flags, `Ctx`, `spawn_with`, the
  path helpers) and the tests; copy.rs, lowlevel.rs (FICLONE,
  copy_file_range, sparse holes, xattrs), moves.rs (`move` is a
  keyword), delete.rs, checksum.rs, and three the plan had not named:
  transfer.rs (between providers, sizes, sync, extraction), pack.rs
  (zip and tar, made and edited) and modes.rs (the chmod, chown and
  chattr job). Was: (5,963) into `fsops/{copy,move,delete,checksum,
  lowlevel}.rs`, lowlevel holding FICLONE, copy_file_range, sparse
  holes and xattrs.
- **C3.4 app/dialog.rs** - DONE (2026-12-03): `on_dialog_key` is the
  key translation and a `match` of 34 lines; each dialog has its
  `on_<variant>_dialog_key(payload, key)`, 31 new beside the three that
  had one. **C3 is done.** Was: `on_dialog_key` (about 1,400 lines) becomes
  one handler per `Dialog` variant, dispatched by a `match`. The
  handlers keep the take-and-put-back for now; C5.3 changes it.

### C4 - one frame step for both fronts

The terminal's `App::run` (app/mod.rs:4338) and the window's `Gui::ui`
(gui.rs:560) write the same step twice [read].

- **C4.1** - DONE (2026-12-03): `App::frame_due(busy, last_frame)`
  and `App::poll_interval(busy)`, both fronts asking; the window's own
  `IDLE_FRAME` gone. Was: `App::frame_due()` and `App::poll_interval(busy)`: tick,
  draw when dirty, busy or the idle frame is due, take the repaint
  flag. Both fronts call them.
- **C4.2** - DONE (2026-12-03): `App::route_exec(&exec) -> ExecRoute`,
  `Shell` or `Child`, both fronts asking. Was: `App::route_exec(exec) -> ExecRoute`: subshell unless
  `Exec::Quiet`, `finish_remote_edit` after, holding quit while jobs
  run. The fronts keep only how they hand the terminal over.
- **C4.3** - DONE (2026-12-03, 4.71.0): `rcmd_tui::startup::apply_looks`
  and `open_vfs_log`; the tab size once, by `set_editor_look` in
  `App::new` (the mains and a config reload had each set it a second
  time); the window takes `-l` now, rather than saying why not. Was:
  `rcmd_tui::startup::apply_looks(&cfg)`: the six calls
  both `main.rs` make (theme, colour spec, tab size, formats, user
  syntax dir, syntax theme), returning the warnings. `set_tab_size`
  once, not twice. egui says why it skips `-l` or takes it.
- **C4.4** - DONE (2026-12-03): `App::new_in(.., AppFiles)`, the state
  and config paths an App keeps and reads; `App::new` takes them from
  the environment. The state file is read once at start, and the App's
  own reads and writes - the hotlist, the find memory, the split,
  connections, sort groups, the session - go through `load_state` and
  `update_state`; `config::load_at` reloads from the App's config. A
  text field's history still reads the state file itself. Was:
  `App::new_in(dirs)` taking its config and state paths, so
  tests build an `App` in a temp directory; `App::new` reads
  `state.toml` once instead of five times (app/mod.rs:3860-3965).
- **C4.5** - DONE (2026-12-03): the frame decision, the routing, and
  `toggle-hidden`, `swap-panels` and `mkdir` run by name on an App in
  a temp directory. **C4 is done.** Was: Unit tests for what moved: the frame decision, the exec
  routing, and a first handful of `run_action` paths through
  `new_in`.

### C5 - types that say what they mean

- **C5.1** - DONE (2026-12-03): `Side { Left, Right }` for `active`,
  `hidden`, a job's panel, the dialogs' and jobs' `panel` fields, the
  git scanners and every function that took a side as a `usize`; it
  indexes any `[T; 2]`, and `other()` is what `^ 1` was. `Pane {
  Quick(QuickView), Info { side } }` where `quick_view` and `info` were
  cleared by hand. Synchronize's flag is the compare dialog's own,
  `CompareAsk { row, to_sync }`, not `CompareState`'s: the job runs
  after the question, which is what the flag was about. No `Overlay`:
  the overlays are not exclusive - help opens over a dialog and goes
  back to it, M-h's list sits on a dialog's field, find and connect
  ask over a dialog - so one enum would lose what the fields hold; a
  stack is a design of its own, not a type for what is there. Was:
  `enum Overlay` for `dialog`, `menu`, `help`,
  `quick_search`, `field_popup`, `find`, `connect` and `compare`
  (app/mod.rs:3651), where the code keeps them exclusive by hand; and
  `enum Side { Left, Right }` for `active: usize`, `info:
  Option<usize>` and `hidden: Option<usize>`. `info` and `quick_view`
  in one enum, as its doc says they are. `compare_then_sync` moves into
  `CompareState`.
- **C5.2** - DONE (2026-12-03): `Order` for disk usage's saved order
  (with `of` and `restore`), `git::Scanned { side, dir, status }`,
  `Told { dir, cursor, marked }`, `SkipReport { title, skips }`, and
  `Asked { Known, Unknown, Stalled }` for a mount point's sizes. Was:
  Structs for tuples: `du_mode`'s `(SortKey, bool, bool,
  bool)`, the git channel's `(usize, PathBuf, Option<GitStatus>)`,
  `told`, `last_report`. `disks::sizes_of`'s `Option<Option<Sizes>>`
  as `enum Sizes { Known(..), Unknown, Stalled }`.
- **C5.3** - DONE (2026-12-03): every dialog handler, the fuzzy
  finder's, the palette's and the connections' with them, returns
  `Next::Show(Dialog)` or `Next::Close`, and `on_dialog_key` stores a
  shown one; one hand-written put-back is left in a handler (Tab's
  completion, which works on the App's dialog). `Keep` and `Open` are
  one variant: both put a dialog on screen. `Close` leaves alone what
  the action opened, and a debug build asserts nothing is shown over
  it. Was: Dialog handlers return `enum Next { Keep(Dialog), Close,
  Open(Dialog) }`, stored once by `on_dialog_key`: the 167 hand-written
  `self.dialog = Some(..)` go, and forgetting one stops compiling.
- **C5.4** - DONE (2026-12-03): `ExistsReply` and `ErrorReply`, each
  on a channel of its own, and `JobHandle::answer(Answer)` for a front
  end holding either question; `ask_error` and `decide_overwrite` match
  their own answers whole, an abort or a hung-up channel the only way
  out. The UI's `Ask` says skip and abort in its question's terms.
  Was: Typed replies per question: the overwrite question and the
  error question stop sharing `Reply` (fsops.rs:73), and `ask_error`'s
  `_ => Err(Aborted)` goes.
- **C5.5** - DONE (2026-12-03): the writer taken where it is checked,
  and `Between` (from, to, the writer, same filesystem, a move) handed
  down to `transfer_tree`, `transfer_file` and `try_transfer_file`;
  `delete_tree_fs` takes the writer. No `expect("checked ...")` left,
  and three of the seven `too_many_arguments` with them (C5.6). Was:
  `writer()` checked once: `spawn_transfer` and
  `spawn_delete_fs` pass the `&dyn FsWrite` down, and the four
  `expect("checked in ...")` go (fsops.rs:1025, 1062, 1188, 1285).
- **C5.6** - DONE (2026-12-03): `fsops::Carry { Copy, Move }` where
  a transfer took `is_move: bool`, from the keys through the form to
  `spawn_transfer`; the sync scan is a `Walk` with a method; a panel
  row takes its panel's `Look` and what it shows `Beside` the entry;
  a transfer to another filesystem names its `Target`. No
  `too_many_arguments` allowed anywhere (`editor_line`'s was not
  needed). `TransferOpts` keeps its seven bools: they are named fields,
  set by name, never a row of `true, false`. Was: Bools at the worst
  call sites: `TransferOpts`' seven, and
  the seven functions under `#[allow(clippy::too_many_arguments)]`
  take a struct or small enums.
- **C5.7** - DONE (2026-12-03): `SOURCES`, one table of (take in,
  still going) per source; `tick` runs the first halves in order and is
  busy when any second half says so. Was: One list of background sources: `App::tick` drains 17 and
  then names 14 again in its `busy` OR; a new job is added in one
  place.

### C6 - threads that stop, and the hot paths

- **C6.1 git scans** - DONE (2026-12-03): `git::Scanner`, one thread
  a side for the App's life, a request taking the place of one still
  waiting; a test holds that of three asked during a scan the middle
  one is never scanned. Was (app/mod.rs:5525): one worker per side, where the
  newest request replaces a waiting one, instead of a thread per
  directory entered and two more after every job.
- **C6.2 marks on reload** - DONE (2026-12-03, 4.70.22):
  `keep_marks_in`, a set of the names. Was (panel.rs:417, 663, 722): a `HashSet` of
  names instead of `marked.retain(|n| entries.iter().any(..))`,
  quadratic in marked × entries.
- **C6.3 du sizes** - DONE (2026-12-03, 4.70.22): the queue is a
  `VecDeque` of (index, name), the index checked against the name
  before it is used; one sort when the last size is in. Was: the entry
  by an index, not a scan, and one sort when the sizes settle instead
  of one per size.
- **C6.4 waiting without sleeping** - DONE but the kill wait
  (2026-12-03, 4.70.23): a job's flags ring a `Condvar` when they
  change, and a paused or held job sleeps on it; sftp waits for the
  proxy's stderr reader to finish, up to a second, where it slept
  100 ms - a test whose proxy speaks after it is gone failed on the
  old wait. **Left:** the wait for signalled processes to end, which
  are not rcmd's children. Linux's `pidfd_open` and macOS's kqueue
  `NOTE_EXIT` could wait on one without polling, but that is two
  platforms of unsafe code to save at most 25 ms of a half-second
  wait after F8 on `proc://`: kept as a poll, on purpose.
  Was: the held and paused job (50 ms
  naps, fsops.rs:1344 and 1584), the kill wait on the UI thread
  (app/panel.rs:3477), sftp's 100 ms for the proxy's words
  (sftp.rs:482, a race) - a `Condvar`, or `recv_timeout` on a control
  channel.
- **C6.5 the tests that sleep** - kept, on purpose (2026-12-03): both
  wait to see that something does *not* happen - a cancelled load not
  applied, a held job not begun - and only time shows an absence; a
  gate would make the assertion true by construction. Was: `cancelled_pending_load_never_applies`
  and the held/paused job tests get a gate instead of timed sleeps.
- **C6.6 find folds Unicode** - DONE (2026-12-03, 4.70.21). A word
  beyond ASCII, case ignored, is a Unicode case-insensitive regular
  expression over UTF-8 lines; with every charset, the other encodings
  keep byte needles, the word typed, lowered and raised, and
  `Seek::Either` merges the two. Was: find.rs:220 folds ASCII only, so
  "žluťoučký" misses "ŽLUŤOUČKÝ"; `regex::bytes` with `(?i)` for a
  case-insensitive search.

### C7 - dependencies

Each its own commit with its own e2e run [audit, 2026-12-01]. Done
2026-12-03 but for notify and jwalk.

- **ratatui 0.29 → 0.30** - DONE (4.70.19). One change, the egui
  backend's `type Error`; unicode-width 0.2.3 for everything, vt100-ctt
  already on it. 0.30 draws a right title over a centred one, where
  0.29 drew it the other way: four e2e checks lost the marked total's
  tail. `render_panel_frame` centres the middle title between the
  ends, so neither covers the other.
- **toml 0.8 → 1** - DONE (4.70.20). No code changed; two e2e checks
  matched the parser's words, and look for a position and a reason
  now, whatever the words.
- **git2 0.20 → 0.21** - DONE. Names (`shorthand`, `name`,
  `symbolic_target`, a status entry's `path`) are a `Result` where they
  were an `Option`; six sites.
- **bzip2 0.4 → 0.6** - DONE. libbz2-rs-sys by default: no C bzip2 in
  the static build. No code changed.
- **zip 2 → 9** - DONE. 9.7, the newest on 1.88 (9.9 asks 1.89;
  resolver 3 picks by `rust-version`). `data_start()` is an `Option`,
  known once `by_index_raw` has read the local header, which a test
  holds; a member without it is read the long way. `file_names()`
  yields `Result`s.
- **xz2 → liblzma** - DONE. The maintained fork, the same API, a
  current xz vendored; without its default `bindgen`, which would want
  libclang.
- **eframe and egui_extras 0.36 → 0.38** - DONE. `Id::unique` for the
  two window-wide ids, `Id::new` being deprecated; a wheel event
  carries its `source`. 0.38 asks Rust 1.95, the window's floor
  already. Checked by clippy and the window's unit tests; the window
  itself not opened.
- **notify 8 → 9** - held: 9 asks Rust 1.91, past rcmd-tui's 1.88, and
  brings nothing rcmd uses.
- **jwalk** - kept. Its page points to `dua-core`, which is not
  jwalk's next version but another API (`Walk`, `MultiWalk`, a
  `descend` predicate, cancellation of its own): moving find.rs and
  dupes.rs onto it is a port, for a round of its own.

## Not in this plan

- **`anyhow` out of the libraries.** rcmd-core already returns
  `io::Result`; the flattening to `String` at the connect boundary
  (C5 territory) is worth more than an error enum per module.
- **The 1,611 pedantic clippy sites.** C2.2 turns on the few that pay;
  `must_use_candidate` (365) and the cast lints (about 400) are noise
  in drawing code.
- **Fewer `.clone()`s** (448). No single site is worth a change.

## Sequencing

C1 first and in any order: each item is a bug a user can hit. C2
next, since the lints guard what follows. C3 before C4 and C5, which
are easier in files a reader can hold. C6 and C7 any time after C2;
C7's ratatui step goes before C3.2, or after it, not during.

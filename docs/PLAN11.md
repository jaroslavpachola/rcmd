# rcmd 11 - the second read-through

**Status:** drafted 2026-12-04, from a review of the whole workspace at
4.72.0, after PLAN10 closed: four independent read-throughs (the core,
the application layer, the drawing/editor/window, the shell
integration), the worst of each checked again by hand.
Built: D1.1 (4.72.1), D1.2 (4.72.2), D1.3 (4.72.3), D1.6 (4.72.4), D7.1 (4.72.5), D7.2 (4.73.0), D7.3 (4.73.1), D7.4 (4.73.2), D7.5 (4.74.0), D1.14 (4.74.1), D1.10 (4.74.2), D7.6 (4.74.3), D1.4 (4.74.4), D1.5 (4.74.5), D1.7 (4.74.6), D1.8 (4.74.7), D1.9 (4.74.8), D1.11 (4.74.9), D1.12 (4.74.10), D1.13 (4.74.11), D1.15 (4.74.12), D1.16 (4.74.13), D1.17 (4.74.14), D1.18 (4.74.15), D1.19 (4.74.16), D1.20 (4.74.17) - D1 done; D2.3 (4.75.0), D2.11 (4.75.1), D2.5 (4.75.2), D2.7 (4.75.3), D2.6 and D2.14 (4.75.4), D2.13 (4.75.5), D2.12 (4.75.6), D2.4 (4.75.7), D2.8 (4.75.8), D2.16 (4.75.9), D2.2 (4.75.10), D2.10 (4.75.11), D2.9 (4.75.12); D7.7 (4.76.0), D7.8 (4.76.1); D2.19 (4.76.2); D7.9 (4.76.3), D7.10 (4.77.0); D2.20 and D2.21 (4.77.1); D2.22 and D4.12 (4.78.0).
**Baseline:** 4.72.0 (tag v4.72.0).

No features. PLAN10 made the code say what it means; this one is about
what it still gets wrong at the edges - a remote writer that never
hears the server say no, a shell that is assumed to be at its prompt,
a name with an escape in it, a second instance writing the same state
file. The manual test plan beside it (docs/MANUAL-TESTING.md) is how
the rest gets found: what a review cannot see, a person at the keys
does.

The same markers: **[run]** (seen happen, in a pty or a test harness),
**[read]** (read in the code), **[plausible]** (read, but depends on
something not checked - says what).

## Standing constraints (unchanged)

- Keyboard-first; MC hands stay unbroken.
- `rcmd-core` stays TUI-free; threads + mpsc, no async.
- Every phase ends pty-verified, subshell on *and* off.
- A bug fix starts with a test that fails on the old code.

## Phases

### D1 - data loss and security

Each a patch release with its failing-first test.

- **D1.1 a remote transfer never hears the verdict** [read] - DONE
  (2026-12-12, 4.72.1). Kept the handles as they are and made the
  convention fish's and rclone's already followed the rule, written on
  `FsWrite::open_write`: the flush after the last write ends the file
  and is its verdict, and a read fails at its end if the far side says
  so. FTP's `Transfer` reads the reply to RETR when the data runs out
  and to STOR on the flush, failing on anything but 226/250 (452 and
  552 are `StorageFull`); `SftpFile` closes the handle on the flush and
  returns its status. The F4 upload of a remote edit never flushed;
  it does now. Tests: ftp_server.py fails RETR of `abort-*` with 426
  after half the bytes and STOR to `full-*` with 452; a unit test sees
  both fail and a good transfer after them pass on the same pool, and
  the e2e suite moves each way and finds the source kept and no half
  copy left. No SFTP failure test: the paramiko server has no way to
  refuse a close yet.
  ftp.rs:739 reads the 226/426/452 after a transfer only in
  `Transfer::drop`, to decide whether to pool the connection; an
  aborted RETR (426) is a short file counted as copied, a STOR that
  ends 452 (disk full) the same - and F6 then deletes the source.
  sftp.rs:1247 drops the `ssh2::File`'s close status alike. Give
  `FsWrite`/`FsRead` handles an explicit `finish() -> io::Result<()>`
  (fish's `SshWrite` already checks on flush) and fail the file on it.
- **D1.2 a failed zip finish replaces the archive** [read] - DONE
  (2026-12-12, 4.72.2). `spawn_pack_zip` turns the finish into the
  job's result, kind kept (`io::Error::from` the ZipError), and the
  three archive rewrites - pack zip, pack tar, edit - end in one
  `put_in_place` that renames only a finished temp and removes it
  otherwise. Tests: the e2e suite gains a file-size limit for rcmd
  (`Session(fsize=)`, RLIMIT_FSIZE with SIGXFSZ ignored), measures the
  finished archive, and packs again with the limit 8 bytes short, so
  only the central directory fails: the zip is byte for byte what it
  was and no temp is left (it failed on the old code); a unit test
  holds `put_in_place` to both outcomes.
  fsops/pack.rs:86: `zip.finish()`'s error is reported and then the
  temp is renamed over the original anyway. A failed finish is a
  failed pack: remove the temp, keep the original.
- **D1.3 a remote overwrite can lose both files** [read] - DONE
  (2026-12-12, 4.72.3). `put_staged` renames the copy over the old
  file; failing that it moves the old one aside (`.NAME.rcmd-old-PID`),
  renames the copy in and deletes the old one; if the copy still will
  not go in, the old file comes back and the copy is removed, and only
  if that fails too are both left, under names the error gives. One
  step safer than the plan's "unlink dst and retry": a server that
  refuses every rename keeps the old file. Tests: a unit test with a
  `PickyRename` destination (renames onto free names only; none at
  all; none of the staged copy) finds the new file in place, or the
  old one, and nothing beside it - the second failed on the old code;
  ftp_server.py refuses a staged upload's RNTO onto `stuck-*`, and the
  e2e suite's F5 over such a file finds the old one kept (lost on the
  old code).
  fsops/transfer.rs:482: `remove_file(dst)`, then `rename(written,
  dst)`, and on a failed rename `remove_file(written)` too. Rename
  first; unlink dst and retry only if that fails; never delete
  `written` once dst is gone.
- **D1.4 "stat failed" is taken for "nothing there"** [run] - DONE
  (2026-12-12, 4.74.4). fsops/mod.rs:563 `may_overwrite_fs` (and the
  local `may_overwrite`) treated any stat error as absent, sftp.rs:1027
  `ioerr` threw away ssh2's kind (`io::Error::other`), and fish.rs:746
  called every listing failure NotFound - so a transient error
  overwrote without the question. Both overwrite checks now go
  through `Ctx::unknown_target`: NotFound is free, anything else is an
  error question whose Retry looks again and whose Skip leaves the
  target. `ioerr` maps the SFTP status codes itself (ssh2's `From`
  knows only NotFound and AlreadyExists): permission, connection,
  space, not-a-directory and a session timeout keep their kinds. The
  fish listing script exits 2 only when nothing is there and 1 for
  what is there but cannot be listed - including a directory that
  can be entered and not read, which listed as empty and hid every
  file in it; read_dir maps only 2 to NotFound. Tests: a unit test
  copies over a file whose stat fails ConnectionReset and finds the
  question asked and the file kept (overwritten unasked on the old
  code), and NotFound still copying; the SFTP mapping is held code by
  code (all Other on the old code); the fish provider over a local
  shell finds NotFound for a missing directory only, not for a plain
  file or a file in a shut or unreadable directory (NotFound on the
  old code); the e2e suite's fish test F5s over a file in a 0333
  directory on the server and finds the question and the file kept.
- **D1.5 the terminal title carries raw names** [run] - DONE
  (2026-12-12, 4.74.5). `App::title` now drops `is_control()`
  characters and the bidi embeddings, overrides and isolates
  (U+202A-202E, U+2066-2069) from the place, so the terminal's
  `SetTitle` and the window's title both get it clean. Tests: a unit
  test names a directory with BEL, an OSC 52 and U+202E and finds the
  title free of them with the rest kept (raw on the old code); the
  e2e suite enters such a directory and finds the whole name inside
  one title sequence and no OSC 52 in the output (failed on the old
  code). The original note:
  app/mod.rs:1297 builds the title from `display_path()` and
  app/mod.rs:1331 writes it with `SetTitle`, which escapes nothing;
  `terminal_title` is on by default. A directory named with BEL and an
  OSC in it (a tarball's, a server's, a local one) ends the title early
  and the rest is the terminal's to obey - OSC 52 sets the clipboard.
  Drop `is_control()` characters (and the bidi overrides, D3.6) before
  any `SetTitle`, as `notice_escape` does elsewhere.
- **D1.6 a typed command lands in whatever runs in the shell** [run]
  - DONE (2026-12-12, 4.72.4). `Subshell::feed` clears `prompt_seen`
  on any CR or LF it passes through (both front ends feed through it),
  and `ready()` for bash, zsh and fish also wants the pty's foreground
  process group to be the shell's, as Plain always did. Tests: a unit
  test starts `cat` with a raw Enter in bash and finds the shell not
  ready while it runs, even with a prompt message forced in, and ready
  after ^D (failed on the old code); test_subshell, in every shell
  installed, starts `cat` on the Ctrl+O screen, types a command at the
  panels and finds it refused and not in cat, then run once cat ends
  (bash and fish failed on the old code; zsh not installed here).
  subshell.rs:307: for bash/zsh/fish `ready()` is `prompt_seen`, which
  only `feed_line` clears. Enter typed on the Ctrl+O screen goes
  through `feed()` and leaves it set, so after `ssh host`, `sudo -s`,
  `vim` or `cat` started there, the next command line - with its
  injected `cd` - is typed into that program: on the remote host, as
  root, as editor keys. Clear readiness on any raw Enter fed, and
  check the pty's foreground process group for every kind of shell,
  not only Plain.
- **D1.7 commands on a remote or archive panel run locally** [read] -
  DONE (2026-12-13, 4.74.6). `refuse_off_machine` in app/panel.rs
  refuses, before the expansion spends any marks, every command from
  `run_macro_command` (command line, F2, `[[commands]]`) and `run_apply`
  (C-g) while the active panel is not local, and those naming the other
  panel (`macros::names_other_panel`) while that one is not; the status
  line says why and the command line keeps the line. Run on the old
  code, the e2e test's `rm %f` in `a.tar` deleted the README beside it.
  The local temp copy route was not taken: mc refuses too.
  app/panel.rs `submit_command` with `local_cwd` (panel.rs:555) and
  exec.rs:192: subshell off, the command runs in `$HOME`; on, wherever
  the shell last was - while `%f` expands to the remote or in-archive
  name, so `rm %f` on `foo.zip://README` deletes a local README if
  there is one. Refuse as mc does ("cannot run commands on a non-local
  panel"), or run them in a local temp copy where a macro asks for one.
- **D1.8 quit from a focused pane skips the question** [read] - DONE
  (2026-12-13, 4.74.7). Both F10s now run `Action::Quit`; the unit and
  e2e tests focus each pane, press F10 and find the question (quit
  unasked on the old code).
  app/panel.rs:2496 (quick view) and :2564 (info) set `self.quit =
  true` on F10: no "Quit rcmd?", no unsaved-editor warning, no temp
  cleanup. Route through `Action::Quit`.
- **D1.9 a remote edit is not uploaded at quit** [read] - DONE
  (2026-12-13, 4.74.8). `App::finish_remote_edits` (app/connect.rs)
  takes every open editor's `EditFollowUp::Remote` (and the external
  editor's) and uploads what changed, from `quit_now`, after
  `App::run` in the terminal build and in the window's `save_once`; a
  failed upload is copied to `rescued/` beside the state file and an
  exit note printed once the terminal is restored. The quit question
  counts saved-not-uploaded edits (`unfinished_edits`). A bulk-rename
  buffer left open at quit is still dropped, as before.
  `quit_now` (app/mod.rs:1569) drains the screens and drops their
  `EditFollowUp`s; the upload only happens in `close_editor`. F4 on an
  sftp file, F2, F10, Yes: nothing uploaded, and the local copy sits in
  the scratch directory `scratch::cleanup()` deletes on exit. Run the
  follow-ups in `quit_now`, count saved-not-uploaded edits as unsaved,
  and move a rescued copy out of scratch.
- **D1.10 hotlist `m` then Esc deletes the entry** [run] - DONE
  (2026-12-12, 4.74.2). app/dialog.rs:1394: `m` removed the entry and
  saved at once; Esc (or any key that closes or replaces the dialog)
  dropped `d.moving`. A whole group went, unconfirmed. `moving` is now
  a `HotMove` - the group's way down, the index, the label - and the
  entry stays in the tree until `hotlist_put_down` takes it out and
  puts it at the end of the group being shown, following a shifted
  step of the dialog's own way down; a group is not put inside
  itself, and a move whose entry is no longer where it was takes
  nothing. While one is picked up, Esc drops the move and keeps the
  dialog, and a/g/e/d and Alt+Up/Down wait until it is put down.
  Tests: a unit test picks one up and presses Esc and finds it in the
  list (gone on the old code), moves one into a group and finds the
  dialog still in that group at its new index, and fails to put a
  group into itself; the e2e suite picks one up, Escs, then closes
  the hotlist with it in hand, and finds it on screen and in
  state.toml (all three failed on the old code); test_hotlist walks
  two rows to the group now the entry keeps its row.
- **D1.11 staging names overflow NAME_MAX** [read] - DONE (2026-12-13,
  4.74.9). `fsops::hidden_beside` builds `.{name}.rcmd-{tag}` from the
  name's bytes and falls back to `.rcmd-{tag}` past 255 bytes; copy.rs's
  staging file, transfer.rs's staging and aside names and both of
  pack.rs's temp archives use it (the archive edit's had taken the
  lowercased name). rcmd-edit's `temp_beside` had the same overflow on
  save and takes the same fallback. The backup's `{name}~` can still
  overflow by one byte: left to D1.20.
  fsops/copy.rs:513, transfer.rs:510, pack.rs:28: `.{name}.rcmd-{pid}-{n}`
  is ~16 bytes longer than the name, and a fresh copy is always staged:
  any name over ~239 bytes fails with ENAMETOOLONG (80 CJK characters).
  Fall back to a short `.rcmd-{pid}-{n}`.
- **D1.12 known_hosts is rewritten whole** [read, plausible for the
  truncation] - DONE (2026-12-13, 4.74.10). `remember_host_key` appends
  `name type base64` (the type read from the key blob, padded base64)
  with O_APPEND, a newline first if the file's last line lacks one, the
  directory made 0700 and a new file 0600; libssh2 reads the line back
  as a match. Run on the old code, the comment went (the libssh2 here
  kept the `@cert-authority` and sk lines). sftp.rs:611 writes libssh2's parsed copy over
  `~/.ssh/known_hosts`: comments go for sure; past a line libssh2
  cannot parse (`@cert-authority`, sk keys) the rest may go too, and a
  changed key there then reads as a new host. Append the one line.
- **D1.13 find reads a line whole before cutting it** [read] - DONE
  (2026-12-13, 4.74.11). `read_line_capped` reads through
  `take(MAX_LINE)` and passes over the rest of a longer line in the
  BufReader's own buffer up to the newline. The unit test holds the
  buffer under 2 x MAX_LINE on a 1 MiB line (2 MiB on the old code) and
  the next lines intact; no e2e test, memory does not show on screen.
  find.rs:619 `read_until(b'\n')` then `truncate(MAX_LINE)`: a
  content search over a multi-GB file with no newline allocates it all.
  Read through `take(MAX_LINE)` and skip to the newline.
- **D1.14 a plain copy drops the execute bit** [run] - DONE
  (2026-12-12, 4.74.1). fsops/copy.rs:472: with Preserve off a new
  file is 0666 & umask, so a script loses +x (cp keeps the source's
  mode minus umask) and a 0600 file comes out 0664 - wider, not just
  plainer. A staged overwrite also loses the old target's group.
  `staging_file` now creates with the source's permission bits, the
  kernel taking the umask off (no umask() call, which is
  process-wide and racy across threads); setuid, setgid and sticky
  still wait for Preserve. An overwrite fchowns the staged file to
  the old target's group before putting its mode back. Tests: a unit
  test copies a 0755 script and a 0600 file with Preserve off and
  finds 0755 less the umask and 0600 (0664 for both on the old code),
  then overwrites a 0640 target in another of the user's groups and
  finds both kept (the group lost with the fchown taken out); the
  e2e suite F5s both with Preserve off (failed on the old code).
- **D1.15 archive rewrites widen permissions** [read] - DONE
  (2026-12-13, 4.74.12). pack.rs's `archive_temp` makes the temp
  `create_new` beside the archive with its mode and, where allowed,
  its owner and group, for the zip pack, the tar pack and both edits
  (`TarSink::new` takes the file); members `enclosed_name()` or
  `safe_member` reject are carried raw (`raw_copy_file`, the tar
  header as it came). The unit test covers a zip and a tar.gz through
  a pack and an edit; the e2e test packs into a 0600 zip.
  pack.rs:33/271/481 create the temp with default mode: a 0600 zip is
  0644 after a file is added. Members `enclosed_name()` rejects are
  dropped from the rewrite silently. Copy mode and owner; carry odd
  members across raw.
- **D1.16 a cross-device move splits hard links** [read] - DONE
  (2026-12-13, 4.74.13). copy.rs looks `(dev, ino)` up whatever
  `nlink()` says, records only files with more than one link, and drops
  the entry at the last name (link count 1), so a reused inode is never
  taken for it. Unit test through `move_across`; the e2e test moves to
  /dev/shm (or another device it finds, else skips).
  moves.rs:137 with copy.rs:207: the first name is copied and unlinked,
  so the second's `nlink()` is 1 and it is copied again. Look up
  `(dev, ino)` whatever nlink says.
- **D1.17 extract writes in place** [read] - DONE (2026-12-13,
  4.74.14): `try_extract_file` stages through `staging_file` and renames
  over, writing in place only over a regular file with other links or
  another owner (as `copy_fresh`); a failure removes what it made. fsops/transfer.rs:666
  `File::create(dst)` follows a symlink standing at dst and leaves a
  torso on an I/O error. Stage it as `copy_fresh` does.
- **D1.18 a restore can write outside the trash's tree** [plausible:
  needs the user to restore the crafted item] - DONE (2026-12-13,
  4.74.15). `parse_info` refuses any `..` component, and in a volume's
  trash an absolute path not under the volume; such items are not
  listed. Unit test only: a volume trash is a real mount's top
  directory, shared with the desktop's trash, no place for a test. trashcan.rs:208: a
  removable drive's `.trashinfo` `Path=` with `..` or an absolute path
  is not checked. Reject both.
- **D1.19 FTP trusts a loopback PASV address** [read] - DONE
  (2026-12-13, 4.74.16). `pasv_address` takes the reply's port at the
  control connection's peer, loopback or not. Unit test only: the e2e
  FTP server is itself on 127.0.0.1. ftp.rs:291: a
  hostile server can point the data connection at the user's own
  127.0.0.1 ports. Always use the control connection's peer address.
- **D1.20 editor backups follow a planted link** [read] - DONE
  (2026-12-13, 4.74.17). `write_backup` writes `name~` through
  `temp_beside` and renames it into place; a `name~` past 255 bytes
  saves without a backup (the overflow D1.11 left).
  rcmd-edit/lib.rs:338 `fs::copy(target, "name~")` writes through a
  symlink already at `name~`. Off by default; create it `create_new`
  and rename, like `temp_beside`.

### D2 - the shell integration

The design is mc's and sound; these are the places it assumes the
shell is where rcmd left it. Each with an e2e test in `test_subshell`
(bash and fish run there; zsh where installed). docs/MANUAL-TESTING.md
§4 is the walk-through of all of them.

- **D2.1 zsh with ZDOTDIR** [read]. subshell.rs:528: an inherited
  `ZDOTDIR` is overwritten and never restored; the stubs hard-code
  `$HOME`. XDG setups (`ZDOTDIR=~/.config/zsh` in `~/.zshenv`) get a
  shell with none of their config; one set in `/etc/zsh/zshenv` never
  reads the stubs, so no hook and every command waits 30 s. Save the
  inherited value and source from it. zsh is not installed on the
  development machine: install it first, or the test cannot be seen to
  fail.
- **D2.2 fish on macOS has no hook** [read] - DONE (2026-12-13,
  4.75.10). The fish hook writes `>&27`; a unit test holds the hook
  free of /proc and fish reporting through it here. Not run on macOS
  locally. subshell.rs:553 writes to
  `/proc/self/fd/27`; macOS has no `/proc`. `builtin pwd >&27` works in
  fish (checked with 4.2.1) - the comment saying it cannot is wrong.
- **D2.3 bash prompts lose `$?`** [run] - DONE (2026-12-13, 4.75.0).
  The bash and zsh hooks keep `$?` (`local s=$?; ...; return $s`). subshell.rs:521 puts the hook
  in front of the user's `PROMPT_COMMAND`, so starship, bash-preexec,
  vte.sh and liquidprompt always see 0. `__rcmd_cwd() { local s=$?;
  builtin pwd >&27; return $s; }`.
- **D2.4 multi-line commands are typeahead** [read] - DONE
  (2026-12-13, 4.75.7). `Subshell::feed_command` writes a command of
  more than one line to a scratch script and feeds `. 'path'`
  (`source` in fish); step_subshell feeds every command through it.
  The previous script goes at the next one and with the shell.
  subshell.rs:367, the C-g apply (app/panel.rs:1515), imported mc menus
  (mcimport.rs:112): the session ends at the first line's prompt, the
  panels reload while the rest runs unseen, and a line after `vim %f`
  is typed into vim. Write the script to a temp file and feed `.
  /path` (`source` in fish), as mc does.
- **D2.5 `^U` keeps what is right of the cursor** [run] - DONE
  (2026-12-13, 4.75.2). `feed_line` sends `^E^U` for bash, zsh and fish
  and `^U` alone for plain sh (no line editor: a `^E` would be typed
  in); vi keys are documented in the README, not handled.
  subshell.rs:371: in bash and fish ^U only deletes before the
  cursor; a half-typed word after it is appended to the fed command
  (`rm -f old.txt important-file`). In vi mode the bytes are vi
  commands. Send `^E^U` (emacs) and document vi mode, or save and
  restore the line as mc 4.8 does.
- **D2.6 no giving up on a silent shell** [read] - DONE (2026-12-13,
  4.75.4). `Subshell::silent` is a hook shell holding its terminal with
  no prompt for `SILENT_AFTER` (30 s) since it started or was last given
  a line; `take_exec` gives such a shell up before routing a command,
  and a session whose start wait runs out gives it up and queues the
  command one-shot instead of dropping it. README and F1 name
  `RCMD_SUBSHELL` as the guard for rc-file `exec` lines. exec.rs:197/251,
  subshell.rs:297: `exec tmux` or `exec fish` in `.bashrc`, or a typed
  `exec zsh`, and the hook never reports; every command waits 30 s and
  fails, forever. After the first timeout, mark the subshell failed and
  fall back to one-shot execution with a status line saying so (mc
  does). Document `RCMD_SUBSHELL` as the guard for such lines.
- **D2.7 quit kills a busy shell unasked** [read] - DONE (2026-12-13,
  4.75.3). `Subshell::active` is a foreground program that is not the
  shell, or children in `/proc/<pid>/task/<pid>/children` (Linux);
  `Action::Quit` then asks with No as the default, whatever
  confirm_exit says. app/panel.rs:484,
  subshell.rs:485: SIGHUP takes `make` left behind Ctrl+O and `cmd &`
  jobs with it. Ask, as mc does ("The shell is still active. Quit
  anyway?").
- **D2.8 a slow cd ends the command early** [read] - DONE (2026-12-13,
  4.75.8). The command is fed only at the prompt the cd brings back -
  the same as counting prompts - and `CD_WAIT` is gone; a cd with no
  prompt for `START_WAIT` gives the shell up and queues the command
  one-shot. e2e only: the session runs inside an App with a live
  subshell, which the App unit tests do not have. exec.rs:260,
  `CD_WAIT` 2 s: with direnv, nvm or starship in a big repo the
  injected cd's prompt arrives late and is taken for the command's.
  Count prompts: the command is done at the prompt *after* the one the
  cd produced, however late that is.
- **D2.9 the window's pane has no TERM of its own** [read] - DONE
  (2026-12-13, 4.75.12). `Subshell::spawn_headless` sets
  `TERM=xterm-256color` and removes the outer terminal's identity
  variables; `set_subshell_headless` restarts the not yet used shell
  App::new started that way, and a respawn keeps it.
  subshell.rs:143: from a desktop, TERM is unset (less and vim
  complain); from a terminal, `xterm-kitty` and `TERM_PROGRAM` leak in
  and vt100 emulates neither. Set `TERM=xterm-256color` and drop the
  outer identity variables when headless.
- **D2.10 the window's "press Enter" wrapper** [run] - DONE
  (2026-12-13, 4.75.11). `with_pause` joins the command and the pause
  with a newline and reads into `rcmd_close`; a unit test runs it
  through sh, bash and fish with plain, `&` and commented commands (no
  e2e harness for the window).
  rcmd-egui/src/exec.rs:80: `read _` fails in fish (read-only
  variable), `cmd &;` is a bash syntax error, a trailing `# comment`
  swallows the pause. Join with a newline, and use `read` with a
  variable every shell accepts.
- **D2.11 POSIX quoting fed to fish** [run] - DONE (2026-12-13,
  4.75.1). Not per shell kind after all: `shell::quote` puts each
  backslash outside the single quotes as `"\\"`, which every shell
  reads as one; the unit test reads words back through sh, bash, zsh
  and fish where installed. rcmd-core/src/shell.rs:13:
  fish treats `\\` and `\'` as escapes inside single quotes; a name
  ending in `\` leaves fish waiting for more input and the session
  hangs. Quote per shell kind.
- **D2.12 subshell off: the terminal's modes are not restored** [read]
  - DONE (2026-12-13, 4.75.6). `execute` takes the termios after
  `ratatui::restore` and puts it back (TCSADRAIN) once the child has
  ended, before the pause and before raw mode is re-entered.
  exec.rs:17/89/488: a program that dies in raw mode leaves "Press
  Enter" unanswerable by Enter (only Ctrl+J), and crossterm records the
  broken mode as the one to restore at exit. Save termios before the
  command, restore it after.
- **D2.13 contrib/rc.sh in zsh** [read] - DONE (2026-12-13, 4.75.5).
  `local rc_file rc_status rc_pwd`, the file from `mktemp`; test_wrapper
  runs it in sh, bash (nothing left behind) and zsh where installed. `status=$?` fails where
  `status` is read-only (zsh), so the cd never happens; in bash it
  leaks a global; the pwd file is `/tmp/rc-pwd.$$`, guessable (rc.fish
  uses mktemp). `local rc_status`, and mktemp.
- **D2.14 a shell that cannot start is respawned forever** [read] -
  DONE (2026-12-13, 4.75.4, with D2.6). `respawn` counts deaths within
  5 s of the start and gives up at the third.
  subshell.rs:228/420: `SHELL=/usr/sbin/nologin` (`sudo -u www-data
  rcmd`) or an rc that exits: a new shell on every busy tick. Give up
  after a few quick deaths.
- **D2.15 terminal queries answered twice or late** [read].
  subshell.rs:249, exec.rs:357: replayed output carries queries the
  shim already answered, so the real terminal answers again into the
  shell's input; OSC 11 and `CSI ? u` are answered only at the next
  Ctrl+O; the window answers the cursor position as 1;1. Strip the
  answered queries from the replay.
- **D2.16 bytes in paths** [read] - DONE (2026-12-13, 4.75.9) for the
  directory sync: the hooks write `printf '%s\0' "$PWD"` and the
  reader splits on NUL; `Subshell::feed_cd` quotes the name's bytes
  (`shell::quote_bytes`), and for fish spells a non-UTF-8 name with
  `\xHH`, as fish reads its input as UTF-8. `%f` and the other macros
  still decode lossily: commands are strings all the way to the
  shell, a larger change left here. exec.rs:212/245 sync the directory
  with `to_string_lossy` (a non-UTF-8 directory cannot be synced), `%f`
  decodes lossily, and a newline in the cwd splits the hook message
  (subshell.rs:281). Hook writes `printf '%s\0'`; keep bytes.
- **D2.17 screen state after Ctrl+O** [read]. Back from a full-screen
  program the primary screen shows until Ctrl+L; modes a dead program
  left (mouse reporting, kitty flags) are not reset; a Plain shell with
  a chatty background job is never ready.
- **D2.18 history and the leading space** [read]. subshell.rs:372: the
  leading space keeps typed commands out of the history with
  `HISTCONTROL=ignoreboth` (Debian/Ubuntu's default) and always in
  fish - against the README's "history survives". Where it is not
  ignored (zsh's default) the injected `cd '...'` lines fill it. Decide
  which is wanted, and say so in the README. Waits on the user's
  decision.
- **D2.19 closing a shell can hang on macOS** [run in CI, for the test;
  read for the app; added 2026-12-18] - DONE (2026-12-18, 4.76.2).
  `the_windows_shell_has_a_term_of_its_own` hung the macOS job on all
  four runs that reached it, from 4.75.12: it types `exit` and drops the
  shell, and `Drop` ended in a `child.wait()` without a limit. A macOS
  process does not finish exiting while its terminal holds unread
  output, and by then nothing read it. `set_subshell_headless` drops a
  shell just started the same way, so the window could have frozen as it
  opened, and either build as it quit; neither was seen. `Subshell::reap`
  reads the pty while it waits, for `HANGUP_GRACE` after the SIGHUP and
  again after the kill. The CI test jobs have a 45-minute limit. Test:
  a shell closed as it starts, after `exit`, and with output unread is
  closed within 10 s. Linux has no such wait, so it passes on the old
  code there; the macOS job is the check, and it passed on 4.77.0.
- **D2.20 the subshell tests time out waiting for a prompt** [run; added
  2026-12-18] - DONE (2026-12-18, 4.77.1). All shells of a process kept
  their rc files in one directory, and closing a shell removed it: a
  bash still starting found no rc file, so had no hook, and never
  reported a prompt. The test of 4.76.2 closes four more shells, hence
  more failures. The app closes its old shell before it starts the next,
  so only tests met it. Each shell has a directory of its own now, and
  the scratch test, whose `cleanup` removed the one all tests share,
  works on one of its own. Test: a bash slowed at its start reports its
  prompt though another shell closes meanwhile (failed on the old code).
  The library's tests, three loops at once: 18 of 60 runs failed before,
  0 of 60 after, with D2.21.
- **D2.21 a plain sh counts as idle between two commands** [run, in the
  tests; added 2026-12-18] - DONE (2026-12-18, 4.77.1). What was left of
  D2.20's failures. `ready()` for a shell with no hook took the terminal
  being the shell's at that instant, and 100 ms without output, for a
  prompt; between two commands of one line both hold after a silent
  one, and the session ended with the rest still running. The shell now
  has to have held the terminal for `QUIET`, over every `pump`. Test:
  thirty short sleeps and a touch, polled without a pause (failed five
  times of five on the old code). No e2e test: rcmd's own polling meets
  the gap too rarely to fail on demand. A builtin that runs silently in
  sh itself (a long `while` loop) still looks idle.

- **D2.22 a signal ends rcmd with nothing saved** [run; added
  2026-12-22, asked for by the user] - DONE (2026-12-22, 4.78.0).
  SIGTERM and SIGHUP had their default action: no state, no `-P` file,
  no upload of a remote edit, the terminal left in rcmd's modes.
  `signals.rs` notes the signal; the panels' loop, the subshell session,
  a running command and "Press Enter" look at it on every pass, the
  window in `logic`, which a hidden window runs too. The way out saves
  first, uploads after, prints nothing with a macro that panics on a
  closed terminal, and ends by the same signal. A running command is
  hung up on and left after a second if it does not listen. crossterm's
  read loop never returns once the terminal has closed, so `Tty` looks
  for the hangup before asking it; and a thread ends the process if no
  loop has noticed the signal in five seconds. An ignored SIGHUP stays
  ignored. Left as they are: unsaved editor text is lost, running jobs
  are cancelled and not waited for. Tests: e2e, each way and place on
  the old code first (the state was not saved in any).

### D3 - text on the screen

- **D3.1 pick lists panic below 24 columns** [run]. ui/dialogs.rs:94,
  ui/mod.rs:397: `usize::clamp(20, width - 4)` panics when max < min -
  every pick list under 24 columns, the screen list under 28; an egui
  window can be dragged that narrow. `.max(20).min(avail)`.
- **D3.2 `draw_history` underflows at 0-2 columns** [run].
  ui/dialogs.rs:1768 `inner.width as usize - 1`. `saturating_sub`.
- **D3.3 the editor splits lines on form feed and friends** [run].
  ropey's default `unicode_lines` breaks on FF, VT, a lone CR, NEL,
  U+2028/9: `ab\fdef\n` opens as two lines, typing at End puts the
  text on the next line, line numbers disagree with compilers.
  `ropey = { version = "1", default-features = false, features =
  ["simd"] }`.
- **D3.4 newline in a name hides the rest of it** [run].
  ui/panel.rs:962 `Cell::from(String)` splits on `\n`: in Full and
  Long a file `a\nb.txt` shows as `a`; two names can look the same.
  Draw controls as `?`, as mc does.
- **D3.5 DEL and C1 shift the editor's cursor** [run]. ui/editor.rs:153,
  rcmd-edit/lib.rs:140 count them as one cell, ratatui drops them,
  everything after shifts left. `c.is_control()`, not `< 0x20`. The
  same tab/control rule is written four times (viewer.rs:477 and :554,
  diff.rs:136, `rcmd_edit::cell_width`), all missing DEL and C1: one
  helper.
- **D3.6 bidi overrides reorder names** [plausible: the terminal's
  bidi]. `invoice\u{202E}fdp.exe` reaches the terminal as is and can
  show as `invoiceexe.pdf`. Show U+202A-202E and U+2066-2069 as a
  visible marker in names and titles.
- **D3.7 wide characters counted as one** [run]. The viewer's wrap
  (ui/viewer.rs:139) cuts by characters, dropping half a CJK line; the
  editor's wrap (ui/editor.rs:166) blanks a wide character on a
  boundary; Brief mode (ui/panel.rs:700) pads by characters and pushes
  the next column; the diff (ui/diff.rs:150) pushes the separator.
  Dialog fields, the editor title and menu widths count `chars()`.
  Use the cell-aware `fit`/`tail` everywhere.
- **D3.8 the window keeps its old palette** [read].
  rcmd-egui/gui.rs:113 computes the palette once: a theme change in
  Appearance or a config reload leaves the window's base colours. And
  the window has no CJK fallback face (font.rs:18): CJK names are boxes
  there and fine in a terminal.
- **D3.9 smaller ones** [read]. Key-bar labels keep their end
  (`6…nMov`) where mc keeps the start (ui/menus.rs:62); the editor
  margin paints `header_fg` as a background, invisible in bw
  (ui/editor.rs:367); `screen_col`'s doc says 8-wide tabs, the size is
  configurable.
- **D3.10 the editor draws tabs at the global width, not the file's**
  [read; added 2026-12-16]. editorconfig.rs:34 puts a file's
  `indent_size`, or else its `tab_width`, into `ed.prefs.tab_size`,
  but the drawing and the cursor maths read the global `TAB_SIZE`
  (`ui::tab_size()`: ui/editor.rs:9 and :138, app/mod.rs:1707), which
  is `edit_tab_size` from the config. So a tab-indented file whose
  `.editorconfig` says `tab_width = 4` still shows 8-wide tabs. And
  Tab with fill on (rcmd-edit/lib.rs:987) pads to a stop worked out at
  the file's width on a line drawn at the global one, so on a line
  that holds a tab the spaces stop short of the visible column.
  editorconfig keeps two numbers, `tab_width` (how wide a tab shows)
  and `indent_size` (how far an indent goes), and Prefs has one field
  for both. Give Prefs the display width as well, and draw and place
  the cursor with the buffer's own width. That also retires the
  `TAB_SIZE` global (ui/editor.rs:15), one of the per-App settings
  CODE-GUIDE lists among the process-wide statics.

### D4 - state, config and stale indexes

- **D4.1 two instances overwrite each other's history** [read].
  state.rs:482, app/panel.rs:1365, app/hotlist.rs:229: command
  history, file history and the hotlist are written whole from this
  instance's memory, against `update`'s own doc. Merge them as visits
  are merged; the hotlist loads before an edit.
- **D4.2 the panel look in config.toml stops working** [read].
  state.rs:478 with app/mod.rs:921: `show_hidden`, `sort_key`,
  `listing`, `panels` are saved to state on every exit, so after the
  first run the config's values never apply and reload-config says
  "nothing changed". Save only what differs from the config, or
  document that state wins.
- **D4.3 config mistakes pass silently** [read]. config.rs: no
  unknown-key check (`show_hiden = true`), misspelt enum values fall
  back to defaults (`sort_key = "sizee"`), an unreadable config.toml
  loads as defaults with no word. Warn on each.
- **D4.4 errors from state writes dropped** [read]. app/connect.rs:143,
  :155, :198, app/panel.rs:1365, app/editor.rs:512/:1224,
  app/fuzzy.rs:98 ignore `update_state`'s refusal over a broken
  state.toml, while the status says "saved". One `note_state` helper.
- **D4.5 a saved connection keeps its password** [read].
  app/connect.rs:182 stores `ftp://me:secret@host` as typed, against
  the field's own doc; `redact_urls` is not applied. Redact, offer the
  keyring. Deleting a connection asks nothing; saving under a taken
  name replaces it and orphans its keyring entry.
- **D4.6 the jobs dialog points at the wrong job** [read].
  app/dialog.rs:1197 keeps an index into `self.jobs`; `drain_job`
  removes finished ones without shifting it: `c` cancels the job after
  the one under the cursor. Keep a job id.
- **D4.7 a finished job clears the wrong marks** [read].
  app/jobs.rs:389 clears `job.src_panel`'s marks wherever that panel
  is now. Only if it still shows the job's directory.
- **D4.8 the hotlist cursor after a move or rename** [read].
  app/hotlist.rs:149 moves the cursor ±1 even when the neighbour is
  filtered out; :221 puts it on the last entry after a rename.
- **D4.9 a change_dir that loads late cannot roll back** [read].
  rcmd-core/panel.rs:951: the new cwd and empty entries are committed
  before a load that may finish (and fail) after the grace. Commit in
  `finish_load`.
- **D4.10 reload after a broken state.toml reverts options** [read].
  app/reload.rs:24 decides by a `"config:"` prefix in a joined string;
  with only state.toml broken every option looks changed. Structured
  warnings.
- **D4.11 keys the panel reserves accept bindings** [read].
  app/panel.rs:2447, keymap.rs:110: C-x, Tab, Enter, Home/End, PgUp/Dn,
  Backspace are handled before the keymap; a binding on them is taken
  without a word and never fires. Warn.

- **D4.12 a panel's directory comes back on the other side** [run;
  added 2026-12-22, asked for by the user] - DONE (2026-12-22, 4.78.0).
  The state kept one directory, of the panel that was not active, and
  the right panel always took it. `panel_dirs` keeps both by side
  (`other_dir` is still written, for an older rcmd, and read where there
  is no `panel_dirs`); `restore_left_dir`, off by default, brings the
  left one back as well. A remote panel or one in an archive leaves its
  side's entry as it was, and an editor, viewer or diff on its own
  writes none. Tests: a unit test and e2e, failing on the old code.

### D5 - blocking and memory

- **D5.1 archive open on the UI thread** [read]. rcmd-core/panel.rs:680
  and :895 (from app/panel.rs:871): indexing a multi-GB .tar.xz or
  running 7z to list freezes the UI, no cancel. Through the
  pending-load worker.
- **D5.2 whole-member reads** [read]. archive.rs:300/978: zip members
  neither stored nor deflated, and everything through 7z/unrar
  `.output()`, are read whole: F3 on a 4 GB member loads 4 GB. Stream.
  Patches and mboxes (archive.rs:656) are `read_to_string`: one
  Latin-1 message and the mbox does not open.
- **D5.3 F4 has no size guard** [read]. app/editor.rs:454: a multi-GB
  log is read, copied and loaded on the UI thread. Ask above a cap, as
  the diff does.
- **D5.4 remote upload on the UI thread** [plausible]. app/connect.rs:477
  `io::copy` for an edited sftp file; the writer closes by drop, so a
  close error is lost and the status says uploaded (D1.1's `finish`).
- **D5.5 quadratic remote stats** [read]. ftp.rs:620, fish.rs:760:
  `stat` lists the whole parent; a transfer of N files costs ~2N
  listings. Hand the `Entry` from `read_dir` down.
- **D5.6 the window walks for `.git` every frame** [read].
  rcmd-egui/menu.rs:59 calls `app.menus()` each frame, which stats
  every ancestor's `.git` on both panels; a hung NFS mount stalls the
  window. Cache per directory.
- **D5.7 find cannot stop inside a file** [read]. find.rs:582: cancel
  is checked between files, and each needle reads the file again.
- **D5.8 Panelize from the find window is quadratic** [read; added
  2026-12-16]. app/search.rs:129 drops repeated paths with
  `paths.contains` on a `Vec`. That is rows times rows, and the window
  keeps every row it is sent with no cap, so Panelize on a find that
  matched 100,000 files makes billions of comparisons. Then it stats
  every path on the UI thread (:138). A file's hits arrive one after
  the other, as the listing branch at :44 already relies on, so
  dropping a row equal to the one before it is enough; a `HashSet`
  also works. The stats are the same work a listing load does, and
  could go the same way.

### D6 - smaller and documentation

- **D6.1** fsops/delete.rs:100: wipe reports transient errors through
  `ctx.error`, so Retry asks again without retrying; `with_retry`.
- **D6.2** fsops/copy.rs:52: Skip on "not enough space" reports the
  destination as skipped twice.
- **D6.3** fsops/transfer.rs:337: a remote move that skipped a child
  still tries `remove_dir` and shows "not empty".
- **D6.4** moves.rs:82 vs copy.rs:200: an EXDEV fallback asks the
  overwrite question twice; a directory moved onto a non-empty one
  errors on one device and merges across two. One rule.
- **D6.5** copy.rs:114: follow-links has no visited set; `link -> ..`
  copies ~40 levels deep until ELOOP.
- **D6.6** du_cache keyed by path alone (app/du.rs:151), shared by a
  local and an sftp `/srv/x`; cleared inside `git_refresh`.
- **D6.7** field histories and editor positions go through the global
  `state::load/update` (field.rs:332, :390), around `App.files`.
- **D6.8** the Connections dialog parses state.toml every frame
  (ui/mod.rs:294).
- **D6.9** mcimport.rs:720 `toml_str` uses `{:?}`, which is not TOML
  for odd characters; `toml::Value::String(..).to_string()`.
- **D6.10** dead code at app/mod.rs:1538/1519 (help handled earlier);
  `self.panels[0]`/`[1]` left at app/panel.rs:1596-1721 after C5.1;
  Confirm takes `y`/`n`, RenamePreview `y`/`Y`/`n`/`N`. And
  rcmd-core/entry.rs:267 is the last `#[cfg(all(test, unix))]`. It
  passes the lint today, because its unwraps sit in `#[test]` fns, but
  CLAUDE.md asks for `#[cfg(test)]` plus `#[cfg(unix)]`.
- **D6.11** docs on the wrong item, missed by C2.5: app/hotlist.rs:64,
  app/du.rs:10, app/jobs.rs:150 (says half a second, is 0.25),
  ui/panel.rs:438 and :849, ui/editor.rs:51, ui/dialogs.rs:148.
- **D6.12 the README on the shell**: `RCMD_SUBSHELL` as the guard for
  `exec` lines in rc files; that typed commands go in with a leading
  space and what that does to history; that Ctrl+O shadows nano's
  write-out; that `cd` on the command line is rcmd's (so `cd x && make`
  is not); that `exit` respawns the shell where mc quits.
- **D6.13 extracting an archive takes any failed stat for a free
  name** [read; added 2026-12-16]. app/panel.rs:2329 numbers the
  target directory with `.find(|p| symlink_metadata(p).is_err())`,
  which takes any error, not only `io::ErrorKind::NotFound` (against
  CLAUDE.md's rule). Nothing is overwritten: the `create_dir` at
  :2354 refuses a name that is there. But when the name is there and
  its stat fails for another reason (EIO, a stale NFS handle), the
  numbering stops at it, and the extract fails with "File exists"
  where the next free number should have been taken. (EACCES on the
  directory fails the `create_dir` too, with the right message.)
  Number by trying `create_dir`
  itself: next on `AlreadyExists`, report anything else. That also
  closes the gap between the stat and the create, and drops the
  `expect("some name is free")`.

### D7 - where mc does better

What a person who knows mc runs into at the keys, item by item as it
comes up in use.

- **D7.1 F9 always opens Left** [run] - DONE (2026-12-12, 4.72.5).
  app/panel.rs opened the bar on menu 0 whatever had the focus, and the
  window opened its first popup; mc drops the focused panel's menu, so
  changing the right panel's sort took F9 r z where mc takes F9 z.
  `App::f9_menu` names the focused panel's menu, and both the terminal
  bar and the window's open it; the editor's bar still opens on its
  first. Tests: the e2e suite tabs right, presses F9 and finds the
  dropdown under Right, z sorts the right panel by size and not the
  left, and the sort is there after a restart (failed on the old
  code); test_panelmenus reaches Left from Right with the arrow, as
  mc's bar does; a unit test in the window does Tab F9 z and finds the
  right panel sorted (failed with Left forced back).

- **D7.2 the sorts crowd the panel menu** [run] - DONE (2026-12-12,
  4.73.0). Left/Right held fifteen sort entries: the menu was 32 lines,
  off a 24-line screen and off the e2e suite's 30, four of them had no
  letter left to take, and none said which order was in use. mc has
  one Sort order entry and a dialog. The menus now have `&Sort
  order...` (`sort-order` in the palette; Rescan moved to `n`), and
  `Dialog::SortOrder` lists `SORT_ROWS` - the orders, Reverse, Mix
  directories and files, Case sensitive, Group by kind of file - with
  what does not apply on the panel left out by the menus' own
  `applies`, the order in use marked (*), the switches [x], and a
  letter on every line: an order's letter or Enter puts it in place
  and closes (F9 s z), a switch's or Space flips it and the list
  stays. The Help's Mouse page had a sentence broken by a line put in
  its middle; mended. Tests: a unit test opens it with F9 s, sorts by
  size with z, reverses with r and finds the list still open and
  marked, and holds the panel menu to 24 lines (32 on the old code);
  the e2e suite finds one entry and the whole menu on screen, the
  list marked, z and r doing their part and both kept after a
  restart (6 of 7 failed on the old code); test_disks and the window's
  F9 test go through the dialog.

- **D7.3 the sort list's letters are not mc's** [run] - DONE
  (2026-12-12, 4.73.1). D7.2 gave Size z and Case sensitive s, so mc's
  F9 s s flipped the case switch. `SORT_ROWS` takes mc's letters where
  mc has the line - s Size, and n e m a h u v r as they were; mc's
  Cas&e shares e with Extension in a box of its own, which one list
  cannot, so case is c and CPU, rcmd's own, p. Tests: the unit test
  and the e2e suite sort by size with F9 s s and find the list closed
  (both failed on 4.73.0); the window's F9 test does Tab F9 s s.

- **D7.4 brief columns run into each other** [run] - DONE (2026-12-12,
  4.73.2). ui/panel.rs `draw_brief_columns` put the columns side by
  side with nothing between them, so `/dir` names read as one run; mc
  draws a line. Each column but the last gives its last cell to a `│`,
  on the header and every row, so the columns keep their width and a
  click lands where it did. A user format's repeated sets still sit
  with nothing between them. Tests: a unit test draws the App in
  brief at 80x24 and finds the line inside the left panel on every
  row, and the e2e suite on rows and header (both failed on the old
  code).

- **D7.5 the window's menu text cannot be sized** [run] - DONE
  (2026-12-12, 4.74.0). A feature, asked for at the keys: the menu bar
  and dropdowns are egui's Button and Body text at egui's size, which
  the grid's font size never reached. `Window.menu_font_size` (config
  `[window]`, then window.toml) and `menu::set_menu_size`, which sets
  both styles in both themes and puts egui's back for unset; the Font
  dialog has a Menu size slider, applied live, saved on OK and put back
  on Cancel. Tests: a unit test sets the size and finds the menus'
  text at it, the grid's monospace untouched, and egui's sizes back
  when unset; the settings tests read it from `[window]`, overlay it
  and leave it out of a sparse window.toml. The window has no e2e
  suite.

- **D7.6 a long name loses its end** [run] - DONE (2026-12-12,
  4.74.3). The full and long listings let the table clip the name at
  its column's end, the brief one took the first characters, the user
  format cut with `fit`: names alike at the start and different near
  the end (statements stamped with the time, `x.csv` and `x(1).csv`)
  read the same and lost their extension. mc cuts the middle with a
  `~`. ui/panel.rs `squeeze` keeps the start and the end in cells
  (wide characters as two), and the table's name column is now
  measured - the panel's width less the fixed columns and their gaps,
  less the git mark's cell - so each listing squeezes to what it
  has. Tests: a unit test draws two such names at 120x30, full and
  brief, and finds both ends and a `~` (cut at the end on the old
  code); squeeze is held to whole names, both ends, wide characters
  and widths 0 and 1; the e2e suite finds the same in both listings
  (failed on the old code).

- **D7.7 quick search matches anywhere in the name** [run] - DONE
  (2026-12-17, 4.76.0). Asked for at the keys: C-s took the typed
  text anywhere in a name, so a few letters jumped to the middle of
  some other name first. PLAN4 S8 (3.54.0) had adopted the substring
  as mc's, but mc 4.8.33's `do_search` (panel.c) builds the glob
  `text*` with `is_entire_line`, which anchors it at the start.
  `Panel::find_match` takes `anywhere`: off, plain text matches the
  start of the name; on, anywhere, as before. Globs were anchored
  already. `quick_search_anywhere` (config, the state file and F9 >
  Options) turns it on, default off. mc's case rule follows the
  panel's sort; rcmd keeps its smartcase. Tests: a unit test finds
  `lock` no match and `car` `cargo.lock` with it off, `lock` a match
  with it on, and `*.lock` anchored either way; test_quicksearch finds
  `eta` a miss and C-s from `beta.log` not stepping on to
  `note-beta.md` (both failed on the old code), and with the key set
  finds both.

- **D7.8 lynx-like Right goes into archives** [run] - DONE
  (2026-12-18, 4.76.1). The `enter` action Right is bound to ran
  `Panel::enter`, which opens a local archive too, while F1, the
  README and the comment on `enter_or_open` say directories only; mc's
  `maybe_cd` (panel.c) takes a directory or a link to one and nothing
  else. The action now runs `Panel::enter_dir`; Enter is unchanged.
  The comment had drifted onto `enter_nested_archive` and is back.
  Tests: a unit test presses Right on a tar and finds the panel still
  local, then Enter and finds it inside; test_lynxarchive does the same
  in the UI, comes out with Left and enters a directory with Right
  (both failed on the old code).

- **D7.9 the window has no desktop clipboard** [run] - DONE
  (2026-12-18, 4.76.3). Reported at the keys, on Wayland. eframe is
  taken with `default-features = false`, and `clipboard` was not in the
  list, so egui-winit fell back to a string of its own: nothing copied
  left the window and Ctrl+V read only that string, on every platform.
  The feature is on (smithay-clipboard on Wayland, arboard elsewhere).
  Tests: a unit test reads the manifest (failed on the old one); by
  hand, both builds in a headless GNOME Shell 50 session with
  synthetic input, `wl-copy` and `wl-paste` on the other side: Ctrl+V
  in the panels and the shell, Ctrl+Insert, and a drag in the shell all
  failed before and pass now.

- **D7.10 a terminal's copy and paste keys in the window** [run] - DONE
  (2026-12-18, 4.77.0). Asked for with D7.9; a feature, in a plan that
  has none. In the pane Ctrl+Shift+C was encoded as 0x03 and
  interrupted the program, Ctrl+Shift+V was a raw ^V, Shift+Insert the
  Insert key, and egui's `MiddleClickPaste` was dropped. `keys::collect`
  makes them `Input::Copy`, `AskPaste` (the window sends egui's
  `RequestPaste`) and `Paste`; a finished drag also fills the primary
  selection. With nothing selected Ctrl+Shift+C still reaches the app
  outside the pane. Tests: unit tests on the keys and the selection;
  by hand in the headless GNOME session of D7.9, where each failed on
  4.76.3, and the viewer's Shift+drag and the editor's paste. On X11
  (Xvfb) only Ctrl+Insert was run. The viewer still has no keyboard
  selection.

## Not in this plan

- Features from issue #1 beyond OSC 52 (kitty graphics, win32 input
  mode, far2l extensions, a Far keymap): a plan of their own.
- notify 9 (MSRV 1.91) and a jwalk port: held as PLAN10 left them.
- Per-App settings out of process-wide statics: the theme (`THEME`,
  `SPEC`, `SYNTAX_THEME`, `HIGHLIGHT`), `SI_UNITS`, `TIME_FORMATS`,
  the editor's `SHOW_WHITESPACE` and `MARGIN`, the clipboard flags,
  and rcmd-edit's `CHOSEN` and `USER_SYNTAX`. They would move into a
  looks struct the App owns and hands down to the renderers, so the
  line renderers stay testable without an App. Tests in one binary
  share these settings today. The done mark: parallel `App::new_in`
  tests with different settings that keep out of each other's way.
  `KITTY_KEYS` stays global, because the panic hook resets it without
  an App. D3.10 takes `TAB_SIZE`. This goes in a plan of its own
  after D3, which works in the same `ui/` files. (From a review of an
  outside refactoring proposal, 2026-12-16. Until that lands, a test
  that changes one of these settings races every test in the same
  binary that reads it. Today only rcmd-edit's
  `a_new_theme_reaches_an_open_highlighter` changes one, the syntax
  theme, and no other test reads colours from it. A D3 or D4 test that
  changes a look, or builds an `App::new_in` from a config that sets
  one, must restore it and keep clear of tests that read it. Its other
  tasks were
  already done in PLAN10 C4 and C6.)

## Sequencing

D1 first, worst first, each its own patch release. D2 next, as one
minor release once its e2e tests stand - the shell is where users feel
rcmd most and where the review found the most. D3 and D4 can be
interleaved; D5 and D6 last. The manual test plan runs once before D1
starts (to find what this review missed) and again before the release
that closes D2.

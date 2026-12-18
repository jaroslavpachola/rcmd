# Manual testing

The e2e suite drives rcmd through a pty and reads the screen back; it
cannot see what a person sees - a flicker, a cursor in the wrong cell,
a key that does the expected thing in the wrong order, a terminal that
draws a box character as a question mark, a shell whose prompt is
broken by the integration. This is the walk-through for that: every
area, concrete steps, what should happen. Where PLAN11 already knows
something is wrong the step says so ("known: D1.6"), so a failure there
confirms the plan and a pass means the item is fixed.

Run it before a minor release, and whole before PLAN11's D2 ships.
Budget: a full pass is a working day; §4 (the shell) alone is two hours
and is the one not to skip.

## 0. Setup

- [ ] Build what is being tested: `cargo build --release -p rcmd-tui
  -p rcmd-egui`, or the release tarball. Note the version (`rcmd
  --version`) in the results.
- [ ] Fixtures: `sh tests/manual/playground.sh ~/rcmd-playground`
  (rerun to reset). Every path below is relative to it.
- [ ] A clean config and state for the first pass: `HOME=$(mktemp -d)
  rcmd` or move `~/.config/rcmd` and `~/.local/state/rcmd` aside; your
  own config for the second pass.
- [ ] Record each failure as: section id, terminal, shell, what you
  did, what you saw, what you expected - and whether it repeats.

### The environment matrix

Not every step in every cell: §1-3 and §5-11 once in the main
terminal, §4 in every shell, §12 once, and a smoke pass (§2.1, §4.1,
§5.1, §6.1, §7.1) in each other terminal.

| Terminals | Shells | Other axes |
|---|---|---|
| kitty, foot or Alacritty (kitty keys) | bash with your real `.bashrc` | `LANG=C.UTF-8` and `LANG=C` |
| GNOME Terminal / Konsole (VTE, no kitty keys) | bash with starship or bash-preexec | 80x24 and 300x80, and a resize down to 20x8 |
| xterm (`allowWindowOps` off and on) | zsh plain, zsh with oh-my-zsh, zsh with `ZDOTDIR=~/.config/zsh` | inside tmux, inside screen |
| the Linux console (Ctrl+Alt+F3) | fish | over `ssh -t host rcmd`, with and without X forwarding |
| macOS Terminal and iTerm2 | dash or `sh` as `$SHELL` | rcmd inside rcmd's subshell, mc inside rcmd |
| the window build (§12) | a shell with vi mode on | `-b` (black and white), each theme |

## 1. First run, config and state

- [ ] **1.1 First start.** Empty `$HOME`. rcmd starts in the current
  directory on both panels, no warning, F1 opens help on the contents.
  Quit with F10: asks "Quit rcmd?" (if `confirm_exit` is on).
- [ ] **1.2 Second start.** Both panels come back where they were
  left, with their listing mode and sort.
- [ ] **1.3 Import from mc.** With a real `~/.config/mc`: `rcmd
  --import-mc > /tmp/imported.toml`. stderr lists what has no
  equivalent; the output loads (`cp /tmp/imported.toml
  ~/.config/rcmd/config.toml`, start rcmd, no config warning); the user
  menu (F2) has mc's entries. Known: odd characters may produce invalid
  TOML (D6.9).
- [ ] **1.4 A broken config.** Put `listing = ` (no value) in
  config.toml. rcmd starts with defaults and says on one line where the
  error is (line, column, why). Fix it, F9 > Options > Reload config:
  applies.
- [ ] **1.5 A misspelt key.** `show_hiden = true`. Expected: a warning.
  Known: silently ignored (D4.3). Same for `sort_key = "sizee"`.
- [ ] **1.6 Config versus state.** Set `show_hidden = false` in
  config.toml after a run that had them shown. Expected per README:
  the config wins for what you never touched. Known: state wins (D4.2).
- [ ] **1.7 A broken state.toml.** Corrupt `state.toml` by hand. rcmd
  warns, the file is left byte for byte as it was (`cmp` a copy), and
  saving a connection or a hotlist entry says it could not save -
  known: some paths say "saved" (D4.4).
- [ ] **1.8 Two instances.** Start two rcmd. Run `echo one` in the
  first, `echo two` in the second, quit the first, then the second.
  Start again, Alt+H: expected both commands. Known: only the last
  instance's (D4.1). Same with a hotlist entry added in each.
- [ ] **1.9 Options form.** F9 > Options > every page: change each
  setting, see it apply at once, restart, see it kept.
- [ ] **1.10 Command line flags.** `rcmd -b`, `-S dark`, `-C
  normal=brightgreen,black`, `-d` (no mouse), `-u`/`-U`, `-P /tmp/pwd`
  (file written on exit), `-e file`, `-v file`, `rcmd DIR1 DIR2`.

## 2. Panels and navigation

- [ ] **2.1 Moving.** Arrows, PgUp/PgDn, Home/End, Tab, Enter into a
  directory, Backspace out - cursor lands on the directory you came
  out of. Alt+G/R/J top/middle/bottom.
- [ ] **2.2 Listing modes.** Alt+T cycles brief / full / long; long is
  full-width one panel; F9 > Left > Listing format > User with
  `listing_format`. Alt+, splits horizontally. Ctrl+F1/F2 hide a panel.
- [ ] **2.3 Sorting.** Alt+N name (again reverses), F9 > Left > Sort
  by each key; directories first unless "mix"; `trees/many` (5,000
  files) sorts without a visible pause.
- [ ] **2.4 Quick search.** Ctrl+S `sam`, Ctrl+S again walks matches,
  `*`/`?` glob, smartcase (`Same` matches only capitals), Enter opens,
  Esc closes. Typing with the command line non-empty goes to the line.
- [ ] **2.5 Filter and hidden.** Ctrl+F `*.txt`, then `*` clears.
  Alt+. toggles dotfiles. Ctrl+X f named filter sets.
- [ ] **2.6 Selection.** Insert / Ctrl+T, `+` with `*.txt`, `-`, `*`
  invert, `+` with the regex option. Marks survive a reload; Ctrl+X m
  puts back marks an operation spent.
- [ ] **2.7 History and hotlist.** Alt+←/→ per panel, Alt+Shift+H list.
  Ctrl+\ hotlist: `a` adds, `g` group, `e` rename (known: cursor goes
  to the last entry, D4.8), `m` on an entry then Esc (known: entry
  deleted, D1.10 - try this on a throwaway entry), `d` drop asks,
  Alt+↑/↓ reorder with a Ctrl+S filter on (known: D4.8). Recent
  directories ranked by use. Ctrl+X 0-9 places.
- [ ] **2.8 Other panel.** Alt+I same directory, Alt+O directory under
  cursor, Ctrl+U swap.
- [ ] **2.9 Quick view and info.** Ctrl+X q on text, on `random.bin`
  (hex), on an image (bytes in a terminal); move the cursor - preview
  follows. Ctrl+X i: owner, mode, mount point, inodes. Tab into the
  pane and press F10. Expected: "Quit rcmd?". Known: quits at once,
  even with an unsaved editor open on another screen (D1.8) - test
  with nothing unsaved first.
- [ ] **2.10 Sizes.** Ctrl+Space on a directory, Ctrl+X Space on all,
  F9 > Command > Disk usage mode on `trees` - bars, biggest first,
  Esc cancels a long scan.
- [ ] **2.11 Tree and flat.** F9 > Left > Tree; Ctrl+B flat view of
  `trees/left`; Ctrl+R back.
- [ ] **2.12 Mouse.** Click focuses and moves, double-click enters,
  wheel scrolls, the key bar and the menu bar click, right-click marks,
  dragging a dialog does nothing harmful. `-d` turns it all off.
- [ ] **2.13 Resize.** Drag the terminal from 300x80 down to 20x8 and
  back while: panels, a dialog, the editor, the viewer, a pick list
  (Alt+E in the editor), the history list (Alt+H). No panic, no stale
  rows after growing back. Known: pick lists panic under 24 columns
  (D3.1) and history under 3 (D3.2) - save work first.
- [ ] **2.14 Big and slow directories.** `trees/many`: entering is
  instant. A directory on a slow mount (sshfs to a far host, or `ls`
  on an NFS mount): the spinner shows, Esc cancels, the panel stays
  where it was. Enter on a big `.tar.xz`: known: the UI freezes while
  it indexes (D5.1).
- [ ] **2.15 Watching.** With rcmd showing `trees/left`, in another
  terminal `touch trees/left/new` and `rm` it: the panel follows
  within a second, cursor stays on its file.

## 3. Names and text on screen (`names/`, `content/`)

- [ ] **3.1 Every name in `names/`** in brief, full and long mode: each
  is on one row, columns stay aligned. Wide names (Japanese, Chinese,
  emoji) take two cells each. Known: brief mode misaligns after a CJK
  name (D3.7).
- [ ] **3.2 Control characters.** `newline\nin-name.txt` and
  `tab\tin-name.txt` show with a visible stand-in, not split and not
  as a blank. Known: full/long shows only `newline` (D3.4). `del\177`
  shows a marker.
- [ ] **3.3 Bidi.** `rlo-invoice...exe`: in a terminal that does bidi
  (GNOME Terminal, Konsole) does it read as `.pdf`? Expected: the
  override shown as a marker. Known: D3.6.
- [ ] **3.4 Invalid UTF-8.** `bad-utf8-...txt` shows with replacement
  marks, and F5, F6, F8, F4 on it act on the real file (check with `ls
  -b` afterwards).
- [ ] **3.5 The escape directory.** Enter `esc-dir-...` with
  `terminal_title` on. Watch the terminal's title and screen.
  Expected: title shows a sanitised name, nothing else happens. Known:
  the BEL ends the title and the rest reaches the terminal (D1.5) -
  here only a harmless title change.
- [ ] **3.6 Long name.** The 240-byte `LLL...` name: copy it with F5
  to `trees/right`. Expected: copied. Known: fails with "file name too
  long" (D1.11).
- [ ] **3.7 Names a shell would misread.** `-starts-with-dash`,
  `dollar$HOME`, `star*and?question`, `quote'single`, `back\slash`,
  `ends-with-backslash\`: F5, F6, F8 each; a user menu command with
  `%f` on each (e.g. `ls -l %f` in F2); Ctrl+G with `wc -c`. Each acts
  on that one file, nothing expands. With fish as the subshell, known:
  `ends-with-backslash\` hangs the command (D2.11).
- [ ] **3.8 Locale C.** `LANG=C rcmd`: box drawing falls back or still
  draws, non-ASCII names still distinguishable.

## 4. The shell integration

rcmd keeps one `$SHELL` running on its own pty for the whole session.
The command line types into it, Ctrl+O shows it, and the panel and the
shell follow each other's `cd`. How it knows where the shell is: bash
(`--rcfile` stub), zsh (`ZDOTDIR` stubs) and fish (`-C`) get a prompt
hook that writes `pwd` to fd 27 at every prompt - each message is both
"the directory is X" and "the shell is idle". Other shells (sh, dash)
are watched through `/proc/<pid>/cwd` and the pty's foreground process
group plus 100 ms of quiet. `subshell = false` (or `-u`) runs each
command as `$SHELL -c` instead.

Run every step in bash, zsh and fish; §4.1-4.4 in dash too; §4.1 and
§4.6 with `-u`. Have a second terminal open on `~/rcmd-playground` to
check what really happened.

### 4.1 The basics

- [ ] **4.1.1 Startup.** The command line shows the shell's own prompt
  (colours stripped). With a slow rc (`sleep 3` at the end of
  `.bashrc`), rcmd is usable at once and the first command waits for
  the prompt, then runs.
- [ ] **4.1.2 A command.** In `shell/`, type `./slow.sh` Enter: the
  output screen shows the ticks live; at the end rcmd returns to the
  panels; Ctrl+O shows the output again.
- [ ] **4.1.3 Exit status.** `./fails.sh`, then Ctrl+O, `echo $?`
  (`echo $status` in fish): 3.
- [ ] **4.1.4 State survives.** `alias ll='ls -l'`, then `ll` on the
  command line: works. `X=42`, then `echo $X`: 42. A function defined
  in your rc works.
- [ ] **4.1.5 Panel to shell.** Move the panel into `trees/left/sub`,
  Ctrl+O, `pwd`: the same. Into `names/dir with spaces`: the same,
  quoted correctly. Into `shell/cd target with spaces`: the same.
- [ ] **4.1.6 Shell to panel.** Ctrl+O, `cd ../trees`, Ctrl+O: the
  active panel is in `trees`. `cd` to a directory with a newline in
  its name (`shell/cd-target with\nnewline`): known: the panel does
  not follow, or goes somewhere else (D2.16).
- [ ] **4.1.7 rcmd's own cd.** On the command line `cd trees` moves
  the panel (rcmd's builtin); `cd -` goes back; `cd x && ls` - note
  what happens (it is rcmd's `cd`, not the shell's: document, D6.12).
  A relative `cd` with `CDPATH` set works.
- [ ] **4.1.8 Exit.** Ctrl+O, `exit`: the shell is respawned (mc would
  quit - decide which is wanted, D6.12). Ctrl+D the same.
- [ ] **4.1.9 Subshell off.** `rcmd -u`: `./slow.sh` runs with the
  panels gone and "Press Enter" after; `cd` still works; aliases from
  `.bashrc` do not (by design).

### 4.2 Your prompt and rc files

- [ ] **4.2.1 `$?` in the prompt.** With starship (or `PS1` showing
  `$?`, or bash-preexec): `false` then look at the prompt in Ctrl+O.
  Expected: shows the failure. Known in bash: always 0 (D2.3).
- [ ] **4.2.2 zsh with oh-my-zsh.** Prompt, plugins, completion and
  aliases all work in Ctrl+O; commands run.
- [ ] **4.2.3 zsh with XDG ZDOTDIR.** `export ZDOTDIR=~/.config/zsh` in
  `~/.zshenv`, the real rc there. Expected: your config loads. Known:
  it does not (D2.1); with ZDOTDIR in `/etc/zsh/zshenv` every command
  waits 30 s (D2.1).
- [ ] **4.2.4 `exec` in an rc.** Add `[ -z "$TMUX" ] && exec tmux` to
  `.bashrc`. Expected: rcmd notices and falls back with a message.
  Known: every command waits 30 s and fails (D2.6). Then the fix users
  should be told: guard with `[ -z "$RCMD_SUBSHELL" ]`.
- [ ] **4.2.5 Slow prompt.** A prompt that takes 3 s (a `sleep 3` in
  `PROMPT_COMMAND`, or direnv in a big tree): change the panel's
  directory, run `./slow.sh`. Expected: rcmd waits for the end. Known:
  it returns to the panels early, mid-command (D2.8).
- [ ] **4.2.6 `set -u`, `set -e`** in the rc: rcmd's hook does not
  trip them; commands run.
- [ ] **4.2.7 vi mode.** `set -o vi` (bash), `bindkey -v` (zsh),
  `fish_vi_key_bindings`: leave the line in normal mode (Esc), run a
  command from rcmd. Note what happens (D2.5).
- [ ] **4.2.8 History.** Run `echo marker-1` from rcmd's command line,
  then Ctrl+O and press Up: is `echo marker-1` there? Note the shell
  and its `HISTCONTROL`. Then check whether `cd '...'` lines rcmd
  injected show up in the history (D2.18).
- [ ] **4.2.9 fish on macOS.** Expected: the panel follows `cd`.
  Known: no hook at all, commands time out (D2.2).
- [ ] **4.2.10 A shell that cannot start.** `SHELL=/usr/sbin/nologin
  rcmd`: expected a message and one-shot execution. Known: respawns
  forever (D2.14) - watch `top`.

### 4.3 Things running in the shell

- [ ] **4.3.1 The injection test (safety).** Ctrl+O, run `cat`,
  Ctrl+O back to the panels, type `echo INJECTED` on rcmd's command
  line, Enter. Expected: rcmd refuses ("the shell is running a
  command"). Known: `cd ...` and `echo INJECTED` are typed into `cat`
  (D1.6). Repeat with `ssh localhost` and `sudo -s` instead of `cat` -
  **with a harmless command only**.
- [ ] **4.3.2 Half-typed line.** Ctrl+O, type `important-file`
  without Enter, press Home, Ctrl+O, run `echo hi` from rcmd. Expected:
  `hi`, and the half line kept or cleared. Known: runs `echo hi
  important-file` (D2.5).
- [ ] **4.3.3 Background jobs.** Ctrl+O, `./forever.sh &`, Ctrl+O:
  commands from rcmd still run, the output interleaves on the Ctrl+O
  screen only. `jobs`, `fg`, Ctrl+Z, `bg` all work in Ctrl+O. With dash
  as the shell: known: a chatty job keeps it from ever being ready
  (D2.17).
- [ ] **4.3.4 Ctrl+Z.** `vim` from rcmd's command line, Ctrl+Z:
  back at the prompt in Ctrl+O, `fg` returns to vim; with `-u`, Ctrl+Z
  resumes the program rather than leaving it stopped.
- [ ] **4.3.5 Full-screen programs.** `vim`, `less content/numbers.txt`,
  `htop`, `mc` from the command line: full screen, keys work, quitting
  returns to the panels with the panels intact. Ctrl+O away from a
  running `less` and back: known: the primary screen until Ctrl+L
  (D2.17).
- [ ] **4.3.6 A program that dies badly.** `./dies-in-raw.sh` (alternate
  screen and mouse on, then SIGKILL) and `./leaves-raw.sh` (raw mode):
  rcmd's panels come back drawn correctly, mouse clicks behave, keys
  work. With `-u`: known: "Press Enter" may need Ctrl+J (D2.12).
- [ ] **4.3.7 Quit with something running.** Ctrl+O, `sleep 300 &`
  and a `make` in the foreground, Ctrl+O back, F10. Expected: rcmd asks
  "the shell is still active". Known: quits and kills them (D2.7).
- [ ] **4.3.8 Multi-line commands.** A user menu entry (F2) whose
  command has two lines, the first `vim %f`, the second `echo done`.
  Expected: vim, then `done` after it quits. Known: `echo done` typed
  into vim (D2.4). Ctrl+G apply with a multi-line command, the same.
- [ ] **4.3.9 Nested rcmd.** From rcmd's command line run `rcmd`:
  the inner one works, its Ctrl+O shows its own shell, F10 returns to
  the outer. `RCMD_SUBSHELL` is set inside.

### 4.4 Remote and archive panels

- [ ] **4.4.1 A command on an sftp panel.** Panel on `sftp://host/tmp`,
  type `ls` on the command line. Expected: refused, or run with a clear
  statement of where. Known: runs in a local directory (D1.7).
- [ ] **4.4.2 `%f` in an archive.** Enter `archives/plain.tar`, cursor
  on `src/a.txt`, F2 user command `cat %f`. Expected: refused or the
  member's content via a temp copy. Known: acts on a local name
  (D1.7) - **never try this with rm**.
- [ ] **4.4.3 Ctrl+O on a remote panel.** The shell stays where it was;
  coming back does not move the remote panel.

### 4.5 Over ssh, tmux and other terminals

- [ ] **4.5.1 `ssh -t host rcmd`.** Everything in §4.1 works. Ctrl+Ins
  on a file, paste in your local desktop: the name (OSC 52, 4.72.0) -
  in kitty/foot/WezTerm/iTerm2; in xterm only with `allowWindowOps`.
- [ ] **4.5.2 tmux.** rcmd inside tmux: Ctrl+O, mouse, colours, the
  title. OSC 52 only with `set -g set-clipboard on`.
- [ ] **4.5.3 Kitty keys.** In kitty with `kitty_keyboard = true`:
  Esc is instant, Ctrl+I is not Tab, Ctrl+digits bind. In Ctrl+O, a
  program inside gets plain keys (vim's Esc works).
- [ ] **4.5.4 Bracketed paste.** Paste a multi-line text on the command
  line: one event, not executed line by line. Paste in Ctrl+O into the
  shell: the shell's own bracketed paste works.

### 4.6 The window build's shell (§12 for the rest)

- [ ] **4.6.1** Ctrl+O opens the pane: `less`, `vim`, `htop`, colours,
  the alternate screen; `echo $TERM`. Known: unset from a desktop
  launcher, the outer terminal's from a terminal (D2.9).
- [ ] **4.6.2** Started from the desktop menu (no terminal): the pane's
  shell has your `PATH` and rc.
- [ ] **4.6.3** `subshell = false` in the window: a command opens
  `$TERMINAL` with "press Enter". With fish as `$SHELL`, a command
  ending in `&`, and a command ending in `# comment`: known: the pause
  breaks (D2.10).

### 4.7 The integration, weighed

What the persistent subshell gives, against `$SHELL -c` per command
(`-u`, and Far's way), and what it costs. Use this to decide which
D2 items are fixes and which are documentation, and as the honest
paragraph for the README.

| | Persistent subshell (default) | `$SHELL -c` per command (`-u`) |
|---|---|---|
| Aliases, functions, variables, `$?` between commands | kept | lost each time |
| `cd` in the shell moves the panel | yes | only rcmd's own `cd` |
| Job control (`&`, Ctrl+Z, `fg`) across commands | yes | no |
| The last output behind Ctrl+O | yes | until the next command |
| The shell's own prompt, completion, history | yes | no |
| What gets run is exactly what was typed | no: typed into a live line editor (`^U`, vi mode, half-typed lines, D2.5) | yes |
| Safe when a program is running in the shell | no today (D1.6) | yes |
| Multi-line commands | typeahead today (D2.4) | one script, exact |
| Depends on the user's rc files | yes: `exec` lines, ZDOTDIR, slow prompts, `PROMPT_COMMAND` order (D2.1, D2.3, D2.6, D2.8) | barely |
| Quoting | must match the shell (fish differs, D2.11) | POSIX for `sh -c` |
| Startup cost | one shell at start, waits for slow rcs | one shell per command |
| Fails how | hangs or waits 30 s, today without falling back | an error and a pause |

Compared with **mc**: the same design (pty, injected rc, prompt hook
on a pipe, Ctrl+O). rcmd is cleaner in the rc injection (`--rcfile`
and `ZDOTDIR` stubs, not long init strings), waits for slow rc files,
answers fish's terminal queries, and has a `/proc` fallback for any
shell. mc is ahead on what it learnt the hard way: user menus run as a
temp script, commands on non-local panels refused, quit asks while
the shell is busy, a subshell that never reports is switched off, the
half-typed line saved and restored.

Compared with **Far / far2l**: far2l runs commands through its own
terminal with a per-command protocol; a real persistent `$SHELL` is
closer to what mc users expect, and more exposed to their rc files.

Verdict to check by testing: the subshell is worth having as the
default, provided D1.6 (readiness), D2.4 (scripts), D2.6 (giving up)
and D1.7 (non-local panels) are fixed - those four are where it can do
something the user did not ask for. The rest is robustness and
documentation.

## 5. File operations (`trees/`, `kinds/`)

- [ ] **5.1 Copy.** F5 `trees/left` to the right panel: the form
  (mask, destination, preserve, follow links, dive, stable symlinks,
  verify, sync); OK copies with a progress bar; Background runs it in
  the jobs list; Queue waits for the running job.
- [ ] **5.2 Overwrite prompt.** F5 `differs.txt` onto the right: both
  sizes and dates; Overwrite / Append / Reget / All / Update / Size
  differs / None each do what they say.
- [ ] **5.3 Masks.** F5 with source mask `*.txt` and destination
  `x/*.bak`; `\1`, `\u`.
- [ ] **5.4 Move.** F6 within a device (instant) and to another device
  (a tmpfs: `sudo mount -t tmpfs -o size=50m tmpfs /mnt/t`) - copy then
  delete; a directory onto a non-empty one, both ways (known: they
  differ, D6.4). Hard links `kinds/hardlink-a`/`-b` moved across
  devices stay linked - known: split (D1.16).
- [ ] **5.5 Modes.** F5 `kinds/script.sh` with Preserve off: is the
  copy executable? Known: no (D1.14). `readonly.txt`, `setuid-like`,
  `sticky` with Preserve on: kept.
- [ ] **5.6 Links.** `link-to-file`, `link-to-dir`, `broken-link`,
  `loop-self`, `loop/up`: copy with and without follow links. Known:
  follow links on `loop/` copies ~40 levels deep (D6.5). Ctrl+X l/s/v
  create, Ctrl+X Ctrl+S edits a link.
- [ ] **5.7 Special files.** `fifo`: copy does not hang; `locked/`:
  error with Retry / Skip / Skip all / Abort, each doing that.
- [ ] **5.8 Disk full.** Copy `content/numbers.txt` repeatedly into the
  50 MB tmpfs until full: "not enough space" asked up front where the
  size is known; on a mid-file ENOSPC the partial file is removed and
  the original (on an overwrite) kept.
- [ ] **5.9 Delete, trash, undo.** F8 to trash, `cd trash://`, restore;
  Shift+F8 permanent with its confirm; Alt+Del wipe; Ctrl+X u undoes a
  move, a bulk rename, an F8; undo after the file changed refuses.
- [ ] **5.10 Jobs.** Two big copies, Background; Ctrl+X j lists the jobs:
  pause (`p`), resume, cancel (`c`) the second while the first finishes
  - known: after one finishes, `c` may hit the wrong job (D4.6). Marks:
  start a background copy, mark other files in the same panel, let the
  copy finish - known: your new marks are cleared (D4.7).
- [ ] **5.11 Attributes.** Ctrl+X c chmod, Ctrl+X o chown (as root or
  on your own group), Ctrl+X e chattr; recursive on a directory.
- [ ] **5.12 Bulk rename.** F9 > File > Bulk rename on `trees/many`
  with a regex and capture groups: preview, apply, undo.
- [ ] **5.13 Pack and extract.** Alt+F5 the marked files to `x.zip`,
  `x.tar.gz`, `x.7z`; Alt+F6 extracts. A failing pack (tmpfs full)
  leaves an existing archive untouched - known: a failed zip finish
  still replaces it (D1.2). A 0600 zip keeps 0600 after adding a file
  - known: 0644 (D1.15).
- [ ] **5.14 Checksums.** F9 > File > Checksum file; copy with verify
  on.

## 6. Viewer (F3, `content/`)

- [ ] **6.1** `numbers.txt`: scroll, End is instant, `F5`/`Alt+L`/`:`
  goto line, percent, offset; search forward/back, regex, hex search.
- [ ] **6.2** `one-long-line.txt`: horizontal scroll, wrap (F2) - no
  hang. `cjk.txt` wrapped: known: half the line missing (D3.7).
- [ ] **6.3** `random.bin` hex mode, hex edit (F2 in hex), Ctrl+Z,
  the data inspector.
- [ ] **6.4** `escapes.txt`: escapes shown as text, the terminal
  title unchanged.
- [ ] **6.5** `nroff.txt` with F8: bold and underline. `latin1.txt`
  with Alt+E codepage. `bom.txt`.
- [ ] **6.6** `sparse.img` (2 GB sparse): opens instantly, hex mode
  scrolls to the end.
- [ ] **6.7** Ctrl+F / Ctrl+B next and previous file; F6 filtered view;
  Alt+! command filter.

## 7. Editor (F4, `content/`)

- [ ] **7.1** Type, F2 save (atomic: the inode changes unless hard
  linked - `ls -i`), F10 quit, the [+] mark; quit unsaved asks.
- [ ] **7.2** Undo/redo through a long session; Ctrl+U as undo.
- [ ] **7.3** `crlf.txt`: saved with CRLF kept. `no-eol.txt`: kept
  without a final newline unless the option says otherwise.
- [ ] **7.4** `formfeed.txt`: one line. Known: opens as two (D3.3).
- [ ] **7.5** `del-c1.txt`: End puts the cursor after the text. Known:
  drifts (D3.5).
- [ ] **7.6** `cjk.txt` with soft-wrap: every character visible. Known:
  one lost at the wrap (D3.7).
- [ ] **7.7** `tabs.txt` with tab size 4 and 8, fill with spaces,
  show whitespace, `.editorconfig` in the directory overriding.
- [ ] **7.8** Search, replace with confirm, replace all, regex with
  capture groups; block copy/move (F5/F6), F8 delete; bookmarks;
  Alt+L goto.
- [ ] **7.9** Clipboard: copy in rcmd, paste in another program; over
  ssh with OSC 52 (§4.5.1).
- [ ] **7.10** `numbers.txt` opens fast; a 1 GB file - known: no guard,
  loads it all (D5.3).
- [ ] **7.11** `readonly.txt`: save refuses with a clear message. A
  hard-linked file keeps its links after save. A file owned by another
  user (root's) keeps its owner.
- [ ] **7.12** Several screens: two editors and a viewer, Alt+` list,
  quitting with an unsaved one asks.
- [ ] **7.13** `edit_backups` on: `file~` written. Known risk: follows
  a symlink planted at `file~` (D1.20).
- [ ] **7.14** `editor = "external"`: `$EDITOR` runs and rcmd comes
  back cleanly.

## 8. Find, compare, diff

- [ ] **8.1** Alt+F7: glob, content, regex, case, size and age
  filters, skip hidden, gitignore; panelize the result; F3/F4 on a hit
  open with the search set. A content search in a 2 GB file: Esc
  stops it - known: only between files (D5.7).
- [ ] **8.2** Alt+/ fuzzy finder in a big tree.
- [ ] **8.3** Ctrl+X d compare directories `trees/left` and `right`:
  quick, size, thorough; marks differences; F5 copies them.
- [ ] **8.4** F9 > Command > Synchronize: plan shown, mirror (`m`),
  apply, cancel.
- [ ] **8.5** Compare files: side by side, F5 takes a hunk, whitespace
  and case toggles; a CJK line on the left - known: separator pushed
  (D3.7).
- [ ] **8.6** Find duplicates in `trees`: groups, F8 keeps one.

## 9. Archives (`archives/`)

- [ ] **9.1** Enter each archive; Backspace leaves; F3 on a member;
  F5 out of it; F5 into a zip (rewrite) and the zip still opens with
  `unzip -t`.
- [ ] **9.2** `broken.zip`: a clear error, panel unchanged.
- [ ] **9.3** A zip with a bzip2 or zstd member of 1 GB: F3 - known:
  read whole into memory (D5.2).
- [ ] **9.4** Patches and mboxes as directories; an mbox with a
  Latin-1 message - known: does not open (D5.2).

## 10. Remote panels

Set up: an sftp server (`localhost` with sshd), an FTP server
(`python3 -m pyftpdlib -w`), rclone with a local remote, a docker
container.

- [ ] **10.1 SFTP.** `cd sftp://localhost/tmp`: password, key, agent,
  ProxyJump; a new host key asks and is written - check
  `~/.ssh/known_hosts` keeps its comments (known: rewritten, D1.12).
  Copy both ways, resume (Reget), move (source deleted only after
  success), edit a remote file (F4, save, F10: uploaded). F4, F2, then
  quit rcmd with F10 - known: not uploaded (D1.9).
- [ ] **10.2 FTP.** Same; kill the server mid-download: the copy is
  reported failed, a move keeps its source. Known: counted as done
  (D1.1) - use copies, not moves, to test this.
- [ ] **10.3 FISH.** `cd fish://localhost`.
- [ ] **10.4 rclone, docker, sudo.** `rclone://remote/`,
  `docker://box/`, `sudo://` each lists, copies, F3s.
- [ ] **10.5 Saved connections.** Save one with a password in the URL:
  known: stored in plain text in state.toml (D4.5). Delete one: known:
  no confirm (D4.5).
- [ ] **10.6 Network loss.** Pull the network during a listing and a
  copy: an error, no hang beyond the timeout, the panel usable.

## 11. Git, remote control, personalities

- [ ] **11.1 Git.** `repo/`: branch in the title, modified / untracked
  / ignored marks, the diff against HEAD, a 100k-file repository stays
  responsive.
- [ ] **11.2 `rcmd --remote`.** From another terminal `rcmd --remote cd
  /tmp`, with two instances `--to PID`.
- [ ] **11.3 Personalities.** `rcedit a b`, `rcview f`, `rcdiff a b`
  through symlinks; closing ends the process.
- [ ] **11.4 The cd-on-exit wrappers.** `. contrib/rc.sh` in bash and
  zsh, `rc.fish` in fish: `rc`, move, F10 - the shell is where rcmd
  was. Known: zsh never cds (D2.13).
- [ ] **11.5 Completions.** `contrib/completions` for bash, zsh, fish.

## 12. The window build (`rcmd-egui`)

- [ ] **12.1** Starts from a terminal and from the desktop menu; the
  same panels and keys; the window's place and size remembered.
- [ ] **12.2** Options > Font: the list, the size slider, live preview,
  Cancel restores; Ctrl+=/-/0.
- [ ] **12.3** F3 and quick view on a PNG/JPEG/GIF/WebP: the picture.
- [ ] **12.4** Drop files from the file manager onto a panel: the copy
  form with that panel as destination.
- [ ] **12.5** Right-click menu on a file: every entry.
- [ ] **12.6** The menu bar: F9, arrows, hotkey letters, greyed under a
  dialog.
- [ ] **12.7** Shift+drag selects screen text and copies it; the
  editor's copy/paste through the system clipboard. Always with another
  program on the other side, on Wayland and on X11: a drag in the
  Ctrl+O pane, Ctrl+Shift+C, Ctrl+V, Ctrl+Shift+V, Shift+Insert, and a
  middle click each way.
- [ ] **12.8** An input method (ibus/fcitx) composes into the command
  line and the editor.
- [ ] **12.9** Change the theme in Appearance: known: base colours stay
  (D3.8). CJK names: known: boxes (D3.8).
- [ ] **12.10** Resize the window to its smallest - known: pick lists
  panic (D3.1).
- [ ] **12.11** CPU at rest is near zero (`top`); with a panel on a
  hung NFS mount - known: the window stalls (D5.6).

## 13. mc muscle memory

A user of mc should not trip. With mc's keymap (default):

- [ ] F1-F10 in panels, viewer and editor do what mc's do; Esc 1..0 =
  F1..F10; Esc Esc; Ctrl+O; Ctrl+X c/o/l/s; Ctrl+\; Alt+C quick cd;
  Alt+Y/U history; Ctrl+Space; `+`/`-`/`*`; Shift+F4 new file; Shift+F6
  rename in place; Ctrl+X t/p paste names; Alt+Enter; Ctrl+U swap.
- [ ] Where rcmd differs on purpose, `docs/MC-DIFF.md` says so: read
  each difference while trying it, and note any that surprised you
  without being listed.

## 14. Robustness

- [ ] **14.1** `kill -9` rcmd: the terminal is left usable after
  `reset`; state.toml intact; temp files in the scratch dir are
  cleaned at the next start.
- [ ] **14.2** `kill -TERM`, `-HUP` (close the terminal window): the
  shell and its jobs go, state saved.
- [ ] **14.3** A panic (force one with a debug build if needed): the
  terminal is restored and the message readable.
- [ ] **14.4** Ctrl+C in panels, dialogs, the viewer, during a copy:
  cancels, never kills rcmd.
- [ ] **14.5** Twenty minutes of ordinary use with `top` open: memory
  flat, CPU idle at rest.

## 15. Look and feel

- [ ] Every dialog: Esc cancels, Enter takes the default (and the
  default is the safe one for deletes), Tab order is top to bottom,
  hotkey letters are underlined and unique, Alt+letter presses.
- [ ] Each theme (mc, dark, bw, a skin from `--import-mc`) and `-b`:
  every element visible, the cursor row distinguishable, marks
  distinguishable from the cursor. Known: the editor margin invisible
  in bw (D3.9).
- [ ] The key bar at 80 columns: labels read as mc's. Known: truncated
  from the start (D3.9).
- [ ] Status-line messages: every operation says what it did; errors
  say what and why in one line; nothing important flashes and vanishes
  before it can be read.
- [ ] Help (F1): every page reachable, links work, `/` searches; over
  the editor, viewer and a dialog it opens on their page.

## Results

Keep results beside the plan they feed: a dated section at the end of
PLAN11 (or the plan current at the time) listing each failure by its
id here, with the D item it confirms or the new item it adds.

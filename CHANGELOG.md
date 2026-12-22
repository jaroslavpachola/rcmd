# Changelog

## 4.78.0 - 2026-12-22

- **Closing the terminal window no longer loses the session.** When
  rcmd was ended by a closed terminal, a logout or a plain `kill`,
  nothing was saved: the panels' directories and sort orders, the
  command history and the visited directories were as the last F10 had
  left them, and a remote file saved in the editor was not uploaded.
  Now it leaves as F10 does, without asking: the state is saved, the
  `-P` file written, edits uploaded and the terminal put back, also
  from the Ctrl+O shell and while a command runs. Running copies are
  cancelled and unsaved text in an editor is still lost. rcmd-egui does
  the same. Under `nohup`, a closed terminal left rcmd running at full
  CPU; it ends now.
- **Each panel's directory comes back on its own side.** After quitting
  from the right panel, the left panel's directory came back on the
  right and the right one's was forgotten. The right panel now starts
  where the right panel was. The left one still starts where your shell
  is; `restore_left_dir = true`, or "Left panel starts where it last
  was" in the options, brings it back too. `rcedit`, `rcview` and
  `rcdiff` leave the remembered directories alone.

## 4.77.1 - 2026-12-18

- **With a plain sh, a line of several commands is waited for to its
  end.** After a command that printed nothing, rcmd could take the
  moment before the next one started for the shell's prompt, and go
  back to the panels while the rest of the line still ran. The shell
  now has to hold its terminal for a tenth of a second first. bash,
  zsh and fish report their prompt themselves and were not affected.

## 4.77.0 - 2026-12-18

- **rcmd-egui takes a terminal's copy and paste keys.** In the Ctrl+O
  shell, Ctrl+Shift+C interrupted the running program as Ctrl+C does,
  Ctrl+Shift+V and Shift+Insert pasted nothing, and neither did a
  middle click. Now Ctrl+Shift+V and Shift+Insert paste, in the shell,
  the panels and the editor, Ctrl+Shift+C copies what is selected on
  the screen, and a middle click pastes what was last selected, here
  or in another program. Text selected with the mouse can be pasted
  into other programs with a middle click too. The window keeps these
  keys for itself, so a `[keys]` binding for one no longer works there.

## 4.76.3 - 2026-12-18

- **Copy and paste in rcmd-egui reach other programs.** The window was
  built without its link to the desktop clipboard, on Wayland and X11
  alike, and kept copies to itself without a word: text copied from
  the shell, the editor, the viewer or the panels never arrived
  anywhere else, and Ctrl+V pasted only what the same window had
  copied. Both now go through the desktop's clipboard.

## 4.76.2 - 2026-12-18

- **Closing the subshell cannot hang rcmd.** When it closed its shell,
  rcmd waited for it to end for as long as that took. On macOS a shell
  does not finish exiting while its terminal holds output nobody has
  read, so rcmd could have frozen as it quit, and `rcmd-egui` as it
  started, where it closes one shell and starts another (since
  4.75.12). rcmd now reads what is left while it waits, and waits well
  under a second.

## 4.76.1 - 2026-12-18

- **Lynx-like Right enters directories only.** With lynx-like motion
  on, Right on a `.tar.gz` or a `.zip` went into the archive, though
  the help says it only enters directories, as mc's does. It now
  leaves an archive alone, like any other file; Enter goes into it as
  before.

## 4.76.0 - 2026-12-17

- **Quick search matches the start of a name, as mc's does, and
  anywhere in it only if you ask.** C-s and M-s found the typed text
  anywhere in a name, so a few letters often landed on a name that
  only had them in the middle, not where someone used to mc expected.
  They now match from the start of the name, as mc does; wildcards
  and smartcase work as before. To match anywhere, turn on "Quick
  search anywhere in the name" in F9 > Options, or set
  `quick_search_anywhere = true` in config.toml.

## 4.75.12 - 2026-12-13

- **The shell inside rcmd-egui knows what terminal it is in.** Started
  from a desktop, the window's shell had no `TERM` at all, and `less`
  and `vim` complained; started from a terminal, it took that
  terminal's `TERM` and identity (`xterm-kitty`, `TERM_PROGRAM=...`),
  and programs spoke to a terminal that was not there. It now gets
  `TERM=xterm-256color`, what the window draws, and the outer
  terminal's identity variables are left out.

## 4.75.11 - 2026-12-13

- **rcmd-egui's terminal window waits for Enter in every shell.** A
  command run from the window opens in a terminal emulator that waits
  for Enter before it closes. That pause failed in fish, and after a
  command ending in `&` or in a `# comment` it either broke the
  command or never came, so the window closed before you could read
  it. It now works in sh, bash, zsh and fish, whatever the command
  ends with.

## 4.75.10 - 2026-12-13

- **fish works as the subshell on macOS.** rcmd's prompt hook for fish
  reported the directory through `/proc`, which macOS does not have,
  so there fish never seemed to reach its prompt and every command
  waited. The hook now writes to its channel directly, as the bash and
  zsh ones do.

## 4.75.9 - 2026-12-13

- **Odd directory names no longer lose the shell and the panels each
  other.** The shell told rcmd its directory one line at a time, so a
  directory with a newline in its name came back in pieces and the
  panel stayed where it was. Going the other way, a directory whose
  name is not valid UTF-8 was turned into one that does not exist
  before the shell was sent there. Both now travel as the exact bytes
  of the name, in bash, zsh, fish and plain sh.

## 4.75.8 - 2026-12-13

- **A slow `cd` in your shell no longer cuts a command short.** Before
  running a command, rcmd moves the shell to the panel's directory, and
  waited at most two seconds for that. With direnv, nvm or a `cd`
  function that takes longer, the command went in early, and the `cd`
  finishing was taken for the command finishing: the panels came back
  while it still ran. rcmd now waits for the `cd`, however long it
  takes (giving the shell up after 30 seconds, as above).

## 4.75.7 - 2026-12-13

- **Commands of several lines run as one in the shell.** Ctrl+G's
  command for each marked file, and multi-line user-menu entries (mc's
  imported ones among them), were typed into the shell line after
  line. rcmd took the shell's first prompt for the end and came back to
  the panels while the rest still ran unseen, and a line after one that
  starts a program - `vim %f` - was typed into that program. They now
  go into a small script that the shell runs in one go, as mc does.

## 4.75.6 - 2026-12-13

- **A program that crashes in raw mode no longer breaks the terminal.**
  With the subshell off, a command that died while it had the terminal
  in raw mode (or with echo off) left it that way: "Press Enter to
  return to rcmd" ignored Enter, and only Ctrl+J got you back. The
  terminal's settings are now put back as soon as the command ends.

## 4.75.5 - 2026-12-13

- **The `rc` wrapper works in zsh.** `contrib/rc.sh`, the function that
  leaves your shell in rcmd's last directory, saved rcmd's exit status
  in a variable named `status`, which zsh does not allow, so in zsh the
  directory change never happened; in bash it left that variable
  behind. Its temporary file was also named after the shell's process
  number, which anyone on the machine could guess. It now uses local
  variables and a file made by `mktemp`.

## 4.75.4 - 2026-12-13

- **rcmd gives up on a shell that cannot work, and runs commands on
  their own instead.** Two ways the shell behind Ctrl+O could leave
  rcmd stuck:
  - A shell that stops reporting its prompt - `exec tmux` or
    `exec fish` at the end of `.bashrc`, or `exec zsh` typed - made
    every command wait 30 seconds and then dropped it, forever. Now,
    after those 30 seconds, rcmd stops using that shell, runs the
    command on its own, and says so on the status line.
  - A shell that exits as soon as it starts (`SHELL=/usr/sbin/nologin`
    under `sudo -u`, an rc file that exits) was started again many
    times a second. After three quick exits it is given up.

  The subshell has `RCMD_SUBSHELL=1` set; the README now shows how an
  rc file can use it to skip its `exec` line inside rcmd.

## 4.75.3 - 2026-12-13

- **Quitting asks when the shell is still running something.** F10
  ended the shell behind Ctrl+O whatever it was doing: a build left
  running there, or a job started with `&`, was killed without a word.
  rcmd now asks "The shell is still active. Quit anyway?", as mc does,
  even with "Ask before quitting" off. (Background jobs are noticed on
  Linux; elsewhere only a program in the foreground.)

## 4.75.2 - 2026-12-13

- **A command from the panels no longer picks up what you left typed
  in the shell.** rcmd clears the shell's line before typing a command
  into it, but the key it used only deletes what is left of the
  cursor. A word left half-typed after the cursor on the Ctrl+O screen
  was stuck onto the end of the command: `touch made` ran as
  `touch madeXYZ`, and worse with `rm`. The whole line is cleared now
  in bash, zsh and fish. With vi key bindings the clearing keys mean
  something else; the README says how to live with that.

## 4.75.1 - 2026-12-13

- **fish no longer hangs on a name ending in a backslash.** rcmd
  quoted names the POSIX way, and fish reads a backslash inside single
  quotes differently: a directory or file whose name ends in `\` left
  fish waiting for the quote to close, and the shell behind Ctrl+O
  hung. Names are now quoted so that sh, bash, zsh and fish all read
  them the same.

## 4.75.0 - 2026-12-13

The first of the shell-integration fixes (PLAN11 D2); the rest follow
in 4.75.x.

- **Your bash prompt shows the real exit status again.** rcmd puts a
  small hook in front of bash's `PROMPT_COMMAND` to follow the shell's
  directory, and it reset `$?` to 0 on its way. Prompts that show
  whether the last command failed - starship, liquidprompt,
  bash-preexec, the terminal's vte.sh - always saw success. The hook
  now hands the status back as it found it (in zsh too).

## 4.74.17 - 2026-12-13

- **The editor's backup no longer writes through a link someone left
  for it.** With backups on, saving first copied the old file onto
  `name~`. If a symbolic link already stood at that name - in a shared
  directory, one put there by someone else - the copy went wherever it
  pointed. The backup is now written as a new file and renamed into
  place, replacing any link. A file whose name is too long to take the
  `~` is now saved without a backup, where before the save failed.

## 4.74.16 - 2026-12-13

- **An FTP server can no longer make rcmd connect to your own
  machine.** For each transfer an FTP server names an address and port
  for the data connection. rcmd already ignored the address unless it
  was this machine's own (127.0.0.1), so a hostile server could make
  it connect to a service listening only locally. Now the port alone
  is taken, always at the server's own address.

## 4.74.15 - 2026-12-13

- **A USB stick's trash can no longer restore a file anywhere it
  likes.** Each item in a trash comes with a small file saying where
  it came from, and restoring puts it back there. On a removable drive
  anyone can write that file, and rcmd believed it: a path with `..`
  in it, or one naming a place off the drive such as your shell's
  startup file, was where a restore would write. Such items are now
  left out of the trash listing.

## 4.74.14 - 2026-12-13

- **Extracting from an archive no longer writes through a link, or
  leaves half a file.** A file copied out of an archive was written
  straight into its target. If a symbolic link stood there, the
  contents went to whatever the link pointed at, and if reading the
  archive failed partway, the target was left cut short. It is now
  written beside the target and renamed over it when complete, as
  ordinary copies are: a link there is replaced, and a failed extract
  leaves the old file as it was.

## 4.74.13 - 2026-12-13

- **Moving hard-linked files to another disk keeps them one file.** A
  file with two names, moved together to another filesystem, arrived
  as two separate files: the first name was copied and removed, which
  left the second looking like a file of its own, so it was copied
  again. It now arrives as one file with both names, as a copy already
  did.

## 4.74.12 - 2026-12-13

- **Changing an archive keeps its permissions and all its members.**
  Adding a file to a zip or tar, or deleting, renaming or making a
  directory inside one, rewrites the archive. The new copy got default
  permissions, so a private (0600) archive became readable by others,
  and a member whose name climbs out of the archive (`../file`, or an
  absolute path) was silently left out of a zip, or made a tar's
  rewrite fail. The rewrite now keeps the archive's permissions, and
  its owner and group where it can, and carries such members across
  unchanged.

## 4.74.11 - 2026-12-13

- **Searching file contents no longer reads a huge file into memory.**
  A regular-expression content search (Alt+F7) reads a line at a time
  and looks at no more than the first 64 KiB of each, but it read the
  whole line into memory before cutting it. A file with no line breaks
  in it, such as a disk image or a large binary, was read in whole,
  however big. Now only those 64 KiB are read and the rest of the line
  is skipped.

## 4.74.10 - 2026-12-13

- **Trusting a new server no longer rewrites your known_hosts.** When
  you accepted an unknown host's key, rcmd wrote out its own parsed
  copy of `~/.ssh/known_hosts` over the file: your comments were lost,
  and so could be lines it does not understand, such as
  `@cert-authority` entries and security-key hosts. It now adds the
  one new line at the end, as ssh does, and leaves the rest alone.

## 4.74.9 - 2026-12-13

- **A file with a very long name can be copied and saved.** A copy is
  first written under a hidden name next to its target, made of the
  file's name and some 16 bytes more, and the editor saves the same
  way. A name that fits a directory but has less room than that to
  spare - about 240 bytes, or 80 Chinese or Japanese characters -
  failed with "File name too long". The hidden name is now short
  whenever the long one would not fit, for copies, moves, packing into
  an archive and the editor's save.

## 4.74.8 - 2026-12-13

- **Quitting no longer loses an edit to a remote file.** A file on a
  server is edited through a local copy that goes back up when the
  editor closes. Saved with F2 in an editor left open on another
  screen, then F10 from the panels, the change never reached the
  server, and the local copy was deleted with rcmd's other scratch
  files. Now quitting asks first ("1 remote edit is not uploaded
  yet"), and then uploads it. One that cannot go up is copied to
  `~/.local/state/rcmd/rescued/` and rcmd says where after it exits.
  Closing rcmd-egui's window does the same.

## 4.74.7 - 2026-12-13

- **F10 in Quick View or the Info pane asks before quitting.** With
  the cursor in one of those panes, F10 quit at once: no "Quit rcmd?"
  even with "Ask before quitting" on, no warning about an editor with
  unsaved changes on another screen, and the viewers' scratch files
  left behind. It now asks and cleans up as F10 does everywhere else.

## 4.74.6 - 2026-12-13

- **A command typed inside an archive no longer runs on your own
  files.** Commands always run on this machine, but inside an archive
  (or on a server, or in the trash) `%f` names a file that is in there,
  not here. So `rm %f` on a file inside `foo.tar` deleted the file of
  the same name next to the archive, if there was one, and `%D` of a
  panel showing a server was your home directory. rcmd now refuses
  these commands as mc does, and says so on the status line: on a panel
  that is not a local directory nothing runs - typed, from the F2 menu
  or with Ctrl+G - and `%F`, `%D`, `%T`, `%U` and `%S` are refused while
  the other panel is not a local directory. A refused line stays on the
  command line, to run after a `cd`.

## 4.74.5 - 2026-12-12

- **A directory's name can no longer send commands to your terminal.**
  rcmd puts the current directory in the terminal's title, and wrote
  it out exactly as named. A directory whose name holds a bell and an
  escape sequence - one unpacked from someone's archive, or on a
  server - ended the title early, and the terminal then obeyed the
  rest: it could, for one, overwrite your clipboard. Control
  characters and the Unicode direction overrides are now left out of
  the title, in the terminal and the window alike.

## 4.74.4 - 2026-12-12

- **A copy asks when it cannot tell whether the target is there.** Before
  writing a file rcmd looks whether one is already there, to ask about
  overwriting it. When that look failed for any reason - a dropped
  connection, a refused SFTP request, a directory on a fish server
  that can be entered but not read - rcmd took it for "nothing there"
  and overwrote the file without asking. Now only a real "no such
  file" counts as free; anything else is asked about with Retry, Skip
  or Abort, and the file is left alone until you choose.

## 4.74.3 - 2026-12-12

- **A long name keeps its end.** A file name too long for its column
  was cut off at the end, which is where names that start alike
  differ: two bank statements named by the time they were made, or a
  file and its `(1)` copy, read the same, and the extension was gone.
  Now the middle gives way, as in mc: `Vypis_Jan Novak S~20261212172615.zip`.
  The full, long, brief and user-defined listings all do it.

## 4.74.2 - 2026-12-12

- **Moving a hotlist entry can no longer lose it.** `m` in the hotlist
  took the entry out of the list - and saved the list without it - the
  moment it was picked up, so Esc, or leaving the hotlist any other
  way before pressing `m` again, threw the entry away, a whole group
  of them if it was a group. Now the entry stays where it is until
  `m` puts it down; Esc leaves it there and keeps the hotlist open,
  and a group cannot be put down inside itself.

## 4.74.1 - 2026-12-12

- **A copy without Preserve keeps the file's mode.** With Preserve
  attributes off, F5 made every new file readable and writable by its
  default (0666 less the umask): a script lost its execute bit and
  would not run, and a private file - a key, a 0600 config - came out
  readable by everyone. A new file now gets the source's mode less
  the umask, as `cp` gives it. Overwriting a file keeps that file's
  own mode, as before, and now its group too.

## 4.74.0 - 2026-12-12

- **The window's menu text has a size of its own.** The menu bar and
  its dropdowns were drawn at egui's fixed size whatever size the
  panels' font was, so they could look tiny next to a large grid.
  Options > Font... now has a Menu size slider beside the grid's size,
  shown as you drag and kept with OK, and `menu_font_size` under
  `[window]` in `config.toml` sets it by hand. Left unset, the menus
  look as they did.

## 4.73.2 - 2026-12-12

- **The brief listing has a line between its columns.** With two or
  more columns, a column of directories - each name starting with its
  `/` - ran straight into the next with one space between, hard to
  read as two columns. A vertical line now runs between them, header
  included, as in mc.

## 4.73.1 - 2026-12-12

- **The sort order list takes mc's letters.** In the list F9 s opens,
  Size was z and s flipped Case sensitive, so mc's F9 s s for "sort by
  size" did something else. Size is s now, as in mc; Case sensitive
  moved to c and CPU (on the process list) to p. The rest were mc's
  already: n name, e extension, m modify time, a access time, h change
  time, u unsorted, v version, r reverse.

## 4.73.0 - 2026-12-12

- **Sort order is one entry and a list, as in mc.** The Left and Right
  menus carried every sort as its own line - fifteen of them - so the
  menu ran off a normal 24-line terminal, several sorts had no letter
  to pick them by, and nothing said which order the panel was in. Now
  the menu has one entry, Sort order (F9 s), and it opens a short list
  with the order in use marked and Reverse, Mix directories and files
  and Case sensitive shown as switches. Every line has a letter: F9 s z
  sorts by size and closes the list, F9 s r reverses and leaves the
  list open so you can see it. Rescan's letter in the menu is now n.
  Each panel still keeps its order for the next time. Also mended a
  garbled sentence on the Help's Mouse page.

## 4.72.5 - 2026-12-12

- **F9 opens the menu of the panel you are in.** F9 always dropped the
  Left menu, so to change the right panel's sort or listing you had to
  press F9 and then r even while working in the right panel. Now F9
  opens Right when the right panel has the focus, as mc does: Tab, F9,
  z sorts the right panel by size. The window does the same.

## 4.72.4 - 2026-12-12

- **A command typed at the panels no longer lands in a program you
  started in the shell.** With bash, zsh or fish as the subshell, a
  program started from the Ctrl+O screen - `ssh host`, `sudo -s`,
  `vim`, a plain `cat` - left rcmd thinking the shell was still at its
  prompt. The next command typed at the panels, with the `cd` rcmd
  puts in front of it, was typed into that program instead: run on
  the remote host, run as root, or taken as editor keys. rcmd now
  sees that the shell is busy, says "the shell is already running a
  command - Ctrl+O shows it", and types nothing; once the program
  ends, commands go to the shell again. A plain sh already worked
  this way.

## 4.72.3 - 2026-12-12

- **Overwriting a file on a server can no longer lose both copies.** A
  copy over a file that is already there - on an FTP or SFTP server,
  in a container, through rclone - is written under a hidden name and
  put in place at the end. rcmd deleted the old file first, and when
  the server then refused to rename the new one into its place, it
  deleted the new one too: both were gone. The new copy now goes in
  over the old one where the server allows it, or with the old one
  moved aside first; when the server will not take it at all, the old
  file is put back, the copy is removed, and the error is asked about.

## 4.72.2 - 2026-12-12

- **Adding to a zip on a full disk leaves the zip as it was.** Packing
  into an existing zip (Alt+F5, or a copy into one) writes a new copy
  beside it and puts it in place at the end. When the zip's closing
  directory did not fit - a full disk, a quota - rcmd said so, and
  then put the broken copy in place anyway: the archive was gone, and
  what was left was a zip no program could list. A pack that cannot
  finish now removes its copy and keeps the original.

## 4.72.1 - 2026-12-12

- **A move to or from an FTP or SFTP server keeps its source when the
  server fails the transfer.** An FTP server says how a transfer went
  only after the data has gone: 426 when it cut a download short, 452
  when its disk filled during an upload. rcmd never looked at that
  answer, so a cut-off download counted as copied, and F6 then deleted
  the original; SFTP threw away the same news when it closed the file.
  Such a transfer is now an error, asked about with Retry, Skip and
  Abort like any other, the half-written copy is removed, and the
  source stays where it was. A remote file edited with F4 that fails
  to upload now says so too, and keeps the local copy.

## 4.72.0 - 2026-12-04

- **Copying over ssh reaches your own clipboard.** With no desktop to
  hand a copy to - rcmd running on a server you reached by ssh, or on
  a console - Ctrl+Ins's names and paths and the editor's copy and
  cut only went to rcmd's clipboard file. They now also go to the
  terminal as an OSC 52, so a terminal that takes it (kitty, foot,
  WezTerm, Alacritty, iTerm2, Windows Terminal, xterm with
  allowWindowOps, tmux with set-clipboard on) puts the text on the
  clipboard of the machine you are sitting at. A terminal without it
  ignores the sequence.

## 4.71.0 - 2026-12-03

- **The window logs a remote panel's dialogue too.** `rcmd-egui -l
  FILE` writes the FTP and shell-link conversation to FILE, as `rcmd
  -l FILE` does.

## 4.70.23 - 2026-12-03

- **An SFTP connection through a proxy says why the proxy failed, even
  when it is slow to say.** rcmd gave a failing ProxyCommand or
  ProxyJump 100 ms to explain itself, and when the words came later -
  from something the proxy had started - the error was only
  "handshake failed". It now waits for everything the proxy said, up
  to a second.

## 4.70.22 - 2026-12-03

- **Big directories with many marks reload quickly, and disk usage
  sizes a long listing without slowing down.** A reload checked each
  marked name against the whole listing, so with tens of thousands of
  files marked it took seconds. Disk usage mode, and Ctrl+X Space on a
  directory with many subdirectories, searched the listing and sorted
  it again after every size; the listing now sorts once, when the last
  size is in.

## 4.70.21 - 2026-12-03

- **Find by content ignores case beyond ASCII.** With "Case
  sensitive" off, a word with letters outside ASCII was found only as
  typed or in small letters: looking for "žluťoučký" missed
  "ŽLUŤOUČKÝ" and "Žluťoučký". It is found in any case now in UTF-8
  files; with "All charsets" on, the other encodings find it typed,
  all small or all capitals.

## 4.70.20 - 2026-12-03

- **TOML 1.1.** `config.toml` and `state.toml` are read with toml 1,
  which follows TOML 1.1: a file 1.0 accepted still reads the same.
  A config error still says the line, the column and what is wrong
  there, in the new parser's words ("unclosed array, expected `]`").

## 4.70.19 - 2026-12-03

- **The marked files' total and the free space no longer cover each
  other.** Both sit on a panel's bottom border, the total in the middle
  and the free space at the right, and with files marked in a narrow
  panel the total was drawn over the start of the free space. The
  total is centred in the room the free space leaves now, and both are
  whole. rcmd is built on ratatui 0.30, which drew them the other way
  round and cut the total short instead.

## 4.70.18 - 2026-12-03

- **A name starting with `~` or `=` goes onto the command line quoted.**
  Alt+Enter, Ctrl+X t and the other ways rcmd puts a name on the
  command line left a leading `~` or `=` bare, and the shell expanded
  it: a file named `~root` became `/root`, and in zsh one named `=ls`
  became `/bin/ls`. Both are quoted now.

## 4.70.17 - 2026-12-03

- **A copy made with Preserve is setuid only if its owner came along.**
  Copying a setuid program with "Preserve attributes" on gave a copy
  with the setuid bit even when the copy could not keep the original's
  owner: as an ordinary user, a copy of `sudo` was a setuid program of
  your own; as root, a copy whose change of owner the filesystem
  refused (NFS often does) was a setuid program owned by root. Now,
  as `cp -p` does, the setuid bit stays only if the owner was kept and
  the setgid bit only if the group was. A copy by an ordinary user also
  keeps the original's group now, when they belong to it.

## 4.70.16 - 2026-12-03

- **macOS and the BSDs, as hosts and as the machine rcmd runs on.**
  The unit tests ran on macOS for the first time and found these:
  - A shell link (`sh://`, `fish://`) to a macOS or BSD host could
    not change a file's mode or owner: rcmd wrote `chmod 644 -- file`,
    and BSD's chmod takes options only before the mode, so it looked
    for a file named `--`. Uploads there got the time 1970-01-01,
    because the fallback for touch asked date in GNU's spelling. And
    the listing showed every file with mode 644 and no time, because
    it asked stat in GNU's spelling only. All three now use spellings
    both kinds of tool take.
  - A macOS static library (`.a`) listed its symbol table,
    `__.SYMDEF SORTED`, as a member, and a 64-bit GNU one listed
    `/SYM64`. Neither is shown now.
  - On macOS, an FTP connection the server had dropped while it was
    idle gave "Invalid argument" instead of logging in again.
  - With p7zip 17 (Homebrew's), viewing a 7z member whose name starts
    with `@` failed: 7z read the name as a list of names.
  - Cancelling an unpack of a 7z or rar archive could leave files in
    rcmd's scratch directory when 7z is a shell script around the real
    program, as Homebrew's is: the real program went on unpacking.

## 4.70.15 - 2026-12-03

- **F3, F4 and the quick view no longer freeze on a FIFO.** Each of
  them opened a named pipe like a file, and opening one to read waits
  until something writes to it, so rcmd stopped answering keys for
  good. Now F3 and the quick view say "cannot view a FIFO (named
  pipe)", and the same for a socket or a character device such as
  `/dev/zero` or a terminal, the way mc refuses them. A block device
  is still shown, since that is what the hex view is for. F4 refuses
  every kind of special file, as mc does. Copying them already made
  a new FIFO or device at the target, not a copy of what it read.

## 4.70.14 - 2026-12-02

- **The macOS build goes all the way.** With the core library
  building (4.70.13), the terminal front end was next: it opened its
  subshell's pseudo-terminal with pointers typed as Linux's `openpty`
  takes them, and macOS's takes them otherwise. Nothing changes on
  Linux.

## 4.70.13 - 2026-12-02

- **rcmd builds on macOS.** The core library called Linux-only
  functions without asking which system it was on - the `lsattr`
  flags, the reflink copy, `copy_file_range` and the Linux spelling of
  the extended-attribute calls - so no macOS release binary had ever
  been built. On macOS, extended attributes are listed and copied
  with macOS's own calls; the Chattr dialog says the system has no
  such flags; a copy of a sparse file keeps its holes and any other
  file is copied through the ordinary read/write loop. Nothing changes
  on Linux.

## 4.70.12 - 2026-12-01

- **The static Linux build compiles again.** Three ioctl requests (the
  file attribute flags and the reflink copy) were typed as glibc takes
  them, an unsigned long; musl takes an int, so the static
  `x86_64-unknown-linux-musl` release build failed. They are typed as
  whichever the target's C library takes now.

## 4.70.11 - 2026-12-01

- **The remote-control socket's directory is checked before it is
  used.** Where there is no `$XDG_RUNTIME_DIR`, rcmd keeps its socket
  in `/tmp/rcmd-<uid>`, a name anyone can take first. A directory
  someone else made there would have been used as it was, and a
  symlink planted under the name had rcmd make whatever it pointed at
  private (0700). Either is refused now, and remote control says why.

## 4.70.10 - 2026-12-01

- **Saving in the editor keeps the file the same file.** A save writes
  a new file beside the old one and renames it over, so that a crash
  never leaves half a file - but the new file was the editor's own:
  root saving a user's file made it root's, saving another user's
  file in a shared directory made it yours, and a file with a second
  hard link was split in two, the other name keeping the old text. The
  new file now gets the old one's owner and group; where it cannot, or
  where the file has other names, the save writes the file itself,
  with every byte encoded before it is opened.

## 4.70.9 - 2026-12-01

- **Big directory-service groups are named.** Users and groups were
  looked up in a 4 KB buffer, and a group's member list goes into it
  with its name: a large LDAP or SSSD group did not fit, so it showed
  as its number in the listing, and chown by its name said it did not
  exist. The buffer now grows until the entry fits.

## 4.70.8 - 2026-12-01

- **Disk sizes follow `si_units`.** With `si_units = true` a panel's
  file sizes count in thousands, but `disks://` and the volumes in the
  Active VFS list (C-x a) still counted in 1024s, so the two disagreed
  about the same bytes. They count as the panel does now.

## 4.70.7 - 2026-12-01

- **Shell panels no longer depend on English.** A docker, k8s, adb,
  sudo or SSH shell panel told a directory from a file by the name
  `stat` gives its type - which coreutils translates, so under a Czech
  locale with its language pack every directory was "adresář" and
  listed as a file. The type now comes from the mode's bits. And
  sudo:// asked for a password only when `sudo -n` said "password is
  required" in English; under another language the panel failed
  instead of asking. It now asks when `sudo -n` fails, whatever it
  says.

## 4.70.6 - 2026-12-01

- **FIFOs, sockets and devices list as what they are.** They were one
  more regular file: `/dev/null` showed as `-rw-rw-rw-`, and a FIFO
  with an x bit was marked executable. They now carry mc's marks before
  the name (`|` a FIFO, `=` a socket, `-` a character device, `+` a
  block device), `ls`'s type letter in the permissions (`p`, `s`, `c`,
  `b`), and their kind in the info pane - on local disks, and over
  sftp, ftp, a shell link and extfs, which send the type too.

## 4.70.5 - 2026-12-01

- **Both panels on one directory both reload.** The two panels share
  one watch on a directory they both show, and the panel that left it
  took the watch with it: the other one stopped noticing new, changed
  and deleted files until it was reloaded by hand. A directory is now
  unwatched only when neither panel shows it.

## 4.70.4 - 2026-12-01

- **The editor no longer saves away what it could not read.** F4 on a
  file that is not UTF-8 (Latin-1, CP1250) showed U+FFFD where its
  bytes did not decode and said nothing, and F2 wrote U+FFFD in their
  place: one typo fixed in a Latin-1 file, and every accented letter in
  it was gone. The editor now says so when it opens such a file, F2
  will not save over it, and M-e reads it in the right codepage, after
  which it saves byte for byte. Save As to another name still writes a
  copy. In a codepage, a character it has no byte for (the euro in
  KOI8-R) was saved as the text `&#8364;`; the save now refuses and
  names the character.

## 4.70.3 - 2026-12-01

- **The editor's regular expressions mean the same mid-line.** A
  search that started inside a line looked at the rest of the line on
  its own, so `^` matched at the cursor, `\b` saw a word edge where
  there was none, and `$` matched at the end of a line cut short.
  Find-next on `^foo` stopped in the middle of a line, and Replace All
  of `^` with `# ` matched again after every insertion and filled the
  line with a million copies before it gave up. An empty match (`x*`)
  is now stepped past once replaced, instead of found again where its
  replacement ended.

## 4.70.2 - 2026-12-01

- **Archives that lie in their headers no longer take rcmd down.** An
  rpm whose tag claimed four billion strings, an `ar` archive (or a
  `.deb`) whose name table claimed 10 GB, and an ISO whose directories
  point back at its root were each enough: the first two made rcmd ask
  for that much memory up front, and where the kernel refused, the
  process aborted - past the code that restores the terminal, so the
  shell was left raw on the alternate screen. The ISO walked the same
  directories again and again, 2^32 times for two such records, and its
  listing never arrived. Sizes from a header are now read only as far
  as the file has bytes, and each directory of an image is walked once.

## 4.70.1 - 2026-12-01

- **A state file that does not parse is no longer wiped.** When
  `state.toml` could not be read - a hand edit gone wrong, a key from a
  newer rcmd, a file cut short - rcmd started on the defaults, as it
  should, and then saved them over the file the first time it stored
  anything: the command history, the hotlist, the connections and the
  edit positions were gone. Such a file is now left as it is; the
  warning stays on the status line, and whatever rcmd would have saved
  says why it did not, until the file is mended. The state file (and
  the window's `window.toml`) is written whole or not at all, through a
  file beside it renamed over it, so a crash or a second rcmd reading
  at the wrong moment no longer finds half a file.

## 4.70.0 - 2026-11-25

- **Lean 4 is highlighted.** A `.lean` file is coloured in the viewer
  and the editor, and Lean 4 is in F9 > Options > Syntax: keywords and
  declarations with their names, `@[attributes]`, comments that nest
  (`/- /- -/ -/`) and doc comments, strings with their escapes,
  `s!"{interpolation}"` and raw `r#"..."#` strings, characters, numbers,
  `` `names ``, `Type`/`Sort`/`Prop`, `sorry`, `#eval` and its kin, and
  identifiers as Lean writes them (`x₁`, `h'`, `get!`, `«any name»`).
  Tactics are not told apart from other names. syntect has no Lean, so
  rcmd carries its own syntax, in a set of its own looked in after
  syntect's: adding to syntect's set rebuilds all of it, a fifth of a
  second before the first file is coloured, and a file syntect knows
  never waits for Lean's to be read. A `.sublime-syntax` of the user's
  for `.lean` wins over it.

## 4.69.0 - 2026-10-05

- **Enter runs a program.** An executable file no `[[open]]` rule
  claims is run as mc runs it: `./name` in the panel's directory, as if
  typed on the command line - it goes in the command history, and what
  it printed stays on screen (the pause, or Ctrl+O with the subshell). It went
  to `xdg-open` before, which ran nothing: a script with its `x` bit
  set opened in an editor, or not at all. Only a regular file with an
  `x` bit counts, and a rule still wins - `match = "*.py"` opens every
  script its way, executable or not. `confirm_execute` asks before
  this run too.

## 4.68.2 - 2026-09-29

- **A panel no longer reloads itself over and over.** The watcher that
  reloads a panel when its directory changes also heard files being
  opened and read - and a reload opens the directory, and the git scan
  after it opens the changed files to hash them. Each reload set off
  the next, four or five a second, for as long as the panel stood
  there: "loading" came back after every Esc wherever a listing was
  slow enough to show it, and elsewhere it only cost the CPU. Opening
  and reading are no change now; creating, writing, renaming and
  removing still reload.
- **What background work says is drawn when it says it.** The last
  directory sized by Ctrl+X Space and a copy that ended with a skip
  changed the screen with nothing asking for a frame, and showed only
  at the next key; the reloads above had been drawing them by chance.

## 4.68.1 - 2026-09-29

- **`disks://` lists disks only.** The kernel's filesystems, the ones in
  memory, snaps and bind mounts were behind the hidden-files toggle, so
  with hidden files shown they were all there around the few that
  matter. They are left out now.
- **Group by kind of file has one entry, a switch and buttons.** The
  dialog is F9 → Left/Right → Group by kind of file...; the menu's Use
  sort groups is gone, since with no groups made it opened the same
  dialog, and its switch is now the dialog's first row. OK and Cancel
  are there as in every other dialog, by key and by mouse, and Cancel
  or Esc leaves everything as it was.
- **A disk's size reads at a glance**: `913.8G`, not `935681M`, and the
  Long listing and a user format show the disks' own columns rather
  than permissions, owner and group, which say nothing about a drive.
- **The Active VFS list (C-x a) is tidy.** Its disks are the ones
  `disks://` lists, not tmpfs and efivarfs; the mount point, the type
  and the room left are columns that line up, where a long line cut `/`
  down to `…`; a panel is on the disk its directory is on, not on `/`
  as well; and `disks://`, `proc://` and `trash://` say what they are
  where they all said `sftp`.
- **The menus offer what the panel can do.** An entry that means
  nothing on the panel it acts on is left out - the Left and Right menus
  go by their own panel, the others by the one with the focus. Sort by
  CPU shows only on `proc://`; `disks://` and `proc://` drop the sorts,
  the tree and Group by kind of file they have nothing for; the File
  menu on `disks://` is View, on `proc://` View and ending a process
  ("End process (SIGTERM)", "Kill process (SIGKILL)", where it said
  Delete), in the trash View, Copy out, Put back and Delete for good;
  and the git entries show in a work tree only. The palette still lists
  every action.
- **Sort by group is Sort by Unix group** in the menu: it sorts by the
  group that owns the file, and sat right above the sort groups.

## 4.68.0 - 2026-09-29

- **The disks, as a panel.** `cd disks://` (F9 → Command → Disks,
  `disks` in the palette) lists the mounted filesystems: type, size,
  free space and a bar of how full in the Full listing, the device and
  inodes on the line under it. The kernel's own filesystems, the ones
  in memory, snaps and bind mounts are behind the hidden-files toggle.
  Enter opens a volume in the other panel, F3 describes it, and nothing
  on the list is copied or deleted. A network mount that does not
  answer is listed without its sizes instead of holding the list up.
  The first step of PLAN8.
- **The palette takes an action typed out in full** ahead of the fuzzy
  matches, and no longer ranks a menu label like `(proc://)` as a path.

## 4.67.0 - 2026-09-29

- **A first config to start from.** Edit config file with no config yet
  writes every setting at its default and an example of each list and
  table - sort groups, highlight rules, filter sets, openers, the
  hotlist, panelize commands, user commands, `[keys]` and `[window]` -
  all commented out, where it wrote one line pointing at the README.
  `rcmd --print-config` prints the same, and no longer lists the empty
  lists as `hotlist = []`.

## 4.66.0 - 2026-09-29

- **The config applies without a restart.** Saving `config.toml` in the
  editor Edit config file opened applies what the save changed - the
  keys, sort groups, highlight rules, listing format, theme and the
  rest - and says which settings it took. Only what the file changed
  goes in, so command-line flags and options-form choices stand. A file
  that does not parse applies nothing and says where. `reload-config`
  in the palette reads an edit made anywhere else.

## 4.65.0 - 2026-09-29

- **Sort groups can be made in rcmd, and are named.** F9 → Left/Right
  → Sort groups... (`edit-sort-groups`) lists the groups there are and
  the categories not used yet: Space ticks one, Alt+Up/Alt+Down order
  them, `l` puts one after the rest, `+` groups the cursor file's
  extension. OK keeps them in the state file. Use sort groups with
  none made yet opens it.
- **Categories.** `@pictures`, `@videos`, `@audio`, `@ebooks`,
  `@documents`, `@archives` and `@sources` stand for their extensions
  in any mask list - sort groups, `[[highlight]]`, `[[open]]`, filter
  sets, the select dialog - in any case. An unknown one in a sort group
  is a startup warning.
- **The Kind column.** `[[sort_group]]` takes a `name` (a group of one
  category is named for it), and the Full listing shows it in a Kind
  column when a panel is wide enough, the line under the panel when it
  is not, and `sgroup` in a user format.

## 4.64.1 - 2026-09-27

- **Walking about an archive is quick again.** Entering or leaving a
  directory inside an archive read the whole archive again - for a
  .deb, a .tar.xz or a .tar.gz, decompressing all of it - so every
  Enter in a big package took seconds. The index read on opening is
  kept now, and only Ctrl+R (or a copy into the archive) reads it
  again. Opening one reads it once, where it read it twice.
- **Left and Right go across columns.** In a brief listing of two or
  more columns (or a user format that repeats), Left and Right move a
  column over, as mc's do - with lynx-like motion on as well, where
  they left or entered a directory instead.
- **Shift+Tab works in the window.** `rcmd-egui` delivered it as Tab
  with Shift held, which nothing was listening for: the help's
  previous link, a dialog's previous field and the editor's unindent
  now get it, as they do in a terminal.

## 4.64.0 - 2026-09-27

- **Sort groups.** `[[sort_group]]` in the config pins classes of file
  to the top of a listing, or with `place = "last"` to the bottom,
  whatever it is sorted by: sources first, build output last. A group
  is a mask list on the name, as `[[highlight]]` takes, or `type =`
  what the entry is. Groups keep the order they are written in,
  directories still come first, and a reversed sort reverses inside
  each group. F9 → Left/Right → Use sort groups (`sort-groups`) turns
  them off for a panel, and disk usage mode leaves them out.

## 4.63.1 - 2026-09-27

- **The window's shell keeps what scrolled off.** Ctrl+O in `rcmd-egui`
  kept only the screen itself, so the start of a long build's output
  was gone. It now keeps 5,000 lines: the wheel and Shift+PageUp /
  Shift+PageDown look back through them, a line at the top says how
  far, new output does not pull the view along, and any key comes
  back to the live screen. The terminal build is unchanged - its
  scrollback is the terminal's own.
- **SFTP listings ask less.** Every symlink in a listing cost two
  round trips to the server, one after the other: one for where it
  points, one for whether that is a directory. The first is now asked
  only for the link the cursor is on, which a slow server notices in
  any directory full of links. Copies and C-x C-s ask as before.

## 4.63.0 - 2026-09-27

- **The processes as a panel.** `cd proc://`, or F9 → Command →
  Processes, lists what is running: each process by its name and pid,
  with its user, its share of a CPU, its resident memory and when it
  started as the Full listing's columns, sortable by any of them.
  Enter says how a process was started and F3 shows its command line,
  directory and environment. F8 asks the marked processes to end
  (SIGTERM) and Shift+F8 kills them (SIGKILL), each after asking; a pid
  taken by another process since the listing is refused. Linux only.
- **Syntax colours suit the theme.** The editor and viewer drew syntax
  in one dark palette whatever the theme, which on a light background
  left plain text pale grey. Plain text now takes the theme's own
  colour, a light background gets a light syntax palette, and `bw`
  gets none. `syntax_theme` in the config picks any of syntect's
  themes or a `.tmTheme` file instead, or `"none"`.
- The trash panel shows owners by name, as a local panel does, where
  it showed their numbers.

## 4.62.2 - 2026-09-26

- **The editor saves more carefully.** The file a save writes into is
  made fresh, never opened over something already at its name, and is
  born with the original's permissions, so a private file is never
  readable by others halfway through a save; it is flushed to disk
  before it replaces the original, so a crash cannot leave an empty
  file behind.
- **A crash gives the terminal back whole.** Mouse reporting, bracketed
  paste, the kitty keyboard protocol and the window title are put back
  on a panic as on a normal exit, where the shell used to be left
  receiving mouse escape codes.

## 4.62.1 - 2026-09-26

- **A job or a search nobody watches stops.** Dropping the handle of a
  copy, move or delete, or of a find, now cancels it, and a job whose
  progress has nowhere to go stops at its next file rather than
  running to the end unseen.
- Sorting by extension, owner or group works each entry's key out once
  instead of twice per comparison, which a directory of tens of
  thousands of files notices.

## 4.62.0 - 2026-09-25

- **Find duplicates.** F9 → Command → Find duplicates (or
  `find-duplicates` in the palette) lists the files under the panel's
  directory that have a twin, group by group, biggest files first. The
  groups are found by size, then by a hash of the first 64 KiB, then by
  a hash of the whole file, so each step reads only what the one before
  could not tell apart. Every copy but the first of each group is
  marked, so F8 afterwards keeps one of each.

## 4.61.0 - 2026-09-25

- **An archive opens wherever it is.** Enter opened an archive only on
  a local panel; on a server, in the trash or inside another archive it
  was just a file. It now copies the archive to a scratch file, as F3
  does, and goes into the copy. The title says where the archive
  really is (`outer.zip://box/inner.zip://`), `..` at its top comes
  back to it there with the cursor on it, and the copy goes with it.
  Archives nest any number deep, and one opened this way is read-only.

## 4.60.0 - 2026-09-25

- **Disk usage mode.** ncdu's view, as a panel mode (F9 → Command →
  Disk usage mode, or `disk-usage` in the palette): every directory is
  sized as you enter it, the listing goes biggest first with files and
  directories together, and the Full listing's date column becomes a
  bar against the biggest entry. Sizes are kept for the session, so
  climbing back up does not walk again, and anything that may have
  changed the tree (a job, the shell) drops them. The same entry turns
  the mode off and puts the order back.

- **A size scan stops when its panel moves.** Ctrl+X Space went on
  sizing the old directory's names in the new one.

## 4.59.0 - 2026-09-25

- **Flat view, Ctrl+B.** Every file under the panel's directory in one
  listing, with its path below here as the name: Total Commander's
  branch view. Directories are walked into but not listed, and hidden
  files follow the panel's setting. F3, F5, F6 and F8 work on it as on
  any panelized listing, and Ctrl+B again (or Ctrl+R) puts the
  directory back.

## 4.58.0 - 2026-09-25

- **A calculator on the command line.** A line starting with `=` is
  worked out rather than run: `= 2*(3+4)`, `= 0x1f + 1`, `= 3G / 4K`.
  The answer goes on the status line, with hex beside an integer, and
  `= answer` stays on the command line to go on from. It takes hex,
  octal and binary, `+ - * / % **`, parentheses and the size suffixes.
  Integers stay exact until a division or an overflow needs a float.

- **Panel scrollbars.** A listing longer than its panel draws a
  scrollbar on the panel's right edge, and clicking or dragging it moves
  the cursor through the listing. `scrollbars = false` gives the plain
  border back.

## 4.57.0 - 2026-09-25

- **The editor moves by the character you see**, as the line editor
  has since 4.51.0. Left, Right, Backspace and Delete no longer split
  an accent from its letter or a flag into two letters, and Up and
  Down never leave the cursor inside one.

- **Chmod, Chown and the fuzzy finder take clicks.** A click flips a
  chmod bit or the recurse box and presses Set, picks a user or a
  group from Chown's lists, and selects a fuzzy-find row, a
  double-click going there.

## 4.56.0 - 2026-09-25

- **A question's Yes and No take a click**, and so do the rows and
  buttons of the options form. Every delete asks a question, and its
  buttons were drawn but deaf to the mouse.

- **The trash's size cache follows what leaves the trash.** A
  directory restored or purged by rcmd kept its line in the trash's
  `directorysizes`, so the desktop's trash went on counting it until
  it noticed. The line now goes with it.

## 4.55.0 - 2026-09-25

- **Find looks inside archives.** A new switch on Alt+F7's dialog,
  Inside archives, makes the walk open the zips, tarballs, cpios,
  packages and disc images it meets and search their members, by name
  and by content. A member is listed as `bundle.zip/dir/file`. Chdir
  puts the panel inside the archive on it, and View and Edit open it
  at the hit. The formats an external tool opens are left alone, since
  each member would cost a process. Like the other switches, it is
  remembered.

## 4.54.0 - 2026-09-25

- **The editor gutter marks changed lines.** With line numbers on
  (Alt+N), the gutter's last column shows how each line stands next to
  the file as it was opened or last saved: `+` added, `~` changed, `_`
  saved lines deleted from just below. Undoing back to the saved text
  clears the marks, as saving does.

## 4.53.0 - 2026-09-25

- **Stage, unstage and switch branch from the panel.** F9 → Command
  has Git: stage and Git: unstage for the marked files or the one
  under the cursor. A directory stages as `git add -A` would, deleted
  files included, and unstaging puts the index back to HEAD without
  touching the work tree. Git: switch branch lists the local branches
  and checks one out safely: a change the checkout would overwrite
  stops it, and the status line says why. All three are in the palette
  (`git-stage`, `git-unstage`, `git-branch`) and can be bound to keys.

## 4.52.0 - 2026-09-25

- **A compression level when packing.** Alt+F5's form takes Alt+0 to
  Alt+9 for the level and Alt+- for each format's default, and says
  which is set. 0 stores a zip, gz or zst as it is, while xz and bzip2
  compress at their lowest, as `xz -0` and `bzip2 -1` do.

- **Packing writes `.tar.zst`.** zstd tarballs could be browsed but
  not written. They are now written by the pure-Rust encoder rcmd
  already uses to read them, which keeps the static build free of
  another C library. Its only real level is about `zstd -1`.

## 4.51.0 - 2026-09-25

- **The line editor moves by the character you see.** Left, Right,
  Backspace and Delete in the command line and in every field moved by
  code point: Backspace took the accent off an `é` typed as `e` plus a
  combining accent, a flag came apart into two letters, and an emoji
  family took five presses to cross. They now move and delete by
  grapheme cluster. The field and the command line also measure what
  they show by grapheme, as the terminal draws it, so the cursor stays
  where typing goes after an emoji sequence.

## 4.50.0 - 2026-09-25

- **`sudo://` asks for the password.** It ran `sudo -n`, which fails
  rather than prompt on the screen rcmd draws, so a sudo that wanted a
  password needed `sudo -v` run beforehand in a shell. Now the panel's
  first listing, failing with "a password is required", asks for the
  password in a dialog (three tries, as on a terminal) and gives it to
  `sudo -S -v`. Every operation after that runs on the timestamp sudo
  keeps, which is refreshed while the panel is open. The password
  itself is not kept.

## 4.49.0 - 2026-09-25

- **`~/.ssh/config`'s `Include`, `ProxyJump` and `ProxyCommand`.** A
  host reached through a bastion was out of reach unless rcmd ran on
  the bastion, and a config split into `config.d/` files was read only
  up to the split. `Include` now reads other files where it stands,
  with wildcards, relative to `~/.ssh`. `ProxyJump` goes through its
  hosts by running `ssh -W` (in batch mode: the jump host needs a key
  or the agent, since rcmd owns the terminal), and `ProxyCommand` runs
  its command with `%h`, `%p`, `%r` and `%n` filled in. The connection
  is the command's input and output. A proxy that fails is reported
  in its own words rather than as a failed handshake.

## 4.48.0 - 2026-09-25

- **A dropped SFTP or FISH connection comes back by itself.** A server
  restart or a laptop that slept left the panel on a dead session:
  every listing failed, a job's Retry asked the same dead session
  again, and typing the URL again reused it - freeing it from the
  connections list was the only way out. Now an operation that finds
  the connection gone dials again and runs once more. It gives the
  answers the first login was given (a password, a passphrase, a host
  key accepted on trust) without asking anyone, so an answer it does
  not have - a new host key, a one-time code - fails it the way a
  refusal would. A keepalive that cannot be sent makes the next
  operation redial at once instead of waiting out the 30-second
  timeout first.

- **FTP: a connection the server hung up on while it sat idle** costs
  a second login instead of a failed operation. A dead link no longer
  marks MLSD as unsupported for the rest of the session, and a reset
  is reported as one rather than as "FTP reply is not text".

## 4.47.0 - 2026-09-25

- **A merge in the diff view keeps each line's ending.** The view
  called a whole file CRLF if any one line was, and wrote every line
  back with that ending: a file of a hundred LF lines and one CRLF
  line, merged and saved, came back with a hundred and one CRLFs. Each
  line now keeps its own ending, and a merged line takes the ending
  most of the file's lines have.

- **The highlight inside a changed line follows -w and -i.** With
  whitespace or case ignored, a doubled space or a capital letter no
  longer lights up inside a line that changed in some other way.

- **Clicks work in the connections list, a remote script's menu and
  the file history.** Their rows were mapped for the mouse and then
  ignored.

- **The command-line cursor sits where typing goes after wide text.**
  It was placed by counting characters, so after CJK text or an emoji
  it sat to the left of the insertion point.

- **A tar name rcmd cannot write is refused.** Packing and editing a
  tar treated any suffix they did not recognize as bzip2. Nothing
  reached that branch yet, but the first new suffix would have.

## 4.46.0 - 2026-09-25

- **rar, 7z, lha, arj and cab extract in one run of the tool.** Every
  file copied out of one started `7z` or `unrar` for that file alone
  and held its output in memory, and a solid 7z decompressed its block
  from the start for each - 3,000 files took most of a minute. A copy
  out of one now unpacks everything it takes in a single run, into a
  hidden directory beside the destination (its progress on the file
  bar, Esc stopping it), and then copies from there as before, so the
  overwrite questions and the report are what they were. The same
  3,000 files take a second. Viewing a member still streams just that
  member.

- **Hard links in a tar.** A file with two names in a tar was listed
  under the first only; the second is now there too, with the first's
  size, and reads as its bytes - in a .deb's data half as well.

- **Marked files come out of an archive in the archive's order.**
  Members marked in a name-sorted panel were read in name order, and
  in a compressed tar each read behind the last started the
  decompression over - a pass per file. The job now takes its sources
  in the order the archive holds them.

- **A plain .tar goes to a member.** A member of an uncompressed tar
  (or a .deb stored plain) is opened where it lies instead of read up
  to from the top.

- **A file that is not a rar is not an empty rar.** unrar says so and
  exits cleanly, which read as an archive with nothing in it; it is an
  error now, as with 7z.

## 4.45.0 - 2026-09-24

- **Packages and cpio archives extract in one pass.** A file read out
  of a .deb unwrapped the tarball it was in from the top and walked it
  to the name; out of an rpm or a cpio (an initramfs, say), the same
  with the payload - and each came back whole in memory. Extracting a
  .deb of 3,000 files took 13 seconds; it now takes 0.025. Each
  member's place in its stream is noted when the archive is listed,
  and reading goes on from where the last member ended, as tar's
  already did - so an extraction is one pass, and a member streams.

## 4.44.0 - 2026-09-24

- **Extracting a zip is fast.** Every file taken out of a zip opened
  the zip again, parsed its whole directory and walked it to the name,
  so extracting grew with the square of the file count: 4,000 small
  files took 105 seconds. The zip is now parsed once when it is
  entered and each member is found by its number - the same 4,000
  take 0.05 s, and 40,000 half a second.

- **Zip members stream.** A member used to be read into memory whole
  before a byte of it was written; stored and deflated members - what
  zip tools write - now stream from the file, so a 4 GB member costs
  a buffer, not 4 GB. Each is checked against its size and its CRC at
  the end: a damaged member is an error, not a file written wrong.

- **Big directories list fast, in every archive.** Each entry looked
  for its name in its whole directory, so a directory of 40,000 files
  took seconds to list before anything was read, and every stat of a
  member walked it again. A path now finds its entry directly.

## 4.43.0 - 2026-09-24

- **Selecting text in the window.** In a terminal, Shift+drag selects
  the screen's text because the terminal emulator keeps that drag for
  itself; the window has no emulator behind it, so nothing selected -
  not over the panels, and not in the Ctrl+O shell, which took no
  mouse at all. Now a plain drag in the shell pane, or a Shift+drag
  over the panels, selects row after row as a terminal does, and
  letting go copies it to the clipboard. A key or another click clears
  the highlight.

## 4.42.0 - 2026-09-24

- **Help as pages.** F1 used to open one flat key table. It is now
  mc's kind of help: a page per topic (panels, listing, directories,
  finding, comparing, marking, file operations, jobs, attributes,
  archives, remote panels, the viewer, the editor and the rest), a
  contents page they all hang off, and links between them. Tab and
  S-Tab pick a link, Enter or → follows it, ← or Backspace goes back,
  F2 is the contents, and a click on a link follows it. `/` searches
  every page and `n` goes on into the next ones. F1 over the viewer,
  the editor or a dialog still opens the page about it, and F1 inside
  the help opens the page about the help.

- **An About page**: the version, the license, the source repository,
  and where this session's config and state files are.

## 4.41.0 - 2026-09-23

- **Quick search: Enter acts on the match.** Enter used to only close
  the search field, so entering the found directory took a second
  Enter. It now closes the field and runs Enter on the entry at the
  cursor, as in mc; Esc still just closes it.

- **Quick search says how to step.** The field ends with
  `↓↑ M-s next` (`C-s next` in tree mode), so the way to the second
  match is on screen instead of only in the README. On a narrow panel
  the hint gives way to the text.

- **Help shows the version.** The title row reads
  `Help - rcmd 4.41.0`; until now `--version` was the only place it
  appeared.

## 4.40.0 - 2026-09-18

[PLAN5](docs/PLAN5.md)'s S9: small wins.

- **Wide characters** - CJK names, emoji - take the two cells they are
  drawn in: brief and user columns, titles, dialog fields and the
  editor's cursor no longer drift.

- **Only what is on screen is drawn**: the full and long listings build
  their visible rows, not a row per entry; a directory of 100,000 files
  scrolls as one of 40 does.

- **The editor**: trim trailing blanks and end with a newline on save,
  show tabs and trailing blanks, a right margin, the line ending in the
  title row; a file's own indent is read from it, and `.editorconfig`
  has the last word.

- **The info panel** says what the file carries - extended attributes,
  an ACL, its chattr flags - and what it is on: the device, the mount
  point and filesystem type, free inodes.

- **Git**: `U` for a conflict, `S` for a staged change apart from `M` in
  the work tree, and the branch says how far ahead of and behind its
  upstream it is.

- **Alt+F6 extracts** the marked archives into the other panel, each in
  a directory of its own.

- **The hex editor** has a data inspector under the bytes - integers,
  floats and a Unix time, both endiannesses - and Ctrl+Z.

## 4.39.0 - 2026-09-18

[PLAN5](docs/PLAN5.md)'s S8: the window.

- **Pictures**: F3 and the quick view on a PNG, JPEG, GIF, WebP or BMP
  show the picture in `rcmd-egui`, as large as fits. The terminal build
  still shows bytes, for the reasons MC-DIFF gave.

- **Drop files on a panel** to copy them there: the copy form opens with
  that panel as the destination.

- **A right-click menu** over the file under the pointer: view, edit,
  copy, move, delete, mark, pack, checksum, diff against HEAD, info.

- **The clipboard is egui's**, not `wl-copy`'s; **the window's size and
  place are remembered**; **an input method** composes into the command
  line and the editor.

- **The wheel** scrolls by what a touchpad moved instead of a page per
  flick, and **dragging with the left button selects in the editor** -
  in the window, and in a terminal with mouse reporting.

## 4.38.0 - 2026-09-18

[PLAN5](docs/PLAN5.md)'s S7: reach.

- **Containers, pods, phones and root as panels**: `docker://box/path`,
  `podman://`, `k8s://[namespace:]pod/path`, `adb://[serial]/path` and
  `sudo://[user]/path`. FISH's shell scripts, run through `docker exec
  -i`, `kubectl exec -i`, `adb shell` or `sudo -n` instead of over SSH;
  F3, F5 both ways, F6, F7, F8 and chmod all work. FISH uploads now
  stream instead of being gathered in memory first.

- **User-defined filesystems**, mc's extfs: a `[[vfs]]` rule makes a
  kind of file enterable like an archive, read through a `list` and a
  `copyout` command - or through one of mc's own extfs scripts, named
  as `script`.

- **rclone panels are writable**: uploads stream into `rclone rcat`,
  and F6, F7 and F8 are `moveto`, `mkdir`, `deletefile` and `rmdir`.

- **The socket is a protocol**: `marked` gives one path a line (or
  NUL-separated with `-0`), `panelize` makes a list on stdin the panel,
  `prompt` and `menu` ask the person at the panels and print the
  answer, and `subscribe` streams `cd`, `cursor` and `marks` events.
  `rcmd --remote` takes the rest of its command line.

- **Alt+X, the command palette**: every action by a few letters of its
  name or menu label, with the key it is on.

- **The kitty keyboard protocol** in the terminals that have it (kitty,
  foot, WezTerm, Ghostty, Alacritty): Esc acts at once, Ctrl+I is not
  Tab, the Ctrl-digits can be bound. `kitty_keyboard = false` turns it
  off.

- **Saved connections** (F9 → Command → Connections): a name, a URL and
  a key file; `k` has the desktop keyring keep the password (the Secret
  Service through `secret-tool`, or the macOS keychain). rcmd never
  writes a password into a file of its own.

- A finished connection redraws at once instead of at the next idle
  frame, and a failed one names its scheme rather than calling every
  server "sftp".

## 4.37.0 - 2026-09-18

[PLAN5](docs/PLAN5.md)'s S6: synchronize, recursively, and a diff worth
opening.

- **Synchronize walks both trees.** A directory both sides have is
  compared inside; one only one side has is a single row that copies it
  whole. The whole plan runs as one job.

- **A server on either side**: SFTP, FTP or FISH - rsync with a
  preview, on servers that have no rsync.

- **Mirror mode**: `m` makes the right a copy of the left (or the left
  of the right), and what only the copy has is deleted - into the
  trash, on a local side. An arrow towards the side that has nothing
  deletes that one row. `+` and `-` switch the rows matching a mask on
  or off, and **F3** opens a row's two files in the diff and comes back
  to the plan.

- **The diff viewer** picks out the words that changed inside a changed
  line; `w`, `i` and `b` stop whitespace, case and blank lines from
  counting; F7 searches, `:` goes to a line; F5 and Shift+F5 take one
  side's version of a difference into the other and F2 saves - mcdiff's
  merge. Binary files are said to match or not instead of being shown.

- **Diff against HEAD** (F9 → Command): the cursor file beside what the
  last commit has of it.

- The diff runs on a thread of its own, in linear space: two large,
  unrelated files used to need a copy of the search state per edit -
  gigabytes near the old cap - and now need two arrays.

## 4.36.0 - 2026-09-18

[PLAN5](docs/PLAN5.md)'s S5: the trash as a place, and a queue that is
one.

- **`trash://`** (or F9 → Command → Trash): a panel over the XDG trash,
  the home one and every volume's own. The line under the panel says
  where each item came from, and so does Enter on a file. F6 puts things
  back where they came from, making the directory again if it has gone
  and never overwriting what has since taken the name. F8 there deletes
  for good; F3 and F5 look and copy out.

- **Ctrl+X u is a list.** The session's moves, bulk renames, F8s and
  restores, newest first; Enter undoes the one picked, and the undo goes
  on top, so doing it twice is the redo. An F8 comes back out of the
  trash. A bulk rename that swapped two names now swaps them back,
  where the undo used to find both names taken and do nothing.

- **Queue** on the copy form: the job starts once nothing else is
  writing to that device or server, so two copies onto one USB stick
  run in turn instead of fighting over it.

- **Pause**: `p` in the progress dialog or on a row of the jobs list,
  and `p` again goes on.

- **Jobs say when they are done.** One that ran in the background, or
  for more than ten seconds, rings the bell, with a desktop notice in
  the terminals that pass one on (kitty, foot, Ghostty, iTerm2, WezTerm,
  Windows Terminal) and through `notify-send` from the window build.
  While jobs run, the title says how far along they are.
  `notify_done = false` keeps it quiet.

## 4.35.0 - 2026-09-18

[PLAN5](docs/PLAN5.md)'s S4: copies you can trust.

- **An overwrite that fails leaves the old file.** A copy over an
  existing file is written to a hidden name beside it and renamed in
  at the end, locally and on remote panels alike, and a failed copy
  removes only what it wrote.

- **The kernel copies.** Inside one btrfs or xfs volume a copy is a
  reflink - instant, and no extra space. Elsewhere it is
  `copy_file_range`, and sparse files keep their holes where they used
  to be filled in.

- **Free space is checked before the first byte.** A copy that will
  not fit says how much it needs and how much there is, and asks.

- **Preserve keeps what `cp -a` keeps**: the owner (as root), both
  times, directory modes, extended attributes and ACLs, and hard links
  within the copied tree stay linked.

- **Remote copies honour the form.** Preserve, follow links, dive and
  the masks meant nothing on a copy to or from SFTP, FTP, FISH or
  rclone; now they do. Reget and Append resume on SFTP and FTP (`REST`,
  `APPE`), where they were local-only.

- **A report, not a count.** Every skipped file is remembered with its
  reason, and **C-x r** shows the last job's list.

- **Streaming**: FISH downloads and tar members stream rather than
  being read into memory whole, and extracting a `.tar.gz` reads it
  once instead of once per member.

- **Sync to disk** on the copy form flushes each file, and its
  directory, before the next.

- **C-x e** is mc's chattr window: the flags `lsattr` shows as check
  boxes, with chmod's Set / Set marked / Clear marked.

- A remote destination typed into the copy form gets `~/.ssh/config`
  and `~/.netrc`, as one typed into `cd` does.

## 4.34.0 - 2026-09-18

[PLAN5](docs/PLAN5.md)'s S3: what a fresh install gets right, and what
mc had that rcmd did not.

- **F3 shows what a file says, not its bytes.** A small built-in set
  of `[[view]]` rules - PDF, PostScript, DjVu, Word, ODT, man pages,
  tarballs, images and media - each used only where its tool is
  installed and after your own rules (`builtin_view = false` turns them
  off). A man page is told by what `file` says, so `syslog.1` stays a
  log. A lone `.gz`, `.xz`, `.bz2` or `.zst` reads as what it holds.

- **Sorting as mc sorts.** Version sort (`file2` before `file10`),
  directories mixed with files, and a case-sensitive sort, in the
  panel menus. Each panel keeps its own hidden, sort and listing
  settings across sessions. `time_format`, `time_format_old` (the year
  for anything past six months, as `ls -l` shows it) and `si_units`.

- **mc's keys**: Alt+G / Alt+R / Alt+J to the top, middle and bottom
  of the screen, Ctrl+X h to add the directory to the hotlist, Alt+,
  to flip the panels' split.

- **The viewer**: `N` searches back, `n` wraps round past the last
  hit, the first search says how many lines match, and `rcview -` pages
  through a pipe.

- **The editor**: a file with both line endings keeps both - every LF
  line used to come back CRLF on the first save. Saving over a change
  made on disk since the file was opened asks first. F12 saves as.
  Replace All is one undo step. Tab and Shift+Tab indent and outdent a
  selection. Alt+B jumps to the matching bracket, Alt+Tab completes a
  word from the file's own words. Each file reopens where it was left.
  F7 is the viewer's search dialog: literal, regular expression or
  hexadecimal, case, whole words, backwards.

- **Remote**: `~/.ssh/config`'s HostName, User, Port and IdentityFile
  apply to `sftp://` and `fish://`; `~/.netrc` to `ftp://`; IPv6
  addresses parse in brackets; an idle SSH connection sends a keepalive
  every 30 seconds.

- **Help that knows where it is.** F1 in the viewer, the editor, the
  diff or a dialog opens the help at the part about it, and closing it
  lands back there. `/` searches the help, `n` goes on.

- **The mouse**: the right button marks, the wheel scrolls list
  dialogs, and the find, copy/move, select and link dialogs take clicks
  on their fields, switches and buttons.

- **The shell's own prompt** on the command line while the shell
  stands where the panel does, and the terminal title (and the
  window's) says where the active panel is; the old title comes back on
  exit.

- **The tree**: F5, F6 and F8 act on the selected directory, F7 makes
  one inside it.

- **Tooling**: `--import-mc` follows `mc.ext.ini`'s `Include=` and
  reads mc's own files in `/etc/mc` for any you never changed (it
  used to find nothing on a stock install). `--print-config` prints
  every setting commented. A config error shows its line and reason on
  one line. A man page and bash, zsh and fish completions in
  `contrib/`.

## 4.33.0 - 2026-09-18

[PLAN5](docs/PLAN5.md)'s S2: find says where, and what it finds lasts.

- **A content hit is a file, a line and the text.** The results window
  shows `file:line: text`, View and Edit open the file at that line with
  the search already set, and mc's **First hit** is a switch: off, every
  matching line of every file is a result of its own. Lines are counted
  only when there is a hit to number, so a search over files that do not
  match costs what it did in 4.30.8.

- **Walk the hits from inside the viewer or editor.** Alt+. and Alt+,
  go to the next and previous result, down the file and on into the next
  one - a quickfix list, which mc has never had. The editor will not
  leave a file with unsaved changes to do it.

- **The questions mc never asked.** Directories to ignore (a name
  anywhere, or a path from the start), a size, an age and a max depth;
  **Find recursively** off is the start directory alone; and the name
  and the content have a case switch each, as in mc. The dialog is laid
  out a field to a row and the switches two to a row, so it still fits
  24 lines.

- **Operate from the results window.** Insert marks rows, `*` inverts,
  and F5, F6 and F8 copy, move and delete the marked files - or the one
  under the cursor - without a trip through Panelize.

- **A panelized listing outlives a job.** Every finished copy, move or
  delete reloaded both panels, and a reload of a panelized list was the
  directory again. The files are looked at again instead: what is gone
  drops out, the rest show their new size. Ctrl+R is still the way
  back to the directory.

- **A fuzzy finder**, on Alt+/ and in the Command menu: a few letters
  of a path under the panel, ranked as the tree is walked - the file
  name favoured over the directories above it, runs and word starts
  over scattered letters, the matched letters lit. Enter goes there,
  F3 and F4 view and edit.

## 4.32.0 - 2026-09-18

[PLAN5](docs/PLAN5.md)'s S1: one text field for every form, so each
dialog gets all of it at once instead of growing its own.

- **History in every field.** Only the one-line dialogs kept one. Now
  the F5/F6 destination and source mask, find's start, name and
  content, the select and filter patterns with their size and age, the
  link form, panelize, and the editor's and viewer's searches all
  remember what was typed and walk it with Alt+P / Alt+N. The history
  is read once per field, not from `state.toml` on every key.

- **Alt+H lists a field's history** to pick from, over whatever form
  the field is in: mc's history button, without the button.

- **Find opens on the last question**, in the next session too: the
  name, the content and every switch. The start is where the panel is.

- **A shell's line-editing keys, in every field and on the command
  line**: Alt+B/F and Ctrl+←/→ by word, Ctrl+W back to the last space,
  Alt+Backspace and Alt+D a word, Ctrl+K to the end, Ctrl+U the line,
  and Ctrl+Y puts back the last thing cut - in any field, which makes
  it a way to carry text from one form to another.

- **Completion beyond paths.** The first word of a command line
  completes from `$PATH`, `$NAME` from the environment, `~user` from the
  password file. Alt+Tab completes in any field, Tab in the one-line
  dialogs. Several candidates open a list to pick from instead of the
  first 76 characters of them on the status line.

- **Bracketed paste.** A paste arrived as keystrokes: a multi-line paste
  ran line by line, a leading `+` on an empty command line opened
  Select group, and pasted code staircased in the editor's auto-indent.
  It is one event now, routed to whatever has the keyboard: a field or
  the command line takes it as text with its line breaks flattened, the
  editor takes it whole as one undo step. The window build's Ctrl+V does
  the same, and its shell pane forwards a paste bracketed when the shell
  asked for it.

## 4.31.0 - 2026-09-18

The bug release that opens [PLAN5](docs/PLAN5.md): every item of its S0,
each with a test that failed before the fix.

- **A move across filesystems no longer deletes what it skipped.** The
  fallback copied the whole tree and then deleted the whole source, and
  a file whose copy was answered Skip - an overwrite prompt, an error -
  never arrived and was deleted anyway. It now removes each source file
  only once its copy is done, and a directory only when nothing under
  it was skipped.

- **The editor no longer forgets it is modified.** Typing straight after
  F2 was merged into the undo step the file was saved at, so the buffer
  still looked saved: F10 quit without asking and the new text was lost.

- **The same-file and into-itself guards look at the disk.** A copy
  onto a hard link of the source, or onto a symlink pointing back at it,
  passed the name comparison, and Overwrite then truncated the source
  before a byte was read. A directory copied into `link/x`, with `link`
  pointing at it, recursed into its own output. Device and inode numbers
  decide now, and the job's top source has its symlinks resolved.

- **A FIFO or device in a copied tree is recreated, not read.** Opening
  a FIFO blocked the job until a writer came, and a device node was
  copied as data. They are made again with `mknod`, as mc does, and
  nothing but a regular file is ever opened for its bytes.

- **A failed copy leaves no partial file.** A read or write error
  answered Skip, or a Verify pass that did not read back, left a file
  that looked copied. Only a cancel used to clean up.

- **Window: Ctrl+X, Ctrl+C and Ctrl+V work.** egui turns them into
  clipboard events and swallows the key, so every mc `C-x` chord was
  dead in the window build. The events are mapped back to their keys.

- **Hex view: goto and search.** A goto to an offset landed sixteen
  times too far, and every search hit dropped the viewer back to text.
  A search from hex now runs over bytes, stays in hex and highlights the
  hit; a line or percentage goto takes the hex view to that line.

- **No passwords in the history.** `cd ftp://user:pass@host` wrote the
  password to `state.toml` in the command history, and the field
  history had the same hole. URL passwords are taken out on the way in,
  and out of an older state file on the way back.

- **Scratch files live in a private directory.** Remote edit and view
  copies, the bulk-rename buffer, `[[view]]` output and the subshell's
  rc files were made at `$TMPDIR/rcmd-<pid>-<name>`: guessable, no
  `O_EXCL`, symlinks followed. They now sit in one random 0700
  directory per process, created exclusively, removed on exit.

- **FTP refuses a line break in a command.** A CR or LF in a file
  name, which a server's own listing can supply, sent the rest of the
  name as a second command.

- **7z and unrar take member names literally.** A member called
  `-p.txt` was a switch, `@list` a list file, and `*.txt` a wildcard;
  they now get `--`, and 7z `-spd`.

- **Extracted files lose setuid, setgid and sticky**, as with tar for
  anyone but root; so do files transferred to or from another machine.

- **M-n sorts by name again.** The command line took it as a history
  step even with no walk under way, so the default binding never fired.
  It steps history only while a walk is under way now.

- **A dialog field's M-n keeps what was typed.** With no walk it wiped a
  prefilled value, and stepping forward past the newest entry emptied
  the field instead of putting back what was there.

- **The Panelize Save-as field and the SSH password field keep their
  cursor**, instead of resetting it to the end on every key.

## 4.30.8 - 2026-09-17

- **Find file is three to four times faster.** The walk ran on one
  thread, bound by `read_dir` latency it could not overlap; it now runs
  on a `jwalk` thread pool. Over `/usr/share` (148534 entries, warm
  cache, 8 cores): 367ms to 90ms with no matches, 493ms to 229ms
  matching 39863 files.

- **One fewer `lstat` per entry scanned.** The walk asked every entry
  for its full `metadata()` just to learn file from directory.
  `file_type()` answers that from what `readdir` already returned, and
  the full `stat` now happens only on an actual match.

- **Content search uses a SIMD substring scan.** The byte search was a
  naive `windows().any()` over each 64KB chunk, and folded case by
  allocating a lowercased copy of every chunk. It now uses
  `memchr::memmem` and lowercases in place.

- **`find::SkipFn` gains a `Sync` bound**, since the walk calls the
  predicate from several threads. An ordinary closure is already
  `Sync`, so most callers are unaffected; one capturing something
  non-`Sync` now has to guard it. `git`'s ignore filter holds its
  `Repository` behind a `Mutex` accordingly.

- With `follow_links` on, a symlink to a file is now content-searched:
  the walk resolves the target's type, where `lstat` only ever reported
  "symlink". And `skip_hidden` no longer hides a name that begins with
  a dot but is not valid UTF-8.

## 4.30.7 - 2026-09-13

- **Dropped the local trash fallback.** The upstream `trash` crate
  merged the home-trash fallback
  ([Byron/trash-rs#151](https://github.com/Byron/trash-rs/pull/151))
  and released it as 5.2.9, so the local `trash_delete` /
  `trash_to_home` code is gone and `spawn_delete` calls
  `trash::delete` directly again.

- **Window: Left/Right cycle between menus.** With a dropdown open,
  the arrow keys now close it and open the adjacent one, the way mc's
  F9 bar and every native menu bar does. egui's `menu_button` has no
  built-in keyboard cycling, so the bar detects the key and switches
  the popup itself.

## 4.30.6 - 2026-09-13

- **Window: Enter no longer activates the menu bar.** egui gave
  keyboard focus to a menu-bar button, so pressing Enter (e.g. to run
  `cd`) also opened a dropdown, and Left/Right then walked the menus
  instead of the panels. Focus on menu-bar buttons is now surrendered
  each frame when no dropdown is deliberately open.

## 4.30.5 - 2026-09-13

- **Split `app.rs` into an `app/` module directory.** The 13k-line
  file is now eight files: `mod.rs` (types, struct, dispatch, jobs,
  git, hotlist, tests), `panel.rs` (panel keys, actions, menus,
  transfers), `dialog.rs` (dialog key handling, form submissions),
  `editor.rs` (editor keys, syntax, bulk rename), `viewer.rs` (viewer
  keys, hex edit), `exec.rs` (subshell, command execution),
  `search.rs` (find dialog, panelize), `connect.rs` (remote
  connections). No behavioral change.

## 4.30.4 - 2026-09-13

- **Arrow keys scroll the find results, not the panel behind them.**
  While a search was still running, `on_find_key` intercepted
  Up/Down/PageUp/PageDown/Home/End and sent them to the panel, because
  `self.find` was checked before `self.dialog` in the key dispatch
  chain. The results window was visible but deaf to navigation until
  the walk finished. `on_find_key` now delegates to the results dialog
  when one is showing.

## 4.30.3 - 2026-09-13

- **Trash delete works on every mount point now.** F8 on a file living
  on a partition whose root is owned by root (`/mnt/quick`,
  `/mnt/oldhome`, `/` - anything but the one holding `$HOME`) used to
  fail with permission denied: the `trash` crate tries to create
  `.Trash-$uid` at the mount-point root and cannot. `trash_delete` now
  catches the `PermissionDenied` and moves the item into
  `~/.local/share/Trash` itself - canonicalized path in the
  `.trashinfo`, cross-device copy + delete for the payload,
  `create_new` on the info file for the same race-free unique naming
  the crate uses - so the desktop's own trash tool still sees and can
  restore it. A fix for the crate itself is proposed upstream
  ([Byron/trash-rs#151](https://github.com/Byron/trash-rs/pull/151));
  when it ships, the local fallback goes away.

## 4.30.2 - 2026-09-03

- **The menu entry's window comes up in front now.** It said
  `StartupNotify=true`, promising a startup handshake the window never
  completes: eframe reads nothing of the Wayland activation token
  gnome-shell passes in `$XDG_ACTIVATION_TOKEN` (`egui-winit` only
  names `WindowEvent::ActivationTokenDone` to ignore it, and winit's
  `read_token_from_env` is never called), so mutter kept a startup
  sequence open, and under the default `focus-new-windows = 'smart'`
  left the new window behind whatever had focus - the terminal you
  launched it from. The entry no longer makes the promise;
  `StartupWMClass` stays, since that is what pairs the window with its
  icon. `just install-desktop` also touches the applications directory
  now: a rewritten file leaves that directory's mtime alone, and the
  mtime is what invalidates GLib's app-info cache, so a running
  gnome-shell would otherwise keep serving the entry it read at login
  - which is also why a freshly installed entry can be missing from
  the overview until something else changes the directory.

## 4.30.1 - 2026-09-03

- **A menu entry for the window.** `crates/rcmd-egui/dist` ships a
  `rcmd-egui.desktop` a packager installs as it stands, and `just
  install-desktop` writes it to
  `$XDG_DATA_HOME/applications` (`~/.local/share/applications` by
  default) with `Exec` and `TryExec` pinned to the resolved binary,
  since a desktop session rarely carries `~/.cargo/bin` on its `PATH`.
  The entry claims no `inode/directory` handler on purpose: it starts
  the window the way a launcher starts anything, and which program a
  folder opens in is the desktop's own setting.

## 4.30.0 - 2026-09-03

- **The window's font is the user's to choose.** A `[window]` table
  in `config.toml` - `font`, a family name looked up among the system
  fonts or a path to a `.ttf`/`.otf`, and `font_size` - which the
  terminal build ignores and the window reads for itself; **Options >
  Font...** in the window's menu bar, listing the monospaced families
  the system has, with a size slider, the grid behind the dialog
  changing as you pick, OK keeping and Cancel putting back; and
  **Ctrl+= / Ctrl+- / Ctrl+0** stepping the size and putting it back,
  as any windowed terminal does. What the dialog and the keys change
  goes to `window.toml` beside `state.toml`, sparse and overlaid at
  load, the same layering as the rest of rcmd; `--font-size` and
  `$RCMD_EGUI_FONT` stay as the one session's overrides. Family lookup is
  [`fontdb`](https://crates.io/crates/fontdb), pure Rust, reading
  fontconfig's configuration on Linux and the usual directories
  elsewhere.

## 4.29.0 - 2026-09-03

- **The window has a menu bar of its own**, egui's, above the grid,
  where the terminal build draws mc's row of titles inside it. The
  dropdowns are real ones: the pointer opens and walks them, every
  entry shows its key beside it, and the `&` hotkey letter is
  underlined and works - `F9` opens the leftmost menu as it always
  did, the arrow keys and Enter walk it, and `F9 f q` is still File >
  Quit. The entries are the same `MENUS` and `EDIT_MENUS` tables the
  terminal build draws, so nothing is listed twice, and a chosen entry
  goes through `App::run_menu_entry`, the call the terminal dropdown
  makes on Enter, so Left and Right land on their own panel in the
  window too. An editor on top swaps in its own bar; a dialog, a job,
  the help or a viewer greys it, since what is on top has the keys.
  `App::set_external_menubar` is how a front end says it draws the
  bar itself: the `show_menubar` row is then not drawn and F9 becomes
  a request the front end reads with `App::take_menu_request`. The
  bar and the dropdowns take egui's light or dark widget colours by
  the brightness of the theme's background, on that background, so
  `-S bw` is not a white grid under a grey bar.

- **Every menu entry can be reached by its letter again.** Four
  entries had a letter already spent by an entry above them in the
  same dropdown, and the first match wins, so Delete permanently, Undo
  last move, Synchronize directories and Directory history could not
  be run by hotkey in either build. They have letters of their own now
  (`n`, `l`, `z`, `r`; Apply moved to `y` to free the `l`), and a unit
  test keeps the letters of every dropdown unique.

## 4.28.2 - 2026-09-03

- **The window binary is `rcmd-egui`**, the name of its crate, rather
  than `rmut`: `cargo install rcmd-egui` now puts `rcmd-egui` on the
  path the way `cargo install rcmd-tui` puts `rcmd` there, and the
  window's title and Wayland app id say the same. The two environment
  variables moved with it - `$RMUT_KEYS` is `$RCMD_EGUI_KEYS` and
  `$RMUT_FONT` is `$RCMD_EGUI_FONT` - and so did the screenshots,
  `docs/rmut.png` to `docs/rcmd-egui.png`.

## 4.28.1 - 2026-09-03

- **The window's terminal pane no longer hangs fish, and keeps what
  was on it.** Two faults, one symptom each. fish 4 asks the terminal
  a DA1 question before every prompt and waits for the answer;
  `subshell.rs` has a shim that answers such questions, but only while
  the shell is hidden, because in the terminal build the real terminal
  answers once the shell is on screen. The window has no real terminal
  behind the pane, so the first command run with the pane open left
  fish waiting for a reply that never came - a black pane, a prompt
  that never returned, and a typed command whose pane never closed.
  `App::set_subshell_headless` now tells the shim to keep answering
  for the whole session. Separately, `term.rs` created its VT parser
  afresh for every session, so the screen of the previous one - the
  output of the `ls` typed on the command line - was gone by the next
  Ctrl+O, which opened on a black screen with nothing but what the
  shell had written since. The parser is now created once and kept,
  the way a terminal's primary screen is, and a session opens and
  closes on top of it.

- **The window crate is `rcmd-egui` on crates.io**, so `cargo install
  rcmd-egui` is the window build's install the way `cargo install
  rcmd-tui` is the terminal's. The directory moved with it, from
  `crates/rmut-egui` to `crates/rcmd-egui`; the binary is still `rmut`.

## 4.28.0 - 2026-09-03

- **rcmd in a window.** A second front end, `rmut` (the `rmut-egui`
  crate), draws the same screen with egui instead of a terminal. It is
  a front end and nothing else: the panels, the viewer, the editor, the
  archive and FTP/SFTP handling, the keymap, the themes and
  `config.toml` are `rcmd-tui`'s, shared rather than reimplemented, and
  `ui::draw` is called unchanged. What the window adds is a ratatui
  `Backend` that paints cells (`grid.rs`), a translation from egui
  input into the crossterm events `app.rs` already dispatches on
  (`keys.rs`), and an answer to "run this command" that does not assume
  a tty (`exec.rs`).

  Three things made this cheap. `rcmd-core` and `rcmd-edit` never knew
  what a terminal was; `app.rs` is 12,900 lines that mention ratatui in
  sixteen of them; and `crossterm`'s `KeyEvent` is a plain data enum, so
  a window can build one and every keybinding works as written.

- **`rcmd-tui` is a library as well as a binary**, which is what let the
  second front end exist. `main.rs` keeps argument parsing and the
  terminal's start and stop; everything else moved behind `lib.rs`
  unchanged. `App::run`'s body became `App::tick`, so a front end that
  does not own its event loop can do the same per-frame work, and the
  session save that both binaries do is now `state::save_session`.

- **Ctrl+O opens a terminal pane in the window**, so the subshell is
  the same in both builds after all. `subshell.rs` already owned the
  pty, spawned the shell, tracked its directory through the prompt
  hooks and buffered every byte it wrote; what was missing was only the
  interpreting half, which is `vt100` - bytes in, a grid of cells out -
  and painting a grid of cells is what this crate already does. Colour,
  bold, the alternate screen and application-cursor mode all work, so
  `less`, `vim` and anything using ncurses behave; the panels come back
  on a second Ctrl+O, having followed the shell's `cd`, and a command
  typed on rcmd's own command line opens the pane, runs there, and
  closes when it finishes.

  Openers and `[[open]]` rules still spawn detached, which is what an
  opener always wanted. Without a subshell at all (`subshell = false`,
  or a shell that would not spawn) commands fall back to a terminal
  emulator: `$TERMINAL`, then the usual ones.

- **The shell protocol is shared, not copied.** `subshell_session`'s
  150 lines - wait for a prompt, sync the directory in, feed the
  command, know when it finished, sync back out - became
  `App::begin_subshell` / `step_subshell` / `end_subshell`. The
  terminal build loops over them while passing keys through raw; the
  window calls them once per frame. One copy of the delicate part, and
  the 95-test pty suite still passes with `RCMD_E2E_SUBSHELL=1`.

- **`$RMUT_KEYS`** plays keys in at startup, spelled the way
  `config.toml` spells them (`ctrl+o`, `f5,down,enter`), one per frame.
  A window has no pty for a harness to drive, so this is how a
  screenshot reaches a screen that needs a keystroke.

## 4.27.0 - 2026-08-27

- **On crates.io**, so `cargo install rcmd-tui` is the whole install.
  The binary is still `rcmd`; the package had to be `rcmd-tui` because
  `rcmd` on crates.io is an unrelated argument parser from 2020, and
  `rcmd-core` is likewise taken, so the two libraries publish as
  `rcmd-tui-core` and `rcmd-tui-edit`. Their `[lib]` names are pinned
  to `rcmd_core` and `rcmd_edit`, which is what the code has always
  said, so nothing inside the tree changed but the manifests.

- **A bulk rename can be undone.** It leaves the same `(from, to)`
  record every move leaves, so `C-x u` puts it back; `rename.rs` had
  only ever rolled back a batch that failed halfway, and a batch that
  succeeded was final.

## 4.26.0 - 2026-08-27

- **`cd rclone://<remote>[/path]`** puts a panel on anything rclone
  reaches: S3, Google Drive, Dropbox, B2, WebDAV, Swift and the rest,
  through the config rclone already has on that machine. Listing, F3
  and F5 **out** of it work; the panel is read-only for now, because
  writing back is `rclone copyto` and belongs with the progress
  reporting rather than with the listing. One integration instead of
  forty protocols: `rclone lsf` and `rclone cat` are a smaller thing to
  depend on than forty backends, and a much smaller thing to get wrong.
  There is no login and no host key - rclone's config did that - so the
  connection is simply the first listing, and the panel joins the `C-x
  a` list like any other. Without rclone installed, opening one says
  exactly that.

## 4.25.0 - 2026-08-27

- **`C-x 0`..`C-x 9` are Far's folder shortcuts**, spelled as hotlist
  entries whose label is that digit: `C-x 3` goes to the one labelled
  `3`, and where there is none it makes one here and says so. Nothing
  new to store, because the hotlist already persists, reorders and
  renames - a shortcut is a hotlist entry with a very short name. (Far
  keeps these on Ctrl with a digit, which no terminal sends.)
- **Recent files** (F9 > File): what the viewer and the editor have
  opened, newest first, kept in the state file so it survives the
  session. Enter puts the panel on the file with the cursor on it. Far
  keeps it on Alt+F11, which terminals eat.

## 4.24.0 - 2026-08-27

- **Verify on the copy form.** A new checkbox reads every copy back and
  compares it with the source, byte for byte; a mismatch is reported
  the way any other copy error is, with Retry / Skip / Abort. It is the
  only thing that turns "the write returned no error" into "the bytes
  are there", which is what a failing stick or a long haul over sftp
  makes worth the second read. Off by default.
- **Checksum files** (F9 > File): *Checksum file (sha256)* writes a
  `sha256sum`-format file for what is marked - `hash  name` lines with
  the names relative to the file's own directory, so `sha256sum -c`
  reads it too - and *Check the checksum file* hashes each named file
  again and says how many matched and how many did not. sha2 is the one
  new dependency, pure Rust so the static musl build stays free of
  another C library. No md5: it is not a checksum anyone should still
  be writing, and `md5sum` is there for the ones already written.

## 4.23.0 - 2026-08-27

- **Alt+Del wipes**: every byte of a file overwritten once and flushed
  to the device before it is unlinked, Far's key and Far's verb. The
  confirm dialog says what that is worth and what it is not - a
  copy-on-write filesystem writes the zeroes elsewhere, an SSD's
  controller may too, and a snapshot was never this file's to
  overwrite. It is a better delete, not an erasure, and saying so is
  part of the feature.
- **Ctrl+G applies a command to each marked file.** `[[commands]]`
  hands every marked file to one invocation, which is right for `tar`
  and wrong for `convert`; this expands the template once per file and
  runs the lot as one script, so the output and the Ctrl+C are the
  terminal's as usual. A `%{question}` is refused rather than asked
  once per file.

## 4.22.0 - 2026-08-27

(The code shipped in the commit that named this version; the version
bump and these notes did not, and arrive with 4.23.0.)

Four small things the other orthodox managers have and rcmd did not:

- **`C-x m` puts the marks back.** Marks die to an operation, to `%u`
  and to a compare; Far has had a key that restores the last set since
  forever, and now so does rcmd.
- **`C-x Space` sizes every directory in the panel**, one after
  another, where `C-Space` does the one under the cursor. Total
  Commander does the whole listing in a keystroke; the scans stay one
  at a time, which is what the disk wants anyway.
- **`C-Ins` and `C-A-Ins` copy the marked names and their whole paths
  to the clipboard** (Far's keys). The editor has talked to the desktop
  clipboard since 4.0 and the panel never did; with no clipboard tool
  installed the names still reach the clipboard file, which is what
  `%q` reads.
- **`C-F1` and `C-F2` hide a panel** and give the other the screen,
  which is Volkov Commander's way of getting one panel's worth of room
  without changing what it is showing. The hidden panel keeps its
  directory, its marks and its listing, and the focus never stays on
  something nobody can see.

## 4.21.0 - 2026-08-27

- **`rcmd --remote` drives a running instance.** Every instance listens
  on a unix socket of its own; `--remote` hands it one line and prints
  the answer. `cd`, `select`, `unselect` and `status` do the obvious
  things, `pwd` / `other` / `cursor` / `marked` answer where it is and
  what is picked, and **`action NAME` is the whole keymap** - anything
  a key can be bound to can be asked for by name. `--to PID` names one
  when several are running.
- **That is the plugin story too.** A command rcmd itself starts - a
  `[[commands]]` entry, anything typed in the subshell - is handed
  `RCMD_SOCKET`, and `--remote` follows it, so a shell script can cd
  the panel, mark files and run actions without an ABI, an embedded
  runtime or a versioned interface. The socket is 0600 in a 0700
  directory under `$XDG_RUNTIME_DIR`, goes when the instance does, and
  a stale one left by a crash is cleaned up the next time a client
  looks.

## 4.20.0 - 2026-08-27

- **Named filter sets** (`C-x f`), which is Far's filter menu and the
  one thing its panels do that rcmd's single anonymous glob could not.
  `[[filter]]` entries in the config give each a name and a mask list;
  the dialog is a list of switches saying which of them the panel is
  under, per panel, several at once. What the panel then shows is what
  any of them shows minus what any of them hides, which is what joining
  their mask lists means - and a set that shows everything but the
  objects still shows everything but the objects when a narrower one is
  switched on beside it. `Space` ticks, `a` switches them all off or on
  again, Enter applies, nothing ticked is no filter. `C-f` stays what
  it was: one glob, typed on the spot.

## 4.19.0 - 2026-08-27

- **Select and filter by size and age.** The dialog behind `+`, `-`
  and `C-f` was a pattern and three switches, which is all mc has;
  DOS Navigator's asks how big and how recently touched as well, and
  now so does rcmd's. **Size** takes `>1M`, `>=1M`, `<100k`, `<=100k`
  or `1M-2G` (k/M/G/T, 1024-based, as the panel counts) and **Newer
  than** takes an age: `30m`, `24h`, `7d`, `2w`. Both are empty by
  default and ask nothing; filled in, an entry has to satisfy all
  three. A directory is never held to either - the number beside one is
  not its own - so a filter with a size still leaves the tree
  navigable, and typing nonsense into either field is quoted back the
  way a broken regex already was.

## 4.18.0 - 2026-08-27

- **What is mounted is in the list too.** `C-x a` listed the archives
  and connections rcmd had open and nothing else, which is half the
  question a panel asks - the other half is where the machine's
  filesystems are. Every mount point `df` knows is now under them, with
  what is mounted and how much room is left, Enter goes there, and `f`
  says a mount point is not rcmd's to free. **Alt+F1** and **Alt+F2**
  open the same list for the **left** and the **right** panel by name
  rather than for the active one, which is where Far keeps its drive
  menu. `df -P` rather than `/proc/mounts` or `getmntinfo`: it is the
  one answer that is the same on Linux and macOS, and it carries the
  free space without a second call.

## 4.17.0 - 2026-08-27

- **The other panel starts where it was left.** rcmd opened both panels
  on the shell's directory and forgot everything else about where you
  were; mc has kept the second panel's directory in panels.ini since
  forever, and now rcmd keeps it in the state file. The *active* panel
  still starts where the shell is - that convention is not worth
  breaking - a directory named on the command line always wins, and a
  saved directory that has gone away is ignored rather than fatal.
  `restore_other_dir = false`, or the new Options checkbox, turns it
  off. Only a local directory is saved: reconnecting an sftp:// panel
  unasked at startup is not a favour.

## 4.16.0 - 2026-08-27

- **Five more sort orders**, in each panel's own F9 menu and bindable
  by name (`sort-atime`, `sort-ctime`, `sort-owner`, `sort-group`,
  `sort-unsorted`): **access time**, **change time**, **owner**,
  **group** and **Unsorted**. The listing already carried all of it -
  the user-defined format has drawn those columns since 3.10 - and now
  the panel can be ordered by them. Owner and group sort by the name
  the panel shows rather than the number behind it, which meant moving
  the uid lookup into rcmd-core where the sort can see it. Unsorted is
  the order the listing arrived in, down to not grouping directories
  first: on a panelized listing that order is the answer the command
  gave, and sorting it away loses it.
- **A click on the access-time, change-time, owner or group column
  header** sorts by it, instead of by modify time or not at all.

## 4.15.0 - 2026-08-27

- **The hotlist remembers where you go, and ranks it.** Its recent half
  was the two panels' in-session history in arrival order, which was
  gone the moment rcmd closed. It is now a visit log kept in the state
  file and ranked by frecency, the way zoxide ranks directories: how
  often, weighted by how recently, so three visits this morning beat
  ten last year and neither is forgotten. The log is merged rather than
  overwritten on the way out, so two instances both keep their counts,
  and it is capped at 200 directories - the lowest-scoring go first.
- **Ctrl+S narrows the hotlist** by what you type, over your own
  entries and the visited ones alike. Backspace edits, Esc drops the
  filter and leaves the list up. While it is open the letters are the
  search rather than the commands, which is the bargain the panel's own
  quick search makes.

## 4.14.0 - 2026-08-27

- **Synchronize directories** (F9 > Command). rcmd could compare two
  directories three ways and then left you with two sets of marks and
  an F5 that guesses the direction - which is wrong exactly when the
  differences run both ways. The comparison now leads to a **plan**:
  one row per difference, an arrow saying which way it goes (the newer
  side wins; a file only one side has crosses over), a note saying why
  the row is there, Space to skip a row, left/right to turn one round,
  `a` for all of them, Enter to run it as ordinary copy jobs, one per
  direction. What it copies replaces what it lands on without asking,
  since that is the question the plan answered. Both panels have to be
  local, and directories are left alone, as the comparison always has.

## 4.13.0 - 2026-08-27

- **Ctrl+X u undoes the last move.** Neither mc nor Far offers this.
  Every move onto a name that was free is recorded as it happens, and
  `C-x u` asks before putting the items back; it runs as an ordinary
  job, and since the undo is itself a move, a second `C-x u` is the
  redo. A move that landed on a taken name is not recorded, because
  putting the source back would not bring back what it overwrote. A
  pair whose file has moved on, or whose old name is occupied again, is
  skipped rather than forced. A copy leaves no record - undoing one is
  a deletion and should be asked for as one - and F8 already goes to
  the trash.

## 4.12.0 - 2026-08-27

- **Alt+F5 packs into a new archive.** rcmd could browse ten formats,
  extract from them and copy *into* an existing zip or tar, and had no
  way to make one - the verb NC, Volkov Commander and Total Commander
  have all had on that key. The marked entries (or the cursor one) go
  into an archive whose **name says the container** (`.zip`, `.tar`,
  `.tar.gz`/`.tgz`, `.tar.xz`/`.txz`, `.tar.bz2`/`.tbz2`), offered in
  the other panel's directory and named after the single entry or the
  directory holding several. A name that is already an archive is added
  to, which is what F5 into an open one does; anything rcmd cannot
  write itself says so rather than leaving an empty file behind.

## 4.11.1 - 2026-08-27

- **The rules speak the mask list too.** `[[highlight]]`'s `match` and
  `[[open]]`/`[[view]]`'s take what 4.11.0 gave the dialogs, so
  `match = "*.jpg,*.png|thumb_*"` is one rule rather than two and an
  exception. Case works as it did on each: a highlight mask is
  case-sensitive, an opener's is not.

## 4.11.0 - 2026-08-27

- **A shell pattern is a mask list.** Far Manager's mask language, in
  the select, unselect, filter and find dialogs: `*.c,*.h` is either of
  them, and what follows a `|` is taken back out, so `*.c,*.h|*_test.*`
  is the sources without the tests and `|*.o` is everything except
  objects. One mask is still one mask, so every pattern that worked
  yesterday means the same thing today, unless it contained a comma or
  a bar meant literally. A regular expression is untouched: there `|`
  is the alternation it has always been.

## 4.10.3 - 2026-08-27

- **A file that never says how long it is is read for its length.**
  Everything under `/proc` and `/sys` reports a size of zero and hands
  over its contents only when read, and a block device reports zero and
  answers a seek to its end. The viewer believed the zero, so F3 on
  `/proc/cpuinfo` was an empty file, and so was a quick view of one.
  The length now comes from the seek where there is one and from the
  reading where there is not, and the lazy index ends at a short read
  instead of at a declared length.

## 4.10.2 - 2026-08-26

- **The options form writes only what it changed.** Every OK used to
  copy the whole form into `state.toml` - `show_hidden`, `sort_key`,
  `mouse`, `subshell`, all of it - so that a later edit to any of those
  in `config.toml` was silently shadowed by a value nobody chose in the
  UI. Now a key reaches the state file only when the form flipped it;
  the rest keep following the config.
- **The README demo is re-recorded** on the current program: the
  status row inside the panel, the full-width key bar, the framed mini
  status. The recording no longer quits at the end (the gif's last
  frame was the subshell's scrollback), runs in a sandbox `.bashrc`
  with a plain prompt, and has no display to hand a stray Enter to.

## 4.10.1 - 2026-08-26

- **The key bar spans the terminal.** Its ten boxes were eight cells
  each, stopping at column 80 on any wider terminal and leaving the
  rest bare; they share the whole width now, as mc's do, and a click
  maps through the same boundaries.

## 4.10.0 - 2026-08-26

- **The git column is off by default.** It is a column on every row of
  every listing in a work tree, and in a fresh checkout that is a `?`
  in front of everything; `git = true` (or Options > Git status) turns
  it back on, and the state file remembers the choice as before.
- **An empty directory is no longer marked ignored.** libgit2 reports
  one as ignored where git itself says nothing - it has no git state -
  so a directory is `!` only when an ignore rule actually names it.
- **`?` and `!` are dimmed**; `M` and `A` keep their colour. Untracked
  and ignored are the common case in a working tree, and a change
  should be the thing that stands out.

## 4.9.0 - 2026-08-26

- **Enter hands unclaimed files to the desktop.** A file no `[[open]]`
  rule matches goes to `xdg-open` (`open` on macOS) when there is a
  display to open it on - `$DISPLAY` or `$WAYLAND_DISPLAY` - detached,
  with nothing of the terminal attached, and the status row says
  `opened with xdg-open`. Over a bare ssh, with no display, Enter stays
  quiet as before rather than starting a browser on the wrong machine.
  `desktop_open = false` switches it off; a `[[open]]` rule always wins.

## 4.8.0 - 2026-08-26

- **The status line lives inside the panel now.** It used to be a bare
  row under both panels, outside every frame, describing the active
  panel's cursor entry; mc has no such row - that description is its
  mini status, inside the panel above the bottom edge. So that is where
  rcmd draws it: the active panel gets the framed `├───┤` row, and
  messages ("cannot view a directory") and background-job progress show
  in that row too, in their own colours. With the per-panel mini status
  on, both panels have the row and the active one's doubles as the
  status line. `show_status` keeps its name; the Layout checkbox says
  where it goes. Mouse hit-testing and page sizes follow the panel that
  has the row.

## 4.7.1 - 2026-08-26

- **One key notation on screen**: the F1 help now spells keys the way
  the menus and mc do - `C-s`, `M-e`, `C-x d`, `S-F8` - instead of
  `Ctrl+S`, `Alt+E`. The README keeps the long form, being read outside
  the terminal, and `[keys.panel]` keeps its own spelling (`ctrl+s`),
  which Learn keys shows.

## 4.7.0 - 2026-08-26

The look-and-feel release: 4.6.0 and 4.6.1 below, plus one more rule
about rows. Every screen was rendered in every built-in theme and in
mc's own julia256 and gotar skins, and what did not read was fixed.

- **The status line steps aside for the mini status.** They describe
  the same thing - the active panel's cursor entry - and mc has no
  separate line at all, so while the per-panel mini status is on the
  status line is not drawn, whatever its own checkbox says. Turn the
  mini status off and it is back.

## 4.6.1 - 2026-08-26

- **The mini status is closed off with a rule**, `├───┤` across the
  panel above it, the way mc draws it - it used to float on the last
  row inside the frame with nothing between it and the listing. It
  takes two rows now in every listing mode, and mouse hit-testing knows.
- **mc skins no longer colour the prompt** from their `input` entry:
  that is the foreground for mc's cyan input box, and on the bare
  terminal where rcmd draws the prompt it was anyone's guess -
  julia256's was black on black. The base theme's prompt colour stands.
  (Found by rendering julia256 and gotar; the `[menu]` mapping from
  4.6.0 holds up in both.)

## 4.6.0 - 2026-08-26

Look and feel, after a pass over every screen in every built-in theme:

- **Menus are mc's own surface**: `menu_fg`/`menu_bg`, `menu_hot_fg`
  and `menu_sel_fg`/`menu_sel_bg` are theme fields now, mapped from an
  mc skin's `[menu]` section, so the mc theme draws white on cyan with
  yellow hotkeys and a white-on-black cursor the way mc does, instead
  of borrowing the dialog's grey where a yellow hotkey could not be
  read. Hotkey letters are underlined as well as coloured, which is what
  keeps them visible in `bw`.
- **Dialog headings and hotkeys have a colour of their own**:
  `dialog_hot_fg` (mc's `dhotnormal`), bold, in place of the panel's
  `header_fg` - which was chosen to read on the panel background and did
  not read on a dialog's. "Layout" in Options, "Permissions" in chmod
  and "Recent:" in the hotlist are legible again.
- **The viewer, editor and diff viewer draw mc's numbered button bar**,
  the same ten boxes the panels have, with the label for what the key
  does *now* (Wrap/Unwrap, Parse/Raw, Edit/View) and an empty box where a
  key does nothing. The run-on text bars are gone; the notes they
  carried follow the title on the top line. The diff viewer takes F7/F8
  for previous/next difference to have something in those boxes.
- **Red means irreversible**: the F8-to-trash question is an ordinary
  dialog now; the red dialog stays for permanent deletes and overwrites.
- Both fields of the copy/move form look like fields whether or not the
  cursor is in them, as in every other form; the hotlist is wide enough
  for its own key legend.

## 4.5.0 - 2026-08-26

- **The 4.0 state migration is gone**, as promised for one release
  later: a first start no longer copies `show_hidden`, `sort_key`,
  `sort_reverse`, `listing` and `[[hotlist]]` out of `config.toml` into
  `state.toml`. Nothing is lost by it - the config still supplies those
  as defaults and the state file only ever held what the UI changed -
  so the state file now appears the first time something does change,
  not at startup. With this the "Left for 4.x" list in PLAN4 is empty.

## 4.4.0 - 2026-08-26

- **`[[open]]` and `[[view]]` speak mc.ext** (4.x leftovers, the last
  of them): beside `match` (a glob) a rule may say `regex` (on the
  name), `type` (a regex over what `file -b` says of the file) and
  `directory` (a regex over the panel's path); every matcher given
  must hold, a rule with none never matches, and a regex that will not
  compile matches nothing rather than everything. `file` is run once
  per Enter and only when some rule has `type =`, so the usual rules
  cost what they did.
- **`--import-mc` stops dropping rules**: `type/` lines and regexes too
  rich for a glob used to be warnings; they come through as `type =`
  and `regex =` now, `directory/` as `directory =`, mc's `i/` flag and
  the ini's `*IgnoreCase=true` as `(?i)`.

## 4.3.0 - 2026-08-26

- **`show_free_space`** (4.x leftovers): the free-space figure in a
  local panel's footer is a checkbox now - F9 > Options > Layout >
  "Free space in the panel footer", `show_free_space = false` in the
  config, saved to the state file like the other layout switches. The
  info panel keeps its Space line, and the marked-files total is not a
  toggle: it is only there while something is marked.

## 4.2.0 - 2026-08-26

- **`M-!` filtered view** (4.x leftovers): mc's dialog, not just a menu
  row - the field starts as the file name and the command goes in front
  of it (`rev `, `strings `, a pipe; `%f` works too), and the output
  opens in the viewer exactly as a `[[view]]` rule's would, so F6 swaps
  the file itself back in. Ctrl+F to the next file leaves the one-off
  command behind and lets that file's own rule apply. It is
  F9 > File > Filtered view, `filtered-view` in `[keys.panel]`, and
  the command field keeps its own history.
- `--import-mc` maps mc's `ViewFiltered` and spells `alt-exclamation`.

## 4.1.0 - 2026-08-26

- **`M-H` lists the panel's directory history** (4.x leftovers): the
  same list that Alt+←/→ walk, newest first, with `*` on the stop the
  panel is at now. Enter *moves the history cursor* there rather than
  appending a new stop, so Alt+←/→ carry on from that point - which is
  what mc's list does and what `cd -` deliberately does not. It is
  F9 > Command > Directory history as well, `dir-history` in
  `[keys.panel]`, and the mouse reaches it like the other list dialogs.
- **Keys tell `alt+h` from `alt+H`**: a letter in a key spec keeps its
  case, `shift+h` is the same key as `H` spelled the long way (a
  terminal sends the capital and no shift bit), and Learn keys names
  Alt+Shift+H as `alt+H`. Modifier names stay case-blind.
- **`--import-mc` reads mc's `[panel]` History right**: in that section
  `History` is the directory history (`M-H`), not the command line's,
  and `HistoryNext`/`HistoryPrev` map to the back/forward actions.
- MC-DIFF re-read against 4.0.0: S4's pruned editor rows are Keep with
  the reason, undelete is a plain refusal, and PLAN4 carries a "Left
  for 4.x" list - this entry closes its first row.

## 4.0.0 - 2026-08-26

The parity release ([docs/PLAN4.md](docs/PLAN4.md), S0-S8 complete). 2.0
made rcmd complete and 3.0 made it alive; 4.0 makes it a *drop-in*, so
that an mc user's hands, config files and expectations all land
somewhere. Every row marked **Adopt** in
[docs/MC-DIFF.md](docs/MC-DIFF.md) is closed, and the divergences that
stayed are written down there rather than quietly settled.

What that added up to, phase by phase:

- **S0 - foundations**: `config.toml` became the user's file, read-only
  from rcmd's side, with panel state, sort, hotlist, history and
  panelize presets moved to an rcmd-owned `state.toml`; one grouped
  options dialog covering mc's five; `rcmd --import-mc` for `menu`,
  `mc.ext`/`mc.ext.ini` and `mc.keymap`; per-context keymaps; and the
  small keys batch (Esc timeout, `M-p`/`M-n`/`M-h`, `M-a`, `cd -` and
  CDPATH, `C-x !`, command-line macros, persisted history).
- **S1 - panel & layout**: the layout dialog (split direction, unequal
  split, hiding the menubar, keybar, command line and hint bar),
  per-panel mini-status, the directory tree as both a listing mode and
  a dialog, multi-column brief listing, user-defined listing formats,
  per-extension highlighting rules, and mc's per-panel Left/Right
  menus.
- **S2 - file operations**: source masks, preserve attributes, dive
  into subdirs, follow links, stable symlinks and a Background button
  on copy/move; an overwrite prompt with Update, Size differs, Append
  and Reget and both files' size and date; ETA, throughput and a
  per-file bar on progress; the chmod bit matrix, chown pick lists and
  advanced chown; `C-x l`, `C-x C-s` and relative symlinks. The
  attribute defaults are the safest ones rather than mc's.
- **S3 - VFS breadth**: `fish://` and `ftp://` (the 3.0 refusal
  overturned), the extfs-class formats (deb, rpm, iso9660, cpio,
  lha/arj/cab, patchfs, mailfs), writable archives where the format
  allows it, zip member *replace* instead of shadowing, and the active
  VFS list and settings.
- **S4 - viewer & editor depth**: goto, regex search, raw/parsed,
  format/unformat, ruler, next/previous file, bookmarks, `%` jump and
  writable hex in the viewer; an F9 menu bar and options dialog, goto
  line, bookmarks, line numbers, `~` backups, the system clipboard and
  `C-u` in the editor; and mc's screens (`` M-` ``), so several editors
  and viewers are open at once, each carrying its own follow-up.
- **S5 - encoding**: full parity on all three surfaces - per-panel
  codepage (`M-e`), recoding on read and write in the viewer and the
  editor, and non-UTF-8 filenames that round-trip instead of being
  displayed lossily. The list is `encoding_rs`, every row of which
  actually decodes.
- **S6 - search, compare, panelize**: the select, unselect and filter
  dialogs with mc's option set; a find dialog with regex content, case,
  whole words, hidden files, symlinks, start directory and charsets;
  the find *results window* as the default, with the old
  stream-into-the-panel behaviour behind `find_window = false`; saved
  async panelize presets; quick, size-only and thorough directory
  compare; and an internal diff viewer with "Compare files".
- **S7 - packaging & the wider world**: `-e FILE` / `-v FILE`, argv0
  dispatch through `rcedit`/`rcview`/`rcdiff` and mc's own names, the
  missing mc flags (`-b -c -C -S -d -u/-U -l`), the shipped
  `contrib/rc.sh` and `contrib/rc.fish` wrappers, skins as TOML themes
  *and* mc's own skin files read where they lie, and macOS builds back
  in CI and in the releases for both architectures.
- **S8 - the leftovers**: the Adopt rows that fell between two
  milestones - mc-style quick search with its own input field, Learn
  keys, `[keys.dialog]`, hotlist groups and editing, user-menu
  conditions and submenus and per-directory `.mc.menu`, mc's full macro
  set, dialog input history and mouse and underlined hotkeys, the mc
  clipboard file, and user syntax files.

Two divergences from S8 are worth repeating here: a `.mc.menu` in a
directory **adds** to your `[[commands]]` where mc's local menu shadows
them, a project's menu being an addition to yours; and the mouse in
dialogs reaches the list-shaped ones, while dialogs with fields and
checkboxes stay keyboard-only, which is where mc's own mouse support
effectively lands too.

Still refused, and still on purpose: Windows, Lua and plugin systems,
in-terminal image rendering, browser-style tabs, and ext2 undelete.

## 3.58.1 - 2026-08-26

- **F9 > Command > Edit config file**, the last of MC-DIFF §11's
  missing menu entries. mc has three - extension file, menu file,
  highlighting file - and rcmd has one file, so it has one entry. It
  writes a first `config.toml` if there is none, and says on the
  editor's own status line that the changes apply on the next start,
  which is what mc says about its menu file too.
- `appearance`, `learn-keys` and `edit-config` are bindable by name in
  `[keys.panel]` like every other panel action.

## 3.58.0 - 2026-08-26

- **mc's underlined hotkeys on dialog buttons** (4.0 S8, and the last of
  it): every button row draws its hotkey underlined - the letter after a
  `&` in the label, or the first one - and **Alt and that letter presses
  it from anywhere in the dialog**, which is what makes it useful when a
  text field has the focus. Alt+O and Alt+C are OK and Cancel
  everywhere; F5's Background is Alt+B; the chmod buttons are marked by
  hand, `Set` and `Set marked` having the same first letter.
- Like `[keys.dialog]`, it is a translation rather than a table in every
  dialog: the focus moves onto the button and the dialog is handed the
  Enter it already knew what to do with.
- **The mouse works on a list dialog**: a click puts the cursor on the
  row it landed on and a double-click is the Enter that would have
  followed - the hotlist, the user menu, the jobs list, the command
  history, the codepage and skin pickers, the compare-mode list. A
  click on a heading row does nothing, and a click outside the dialog
  does nothing either: losing what you had typed to a stray click is
  worse than reaching for the keyboard.
- Dialogs with fields and checkboxes in them stay keyboard-only, which
  is where mc's own mouse support effectively lands too.

## 3.57.0 - 2026-08-25

- **User syntax files** (4.0 S8): `.sublime-syntax` definitions in
  `~/.config/rcmd/syntax/` join the built-in list, by extension and in
  the editor's syntax picker. That is the format syntect speaks and the
  one that is actually downloadable; mc's own syntax language is not
  read.
- A syntax file that will not parse costs itself and a note on the
  editor's status line - the syntax set is built on first use, so that
  is the first moment a broken one can be known about, and it is said
  there rather than swallowed.

## 3.56.0 - 2026-08-25

- **Learn keys** (4.0 S8), under F9 > Options. mc's version rewrites its
  keymap from what the terminal sends; rcmd cannot reprogram a terminal
  and does not pretend to, so this one answers the question a user
  actually has - **what does rcmd see when I press this?** - ticking off
  the keys that arrive as themselves and naming whatever was pressed in
  the spelling `[keys.panel]` uses, ready to paste.
- **Dialog fields remember what was typed into them.** Alt+P and Alt+N
  walk a field's history, kept per kind of question - a destination is a
  destination whether F5 or F6 asked for it - thirty deep, and saved to
  the state file between sessions.
- **`[keys.dialog]`**, the context S0 deferred: `ok`, `cancel`, `next`
  and `prev`. It is a translation table rather than a per-dialog action
  list - a bound key arrives at the dialog as the key it stands for, so
  every dialog sees the keys it already knew and none of them had to
  learn a table.

## 3.55.0 - 2026-08-25

- **The user menu grew conditions** (4.0 S8): `when = "f *.tar.gz | t d"`
  on a `[[commands]]` entry, in **mc's own condition language** - `f`/`F`
  the cursor file here or in the other panel, `d`/`D` the directory,
  `t`/`T` the type, `x` a program that must exist, `!` `|` `&` - so an
  entry that only makes sense for a tarball is only offered on one.
- **Submenus**: a `[[commands]]` entry with `entries` is a section you
  walk into with Enter and out of with ←. mc's `menu` file is flat; a
  menu of thirty entries wants sections, and TOML can say so.
- **A `.mc.menu` in the panel's directory is read**, in mc's format,
  when F2 opens - the per-directory menu S0 left for later. Its entries
  come first and the configured ones stay after them, which is rcmd's
  divergence: mc's local menu replaces your own, and an addition is
  more useful than a replacement.
- `rcmd --import-mc` carries conditions across as `when` instead of
  gluing them into the entry's name, converting the regexes in a
  `shell_patterns=0` file into globs (and saying which ones it could
  not). It also stopped warning about the macros rcmd now expands.
- A submenu whose entries all fail their conditions is not offered
  either: an empty section is a dead end with a name.

## 3.54.0 - 2026-08-25

The first three of 4.0 S8 - the MC-DIFF rows that no phase had claimed.

- **Quick search is mc's now**: it matches **anywhere in the
  name** rather than only at the front, a `*` or a `?` in what you type
  switches it to glob matching (with mc's trailing `*`, so typing keeps
  narrowing), and case is folded unless the search carries a capital of
  its own - the same smartcase rule the editor's replace uses.
- It has **a field of its own** on the active panel's bottom frame,
  instead of a line of status text that the next message would push
  aside.
- **A character that matches nothing is kept.** It used to be swallowed:
  the cursor stayed, nothing was said, and a keystroke reads as dropped.
  Now it stays where it was typed and the field turns red, so what is on
  screen is what the search is - and Backspace takes it back.
- Ctrl+S and Alt+S walk the matches once the text is typed, and so do
  ↓ and ↑ while the field is open.

- **mc's whole macro set**, where rcmd had five of them:
  `%F %D %T` for the other panel, `%s` / `%S` for "the marked files, or
  the cursor file if none are marked", and `%u` / `%U` which hand the
  marks over **and spend them** - that last being the whole difference
  between those and `%t` / `%T`.
- **`%{Some question}` asks first.** The command stops where the
  question stands, a dialog collects the answer, and the rest of the
  template is expanded afterwards - so a filename carrying a `%` in it
  cannot smuggle a macro in through the answer. The answer goes in
  unquoted, which is how mc passes options rather than paths.
- **`%q` is the clipboard file** - `~/.cache/mc/mcedit/mcedit.clip`,
  the one mcedit shares. rcmd's editor writes it on every copy and cut
  now, and reads it when no desktop clipboard tool answers, which is
  what makes copy-and-paste work over ssh at all.
- The larger set applies on the command line as well, as it does in mc:
  `%s` there is the marked files, so a literal one needs `%%s`.

- **The hotlist is mc's tree now**. An entry with `entries` is
  a **group** you walk into with Enter and back out of with `..`, and
  the dialog's title says where in it you are. `[[hotlist]]` in the
  config nests to match, and so does the copy in the state file.
- **`a` asks what to call it** instead of making a label up from the
  directory name - the name is still offered, so Enter accepts it and
  nothing is slower than it was.
- `g` makes a group, `e` renames whatever is under the cursor, and
  Alt+↑ / Alt+↓ move it within its group.
- `m` **picks an entry up and puts it down** in another group - walk to
  the group and press it again. It is mc's cut-and-insert, and the only
  way to move an entry that is already somewhere else; the dialog says
  what is in hand while it is.
- The recent directories - rcmd's own half of the dialog - stay at the
  top level. They are a log of where you have been, not a list you
  arrange.

## 3.51.0 - 2026-08-25

- **macOS builds are back** (4.0 S7, and the last of the plan), in CI
  and in the release tarballs, on both architectures with OpenSSL
  vendored so nothing has to be installed alongside the binary.
- The pty layer needed portability work to get there: the three
  terminal ioctls it uses (`TIOCSCTTY`, `TIOCSWINSZ`, `TIOCGPGRP`) are
  in libc for Linux and not for macOS, so they are spelled out per
  platform - they are the BSD numbers every BSD has agreed on since
  4.3; `pipe2` is Linux's, so elsewhere the pipe gets close-on-exec by
  hand; and where Linux reads `/proc/<pid>/cwd` to follow a hookless
  shell (sh, dash), macOS asks `proc_pidinfo`. Each branch is
  type-checked against the real platform libc for all four targets.
- CI runs fmt, clippy and the unit tests on Linux and macOS; the pty
  e2e suite stays on Linux, where `/dev/pts` and an apt-installed zsh
  and fish are.
- All eight phases of [PLAN4](docs/PLAN4.md) are done. A sweep of
  MC-DIFF afterwards found a handful of **Adopt** rows that no phase had
  claimed - quick search, Learn keys, hotlist groups, user-menu
  conditions, the rest of mc's macros, dialog polish - so they are
  written down as S8 rather than left to be discovered by a user.

## 3.50.0 - 2026-08-25

- **Skins** (4.0 S7): a theme can be a file now. rcmd's own format is
  TOML naming the fields it sets over an optional `base`, so a skin can
  be three lines rather than a full palette, and it is looked up by
  name in `~/.config/rcmd/themes/`.
- **mc's skins work as they are**: the lookup continues into
  `~/.local/share/mc/skins` and `/usr/share/mc/skins`, and an `.ini`
  found there is read as mc writes it - `[core]`, `[dialog]`,
  `[error]`, `[help]`, `[filehighlight]` and `[buttonbar]` mapped onto
  the same fields. `-S julia256` is all it takes. A skin is read for
  its colours; what rcmd draws for itself is not taken from it.
- Colours now include the 256-colour cube everywhere they are named -
  `colorN`, `rgbRGB` and `grayN` alongside mc's names and `#rrggbb`.
- **F9 > Options > Appearance** lists every theme found and switches on
  Enter, persisting the choice. It replaces the two-way theme radio in
  the options form, which could only ever hold `mc` and `dark` and
  would have overwritten a skin every time the form was accepted.
- A letter in a pick list now walks the rows starting with it from
  wherever the cursor is, rather than always jumping back to the first:
  a skin list has a dozen `modar...` in it, and a key that always lands
  on the same one has stopped working.
- A theme file that cannot be read, names a colour that is not one, or
  sets a field that does not exist is a warning on the status line and
  the mc palette - never a refusal to start.

## 3.49.0 - 2026-08-25

- **The other personalities** (4.0 S7): `rcmd -e FILE` and `rcmd -v FILE`
  bring the program up on **one screen instead of the panels**, and
  closing that screen ends the session - there is nothing underneath it
  to land on. Reached through a link named `rcedit`, `rcview` or
  `rcdiff` it does the same thing off argv[0], mc's own names included,
  since somebody's fingers are already typing `mcedit`.
- `rcedit a b` opens a screen per file with the first one in front, and
  ``Alt+` `` lists them as it always did; `rcdiff a b` is Compare files
  on two paths. Each goes through the panel that holds the file, so the
  `[[view]]` filters, the codepage and the size guard on a diff are the
  same ones F3 and F4 go through, and no subshell is started behind a
  screen nobody can reach it from.
- **mc's startup flags**: `-b` (black and white - the terminal's own
  colours with reverse video where something must stand out, and it
  overrides `-S`), `-c`, `-C keyword=fg,bg:...` laid over the loaded
  theme, `-S NAME`, `-d` (no mouse), `-u`/`-U` (subshell off/on for one
  run) and `-l FILE`.
- `-l FILE` writes every line of FTP and `fish://` dialogue to a file,
  which is what a server that will not list looks like from outside.
  The password is redacted, and control bytes are spelled out so a
  stray one cannot rearrange the log it lands in.
- `-C` names the mc keywords it has nowhere to put rather than dropping
  them in silence, and a theme switch mid-session keeps the overlay:
  it was asked for on the command line, and switching themes is not a
  retraction.
- **Shipped shell wrappers**: `contrib/rc.sh` (bash/zsh) and
  `contrib/rc.fish`, in the release tarballs, doing the one thing rcmd
  cannot do for itself - leaving the shell in the directory you were
  last looking at. A run that ends in a crash, or in a directory that
  has since gone away, leaves the shell exactly where it was.

## 3.48.0 - 2026-08-25

- **Compare files** (4.0 S6, and the last of it): F9 > Command puts the
  cursor file of each panel side by side, lined up by a **Myers diff** -
  the shortest edit script, which is what makes a diff read as a
  description of the change rather than as a list of every line that
  moved. Changed lines are marked on both sides, a line only one file
  has sits opposite a `~~~` gap, `n` and `p` walk the differences, and
  it opens on the first one rather than on whatever the two files
  happen to agree about at the top.
- The common prefix and suffix are taken off before the algorithm runs,
  so a one-line change in a twenty-thousand-line file costs almost
  nothing, and an edit script longer than twenty thousand lines is
  reported as "all of it changed" rather than proved line by line.
- It is a **screen** like the viewer and the editor, so ``Alt+` `` lists
  it and it can be left open while you do something else.
- Fixed: `Screen list...` and `Compare files` both claimed `l` in the
  Command menu, which would have left the second one unreachable by
  letter. With this, **S6 is complete**.

## 3.47.0 - 2026-08-25

- **Panelize keeps a list** (4.0 S6): the commands worth running twice
  now sit above the field, as `[[panelize]]` entries in the config or
  saved while running with Ctrl+S. Tab moves between the list and the
  field, F8 drops one, and Enter runs whichever is in front of you.
  Saved ones go to the state file, so they outlive the session that
  made them.
- **The output streams into the panel** rather than arriving all at
  once when the command exits. A `git ls-files` over a large tree, or
  an `rg -l` that takes a few seconds, fills the listing while it runs,
  says how many it has so far, and stops on Esc.
- The command's failure is only reported when nothing came of it: a
  command that printed a hundred paths and then exited non-zero has
  still panelized a hundred paths.

## 3.46.0 - 2026-08-25

- **Compare directories asks how** (4.0 S6): Ctrl+X d now offers mc's
  three answers - **Quick** (size and date, which is what rcmd always
  did), **Size only**, and **Thorough**.
- **Thorough reads the files.** Two files with the same size and the
  same date can still be different files, and nothing but their bytes
  will say so. It runs on a worker thread, marks each pair as it finds
  it rather than at the end, and Esc stops it part way - a directory of
  large files marks the first difference long before the last pair is
  read.
- **Size only** is for a tree whose timestamps were never going to
  survive the trip: an unzip, an rsync without `-t`, a copy through a
  filesystem that rounds them.
- Thorough works through whatever the panel is on, so a local
  directory can be compared against an SFTP or FTP one byte for byte.
  Archives are still refused, as they were.

## 3.45.0 - 2026-08-25

- **An idle rcmd stops repainting.** The event loop wakes on a timer to
  poll jobs, watches and the like, and it drew a frame on every one of
  those wakeups - eighteen a second, forever, for a screen that was not
  moving. That is a stream of escape sequences down every ssh
  connection and a process waking twenty times a second to say nothing.
  A frame is now drawn when something changed, when something is
  moving, or once every two seconds regardless - the last of those
  being insurance against a change that forgot to say so.
- **...and stops spinning behind a dialog.** A directory change picked
  up by the watcher cannot be acted on while a dialog is open, but the
  pending flag still put the loop in its 50 ms polling mode - so
  opening any dialog after any file change left rcmd busy-waiting until
  the dialog closed. The flag now only counts while the reload could
  actually fire.
- The e2e suite reads the screen rather than the clock: **288 s for a
  full run, down from 447 s**, with the same checks. Most of what it
  used to wait for was rcmd's own idle repainting - the two fixes above
  are what made the difference, and 159 keystrokes that nothing looks
  at in between now go out together.
- Several checks in that suite were **passing vacuously** and are
  fixed: the subshell test asked whether the panels were back by
  looking for the key bar, which the screen still shows while a shell
  owns the terminal (the alternate screen is invisible to the test's
  renderer), so it had been one screen-toggle out of step for a long
  time; and the viewer's search-kind helper pressed Space again before
  the answer to the last one had landed, which could cycle past what it
  was asked for.

## 3.44.0 - 2026-08-25

- **The find results window** (4.0 S6): matches now land in a list of
  their own as they are found, with mc's six buttons - **Chdir**
  (Enter on a row) takes the panel to the file and puts the cursor on
  it, **Again** reopens the dialog on the same question, **Panelize**
  turns the list into the panel listing, **View** and **Edit** open
  the match, **Quit** closes. F3 and F4 work on the row directly.
- **The panel is left alone until you say so.** Streaming into it,
  which is what rcmd did before, spends the listing you were looking at
  on a search you might be about to redo - and there is no way back to
  the list once you have moved. The old shape is `find_window = false`
  and behaves exactly as it did.
- Closing the window stops the walk, and a walk still running keeps
  filling the list while you read it.

## 3.43.0 - 2026-08-25

- **The find dialog grew mc's answers** (4.0 S6): a **start
  directory**, and beside the two patterns **whole words**, **case
  sensitive**, **regular expression**, **all charsets**, **skip
  hidden** and **follow symlinks** - with rcmd's **skip gitignored**
  kept where it was.
- **Content can be a regular expression now**, matched line by line -
  which is what a regular expression means anyway, since `.` does not
  cross a line. Reading a line at a time also bounds what a search can
  pull into memory, however binary the file turns out to be.
- **All charsets looks for the word as another machine spelled it.**
  A file written on a KOI8-R box holds different bytes for "Привет"
  than a UTF-8 one; with the switch on, every codepage's spelling of
  the word is looked for. It costs nothing for an ASCII search, where
  every codepage spells it the same way and the duplicates collapse.
- **Fixed: a non-ASCII content search never matched.** The needle was
  lowercased in full while the haystack was folded a byte at a time,
  which only touches ASCII - so "Привет" was looked for as "привет" in
  a file that spelled it with a capital. The word is now looked for as
  typed as well as lowered wherever the fold cannot reach.
- **Follow symlinks is off by default**, and stays that way: a link
  pointing at its own ancestor is a walk that never ends.
- A pattern that will not compile stops before the walk starts, with
  the dialog still open on what was typed.

## 3.42.0 - 2026-08-25

- **The select, unselect and filter dialogs** (4.0 S6): `+`, `-` and
  `Ctrl+F` now ask mc's question - the pattern, plus **Files only**,
  **Case sensitive** and **Shell patterns**. Unticking the last one
  makes the pattern a **regular expression**, which is the thing a glob
  cannot do: `^\d+\.txt$` selects the numbered files and nothing else.
- One form serves all three, because in mc they are one dialog with a
  different title, and one type in the core (`pattern::Pattern`)
  carries the answers to whoever is matching.
- **Files only leaves directories alone.** A filter that hid them would
  strand you in a directory with no way down, which is why the switch
  is on by default; unticking it lets a pattern take directories too,
  which is what "select every backup" sometimes means.
- **A regex that will not compile is reported**, quoting what the
  regex crate said about the pattern you typed, rather than quietly
  matching nothing. A listing never reports it a second time: the
  dialog has already refused it.
- The panel names the filter it is under along its bottom edge, with
  the options that are not the usual ones spelled out - `*.log (regex)
  (any case)` rather than a pattern that does not look like one.
- Select and unselect now say how many entries they moved.

## 3.41.0 - 2026-08-25

- **Per-panel codepages** (4.0 S5, completing it): `Alt+E` on a panel -
  or Left/Right > Character set, which is the one entry the panel menus
  were still missing from S1 - says what the filenames in this
  directory are written in. Unix names are bytes; a directory made on a
  CP1251 or KOI8-R machine shows as replacement characters until the
  panel is told.
- **The whole panel reads that way**, not just the drawing: the
  listing, the sort order, the glob filter, select/unselect by pattern
  and the quick search all work on the name as the codepage spells it,
  because a name you can read is a name you can look for.
- **Names typed on that panel are written back in it**, so creating
  `Мир` on a KOI8-R panel makes the file the panel then shows rather
  than a second unreadable one beside it. One funnel does it - every
  dialog that turns typed text into a path goes through the same place.
- The panel title names the codepage while one is set, and the dialogs
  that quote a filename (rename, chmod, chown, delete, links) quote it
  as the panel shows it.
- Highlight rules and `[[open]]` globs still match the name read as
  UTF-8: those patterns are extensions, and extensions are ASCII
  whatever the rest of the name is.

## 3.40.0 - 2026-08-25

- **Codepages in the viewer and the editor** (4.0 S5): `Alt+E` picks
  what the bytes mean - UTF-8, the Latin, Cyrillic, Greek and Baltic
  single-byte sets, KOI8-R/U, CP866, and Shift_JIS, EUC-JP, GBK, Big5
  and EUC-KR. A file is bytes and nothing in it says which of those it
  is, which is why mc asks and rcmd now does too.
- **The viewer re-reads at once, and the search follows**: with a
  codepage chosen, searching looks through the text on the screen
  rather than the bytes underneath it, which is the only reading that
  can match what you type.
- **The editor writes back in the codepage it read**, so editing a
  KOI8-R file leaves a KOI8-R file rather than quietly converting it to
  UTF-8. Changing the codepage re-reads, so it asks you to save first
  instead of dropping an edit - mc re-reads too.
- The title bar names the codepage whenever it is not UTF-8, since a
  file read in the wrong one looks like a file that is simply broken.
- The list is `encoding_rs`, pure Rust and both ways, so the static
  musl build is unaffected. It is the set every browser implements,
  which is a couple of DOS codepages short of mc's - a list of what can
  actually be decoded beats a longer one where some rows do nothing.
- Panel codepages and non-UTF-8 filenames are the rest of S5 and come
  next; this is the half that only touches file *contents*.

## 3.39.0 - 2026-08-25

- **Several editors and viewers open at once** (4.0 S4, and the last of
  it): ``Alt+` `` lists them - the panels first, then every open screen
  with what it is on and whether it has unsaved changes - and Enter
  switches. It is mc's screen list, reachable from wherever you are,
  and it is in F9 > Command and the editor's own File menu too.
- Closing a screen lands back on the panels, which is where mc puts you
  as well. Quitting rcmd while an editor still holds unsaved changes
  says how many and asks, whether or not the ordinary exit question is
  switched on - the changes are in a screen you cannot see, so the
  question is the only place they can be mentioned.
- **Each screen carries its own follow-up.** Uploading the scratch copy
  of a remote file and turning a bulk-rename buffer into renames used
  to be App-wide slots; with two editors open, closing one would have
  run the other's. They belong to the editor that was opened for them.
- **Options > Syntax** in the editor picks the highlighting by hand -
  every syntax syntect knows, or plain text - for a file whose name
  does not say what it is. A letter jumps to the first syntax starting
  with it, which is the only way to walk two hundred of them.
- With this, **S4 is complete**: the viewer and editor depth the plan
  asked for. The editor's "later" list - macros, insert file, sort
  block, pipe block, column blocks - is pruned, as the plan's Risks
  section put it there to be.

## 3.38.0 - 2026-08-24

- **Getting around the editor** (4.0 S4, completing its editor list):
  `Alt+L` goes to a line by number, `Alt+K` bookmarks the line the
  cursor is on, `Alt+J` and `Alt+I` walk to the next and previous
  bookmark and `Alt+O` drops them all - mc's keys.
- **A bookmark follows its text.** Inserting or deleting lines above
  one moves it with what it marked; a bookmark that stayed on its line
  *number* would end up pointing at whatever slid into that place,
  which is not what was bookmarked.
- **`Alt+N` draws mc's line-number gutter**, with a `*` beside a
  bookmarked line - the bookmarks are worth seeing and not only
  jumping to. A click in the gutter lands on the start of its line
  rather than eight characters into it.
- **The desktop clipboard**: Ctrl+C and Ctrl+X - and the F5/F6 block
  ops, which fill the same clipboard - also put the text on the system
  clipboard, and Ctrl+V reads it, through `wl-copy`, `xclip`, `xsel` or
  `pbcopy`, whichever is installed. With none of them there, or with no
  desktop to have a clipboard at all (over ssh the tools are not even
  tried), the editor's own clipboard stands, so copy and paste inside
  rcmd work either way and nothing has to be configured for them to.
- **`file~` backups** on save, off by default: the previous contents
  are copied aside before anything is written, which is mc's "Do
  backups" - one step back rather than a history.
- **`Ctrl+U` undoes**, as it does in mc, beside rcmd's `Ctrl+Z`.
- The bottom bar of the editor and the viewer now gives the **note**
  the room it needs and cuts the key list instead. It was the other way
  round, so a longer key list quietly clipped the message the program
  had just printed - exactly when there was something to say.
- The editor options form gained the three switches these need - line
  numbers, backups and the shared clipboard - and the menu bar gained
  the entries, so every one of them can be found without knowing it was
  there.

## 3.37.0 - 2026-08-24

- **The editor has a menu bar** (4.0 S4): **F9** opens File, Edit,
  Search and Options over the title row, with mc's hands - the title
  letters pick a menu, the entry letters run an entry, the arrows walk
  and Esc closes. Every entry names the key that already does it,
  because the menu is how you find the key rather than a second way of
  working.
- **Editor options** (Options > General), which is where the settings
  mc keeps in its own dialog now live: **tab size**, **fill tabs with
  spaces**, **return does autoindent**, **backspace through tabs** and
  the **wrap column**. Left/Right nudge the numbers, Space ticks the
  switches, OK applies them to the open editor and writes them through
  to the state file. They stay out of the panel's grouped options
  dialog on purpose: they belong to the editor, they are set while
  editing, and that form is already a screenful.
- **Tab size is now a setting rather than the number 8** in four
  different renderers. What a tab is worth is decided in one place -
  `rcmd_edit::screen_col` - and the line drawing, the cursor and the
  mouse all ask it rather than each knowing.
- **Fill tabs with spaces** inserts spaces up to the next stop, not a
  fixed run of them: the point of the option is that the file has no
  tabs in it, not that Tab always moves the same distance.
- **Backspace through tabs** takes the whole stop inside an indent made
  of spaces, which is what makes a space indent behave like the tab it
  stands in for. Outside one it is a single character, as it was.
- **The wrap column** pins the soft wrap where you say instead of at
  the window's edge; `window` - the default - is mc's dynamic wrapping.

## 3.36.0 - 2026-08-24

- **Hex editing** (4.0 S4, and the last of the viewer's list): in hex
  mode **F2** puts a cursor on the bytes, which is what mc's button bar
  spends F2 on there. Hex digits type over the byte it is on, two
  halves to a byte; **Tab** switches to the text column, where a
  character stands for itself; the arrows, PgUp/PgDn and Home/End move
  it; **F6** writes and Esc stops editing.
- **Nothing reaches the file until F6.** Changed bytes are marked where
  they will land, the title counts them, and leaving with any still
  unwritten asks - Save, Discard or Cancel - rather than dropping them
  quietly. Stepping to another file with C-f says so too.
- **Bytes are replaced, never inserted or deleted**, so the file's
  length never moves. That is mc's rule as well, and it is what makes
  changing four bytes of a multi-GB file a couple of writes into the
  file that is already there rather than a rewrite of it.
- **Editing needs the file itself.** On an archive member, a remote
  file or a `[[view]]` filter's output the viewer is on a scratch copy
  that is deleted when it closes; F2 says which of those it is instead
  of writing bytes into something about to go away.
- In the text column every printable key is a byte, `q` included, which
  is why Esc leaves editing before `q` means quit again.

## 3.35.0 - 2026-08-24

- **nroff formatting in the viewer** (4.0 S4): **F8** reads the
  overstrikes a formatted file is written with - `_`, a backspace and a
  character for underline, a character over itself for bold, which is
  what a printer that could only move forward understood - as the
  attributes they stand for, instead of showing the control bytes.
  Off by default, because a file full of `^H` is rare and a file with a
  stray one is not.
- **The search follows the mode.** With formatting on, the word on the
  screen is the word a search looks for; the bytes underneath spell it
  with a backspace between every letter and nothing would ever match
  them.
- **F6 swaps the `[[view]]` filter in and out** under the same file:
  the parsed text - `pdftotext`, `tr`, `unzip -l`, whatever the rule
  runs - or the file as it is. It is the in-viewer form of the choice
  Shift+F3 makes when opening one, and it is the same file either way:
  the line numbers, the found line and the marks are dropped, because
  they pointed into the other text.
- **Ctrl+F and Ctrl+B are the next and previous file** of the panel,
  read in the same viewer with the same wrap, hex, ruler, formatting
  and search. The panel cursor follows along, so quitting leaves you on
  what you were reading rather than back where you started. Directories
  are stepped over; the ends of the listing say so rather than wrapping
  around.
- The bottom bar now names what each key does *now*, as mc's button bar
  does: F2 is Unwrap once wrapping is on, F6 is Parse once the filter
  is out, F8 is Unform once formatting is on.

## 3.34.0 - 2026-08-23

- **Getting around a file in the viewer** (4.0 S4): **F5**, `Alt+L` or
  `:` opens goto. mc splits line, offset and percentage across a radio
  button; rcmd takes all three in one field and tells them apart by how
  the number is written - `201` is a line, `0x3e8` and `1000b` are byte
  offsets, `50%` is a share of the file. Anything else says so instead
  of jumping somewhere.
- **Ten numbered marks**: `m` then a digit sets one where you are, `r`
  then the same digit returns. An unset mark says it is unset rather
  than moving you to the top of the file.
- **`Alt+R` toggles a column ruler** under the title. It counts from
  the leftmost column actually on screen, not from the start of the
  line, so it still tells the truth when the view is scrolled sideways.

## 3.33.0 - 2026-08-23

- **The viewer's search dialog** (4.0 S4): F7 or `/` now opens mc's
  dialog rather than a bare prompt. The pattern is read as **Normal**
  (a literal), a **Regular expression**, or **Hexadecimal** bytes, and
  three answers sit beside it: **Case sensitive**, **Whole words** and
  **Backwards**. Tab and the arrows move, Space ticks, Enter searches.
- **`n` repeats the search with its options**, backwards included -
  which is what makes a backwards search usable at all rather than a
  one-shot.
- **Hexadecimal search finds bytes, not text.** `7f454c46`,
  `7f 45 4c 46` and `0x7f 0x45 0x4c 0x46` all name the same four, the
  scan crosses its own chunk boundaries, and the viewer reports the
  line holding the offset it found. It is the only way to look for
  something that is not text, which is why it belongs next to the hex
  view.
- **Whole words means the word, not the letters.** `\b` would not do
  it: that anchors on the pattern's own edges, and a pattern starting
  with punctuation has no word boundary there.
- A broken regular expression is reported **against the pattern that
  was typed**, not against the wrapper rcmd puts around it for whole
  words - the error is about your pattern and should quote your pattern.
- Match highlighting follows the search: a regular expression paints
  what it actually matched, where before every search painted plain
  substrings.

## 3.32.0 - 2026-08-23

- **`fish://` panels** (4.0 S3, and the last of it): `cd
  fish://[user@]host[:port][/path]` puts a panel on a server that has a
  shell but no SFTP subsystem. Same SSH connection, same
  authentication, same host-key dialog - what differs is only what
  happens after login. Browsing, F3, F5 both ways, F6, F7 and F8 all
  work, and so do symlinks, hard links, chmod and chown, because on the
  far end they are just commands.
- **The listing is NUL-separated records, not `ls -l`.** mc's fish
  parses an `ls -l` variant, which cannot survive a filename with a
  space, a newline or a `->` in it. rcmd asks the remote shell for one
  record per entry with each field NUL-terminated, so all three do.
  `stat(1)` is used where the server has it and an `ls`-based fallback
  where it does not, which is the split between ordinary boxes and the
  busybox ones.
- **Every path reaches the shell as one quoted word.** A file called
  `$(rm -rf /)` is a filename, and it is treated as one.
- Each operation is one `exec` on the shared session rather than mc's
  persistent helper shell. More round trips, and much easier to be sure
  of: nothing can be left half-said on a channel that the next command
  then reads as its own output.
- **4.0 S3 is complete**: every extfs format mc shipped, writable zip
  and tar archives, the active VFS list, and all three remote
  protocols.

## 3.31.0 - 2026-08-23

- **`ftp://` panels** (4.0 S3, overturning the 3.0 refusal):
  `cd ftp://[user[:password]@]host[:port][/path]`, or F9 → Command →
  Remote link, puts a panel on an FTP server. Browsing, F3, F5 in both
  directions, F6, F7 and F8 all work, and the connection shows up in
  `C-x a` beside any SFTP ones. No user means the anonymous login.
- **Listings prefer `MLSD`**, which is machine-readable and says what
  everything is, and fall back to `LIST` - whose output is `ls -l` by
  convention and by nothing else - on a server too old for it. The
  refusal is remembered, so the next listing does not pay for it again.
  A name with spaces in it survives either way.
- **A small pool of logged-in connections.** FTP opens a second
  connection for every transfer and cannot use the control connection
  meanwhile, so a transfer takes one from the pool for its whole life
  and hands it back when the reader or writer is dropped. One login
  covers a whole session of listing and copying, and a listing can
  still happen while a copy is running.
- FTP has no symlinks and no way to change ownership; both say so
  rather than pretending. Permissions and timestamps go through
  `SITE CHMOD` and `MFMT`, which are conventions rather than protocol -
  a server without them just leaves the attribute alone.
- The connect machinery is now protocol-agnostic (`rcmd-core::remote`),
  which is what lets one password prompt, one connection cache and one
  active-VFS list serve both schemes. `fish://` is next and rides the
  same rails.

## 3.30.0 - 2026-08-23

- **Archives are writable** (4.0 S3): inside a `.zip` or a `.tar`
  (plain or compressed), **F8 deletes**, **F6 renames** and **F7 makes a
  directory**. Deleting a directory takes what is inside it; renaming
  one takes its whole subtree along.
- **One rewrite per batch, not per file.** An archive has no way to
  remove a member in place, so deleting five of them one at a time
  would rewrite the container five times. Every change in a batch is
  applied in a single pass into a temp file that renames over the
  original, which also means the archive on disk is never a half-written
  one: either the old archive or the new, nothing between.
- **F6 inside an archive takes a bare name**, and prefills one. An
  absolute destination would mean leaving the archive, which is a copy
  followed by a delete and is better asked for as those two things -
  the status line says so rather than doing something surprising.
- **Copying into a zip replaces instead of shadowing.** It used to
  append in place, which was cheaper and left two members carrying one
  name for readers to resolve however they each do. Now the zip is
  rewritten, surviving members copied across still compressed so nothing
  is decoded and re-encoded on the way.
- deb, rpm, iso, cpio and the 7z-backed formats stay read-only. Not for
  want of code: rewriting a package or a disc image is not what a panel
  is for.

## 3.29.0 - 2026-08-23

- **Active VFS list** (4.0 S3): `C-x a`, or F9 → Command → Active VFS
  list, shows what the panels are sitting on that is not the local
  filesystem - open archives and live SFTP connections - with the panel
  each one belongs to, so the list says which side an action will move.
  Enter goes there, and a connection is reused rather than dialled
  again.
- **`f` frees a row**, which is mc's word for it: the panels on it go
  back to a local directory and, if it was a connection, it is dropped
  from the cache. An archive belongs to the panel that opened it; a
  connection outlives one, which is why a connection can be listed as
  idle and an archive never can.
- **VFS settings are not here yet, on purpose.** mc's are all ftp ones -
  timeouts, the anonymous password, the proxy - and rcmd has no ftp yet.
  They will arrive with it rather than as an empty section now.

## 3.28.0 - 2026-08-23

- **lha/lzh, arj and cab browse** (4.0 S3, finishing the extfs list):
  they go through the same external-tool path rar and 7z already used,
  because the 7z family reads all five and rcmd has no reason to write
  a fifth decompressor. With no `7z` installed, opening one says which
  tool it wants and names the format it was asked about, rather than
  reporting an unsupported type.
- Every format mc's extfs helpers covered is now readable: deb, rpm,
  iso9660, cpio, patchfs, mailfs, and these four through 7z.

## 3.27.0 - 2026-08-23

- **Mailboxes browse as their messages** (4.0 S3, and the last of mc's
  extfs formats rcmd was missing): Enter on a `.mbox` or `.mbx` - plain
  or compressed - and each message is an entry, numbered so the panel's
  name order is the order they arrived in and named by its subject.
  Opening one gives an ordinary RFC 822 message, without the `From `
  separator line the mbox format puts between them, which is to say a
  file you can hand to anything that reads mail.
- **Subjects are decoded.** Real mail writes them as
  `=?UTF-8?B?4bmt...?=`, and a listing full of that is no listing at
  all, so RFC 2047 encoded words are unwrapped - both the base64 and
  quoted-printable forms, and the folded headers that carry long ones.
- **A body line beginning "From " does not start a new message.** Mail
  agents are supposed to escape those and plenty do not, so a separator
  has to look like one: a sender with no spaces in it and a four-digit
  year further along. "From now on nothing works." has neither.

## 3.26.0 - 2026-08-23

- **Patches browse as directories** (4.0 S3): Enter on a `.patch` or
  `.diff` - plain or compressed - and it lists as the tree it would
  apply to. Each entry is one file's slice of the diff, so `src/main.rs`
  inside a four-thousand-line patch opens as just the hunks that touch
  it, and because the names are paths they file themselves under the
  directories they name rather than crowding into one flat list.
- Unified diffs, git's own `diff --git`, context diffs and Subversion's
  `Index:` headers all start a section. A deleted file is named by its
  old path, since `+++ /dev/null` has no name to give.
- F5 on an entry writes that file's hunks out as a patch of its own,
  which is the fastest way to split one patch into several.
- **Nothing is applied or reversed.** This is a way of reading a patch,
  not of using one: `patch` is one shell command away and it is better
  at its job than a file manager would be.

## 3.25.0 - 2026-08-23

- **ISO 9660 images** (4.0 S3): Enter on a `.iso` and the disc browses
  in place, with F3 on files and F5 to extract. Nothing is unpacked at
  open - the image is a plain seekable file, so each entry just records
  the sector its data starts at.
- **All three naming schemes are read.** The base format shouts its
  names in 8.3 with a `;1` version suffix, so two extensions exist to
  carry real ones. **Rock Ridge** wins where a disc has it, because it
  brings Unix modes and symlinks along with the names; **Joliet**'s
  UTF-16 names are used where it does not; and the plain 8.3 names,
  version suffix stripped, are the fallback. Which one a disc got is
  worked out by looking at its root directory's own record rather than
  by guessing from the extension.
- Symlinks on a Rock Ridge disc list as symlinks, target and all - the
  component records are reassembled, including the ones that mean "."
  and ".." and "/".

## 3.24.0 - 2026-08-23

- **RPM packages** (4.0 S3): Enter on a `.rpm` and it opens in the same
  shape a `.deb` does. `CONTROL/header` is the package's tags rendered
  as text - name, version, license, summary, description, what the
  payload is wrapped in - and the install scriptlets sit beside it as
  `prein`, `postin`, `preun`, `postun`, since they are shell scripts and
  reading them is the point. `CONTENTS/` is the payload.
- The payload is a **cpio stream**, which is why `rcmd-core::cpio` was
  built first and on its own. It arrives under gzip, xz, lzma, bzip2 or
  zstd, and all five are read - lzma through the same library as xz,
  told to work out which of the two it has.
- **Signatures are stepped over, not checked.** The signature header has
  to be located to find where the next one starts, and that is all rcmd
  does with it: this is a file browser, and a listing is not a claim
  that a package is authentic.
- A header that claims more entries than could fit, or an index entry
  pointing outside its own data store, is refused or dropped rather than
  trusted. Untrusted files get parsed here, and a length field is only a
  suggestion.

## 3.23.0 - 2026-08-23

- **Debian packages** (4.0 S3): Enter on a `.deb` or `.udeb` and the
  package opens as **one tree** instead of the three archives it
  really is - `debian-binary` at the root, the metadata and maintainer
  scripts under `CONTROL/`, everything the package installs under
  `CONTENTS/`. F3 reads a control file, F5 extracts an installed one.
  Opening a package to see what is in it should not mean opening two
  more archives to get there.
- **`ar` archives** browse in their own right, so a `.a` static library
  lists its members. GNU long names (the `//` table) and BSD long names
  (`#1/NN`) both resolve; the symbol table is read and left out of the
  listing, since nothing browses it.
- **zstd**: `.tar.zst`, `.tzst` and `.cpio.zst` join the wrappers, which
  is also what a modern `.deb` needs - Debian and Ubuntu have shipped
  `data.tar.zst` for years now. The decoder is `ruzstd`: pure Rust and
  decode-only, which is all a read-only VFS wants, and it keeps the musl
  static build free of another C library.
- Members of an `ar` archive are located rather than copied: the file is
  on disk and seekable, so the index records an offset and a length and
  reading one means seeking there.

## 3.22.0 - 2026-08-23

- **cpio archives** (4.0 S3): Enter on a `.cpio` - plain or `.gz`,
  `.xz`, `.bz2` - browses it like any other archive, with F3 on members
  and F5 to extract them. All three header shapes are read: the
  `newc`/`crc` hex ASCII one, the portable octal `odc`, and the old
  binary one **in either byte order**, since that format was whatever
  the machine that wrote it happened to be. Each member carries its own
  magic, so a stream that mixes them still reads.
- **Hard links inside a cpio resolve.** cpio writes the bytes once and
  gives the other names an empty record, so a naive reader hands you a
  zero-byte file. The index pairs the empty aliases with the member
  that shares their inode: the listing shows the real size and opening
  the alias gives the real bytes.
- The reader lives in `rcmd-core::cpio` rather than inside the archive
  VFS, because an rpm's payload is a cpio stream and this is the half
  of that work that stands on its own.
- Compression is now an axis of the archive kind rather than a variant
  per combination, which is what let `.cpio.gz` arrive without a fourth
  copy of the gz/xz/bz2 wrapper.
- Device nodes, fifos and sockets in a cpio are dropped from the
  listing, the same as tar has always dropped them - there is nothing a
  panel can do with one.

## 3.21.0 - 2026-08-23

- **Recursive chmod and chown** (4.0 S2, completes it): both windows
  gained a **recurse into directories** box - mc keeps this in a third
  "advanced chown" dialog, rcmd puts it where the change is made. A
  recursive change runs as a **job**, with the progress dialog, a
  Cancel button and the same Retry/Skip questions on error that a copy
  gets: a deep tree is not something to walk between two frames of the
  UI, and halfway down one is exactly when a Cancel button earns its
  place.
- **A directory is changed after what is inside it.** Take the execute
  bit off a directory and nothing under it can be reached any more, so
  the walk goes in first and the door closes behind it. There is a test
  that recursively removes `+x` and then has to put it back before it
  can even look at the file it just changed.
- The box is its own focus stop in both windows, reached with Tab and
  ticked with Space. It briefly answered to `r` in the chown window,
  which the test suite caught within the hour: names get typed at those
  lists, and "jarda" has an r in it. A letter key must not flip a switch
  that turns one chmod into a thousand.
- A recursive chmod writes one mode over the tree: "add these bits" and
  "take these away" are answers about one file's own mode, and a tree
  has no single mode to add them to.

## 3.20.0 - 2026-08-23

- **MC's four link commands** (4.0 S2): `C-x l` makes a **hard link**,
  `C-x s` a symlink holding the entry's **full path**, `C-x v` one
  holding just its **name**, and `C-x C-s` changes where an existing
  link points. All four share one small form - what to point at on top,
  what to call it below - both of which are yours to edit, as they are
  in mc.
- **`C-x s` changed meaning**: it used to write a name-only target, and
  now writes the full path, because that is what mc's absolute symlink
  command does and `C-x v` is the one for the short form. The short one
  is what you want when the link and its target travel together; the
  long one when the target stays put.
- Hard links are local only. The SFTP protocol's hardlink is an OpenSSH
  extension and an archive has nowhere to keep one, so the write trait
  says so rather than pretending - the panel reports it instead of
  failing obscurely.
- Editing a link replaces it: there is no atomic retarget on Unix, so
  the old link is removed and a new one written in its place.

## 3.19.0 - 2026-08-23

- **The rest of MC's confirmations** (4.0 S2): mc asks about six things,
  rcmd asked about three. Two more are now wired, each with its own
  toggle in F9 > Options > Panel options > Confirmation:
  - **Dropping a hotlist entry** (`confirm_hotlist_delete`, on by
    default). `d` in the hotlist removed a line with no way back; it
    asks first now. rcmd has one dialog slot, so the question replaces
    the hotlist and puts it back afterwards either way - answering No
    leaves you where you were, not staring at a panel.
  - **Enter running an `[[open]]` command** (`confirm_execute`, off by
    default, as mc has it). You wrote the rule, so the usual answer is
    "just run it"; the toggle is there for anyone who opens files they
    did not put there.
- mc's sixth, history cleanup, has nothing to confirm: rcmd has no
  clear-history command to guard.
- Checked the other prompts while wiring these. Bulk rename already
  refuses to rename onto an existing file rather than overwriting it,
  and archive extraction goes through the same overwrite question as a
  copy, so `confirm_overwrite` covers it.

## 3.18.0 - 2026-08-23

- **MC's chown pick lists** (4.0 S2): Ctrl+X o asked for `user[:group]`
  as text, which assumes you can name the account you want. It now
  shows the system's users and groups as two lists side by side, with
  the entry's own owner and group preselected and the file's details
  beside them. Tab walks users to groups to the buttons, arrows and
  Page keys move, Home/End jump to the ends.
- The names come from `getpwent`/`getgrent` rather than by reading
  `/etc/passwd`, so accounts that live in LDAP or SSSD are listed too.
  The list is capped at 4096 entries: a directory service will happily
  return far more names than belong in a pick list.
- **On an SFTP panel it stays a typed spec.** Our `/etc/passwd` has
  nothing to say about the server's accounts, and a pick list there
  would be offering confident wrong answers.

## 3.17.0 - 2026-08-23

- **MC's chmod bit matrix** (4.0 S2): Ctrl+X c was a one-line octal
  prompt, which is fine if you already know that 0754 is what you want
  and no help at all otherwise. It is now mc's window: the twelve
  attribute bits as check boxes on the left, the entry's name, mode,
  owner and group on the right, and the octal field kept underneath.
  Space flips a box and the octal follows; type an octal and the boxes
  follow. Neither is the source of truth - they are two views of the
  same mode.
- The **octal field has the focus** when the window opens, so the old
  Ctrl+X c, type a mode, Enter still works exactly as it did; the boxes
  are there for everyone who does not already know the number.
- The buttons are mc's three ways of spending the bits: **Set** writes
  the mode exactly, **Set marked** adds the checked bits to each entry's
  own mode, **Clear marked** takes them away. The last two leave every
  other bit of every file alone, which is the whole point of chmod'ing a
  group at once - and the boxes start from the cursor entry, so what
  gets added or removed is what you can see.

## 3.16.0 - 2026-08-23

- **Progress with throughput, time left and a per-file bar** (4.0 S2):
  the copy dialog now says how fast it is going and how long is left,
  and carries a second bar for the file in hand. On one big file the
  total bar barely moves for minutes, which reads as a hang; on a
  thousand small ones the per-file bar is the one that flickers and the
  total tells the story. Both are there because neither answers the
  question on its own.
- The rate is smoothed over quarter-second windows, since a reading
  taken over a few milliseconds says either zero or gigabytes. Before
  the first window closes the average since the job started stands in -
  the opening seconds of a copy are exactly when someone is watching.
- The per-file numbers come from the worker, so they are the bytes
  actually written rather than a guess, and remote transfers report
  them too.

## 3.15.0 - 2026-08-23

- **MC's copy/rename masks** (4.0 S2, completes the copy dialog): the
  copy/move form starts with a **source mask**, and the destination may
  answer it with wildcards. `*.tar.gz` into `dir/*.tgz` copies
  `foo.tar.gz` to `dir/foo.tgz`; files the mask does not match are left
  where they are, as mc leaves them. The mask's `*` and `?` are capture
  groups numbered left to right, and the destination spends them: `*`
  is the first, `\1`..`\9` any of them, `\0` the whole name. `\u` and
  `\l` change the case of the next character, `\U` and `\L` of
  everything up to `\E`, and `\` quotes itself or a wildcard. Matching
  is greedy, like the regex mc compiles the pattern into, so `*.*`
  against `a.b.c` captures `a.b` and `c`.
- The regex form behind mc's "use shell patterns" switch is **not**
  here, deliberately: rcmd already does regex renaming with capture
  groups in the F9 > File > Bulk rename editor, which is a better place
  for it than a one-line field in a dialog.
- The form still opens on the **destination**, with the mask one row
  above it: the destination is what anyone types, and a form that opens
  somewhere else costs every user a keystroke to save a rare one.
- Masks apply to local copies. The SFTP and archive routes build their
  own targets, so asking for a mask there says so rather than quietly
  ignoring it.

## 3.14.0 - 2026-08-23

- **MC's copy/move form** (4.0 S2): F5 and F6 open a form rather than a
  bare destination line. Under the destination are the four switches
  that change what a copy *means* - **preserve attributes**, **follow
  links**, **dive into subdirs**, **stable symlinks** - and the buttons
  are **OK / Background / Cancel**, where Background starts the job
  detached instead of making you press `b` once it is already running.
  Space flips a box, Up/Down move between rows.
- The defaults are rcmd's careful ones, deliberately not mc's:
  attributes preserved, links recreated rather than followed, symlinks
  kept stable, and a directory copied onto an existing directory of its
  own name lands **inside** it. mc merges the two directories there,
  which is the one behaviour that can silently mix two trees together;
  turning "dive into subdirs" off gives you mc's version.
- **Stable symlinks got a refinement mc does not have**, and it is
  probably why mc ships the option off: a link pointing *inside* the
  tree being copied is left alone. Rewriting those would aim the fresh
  copy back at the original tree - which the user may be about to
  delete - so only links reaching outside the copy, the ones that would
  otherwise break, are recomputed.
- Paths that do not go through the form (Shift+F5, copying into an
  archive, transfers over SFTP) keep the defaults, which is what they
  did before there was a form.

## 3.13.0 - 2026-08-23

- **MC's overwrite prompt** (4.0 S2): "Target already exists -
  overwrite?" was a question nobody could answer, so the prompt now
  shows **both files' size and date** and offers what mc offers. For
  this file: **Overwrite**, **Append** (the source goes on the end of
  the target) and **Reget** (resume - whatever is on disk is taken to
  be the head of the source, so only the rest is copied). For every
  remaining one: **All**, **Update** (only where the source is newer),
  **Size differs**, **None**. The sticky answers decide the file they
  were given on as well, not just the ones after it, and an unknown
  modification time never counts as newer - Update leaves such a target
  alone rather than clobbering it. Up/Down move between the two rows of
  buttons; the old o/a/s/S hotkeys still work. Append and Reget appear
  only where both sides are local files: a VFS provider hands out a
  writer, not a file to seek in, so there is nothing to append to.
  Cancelling an append or a resume no longer deletes the target - that
  file was there before the copy started.

## 3.12.0 - 2026-08-23

- **Per-panel Left and Right menus** (4.0 S1, completes it): the menu
  bar is mc's - **Left, File, Command, Options, Right** - and the two
  panel menus act on *their own* panel whichever one has the focus.
  Each carries what mc puts there: the listing formats (brief, full,
  long, user defined, tree), quick view, info, the sort orders and
  reverse, filter, panelize, rescan and the SFTP link - all of mc's
  per-panel entries except Encoding, which joins them in S5 when there
  is a codepage to pick. rcmd's global Sort and View menus are gone
  into them, and Command keeps what works on both panels at once.
  Using a panel menu **moves the focus to that panel**, which mc does
  not do: several of these entries open a dialog that only lands later,
  and a filter or a panelize prompt acting on a panel other than the
  focused one is how you end up surprised. An entry letter beats a menu
  title's, so the panel-menu entries deliberately avoid `f`, `c`, `o`
  and `r`: File, Command, Options and Right stay one keystroke away
  from an open panel menu, and the documented `F9 o p` still reaches
  the options form. That is also why the filter entry reads **Glob
  filter...** - every letter of "Filter" was already spoken for. With a
  horizontal split the menus are still Left and Right, as in mc, and
  mean top and bottom.
- **Fixed: the permanent menu bar's titles now sit where clicks expect
  them.** `show_menubar = true` drew the bar with different spacing from
  the title row an open menu draws, while clicks were hit-tested against
  the second one - so clicking a title on the permanent bar could open
  its neighbour. The two are drawn the same way now, which also stops
  the bar shifting as a menu opens.

## 3.11.0 - 2026-08-23

- **File highlighting rules** (4.0 S1): `[[highlight]]` colours entries
  by name or by kind - `match = "*.tar.gz"` for a glob, `type = "exe"`
  for what the entry is (`dir linkdir exe link broken file`), plus
  `color` (mc's own colour names, `#rrggbb`, or `default`) and an
  optional `bold`. The first matching rule wins, as with `[[open]]` and
  `[[view]]`. mc splits this over two files - the groups in
  `filehighlight.ini`, their colours in the skin - which only ever made
  sense while skins shipped separately, so a rcmd rule carries both. A
  rule that cannot be understood (a colour typo, a type nobody knows,
  or both `match` and `type` at once) is dropped with a warning in the
  status line rather than taking the listing down, and with no rules
  configured the listing costs exactly what it did before.

## 3.10.0 - 2026-08-23

S1 turns to the panels themselves: both of mc's directory-tree forms,
and the user-defined listing format that lets a panel draw whatever
fields you name.

- **User-defined listing format** (4.0 S1, completes the listing work):
  `listing = "user"` draws whatever `listing_format` says, in mc's own
  format language - a panel size (`half` or `full`, where `full` takes
  the one-panel view), an optional repeat count 1-9 laying the field
  set out side by side, then the fields: `name size bsize type mark
  mtime atime ctime perm mode nlink ngid nuid owner group inode`, plus
  `space` and `|`, each with an optional `:width` (`:width+` grows into
  whatever room is left). mc's own listings are expressible in it -
  Full is `half type name | size | mtime`, Long is `full perm space
  nlink space owner space group space size space mtime space name`.
  Column headers, click-to-sort and the marked/cursor colours all work
  as in the built-in listings. `type` draws the marker rcmd already
  uses (`/ ~ @ ! *`); mc's socket, device and pipe marks need the entry
  model to learn those kinds first. A word the parser does not know costs
  that one column and says so in the status line, rather than taking
  the panel down with it.
- **Directory tree** (4.0 S1): mc's tree figure, in both of its forms.
  F9 > Command > Directory tree opens it as a dialog where Enter takes
  *this* panel to the selected directory and closes; F9 > View > Tree
  (or `listing = "tree"`) turns the panel itself into the figure, where
  Enter opens the selection in the **other** panel and the tree stays
  put - mc's split of the two, and what makes the panel mode a
  navigator rather than a one-shot chooser. Up/Down walk the figure,
  Left/Right go to parent/child, F4 switches between mc's dynamic
  navigation (the default: the figure re-shapes itself around the
  cursor) and static (everything scanned stays visible), Ctrl+R/F2
  rescans a branch that has gone stale and F3 forgets one. Typing in
  the dialog jumps to the next matching directory. Nothing is scanned
  until it is opened - there is no tree cache to go stale, which is the
  one thing mc's own figure warns you about. While a panel shows the
  tree, the actions that mean "the entry under the cursor" (F3-F8,
  marking, directory size) say so instead of acting on the listing
  hidden underneath.

## 3.8.0 - 2026-08-23

Toward parity ([docs/PLAN4.md](docs/PLAN4.md)): S0's foundations are
complete - the config/state split, one grouped options dialog,
per-context key bindings and the mc import layer - and S1 has begun
turning the panels into mc's, with the Layout dialog, the per-panel
mini status and the multi-column brief listing.

- **Multi-column brief listing** (4.0 S1): the brief listing shows names
  in two columns by default, as MC does, filled column by column so
  Down still lands on the file drawn underneath. `brief_columns` sets
  the count (1 keeps the old single full-width column, up to 6); paging
  moves by whole screens of names and a click finds the right column.
- **Mini status** (4.0 S1): each panel can carry its own status row
  describing the entry under *its* cursor (permissions, size, name,
  symlink target), MC-style. Off by default - rcmd's single status line
  already covers the active panel, so the row earns its space mainly by
  showing what the *other* panel is sitting on. Switch it on under
  F9 > Options > Panel options > Layout.
- **Layout settings** (4.0 S1): MC's Layout dialog arrives as a section
  of the options form. The panels can be **stacked horizontally**
  instead of side by side, the **split size** is adjustable (20-80%,
  Left/Right on the ratio row), and the menu bar, status line, command
  line and key bar are each optional. The menu bar is new: MC shows one
  permanently, rcmd only had F9, and it is clickable like the rest.
  With the command line hidden, plain characters only trigger key
  bindings - there is nowhere for them to be typed.
- **Import from Midnight Commander** (4.0 S0, completes it):
  `rcmd --import-mc [DIR]` reads mc's `menu`, `mc.ext` (or the newer
  `mc.ext.ini`) and `mc.keymap` and prints an rcmd config fragment on
  stdout - user menu entries become `[[commands]]`, `Open=` becomes
  `[[open]]`, `View=` becomes `[[view]]`, and panel key bindings become
  `[keys]`. It never writes `config.toml`: that file is yours, so the
  conversion is yours to paste. Simple `regex/` matchers convert to
  globs (including one alternation group, so `\.(png|jpg)$` becomes two
  rules); `type/` matchers, `%cd` commands, unsupported macros and
  unmappable keys are reported on stderr instead of being guessed at.
- **Per-context key bindings** (4.0 S0): `[keys.viewer]` and
  `[keys.editor]` rebind keys inside the F3 viewer and the F4 editor,
  which were hardcoded until now; bare `[keys]` entries still bind in
  the panel (and `[keys.panel]` says so explicitly). Viewer actions:
  quit, wrap, hex, search, search-next, follow. Editor actions: save,
  quit, mark, replace, search, search-next, block-copy, block-move,
  delete-line, undo, redo, copy, cut, paste, select-all, wrap. Unknown
  contexts, keys and action names warn in the status line instead of
  stopping the program.
- **One grouped options dialog** (4.0 S0): F9 > Options > Panel options
  is now a sectioned form - Panel, Confirmation, Shell and editor,
  Appearance - covering MC's whole setting surface in one screen rather
  than its five dialogs. Arrow keys skip the headings.
- **Confirmation settings** (MC parity): *Ask before deleting* and *Ask
  before overwriting* (both on, as before) and *Ask before quitting*
  (off, keeping rcmd's instant F10). Turning the overwrite question off
  answers "overwrite all" for every job; turning the delete question off
  makes F8 act at once.
- **MC command-line keys** (4.0 S0): `M-h` opens the command history as
  a pick list (Enter puts a line back on the command line), `M-p`/`M-n`
  walk it like MC (`C-p`/`C-n` still work), `M-a` inserts the panel
  path, `C-x !` panelizes a command's output, and `cd -` returns to the
  panel's previous directory - a relative `cd` that misses locally now
  also tries `$CDPATH`. The command line expands MC's macros (`%f %d %D
  %t %%`); unknown percent sequences are left alone, so `printf "%s"`
  still works. **The history survives sessions**, in the state file
  (last 100 lines).
- **Esc meta prefix is quicker**: a lone Esc now resolves after 250 ms
  instead of a second, so Esc-to-clear feels immediate. Typing the
  prefix by hand (Esc 1..0 for F1..F10) needs the follow-up key inside
  that window - `esc_timeout_ms = 1000` in the config restores MC's
  older, roomier feel.
- **Config/state split** (4.0 S0): `~/.config/rcmd/config.toml` is now
  read-only from rcmd's side - comments and hand formatting survive
  because nothing writes it back. Everything rcmd changes itself (panel
  sort/hidden/listing state, the hotlist, every options-form toggle)
  lives in `$XDG_STATE_HOME/rcmd/state.toml` and takes precedence over
  the config. State is sparse, so a config edit still decides anything
  you never touched in the UI. Existing state keys in `config.toml` are
  migrated once on first start and stay honoured for one release.

## 3.0.0 - 2026-08-22

The live commander ([docs/PLAN3.md](docs/PLAN3.md), R1–R5 complete): the
persistent subshell shipped in R1 and has been dogfooded since, joined
by SFTP auth depth, the workflow bells, the depth-debt menu including
the job queue, and the packaging work.

- **Packaging** (3.0 R5): release binaries are now thin-LTO'd and
  stripped, and every release ships a second, fully static
  `x86_64-unknown-linux-musl` tarball (C dependencies vendored) that
  runs on any distro. The README opens with a demo GIF recorded by the
  project's own pty harness.
- **rar and 7z browsing**: Enter on a `.rar` or `.7z` opens it like any
  archive - read-only listing, F3 views members, F5 copies out,
  Ctrl+Space sizes directories. Served by the first working external
  tool (`7z`/`7zz`/`7za`, or `unrar` for rar when 7z lacks the codec),
  with a clear status message when none is installed. Listings are
  parsed from the machine-readable `-slt` / `vt` outputs under
  `LC_ALL=C`; members stream out per read.
- **View filters** (`[[view]]` in the config): F3 can now pipe a file
  through a command and show its stdout in the internal viewer -
  `match = "*.pdf"` / `run = "pdftotext %f -"` - with search, wrap and
  hex working on the filtered text. First matching glob wins, local
  panels only; a failing filter falls back to the raw bytes with a
  status note, and Shift+F3 always views raw.

- **Viewer highlighting**: the F3 viewer now syntax-colors files with a
  recognized syntax under the editor's 2 MB ceiling (same syntect
  machinery, plain and instant above it), and search matches are
  highlighted precisely - every visible occurrence gets the selection
  style, the current found line keeps its bold marker. Works in wrap
  mode and survives tab expansion; follow mode invalidates the parse
  cache only when the file shrinks (rotation).

- **Job queue** (3.0 R4): `b` in a copy/move/delete/pack progress
  dialog sends the job to the background - the panels come back, the
  status line shows aggregate progress, and more jobs can start
  meanwhile. C-x j (or F9 > Command > Jobs) lists running jobs: Enter
  brings one to the foreground, `c` cancels. A job that needs an
  answer (overwrite/error) pulls itself back up; quitting is refused
  while jobs run.
- **Editor depth** (3.0 R4): `$1`–`$9` capture groups in replace,
  mcedit-style F5/F6 block copy/move, and soft-wrap on Alt+W (wrapped
  segments keep selection, tabs and syntax colors; clicks and the
  viewport are wrap-aware).
- **chmod / chown / symlink dialogs** (3.0 R4): C-x c (octal mode),
  C-x o (`user[:group]`, names resolved locally, numeric ids over
  sftp), C-x s (link to the cursor entry) - all work on remote panels
  through the new `FsWrite::set_owner` verb.
- **Copy into tar** (3.0 R4): a tar destination (plain/.gz/.xz/.bz2)
  is rewritten in full - old entries stream across, new trees append,
  a temp file renames over the archive. Zip keeps in-place append.
- **Quick-view hex mode** (3.0 R4): F4 while the preview pane is
  focused flips it to a hex dump.
- **Click-to-sort** (3.0 R4): clicking a panel column header sorts by
  that column; clicking again reverses.
- **Ctrl+Space everywhere** (3.0 R4): directory size now also works on
  sftp and archive panels via provider traversal.

- **Bulk rename via the editor** (3.0 R3): F9 > File > Bulk rename
  opens the marked names (or the cursor entry) as a numbered text
  buffer in the built-in editor - edit names to rename (swaps and
  chains are fine: renames go through temp names in two phases),
  delete lines to delete (to trash, via the job engine), then confirm
  the preview. Occupied targets are refused and restored, and a buffer
  that doesn't parse applies nothing.
- **Viewer follow mode** (3.0 R3): `f` in the F3 viewer toggles
  tail&nbsp;-f - appended data is picked up every loop tick and the
  view sticks to the bottom; truncation or rotation re-indexes from
  scratch. `[follow]` shows in the title.
- **Command-line Tab completion** (3.0 R3): with text on the line, Tab
  completes the path under the cursor (files and directories only) -
  unique matches get a trailing `/` or space, ambiguous ones advance
  to the common prefix and list candidates in the status line. An
  empty line still switches panels; Alt+Tab always completes.
- **Gitignore-aware find** (3.0 R3): inside a git work tree, Alt+F7
  now skips ignored trees and `.git` by default; a checkbox in the
  dialog searches everything again.
- **Recent directories in the hotlist** (3.0 R3): the hotlist dialog
  lists both panels' visited directories (newest first, deduped,
  pinned entries excluded) below the pinned rows; Enter cds, sftp
  URLs reconnect through the connection cache.
- **MC alias batch** (3.0 R3): M-y/M-u history back/forward, M-? find
  file, M-c quick cd dialog, C-l repaint, C-x t / C-x p paste tagged
  names / the panel path to the command line, S-F4 edit a new file
  (created on first save), S-F5/S-F6 copy/rename the cursor file in
  place with the name prefilled. All remappable via `[keys]`.
- **SFTP auth depth** (3.0 R2): the connect worker now asks the server
  which auth methods it accepts and tries only those, in OpenSSH order
  (publickey, keyboard-interactive, password). Passphrase-protected
  keys get a masked prompt (3 attempts, empty input skips the key)
  instead of silently falling through to password auth; encryption is
  detected for both PEM and OpenSSH-format key files.
  Keyboard-interactive servers work: each challenge becomes its own
  dialog (several per round supported), masked or echoed as the server
  requests. e2e drives both against paramiko - an encrypted key with a
  wrong-then-right passphrase, and a two-prompt kbd-interactive round.

- **Persistent subshell** (3.0 R1, the flagship): a long-lived `$SHELL`
  on its own pty, like MC's. Ctrl+O toggles panels ↔ the shell's screen
  (the last output survives the trip), typed commands run *inside* the
  shell - aliases, functions, history and `$?` persist - and cd syncs
  both ways (panels follow a subshell `cd` on return; the shell is
  moved to the panel directory before a command runs). `exit` respawns
  the shell with a note. bash/zsh/fish get prompt hooks over a pipe for
  cwd + prompt-idle tracking; other shells (dash, POSIX sh) fall back
  to `/proc/<pid>/cwd` and foreground-process-group probing. While
  hidden, output is buffered for replay and a small shim answers
  blocking terminal queries (DA1/DSR - fish probes at startup).
  `subshell = false` (or any spawn failure) restores the pre-3.0
  one-shot execution. The e2e suite now runs twice in CI - subshell on
  and off - plus per-shell scenarios for sh, bash, zsh and fish.
- **Panel options form** (MC parity): F9 > Options > Panel options is
  an MC-style checkbox dialog over the everyday toggles - hidden files,
  lynx-like motion, mouse, auto-reload, git status, persistent
  subshell - plus editor (internal/external) and theme (mc/dark)
  radios. OK applies everything live (the subshell spawns or stops,
  the theme switches in place, the keymap rebuilds) and writes the
  config file immediately.
- **bugfix: config saves no longer clobber each other.** Every save is
  now a read-modify-write of the on-disk file: options and hotlist
  changes write through when they happen, exit only overlays panel
  state (sort/hidden/listing). Previously each exiting instance dumped
  its whole in-memory config, so with two rcmd sessions open the later
  exit silently reverted settings the earlier one had saved.
- **Menu hotkey letters** (MC parity): every F9 menu title and entry
  has a highlighted hotkey - `F9 o p` opens Panel options. Entries of
  the open menu win over titles; arrows and Enter work as before.
- **Lynx-like motion** (MC parity): Left = parent, Right = enter (dirs
  only - Enter opens files), now switchable from the options form and
  persisted as `lynx = true|false`; the `modern` keymap preset just
  means "lynx on by default".
- **One-panel view for long listings** (MC parity): while the *active*
  panel is in the *long* format it takes the whole screen width and the
  other panel is hidden; Tab to the other panel (or cycling the format
  back) restores the split. Previously the six ls-style columns were
  squeezed into a half-width panel.

## 2.0.0 - 2026-07-06

The 2.0 roadmap (docs/PLAN2.md) is complete: rcmd now owns the
workflows that used to require leaving it. One-command install:
`cargo install --git https://github.com/jaroslavpachola/rcmd rcmd-tui`

- **MC keybinding parity**: Alt+S = quick search, Alt+T = cycle listing
  format, Ctrl+U = swap panels - their Midnight Commander meanings
  (sort by ext/size/mtime moved to F9 → Sort or custom `[keys]`;
  Alt+E freed); ESC works as MC's meta prefix (Esc 1…0 = F1…F10,
  Esc key = Alt+key, Esc Esc = Escape, 1 s timeout)
- **Openers & user commands** (P6): `[[open]]` config rules make Enter
  open files by glob (first match wins, no pause - append `&` for GUI
  apps; lynx-motion Right stays dirs-only); `[[commands]]` shell
  templates with `%f %d %D %t` macros in a new F2 user menu (digit
  hotkeys), each optionally bound to its own key
- **File properties & listing formats** (P7 MC depth): Ctrl+X i info
  panel (full stat of the cursor file on the other panel: type, size,
  perms, owner/group, links, inode, mtime/atime/ctime), free-space
  display in local panel footers and the info panel, per-panel listing
  formats brief/full/long via F9 → View (persisted as `listing`),
  Alt+i / Alt+o point the other panel at this directory / the directory
  under the cursor

## 1.1.0 - 2026-07-05

2.0-roadmap phases P1–P5 (docs/PLAN2.md):

- **UX depth** (P5): mouse support (click to focus/select, double-click
  to enter, wheel scrolling everywhere, clickable keybar/menu, click
  places the editor cursor; `mouse = false` disables), per-panel
  directory history (Alt+←/→ back/forward incl. sftp:// stops, Alt+↑
  hotlist), quick view (Ctrl+X q - the other panel live-previews the
  cursor file via the chunked viewer), and git awareness (branch in the
  panel title, M/A/?/! status column with ignored entries dimmed,
  computed in the background; `git` cargo feature, on by default)
- **Built-in editor** (P4): F4 opens an mcedit-style editor (new
  `rcmd-edit` crate) - unlimited grouped undo/redo, F3 marking and
  Shift+arrow selection with an internal clipboard, smartcase regex
  search (F7) and interactive replace (F4), auto-indent, atomic save
  preserving permissions and CRLF, syntect syntax highlighting for
  known file types (`syntax` feature, on by default), instant on huge
  files (50 MB log ≈ 0.2 s). Works on SFTP panels via scratch-copy
  upload. `editor = "external"` restores $VISUAL/$EDITOR.
- **SFTP remote panels** (P3): `cd sftp://[user@]host[:port][/path]` or
  F9 → Command → SFTP link; agent/key/password auth with known_hosts
  checking and a fingerprint dialog for unknown hosts; upload, download
  and remote↔remote F5/F6 through the usual job dialogs; F7 mkdir and
  F8 delete on the server; F3 view; F4 edits a scratch copy and uploads
  it back on save; hotlist remembers sftp:// entries; both panels can
  share a connection. Threads-not-async confirmed (decision D1).
- Find file (Alt+F7) with streamed results, panelize command output,
  quick directory compare (Ctrl+X d) + F5 sync (P1)
- Non-blocking directory loads with spinner and Esc cancel, Ctrl+Space
  directory size, notify-based auto-reload, 100k-entry benchmark (P2)

## 1.0.0 - 2026-07-04

First release. Complete MC-workflow parity per the original plan
(docs/PLAN.md), all milestones M0–M5 plus the debt list:

- Dual-pane browser with MC keybindings, colors, and F-key bar
- Marking (Insert, glob select/unselect, invert), sort modes, hidden
  toggle, per-panel file filter, quick search (Ctrl+S)
- F5/F6/F7/F8 file operations on a cancellable worker-job engine with
  MC-style progress, overwrite (o/a/s/S) and Retry/Skip/Abort dialogs;
  F8 trashes, Shift+F8 deletes permanently; mtimes preserved
- Command line with history, `cd`, Alt+Enter filename insert; Ctrl+O
  full shell; `rcmd -P FILE` exit-to-cwd; shell-style job control so
  Ctrl+C/Ctrl+Z never take down rcmd
- F3 viewer: lazy line indexing (instant on huge files), soft-wrap (F2),
  hex mode (F4), case-insensitive search; F4 edits via $VISUAL/$EDITOR
- Archives as read-only VFS: zip, tar, tar.gz, tar.xz, tar.bz2 - browse,
  extract (F5), view (F3); copy *into* zip archives (append)
- F9 pulldown menu, F1 help, directory hotlist (Ctrl+\)
- `~/.config/rcmd/config.toml`: mc/modern keymap presets, custom key
  bindings, mc/dark themes, persisted sort/hidden/hotlist

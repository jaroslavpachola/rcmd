# Re: rcmd agent playbook and refactoring tasks

Thanks for the playbook. We checked each task against the code at
`master` d323cfe (v4.75.12). Short version: two of the five tasks are
already done, two are much smaller than described, and one is worth
doing in a narrower form. What we changed is at the end. We won't adopt the playbook as a separate
guide file, for the reasons at the end.

First, a correction that is on us: two of the playbook's numbers came
from an earlier answer of ours, and that answer was wrong. The unwrap
counts (15 / 2 / 95) came from a grep that missed test modules. The
"open" quadratic mark-keeping came from a section of our CODE-GUIDE that
still describes 4.70.0. The real figures are below.

## Tasks 1 and 2: unwrap lints

Clippy on non-test targets
(`cargo clippy --workspace -- -W clippy::unwrap_used -W clippy::expect_used`)
finds **25, not 112**: rcmd-core 8, rcmd-edit 2, rcmd-tui 15,
rcmd-egui 0.

- **None of them is reachable from untrusted input.** Each one checks
  something the code has just guaranteed:
  - a cache mutex lock
  - `child.stdout.take()` right after `Stdio::piped()`
  - `take()` on an Option matched as `Some` one line up
  - `pop()` on a vec known to hold two
  - default keybindings that must parse
- **Only 5 are `unwrap`:** four cache locks in `rcmd-core/src/users.rs`
  and a `to_digit(10)` behind an `is_ascii_digit()` guard in
  `rcmd-edit`. The other 20 are `expect("reason")`.
- **The per-crate `deny` setup won't build.** Every crate has
  `[lints] workspace = true`, and Cargo won't accept crate-specific
  lints next to that. The repo's convention is `warn` in the workspace
  table and `-D warnings` in CI.
- **We would keep `expect` allowed.** `expect("pending load")` says
  what the code assumes. The usual replacement, a silent fallback or an
  early return, turns a broken assumption into quiet misbehaviour.

So we took the lint with your `clippy.toml`, which is needed because
`just lint` runs clippy with `--all-targets`. `expect_used` stays off.
See "What we did" below.

## Task 3: quadratic mark-keeping

This was already fixed in v4.70.22 (PLAN10 C6.2/C6.3):

- Marks are a `HashSet<OsString>`.
- `keep_marks_in` checks them against a set of the listing's names.
- A test keeps 33,334 of 50,000 marks over 100,000 entries.

Marks are names in the panel's directory, not paths, so a
`HashSet<PathBuf>` would be the wrong type. Moving the work to the
loader thread isn't needed.

## Task 4: process-global settings

This one is real, and it's the task worth doing, but in a narrower form
than proposed.

- **Move onto `App`:**
  - the theme: `THEME`, `SPEC`, `SYNTAX_THEME`, and `HIGHLIGHT` (the
    compiled `[[highlight]]` rules)
  - `SI_UNITS`, `TIME_FORMATS`
  - the editor's `SHOW_WHITESPACE`, `MARGIN` and `TAB_SIZE`
  - the clipboard flags `HOSTED_CLIPBOARD`, `CLIPBOARD_OUT`
  - rcmd-edit's `CHOSEN`, and possibly `USER_SYNTAX`. That one feeds a
    `&'static` syntax set, so moving it costs more.
- **Keep global:**
  - the uid/gid name caches
  - syntect's loaded sets
  - constant tables
  - temp-name counters
  - the debug log sink
  - the scratch directory
  - the thread-locals
  - `KITTY_KEYS`: one terminal per process, and the panic hook resets
    it without an `App`
- **The crates are switched.** rcmd-core has no setting globals.
  rcmd-edit, which the playbook leaves out, does.
- **The hard part isn't `Config` ownership.** The settings are globals
  because the line renderers are free functions called deep inside
  `ui::draw`. Some are also read outside drawing: the editor's cursor
  maths, mouse hit-testing, the connect dialog, the window's palette.
  The likely shape is a `Looks` struct owned by `App`, with `&Looks`
  passed to the low-level renderers so they stay testable without an
  `App`.
- **`TAB_SIZE` needs reconciling, not moving.** The editor already
  keeps a tab size per file from `.editorconfig`, while the drawing uses
  the global.
- **Your acceptance test is good, and we'd keep it:** parallel
  `App::new_in` tests with different settings that don't interfere.

## Task 5: frame step and startup

This was already done in v4.71.0 (PLAN10 C4). Both front ends call:

- `App::tick`, which is the `step` the playbook describes
- `App::frame_due`, `App::poll_interval`, `App::route_exec`,
  `App::hold_quit_for_jobs`, `App::take_repaint`
- `rcmd_tui::startup::apply_looks`

What still differs between `App::run` and the window's frame really
belongs to each front end: a blocking event poll against egui's frame
callback, terminal title and bell against viewport title and desktop
notification, a tty handoff against an embedded terminal pane.

The acceptance test as written couldn't be met in any case. The window
has no pty harness, so a change to its frame loop is checked by hand.

## House rules

1. **"Never add `static` / `OnceLock`"** would ban globals that belong
   where they are (see the keep list above). The rule we'd keep: no
   setting that belongs to one `App` in a static.
2. **Keep `rcmd-egui` thin:** agreed, and it is already the design.
3. **Zero unwraps:** agreed for `unwrap`. Not for `expect`, for the
   reason above.
4. **No quadratic work on the UI thread:** agreed.

The verification gate leaves out one requirement: the e2e suite runs
twice, with the subshell off and on (`just e2e`), before every commit.

## Why not a separate guide

The rules live in `CLAUDE.md`, the design in `docs/CODE-GUIDE.md`, and
the work in the `docs/PLAN*.md` files. A third file repeating them would
drift. This one already disagreed with the code in places, partly
because CODE-GUIDE itself had drifted. A rule worth keeping goes into
`CLAUDE.md`.

## What we did

- **The lint:** `unwrap_used = "warn"` in the workspace lint table,
  and your `clippy.toml` with `allow-unwrap-in-tests = true`. The five
  unwraps are gone: the cache locks recover a poisoned lock with
  `PoisonError::into_inner`, and the `$1` replacement reads the digit
  with `to_digit` alone. One thing came up on the way: clippy didn't
  count helpers inside a `#[cfg(all(test, feature = "git"))]` module as
  test code, so those modules are now `#[cfg(test)]` plus
  `#[cfg(feature = "git")]`. `expect_used` stays off.
- **The two rules worth keeping are in `CLAUDE.md`:** no `unwrap()`
  outside tests, with an `expect` that says why for an invariant; and
  no setting that belongs to one `App` in a `static`.
- **Task 4, narrowed:** recorded in PLAN11's "Not in this plan" for a
  plan of its own after D3, which works in the same `ui/` files. Your
  acceptance test is the done mark.
- **CODE-GUIDE's "Where it falls short" sections** are brought up to
  date with the code at 4.75.12. Those sections were the source of the
  stale claims, Tasks 3 and 5 among them.
- **The two defects we found while checking** are in PLAN11:
  - D3.10: the editor draws tabs at the global width, ignoring a
    file's `.editorconfig` `tab_width`.
  - D6.13: extracting an archive takes any failed stat for a free
    name, not only `NotFound`. Nothing can be overwritten, because the
    `create_dir` that follows refuses an existing name. The effect is
    a "File exists" error where the next number should have been taken.
- **`CLAUDE.md` already had the e2e rule you mentioned:** "the e2e
  suite passes in both modes, subshell off and on, before a commit".
  So it needed no change.

Thanks again: the review turned up real gaps, even where the tasks
themselves were already covered.

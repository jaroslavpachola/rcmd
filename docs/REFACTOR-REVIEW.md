# rcmd refactoring playbook: the proposal and a review of it

> **Kept for the record; parts of it are wrong.** This review trusted
> CODE-GUIDE sections that still described 4.70.0. Task 5 was already
> done (PLAN10 C4, v4.71.0). It also missed the `HIGHLIGHT` static, and
> the lint needed 5 edits, not 10. `REFACTOR-REVIEW-AUDIT.md` corrects
> it, and `REFACTOR-REVIEW-REPLY.md` is what was sent back. What came
> of it: PLAN11 D3.10, D5.8, D6.13 and "Not in this plan", commit
> 743ed4a (the lint and the CLAUDE.md rules) and commit b5585e6
> (CODE-GUIDE re-checked).

**For:** an agent asked to give its own opinion on these refactoring
tasks before any of them goes into the plan.
**State of the repo when written:** `master` at d323cfe, version
4.75.12, 2026-12-16. Nothing has been changed on account of this
document.

## How to use this document

There are two sources here, and neither should be trusted unchecked:

1. **The playbook**: `rcmd_agent_playbook_refactoring_tasks.md`, an
   outside proposal of four house rules and five tasks. It is quoted
   whole in the appendix.
2. **The review**: one Claude Code session's reading of the playbook
   against the code. The playbook was itself built partly from an
   earlier answer in that session, and two of that answer's facts were
   wrong (the unwrap counts and the quadratic marks, see "Errors already
   found"). So the playbook inherited mistakes from the reviewer.

Every claim below names a file and line or a command, so you can check
it. Where you disagree, say so and say why. The questions that matter
most are listed at the end.

## The repo in brief

rcmd is a Midnight Commander replacement in Rust: a Cargo workspace of
four crates, about 68.7k lines.

| Crate | Owns | Lines (non-test) |
| --- | --- | --- |
| `rcmd-core` | filesystems, VFS providers, copy/move jobs, archives, sftp/ftp/fish, find, diff. No terminal code. | 28,761 (19,141) |
| `rcmd-edit` | the editor's buffer, search/replace, syntect highlighting | 2,610 (1,848) |
| `rcmd-tui` | the whole application as a library (`App`, `ui::draw`, keymap, config, subshell) plus the `rcmd` binary | 33,417 (31,092) |
| `rcmd-egui` | a window: a ratatui `Backend` that egui paints, key translation, a vt100 pane | 3,944 (3,144) |

Dependencies point one way: egui → tui → core and edit. The window
doesn't have a UI of its own: it runs the same `App` and the same
`ui::draw`, and only the backend under them is different.

Read these before deciding anything:

- `CLAUDE.md`: how a change is made (test that fails first, e2e in
  both subshell modes, version bump, CHANGELOG, plan item, commit
  format) and the code rules.
- `docs/CODE-GUIDE.md`: how the code is built and its own list of
  weaknesses. Three "Where it falls short" sections are relevant: under
  the application layer, under "Two front ends, one App", and the
  quadratic-work bullet (which is stale, see Task 3).
- `docs/PLAN11.md`: the current plan. It is a bug-hunt plan ("No
  features", edge cases), with Standing constraints that apply to every
  change. None of the playbook's tasks is in it.

Commands: `just test`, `just lint` (clippy `-D warnings` + rustfmt
check), `just e2e` (pty suite, subshell off and on), `just check` (all
of them).

## Errors already found

These came from the reviewer's earlier answer and were passed on to the
playbook:

- **Unwrap counts.** The earlier answer said 15 in rcmd-core, 2 in
  rcmd-edit and 95 in rcmd-tui outside tests. Its awk script stopped
  only at `#[cfg(test)]` and missed test modules marked
  `#[cfg(all(test, unix))]` and similar (`rcmd-tui/src/git.rs:267`,
  `rcmd-core/src/entry.rs`). The authoritative count, from clippy
  (non-test targets only):
  `cargo clippy --workspace --message-format=short -- -W clippy::unwrap_used -W clippy::expect_used`
  gives **25: rcmd-core 8, rcmd-edit 2, rcmd-tui 15, rcmd-egui 0.**
- **Quadratic mark-keeping.** The earlier answer, following
  CODE-GUIDE, called it an open problem. It was fixed in v4.70.22
  (commit b1f84fe, 2026-12-03, PLAN10 C6.2/C6.3).

## The playbook's house rules

| Rule | Review |
| --- | --- |
| 1. No new process globals: never add `static`, `OnceLock`, or global config | **Too broad.** Some statics are right where they are (see Task 4). Proposed wording: *no setting that belongs to one `App` in a static*. |
| 2. Keep `rcmd-egui` thin | **Agree.** That is already the design (CODE-GUIDE "Two front ends, one App"). |
| 3. Zero unwraps in core/edit | **Agree for `unwrap`; disagree for `expect`** (see Task 1). |
| 4. No quadratic work on the UI thread | **Agree.** Generic, but true. CODE-GUIDE already names it. |

Its "Verification Gate" leaves out **e2e in both modes, subshell off
and on** (`just e2e`), which CLAUDE.md and PLAN11's Standing
constraints require. It also says "PTY tests" for the window, which has
no pty harness (see Task 5).

## Task 1: `clippy::unwrap_used` and `expect_used` in rcmd-core and rcmd-edit

**The playbook:** remove all non-test unwraps/expects, so that
"untrusted files, archives, or SFTP responses cannot panic the engine",
and deny both lints, with `allow-*-in-tests` in `clippy.toml`.

**The review:**

- The real number is 10 (8 + 2), not 17. **None of them is reachable
  from untrusted input.** Each one checks something rcmd itself has
  just guaranteed:
  - `rcmd-core/src/users.rs:10,14,22,26`: `lock().unwrap()` on the
    uid/gid name caches. They panic only if another thread already
    panicked while holding the lock.
  - `rcmd-core/src/fish.rs:456`, `archive.rs:1754`:
    `child.stdout.take().expect("piped")` right after
    `.stdout(Stdio::piped()).spawn()?`.
  - `rcmd-core/src/panel.rs:384`: `self.pending.take().expect(..)`
    inside a match arm that has just seen `self.pending` as `Some`.
  - `rcmd-core/src/sftp.rs:200`: `split_last()` on the result of a
    split, which always has at least one element.
  - `rcmd-edit/src/highlight.rs:332`: `states.last().expect("seeded above")`.
  - `rcmd-edit/src/lib.rs:1592`: `d.to_digit(10).unwrap()` in a match
    arm guarded by `d.is_ascii_digit()`.
- **The mechanics won't work as written.** Every crate's `Cargo.toml`
  has `[lints] workspace = true`, and Cargo won't accept crate-specific
  lints next to that. The options are `#![warn(clippy::unwrap_used)]`
  at the top of each `lib.rs`, or the root `[workspace.lints.clippy]`
  table, which covers every crate.
- **The repo's convention is `warn` + `-D warnings` in CI**, not
  `deny` (see the comment at the top of `[workspace.lints]` in the root
  `Cargo.toml`).
- **`expect_used` would make the code worse.** `expect("pending load")`
  says what the code assumes. The likely rewrite,
  `let Some(x) = .. else { return }`, turns a broken assumption into
  silently doing nothing.
- Other options for the lock unwraps:
  `.unwrap_or_else(PoisonError::into_inner)`, as `rcmd-tui/src/scratch.rs`
  already does, or keep them under `#[expect(.., reason)]`.

**Recommendation:** worth doing as a small change, but for code
hygiene, not safety. Turn on `unwrap_used` only (warn level, via the
workspace table or per `lib.rs`). Use `PoisonError::into_inner` for the
caches and fix the rest by hand. Leave `expect_used` off.

## Task 2: audit unwraps in rcmd-tui

**The playbook:** triage 95, report fallible ones on the status line,
annotate infallible ones with `#[expect(clippy::unwrap_used, reason)]`,
deny the lint.

**The review:** it's 15, and all are `expect`, none `unwrap`:

- `keymap.rs:99,106,765,766`: the built-in default bindings must parse
  (a failure is a bug in rcmd's own tables, which tests catch).
- `app/connect.rs:365`, `app/du.rs:138`, `app/search.rs:64`:
  `self.x.take().expect("x present")` on state just checked.
- `app/search.rs:154,162`: `inside.expect("checked")`.
- `app/diffview.rs:349,350,367` (×2): `pop()` on a vec known to hold
  two.
- `app/panel.rs:2329`: `.expect("some name is free")`.
- `mcimport.rs:136`: `chars().next().expect("non-empty")`.

With `unwrap_used` alone, none of these fires, so Task 2 comes down to
"spot-check that each expect's claim is true". `#[expect]` is stable
since Rust 1.81, and the MSRV is 1.88.

**Recommendation:** fold into Task 1. If the lint goes on across the
workspace, tui is already clean for `unwrap_used`.

## Task 3: quadratic mark-keeping on reload

**The playbook:** replace linear scans with a `HashSet<PathBuf>`, or
match marks on the loader thread; add a 10,000+ entry test.

**The review: already done.** `Panel::marked` is a
`HashSet<OsString>` (`rcmd-core/src/panel.rs:243`). `keep_marks_in`
(`panel.rs:1404`) builds a set of the listing's names and runs `retain`
against it. The test `a_reload_keeps_the_marks_still_listed` keeps
33,334 of 50,000 marks over 100,000 entries. Fixed in v4.70.22
(b1f84fe), together with the directory-size re-sort.

Marks are names in the panel's directory, not paths, so `PathBuf`
would be wrong. Moving the work to the loader thread isn't needed.

What is left: CODE-GUIDE's "Quadratic work on the UI thread" bullet
still cites `marked.retain(.. entries.iter().any(..))` at
`panel.rs:417, 663, 722` and the per-size re-sort. Both are gone.
That's a docs fix.

**Recommendation:** drop the task; fix the CODE-GUIDE bullet.

## Task 4: move process-global settings into an App-owned Config

**The playbook:** find all `static`/`OnceLock`/env-cached settings in
rcmd-core and rcmd-tui, move them to `Config`, remove the statics.
Accept when parallel `App::new_in` tests with different settings don't
interfere.

**The review:** the problem is real (CODE-GUIDE lists it). But the
playbook names the wrong crates, wants to remove too much, and skips
the hard part.

Every `static` and `thread_local!` in the workspace (from
`grep -rn "static \|thread_local!" crates/*/src`), sorted:

*Settings that belong to one App: candidates to move*

- `rcmd-tui/src/ui/editor.rs:15,19,20`: `TAB_SIZE`,
  `SHOW_WHITESPACE`, `MARGIN`
- `rcmd-tui/src/ui/panel.rs:1296,1297`: `SI_UNITS`, `TIME_FORMATS`
- `rcmd-tui/src/ui/theme.rs:334,335,365`: `THEME`, `SPEC`,
  `SYNTAX_THEME`
- `rcmd-tui/src/app/term.rs:8`: `KITTY_KEYS` (what the terminal
  supports; one terminal per process, so arguable)
- `rcmd-tui/src/app/clipboard.rs:9,11`: `HOSTED_CLIPBOARD`,
  `CLIPBOARD_OUT`
- `rcmd-edit/src/highlight.rs:25,27,141`: `USER_SYNTAX`,
  `USER_SYNTAX_WARNING`, `CHOSEN`. **Not in rcmd-core as the playbook
  says, but in rcmd-edit, which it leaves out.** rcmd-core has no
  settings globals.

*Right where they are*

- `rcmd-core/src/users.rs:7,19`: uid/gid → name caches (the answer is
  the same for the whole process)
- `rcmd-edit/src/highlight.rs:78,130,145`: syntect syntax and theme
  sets, loaded once
- `rcmd-tui/src/config.rs:397`: built-in `[[view]]` rules, computed
  once
- `rcmd-tui/src/help.rs:699` `TOPICS`, `app/forms.rs:8`
  `CHARSET_ROWS`: constant tables
- `rcmd-core/src/archive.rs:1505`, `extfs.rs:234`: `NEXT` counters
  for unique temp names
- `rcmd-core/src/vfslog.rs:14` `SINK`: the debug log file
- `rcmd-tui/src/scratch.rs:18` `DIR`: the process's scratch
  directory, removed on exit
- `rcmd-core/src/fsops/mod.rs:393` `HOLD`, `rcmd-tui/src/field.rs:26`
  `KILLED`: thread-locals. The kill ring is thread-local on purpose,
  so tests don't share it (see the comment above it).

*The hard part the playbook skips:* the settings are globals because
the line renderers in `ui/panel.rs` and `ui/editor.rs` are free
functions called from deep inside `ui::draw`. Removing them means
passing a "looks" struct (tab size, SI units, time formats, theme, …)
down through the drawing code. That is the real size of the change.
`Arc<Config>` everywhere is not the point.

*Who gains:* the program runs one `App` per process, the window
included. So the gain is test isolation (tests in one binary share
these today) and code that says where a setting comes from. It does not
fix a bug users see. Related: PLAN11 D6.7 (field histories and editor
positions go through the global `state::load/update`).

**Recommendation:** worth doing, and the most valuable of the five.
Limit it to the first list. Keep the playbook's acceptance test
(parallel `App::new_in` tests with different settings). Do it before
the startup half of Task 5.

## Task 5: unify the frame step and startup across front ends

**The playbook:** one startup helper on `App`, and a new
`App::step(&mut self, now: Instant)` that does channel polling, job
updates and timers, called by both front ends before `ui::draw`. Accept
when both front ends pass the integration and PTY tests.

**The review:**

- **`App::step` already exists as `App::tick`**
  (`rcmd-tui/src/app/mod.rs:1139`). It drains the worker channels,
  retires an abandoned ESC prefix and reports whether anything is busy.
  Its doc comment says it was split out of `App::run` for the window,
  and `rcmd-egui` calls it once per frame. Adding `step` would duplicate
  it.
- **What is duplicated is the code around `tick`**, in `App::run`
  (`app/mod.rs:1406`) and `Gui::ui` (`rcmd-egui/src/gui.rs:425`):
  - deciding when to draw (dirty, busy or due)
  - the 50 and 500 ms poll intervals
  - taking the repaint flag
  - taking a pending command and sending it to the subshell unless
    it's `Exec::Quiet`
  - holding quit while jobs run
  - checking for exit

  CODE-GUIDE proposes `App::frame_due()`, `App::poll_interval(busy)`
  and one `App::route_exec`. Each front end keeps only its own drawing
  and I/O. (CODE-GUIDE's line numbers for these are older than the
  current file, so check before trusting them.)
- **The startup half overlaps Task 4.** The six duplicated calls
  (`rcmd-tui/src/main.rs` and `rcmd-egui/src/main.rs`: `init_theme`,
  `set_color_spec`, `set_tab_size`, `set_formats`,
  `set_user_syntax_dir`, `set_syntax_theme`) are the setters for Task
  4's globals. After Task 4 most of them become fields `App::new`
  fills, and the duplication disappears. Done first, a shared
  `apply_looks(&cfg)` helper would be work Task 4 then throws away.
- **The acceptance test can't be met as written.** The window has no
  e2e harness (PLAN11 notes this on every window item: "no e2e harness
  for the window"), only 41 unit tests. A change to the window's frame
  loop needs a manual run of `rcmd-egui` as well (see
  `docs/MANUAL-TESTING.md`).

**Recommendation:** do the frame-loop half the way CODE-GUIDE
describes, after Task 4. Let Task 4 take care of the startup half.

## What the playbook leaves out from how this repo works

- **Plan:** none of the tasks is a PLAN11 item, and PLAN11 is a
  bug-hunt plan. They would need a new phase in PLAN11 or a PLAN12,
  each marked DONE with date and version when shipped.
- **Process (CLAUDE.md):** a bug fix starts with a test that fails on
  the old code; `just e2e` passes in both modes before every commit;
  the commit message format; CHANGELOG. Pure refactors change no
  behaviour, so they bump no version and need no CHANGELOG entry, but
  they still need the e2e gate.
- **A third rules file:** the playbook's "Project Context" and "House
  Rules" repeat CLAUDE.md and CODE-GUIDE, and already disagree with the
  code in places. Any rule worth keeping belongs in CLAUDE.md's
  "Code" section, not in a separate agent guide.

## Proposed order (the reviewer's view)

1. **Docs:** fix CODE-GUIDE's stale "Quadratic work on the UI
   thread" bullet. (No version bump.)
2. **Task 4, narrowed:** the per-App settings above into an
   App-owned struct handed down to the drawing code. This removes most
   of Task 5's startup duplication.
3. **Task 5, frame-loop half:** `frame_due`, `poll_interval`,
   `route_exec`; the window checked by hand.
4. **Tasks 1+2, merged and optional:** `clippy::unwrap_used` at warn
   across the workspace, `PoisonError::into_inner` for the user caches,
   10 small edits. Leave `expect_used` off.
5. **Drop Task 3.**

## Questions for the reviewing agent

1. Is `expect("why")` acceptable non-test code here, or should the
   repo go to zero panicking calls outside tests (`expect_used` on)?
2. For Task 4: one "looks" struct passed through `ui::draw`, or
   settings kept on `App` and read through `&App` by the renderers?
   Which keeps the line renderers testable without an `App`?
3. Are `KITTY_KEYS` and the clipboard flags settings of one App, or
   facts about the process's terminal that may stay global?
4. Should these refactors go in a new PLAN11 phase or a PLAN12?
5. Is any part of the playbook worth keeping that this review
   rejected?

---

## Appendix: the playbook as received

> # rcmd — Agent Architecture & Maintenance Guide
>
> ## Project Context & Core Invariants
> - **Scale:** ~68.7k LOC across workspace crates (`rcmd-core` ~29k LOC, `rcmd-tui` ~33k LOC, `rcmd-egui` ~4k LOC, plus `rcmd-edit`).
> - **Architecture:** `rcmd-core` has zero terminal/UI dependencies. `rcmd-tui` owns `App`, keymap, config, subshell, and `ui::draw(f, &mut app)`. `rcmd-egui` is a thin graphical renderer painting `ratatui` cell buffers plus minimal native widgets (menu bar, Font dialog, mouse selection).
> - **Concurrency:** Strictly `std::thread` + `mpsc` channels (23 files). **Do not** add an async runtime or introduce new `Arc<Mutex<...>>` outside isolated core I/O internals.
> - **Verification Gate:** All changes must pass workspace `clippy` (warnings denied), `rcmd-core` unit tests (382+ tests), `App::new_in` key-driven integration tests, and PTY end-to-end tests.
>
> ---
>
> ## House Rules for Coding Agents
> 1. **No New Process Globals:** Never add `static`, `OnceLock`, or global configuration state. All settings belong to an `App`-owned `Config` struct.
> 2. **Keep `rcmd-egui` Thin:** Do not duplicate application logic in `rcmd-egui`. Implement features once in `rcmd-core` / `rcmd-tui` so both front ends inherit them automatically.
> 3. **Zero Unwraps in Core/Edit:** Do not introduce `.unwrap()` or `.expect()` in non-test code in `rcmd-core` or `rcmd-edit`.
> 4. **No Quadratic Work on the UI Thread:** Operations over directory entries (`O(N)`) must never perform nested linear scans (`O(N^2)`) during `ui::draw` or `tick`.
>
> ---
>
> ## Actionable Tasks
>
> ### Task 1: Enable `clippy::unwrap_used` in `rcmd-core` and `rcmd-edit`
> - **Goal:** Eliminate all 17 non-test `.unwrap()`/`.expect()` calls in `rcmd-core` (15) and `rcmd-edit` (2) so untrusted files, archives, or SFTP responses cannot panic the engine.
> - **Instructions:**
>   1. Locate all non-test `.unwrap()` and `.expect()` calls in `rcmd-core` and `rcmd-edit`.
>   2. Replace them with proper `Result` propagation (`?`), `.unwrap_or_default()`, or graceful fallback handling.
>   3. Enable `clippy::unwrap_used = "deny"` and `clippy::expect_used = "deny"` in `rcmd-core` and `rcmd-edit` (configuring `allow-unwrap-in-tests = true` and `allow-expect-in-tests = true` in `clippy.toml`).
> - **Acceptance Criteria:**
>   - `cargo clippy --workspace --all-targets` passes with zero warnings.
>   - 0 non-test `.unwrap()`/`.expect()` calls remain in `rcmd-core` and `rcmd-edit`.
>
> ### Task 2: Audit and Gate `.unwrap()` Calls in `rcmd-tui`
> - **Goal:** Triage the 95 non-test `.unwrap()`/`.expect()` calls in `rcmd-tui` and prevent future unchecked panics.
> - **Instructions:**
>   1. Audit all 95 occurrences in `rcmd-tui`:
>      - Replace any fallible I/O, path, or indexing unwraps with graceful status-line error reporting.
>      - For provably infallible invariants (e.g., compile-time regexes, `NonZeroUsize::new(1)`), annotate with `#[expect(clippy::unwrap_used, reason = "...")]`.
>   2. Enable `clippy::unwrap_used = "deny"` in `rcmd-tui`.
> - **Acceptance Criteria:**
>   - Every remaining `.unwrap()` in `rcmd-tui` has an explicit `#[expect(..., reason = "...")]` justification, and `cargo clippy` enforces it.
>
> ### Task 3: Eliminate Quadratic Mark-Preservation on Directory Reload
> - **Goal:** Remove the $O(N^2)$ UI-thread stall when preserving selection marks across directory reloads.
> - **Instructions:**
>   1. Locate the reload / mark-restoration path in `rcmd-tui` / `rcmd-core`.
>   2. Replace linear path comparisons (`Vec::contains` / `.iter().find()`) with a `HashSet<PathBuf>` lookup (`O(N)`), or perform the mark-matching pass on the directory-loader worker thread before sending entries over `mpsc`.
>   3. Add a benchmark or unit test verifying reload performance on a directory with 10,000+ entries and active marks.
> - **Acceptance Criteria:**
>   - Mark restoration runs in $O(N)$ time with zero noticeable UI frame hitch on large directories.
>
> ### Task 4: Migrate Process-Global Settings into `App`-Owned `Config`
> - **Goal:** Remove hidden global coupling so `App::new_in` tests and multiple instances run with isolated configurations.
> - **Instructions:**
>   1. Identify all process-global settings (`static` / `OnceLock` / env-cached flags) referenced across `rcmd-core` and `rcmd-tui`.
>   2. Move those fields onto `Config` (owned by `App`, passed via `&Config` or `Arc<Config>` where needed).
>   3. Update call sites and remove the global statics.
> - **Acceptance Criteria:**
>   - No mutable or configuration-bearing process globals remain.
>   - Parallel `App::new_in` tests can run with differing config values without interference.
>
> ### Task 5: Unify Frame Step & Startup Initialization Across Front Ends
> - **Goal:** Eliminate duplicated startup and frame-tick orchestration between the terminal event loop and `rcmd-egui` (`gui.rs`).
> - **Instructions:**
>   1. Extract shared startup initialization into a single constructor/setup helper on `App` in `rcmd-tui`.
>   2. Extract channel polling (`mpsc`), background job updates, and timer ticks into a unified `App::step(&mut self, now: Instant)` method.
>   3. Update both the `crossterm` main loop and `gui.rs` to call `App::step` before `ui::draw`.
> - **Acceptance Criteria:**
>   - Startup and frame-tick logic exist in one place in `rcmd-tui`.
>   - Both TUI and `egui` front ends pass all existing integration and PTY tests.

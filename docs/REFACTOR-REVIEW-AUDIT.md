# Critical audit of `docs/REFACTOR-REVIEW.md`

**Checked against:** `master` at `d323cfe`, version `4.75.12`, 2026-12-16.
**Scope:** Independent verification of both the outside playbook and the review in `docs/REFACTOR-REVIEW.md` against the actual codebase, `docs/PLAN10.md`, `docs/PLAN11.md`, `docs/CODE-GUIDE.md`, `Cargo.toml`, and `justfile`.

## Summary

`docs/REFACTOR-REVIEW.md` correctly catches two headline mistakes in the outside playbook (inflated unwrap counts and already-fixed quadratic mark-keeping) and rightly pushes back on overly broad house rules.

However, **the review itself inherited stale claims from `docs/CODE-GUIDE.md` (written at `v4.70.0`, before `PLAN10` shipped) — most significantly on Task 5, which is already implemented.** It also missed a mutable config global in Task 4, miscounted the edits required for `clippy::unwrap_used`, omitted the `clippy.toml` requirement for `just lint`, and quoted outdated `v4.70.0` line and test counts.

---

## 1. Factual errors found in `docs/REFACTOR-REVIEW.md`

### Task 5 ("frame step and startup") is already done

`docs/REFACTOR-REVIEW.md` (lines 256–292) recognizes that `CODE-GUIDE.md` is stale on Task 3, but treats `CODE-GUIDE.md`'s "Two front ends, one App -> Where it falls short" section as current and recommends implementing `App::frame_due()`, `App::poll_interval(busy)`, and `App::route_exec` after Task 4.

Every piece of that work was already shipped in **PLAN10 C4** (`v4.71.0`, `docs/PLAN10.md:330-366`):

- **Frame step:**
  - `App::frame_due(busy, last_frame)` exists (`crates/rcmd-tui/src/app/mod.rs:1382-1384`) and is called by both `App::run` (`crates/rcmd-tui/src/app/mod.rs:1410`) and `Gui::ui` (`crates/rcmd-egui/src/gui.rs:570`).
  - `App::poll_interval(busy)` exists (`crates/rcmd-tui/src/app/mod.rs:1389-1394`) and is called by both (`app/mod.rs:1420`, `gui.rs:610`).
  - `App::route_exec(&self, exec: &Exec) -> ExecRoute` exists (`crates/rcmd-tui/src/app/mod.rs:1399-1404`) and is called by both (`app/mod.rs:1433`, `gui.rs:156`).
  - `App::hold_quit_for_jobs`, `App::take_repaint`, `App::take_exec`, and `App::exiting` are already shared methods called by both front ends.
- **Startup:**
  - `rcmd_tui::startup::apply_looks` and `rcmd_tui::startup::open_vfs_log` already exist (`crates/rcmd-tui/src/startup.rs:14-40`) and are called by both `crates/rcmd-tui/src/main.rs:74-81` and `crates/rcmd-egui/src/main.rs:57-64`.
  - Neither `main.rs` calls the six individual setters (`init_theme`, `set_color_spec`, `set_tab_size`, `set_formats`, `set_user_syntax_dir`, `set_syntax_theme`) directly anymore; `ui::set_editor_look(&config)` is called once in `App::new` (`crates/rcmd-tui/src/app/mod.rs:993`).

**Verdict:** Drop Task 5 just like Task 3. What remains separate between `App::run` and `Gui::ui` is genuinely front-end-specific (blocking `event::poll` loop vs egui immediate-mode frame callback, terminal `SetTitle`/bell vs viewport title/desktop notify, tty handoff vs embedded `TerminalPane`).

### Task 4 static inventory missed `HIGHLIGHT` and understates non-UI callers

- **Missed mutable setting global:** The "every `static` and `thread_local!`" list (`REFACTOR-REVIEW.md:193-210`) lists `THEME`, `SPEC`, and `SYNTAX_THEME` in `rcmd-tui/src/ui/theme.rs`, but omits `pub(super) static HIGHLIGHT: RwLock<Vec<Rule>>` at `crates/rcmd-tui/src/ui/theme.rs:204`. This holds compiled `[[highlight]]` config rules (initialized in `App::new` at `app/mod.rs:976`, reloaded in `app/reload.rs:93`, read per row by `entry_style` in `ui/panel.rs:923-939`).
  - Note: `crates/rcmd-core/src/fsops/copy.rs:74-77` also has `static FAKE_FREE`, which is `#[cfg(test)]`-only (fine to exclude from production globals, worth noting for completeness).
- **Non-`ui::draw` readers:** The review characterizes the hard part as threading a looks struct through `ui::draw`, but several of these globals are also read outside `ui::draw`:
  - `ui::tab_size` / `screen_col` / `ed_line_segs` in `crates/rcmd-tui/src/app/editor.rs:1640,1649,1690`, `crates/rcmd-tui/src/app/mouse.rs:49`, and `crates/rcmd-tui/src/app/mod.rs:1707`.
  - `ui::size_base` in `crates/rcmd-tui/src/app/connect.rs:283-284`.
  - `ui::base_colors` in `crates/rcmd-egui/src/gui.rs:670-677` (directly connected to `PLAN11` D3.8).
- **Design overlap on `TAB_SIZE`:** `rcmd_edit::Editor` already carries per-buffer `ed.prefs.tab_size` (including `.editorconfig` overrides, set at `crates/rcmd-tui/src/app/editor.rs:459`), whereas `crates/rcmd-tui/src/ui/editor.rs` renders tabs from the global `TAB_SIZE`. Removing `TAB_SIZE` should reconcile display rendering with `ed.prefs.tab_size` rather than merely moving the global onto `App`.

### Task 1+2 edit count mismatch and missing `clippy.toml` requirement

- **Clippy count verified exact:** Running `cargo clippy --workspace --lib --bins --message-format=short -- -W clippy::unwrap_used -W clippy::expect_used` reports **25** warnings (`rcmd-core` 8, `rcmd-edit` 2, `rcmd-tui` 15, `rcmd-egui` 0). Checking `#[cfg(target_os = ...)]` blocks also turns up no hidden non-test unwraps on non-Linux targets. All 25 sites are internal invariants, not untrusted-input panics.
- **Edit count mismatch:** `REFACTOR-REVIEW.md:318-320` recommends enabling `clippy::unwrap_used` only (leaving `expect_used` off) and describes this as *"10 small edits"*. With `expect_used` off, only **5** sites in the entire workspace trigger `clippy::unwrap_used`:
  - `crates/rcmd-core/src/users.rs:10, 14, 22, 26` (4 mutex lock unwraps)
  - `crates/rcmd-edit/src/lib.rs:1592` (`d.to_digit(10).unwrap()` inside a `d.is_ascii_digit()` guard)
  The other 5 warnings in core/edit (`archive.rs:1754`, `fish.rs:456`, `panel.rs:384`, `sftp.rs:200`, `highlight.rs:332`) are `.expect(...)` calls.
- **Missing `clippy.toml` requirement:** `just lint` (`justfile:12-14`) runs `cargo clippy --workspace --all-targets -- -D warnings`. Because `--all-targets` compiles `#[cfg(test)]` modules, enabling `clippy::unwrap_used = "warn"` in `[workspace.lints.clippy]` will fail `just lint` on unit tests unless a root `clippy.toml` with `allow-unwrap-in-tests = true` is added (no `clippy.toml` exists in the repo today).
- **Spot-check note on `rcmd-tui`'s 15 `expect`s:** `crates/rcmd-tui/src/app/panel.rs:2329-2335` uses `(0..).find(|p| std::fs::symlink_metadata(p).is_err()).expect("some name is free")`. That treats any stat error (not just `ErrorKind::NotFound`) as a free target, which slightly conflicts with `CLAUDE.md:84-85`, though the `expect` itself is sound.

### Outdated repo statistics and broader `CODE-GUIDE.md` staleness

- `REFACTOR-REVIEW.md:28-36` and line 287 copy the `v4.70.0` metrics from `CODE-GUIDE.md` (~68.7k lines; 41 unit tests in `rcmd-egui`). At `d323cfe` (`v4.75.12`), actual counts are:

| Crate | Lines (`d323cfe`) | Unit tests (`d323cfe`) |
| --- | ---: | ---: |
| `rcmd-core` | 31,642 | 420 |
| `rcmd-edit` | 2,939 | 45 |
| `rcmd-tui` | 36,230 | 149 |
| `rcmd-egui` | 4,144 | 45 |
| **Total** | **74,955** | **659** |

- `CODE-GUIDE.md` is not stale on only the "Quadratic work on the UI thread" bullet. Nearly all of its "Where it falls short" sections still describe `v4.70.0` before `PLAN10` C1–C7 shipped (manifest/lints/deps, `// SAFETY:` comments, stacked panic hooks, `too_many_arguments`, `tick` source lists, git scans, frame step, startup, and window menu tests). Fixing only one bullet leaves the rest actively misleading; either clearly label those sections as the historical `v4.70.0` baseline or bring all of them up to date together.

---

## 2. Claims verified accurate in `docs/REFACTOR-REVIEW.md`

- Repo state (`master` at `d323cfe`, `v4.75.12`), one-way crate dependency graph, and `just` commands (`just e2e` runs both subshell off and on).
- Exact clippy count of 25 non-test `unwrap`/`expect` calls (core 8, edit 2, tui 15, egui 0), none reachable from untrusted input.
- All four crates use `[lints] workspace = true`, Cargo rejects crate-level lint overrides beside it, and the workspace convention is `warn` + `-D warnings` in CI (`Cargo.toml:19-33`).
- Task 3 (`Panel::marked` as `HashSet<OsString>` at `crates/rcmd-core/src/panel.rs:243`, `keep_marks_in` at `panel.rs:1404`, and the 100k-entry test at `panel.rs:1420`) was fixed in commit `b1f84fe` (`v4.70.22`, `PLAN10` C6.2/C6.3).
- `rcmd-egui` has no PTY/e2e harness (`PLAN11` confirms this on every window item).
- House rule 1 ("never add `static` or `OnceLock`") is too broad; `rcmd-core` has no settings globals while `rcmd-edit` does.
- A third agent-rules document duplicating `CLAUDE.md` and `CODE-GUIDE.md` should not be added.

---

## 3. Answers to the five questions in `docs/REFACTOR-REVIEW.md`

1. **Is `expect("why")` acceptable non-test code, or should `expect_used` be enabled?**
   Keep `expect("why")` allowed; enable `clippy::unwrap_used = "warn"` in `[workspace.lints.clippy]` along with `allow-unwrap-in-tests = true` in `clippy.toml`. Every remaining `expect` documents an internal invariant; replacing them with `unwrap_or_default` or silent early returns turns broken invariants into silent misbehaviour.

2. **Task 4: one `Looks` struct passed through `ui::draw`, or read through `&App`?**
   Keep a dedicated `Looks` struct owned by `App` and pass `&Looks` into low-level renderers and formatters (`entry_row`, `format_time`, `format_size`, `editor_line`, `gutter_line`, etc.). Top-level `draw_*` functions already receive `&App` and pass `&app.looks`. Passing `&Looks` keeps pure helpers in `ui/mod.rs:510-648` and `ui/panel.rs:1544-1564` unit-testable with `Looks::default()` without constructing an `App`.
   - Note for `rcmd-edit/src/highlight.rs`: moving `CHOSEN` (the `Option<Arc<Theme>>` syntax theme) off a global is straightforward, whereas `USER_SYNTAX` feeds a `&'static Sets` `OnceLock` (`highlight.rs:77-127`). Removing `USER_SYNTAX` requires changing `&'static SyntaxSet` references to `Arc<SyntaxSet>` — decide explicitly whether that extra churn is justified.

3. **Are `KITTY_KEYS` and the clipboard flags per-`App` settings or process-wide terminal facts?**
   Split them — they have different lifetimes and callers:
   - `HOSTED_CLIPBOARD` and `CLIPBOARD_OUT` (`crates/rcmd-tui/src/app/clipboard.rs:9-11`) **belong on `App`**. `App::set_host_clipboard(&mut self)` and `App::take_clipboard_out(&mut self)` are already `&mut App` methods (`clipboard.rs:156-170`), and `clipboard_set` is only called from `&mut self` methods on `App`. Moving them onto `App` is trivial and eliminates cross-test interference.
   - `KITTY_KEYS` (`crates/rcmd-tui/src/app/term.rs:8`) **should stay process-global**. There is one controlling terminal per process, and the panic hook in `crates/rcmd-tui/src/main.rs:88-92,118-127` calls `app::set_keyboard_protocol(false)` without access to `App`.

4. **Should these refactors go in a new `PLAN11` phase or `PLAN12`?**
   **`PLAN12` (after `PLAN11`).** `docs/PLAN11.md` still has ~43 open user-facing defects across D2 (remaining 4), D3 (9), D4 (11), D5 (7), and D6 (12), and D3 touches `ui/*.rs` heavily. Running Task 4 after D3 avoids merge churn across `ui/*.rs` (and `Looks` on `App` naturally helps with D3.8 if coordinated with it). The 5-site `clippy::unwrap_used` change and any `CODE-GUIDE.md` cleanup are small enough to ship anytime as non-version-bumping commits.

5. **Is any part of the playbook worth keeping that the review rejected?**
   Yes, one specific technical piece: **`clippy.toml` with `allow-unwrap-in-tests = true`**, which is required for `just lint` (`cargo clippy --workspace --all-targets -- -D warnings`) to pass once `clippy::unwrap_used` is enabled in `[workspace.lints.clippy]`.

---

## 4. Revised recommended order

1. **Drop both Task 3 and Task 5** — both are already done (`PLAN10` C6.2/C6.3 and C4).
2. **Optional quick hygiene (anytime, no version bump):** Enable `clippy::unwrap_used = "warn"` in root `Cargo.toml`, add `clippy.toml` with `allow-unwrap-in-tests = true`, and fix the **5** `unwrap()` sites (`users.rs` ×4 with `PoisonError::into_inner`, `rcmd-edit/src/lib.rs:1592`). Leave `expect_used` off.
3. **Docs cleanup (no version bump):** Either clearly mark `CODE-GUIDE.md`'s "Where it falls short" sections as the historical `v4.70.0` snapshot, or update *all* `PLAN10`-resolved bullets together rather than patching only quadratic marks.
4. **`PLAN12` (after `PLAN11` D3):** Narrowed **Task 4** — move `THEME`, `SPEC`, `SYNTAX_THEME`, `HIGHLIGHT`, `SI_UNITS`, `TIME_FORMATS`, `SHOW_WHITESPACE`, `MARGIN` (reconciling `TAB_SIZE` with `ed.prefs.tab_size`), `HOSTED_CLIPBOARD`, `CLIPBOARD_OUT`, and `rcmd-edit`'s `CHOSEN` onto `App` / `&Looks`; keep `KITTY_KEYS` process-global; verify with parallel `App::new_in` isolation tests.

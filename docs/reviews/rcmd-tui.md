# Code Review: `rcmd-tui`

**Crate:** `rcmd-tui`  
**Path:** [`crates/rcmd-tui`](file:///home/jarda/projects/rcmd/crates/rcmd-tui)  
**Version:** 4.62.0  
**Lines of Code:** ~31,730 lines of Rust across 29 files  
**Test Suite:** 109 unit tests  
**Primary Role:** Full-featured Midnight Commander replacement frontend built with Ratatui: orthodox dual-panel management, persistent PTY subshell, modal dialog system, built-in viewer/editor screens, git integration, theming, and MC configuration migration.

---

## 1. Executive Summary

`rcmd-tui` is an orthodox file manager TUI of significant breadth and fidelity. It faithfully reproduces Midnight Commander's UX, ergonomics, shortcuts, and quirks, while elevating them with modern terminal capabilities: 24-bit truecolor, Kitty keyboard protocol, bracketed paste, subshell prompt hooks, and native Git integration.

### Key Highlights
- **First-Class Subshell Integration:** The PTY implementation in [`subshell.rs`](file:///home/jarda/projects/rcmd/crates/rcmd-tui/src/subshell.rs) is an exemplary engineering achievement. It captures `pwd` via shell hooks on file descriptor 27 for Bash, Zsh, and Fish, with robust silence/pgrp fallbacks for Dash and Plain POSIX shells.
- **Rich Orthodox Feature Set:** Complete support for dual panes, custom column layouts, directory tree mode, quick view, info panel, disk usage (`ncdu` style), and flat view (Total Commander's Ctrl+B).
- **Migration & Interoperability:** Includes an automatic importer ([`mcimport.rs`](file:///home/jarda/projects/rcmd/crates/rcmd-tui/src/mcimport.rs)) that converts existing MC menus, extensions, skins, and keymaps into `rcmd`'s TOML format.
- **Git Awareness:** Native repository status detection via `git2`, indicating branch, dirty files, and staging status without spawning `git` subprocesses.

---

## 2. Architecture & Subsystem Decomposition

```
rcmd-tui
├── Entrypoint & Shell (main.rs, subshell.rs, remote.rs)
│   ├── main.rs: Terminal initialization, signal/mouse setup, remote dispatch
│   ├── subshell.rs: openpty, PTY loop, hook pipe (fd 27), DA1/DSR emulation
│   └── remote.rs: IPC socket handling for --remote CMD
├── Application State (app/)
│   ├── app/mod.rs (App struct: panels, screens, modal state, undo stack, event loop)
│   ├── app/panel.rs (panel operations, navigation, tag selection, directory reload)
│   ├── app/dialog.rs (modal dialogs: copy/move prompts, permissions, delete, find)
│   ├── app/editor.rs & app/viewer.rs (full-screen editor and hex/text viewer)
│   └── app/diffview.rs (visual two-way diff and merge)
├── Configuration & Theming
│   ├── config.rs & editorconfig.rs (TOML configuration, hierarchy, EditorConfig)
│   ├── keymap.rs (flexible keybindings with MC compatibility)
│   ├── theme.rs & mcimport.rs (theme definition and MC skin import)
│   └── keyring.rs (secure credential storage)
└── Rendering Pipeline (ui.rs)
    ├── Monolithic Ratatui drawing engine for all frames, dialogs, and keybars
    └── Formatters: human_size, format_time, permissions string, syntax highlighting
```

---

## 3. Deep-Dive Technical Analysis

### 3.1 Subshell Mechanics ([`subshell.rs`](file:///home/jarda/projects/rcmd/crates/rcmd-tui/src/subshell.rs))
- **PTY Handshake:** Implements clean PTY allocation via `libc::openpty` and manages terminal window sizing with `TIOCSWINSZ` ioctl.
- **Zero-Block Shell Startup:** Solves a notorious terminal integration bug: modern shells (such as `fish`) emit Device Attributes queries (`DA1` / `DSR`) and block waiting for replies during startup. When hidden, `rcmd-tui` answers these queries automatically via a lightweight terminal query emulator ([`subshell.rs:15-17`](file:///home/jarda/projects/rcmd/crates/rcmd-tui/src/subshell.rs#L15-L17)).
- **Dual-Mode Prompt Tracking:**
  1. *Hook Shells (Bash, Zsh, Fish):* Injects shell prompt precmd hooks writing `pwd` to dedicated file descriptor 27 (`CTL_FD`).
  2. *Plain Shells (Dash, Sh):* Inspects `/proc/<pid>/cwd` (or macOS `proc_pidinfo`), checks foreground process group (`TIOCGPGRP`), and monitors output quiescence.

### 3.2 Modal & Screen Stack Architecture
- The application coordinates a hierarchy of full-screen interfaces: `Panels` $\rightarrow$ `Screens` (Editor, Viewer, DiffView) $\rightarrow$ `Dialogs` (Modals, Overwrite prompt) $\rightarrow$ `Popups` (History, Completion).
- State transitions are tracked cleanly, allowing users to switch screens with `Alt+\`` or temporarily toggle to the subshell with `Ctrl+O`.

---

## 4. Identified Issues & Actionable Technical Debt

### Issue 1 (High): Lack of Custom Panic Hook Leaving Terminal in Broken Raw State
- **Location:** [`crates/rcmd-tui/src/main.rs:93-119`](file:///home/jarda/projects/rcmd/crates/rcmd-tui/src/main.rs#L93-L119)
- **Problem:**
  `main.rs` initializes the terminal into raw mode with alternate screen and mouse tracking:
  ```rust
  let mut terminal = ratatui::init();
  app::set_mouse_capture(true);
  app::set_bracketed_paste(true);
  let result = run(args, cfg, warnings, &mut terminal);
  ...
  ratatui::restore();
  ```
  If any panic occurs within `run()` (for instance, an unexpected unwrap in Ratatui layout arithmetic, an out-of-bounds slice in custom formatting, or an unexpected channel panic), the unwind aborts execution without reaching `ratatui::restore()`.
  The user is dumped back into their shell with raw mode still enabled: keyboard input does not echo, the cursor is invisible, mouse clicks spew escape sequences into the prompt, and the terminal must be manually recovered using `reset` or `stty sane`.
- **Remedy:**
  Install a panic hook at startup before entering raw mode:
  ```rust
  let original_hook = std::panic::take_hook();
  std::panic::set_hook(Box::new(move |panic_info| {
      let _ = crossterm::terminal::disable_raw_mode();
      let _ = crossterm::execute!(
          std::io::stderr(),
          crossterm::terminal::LeaveAlternateScreen,
          crossterm::event::DisableMouseCapture,
          crossterm::cursor::Show
      );
      original_hook(panic_info);
  }));
  ```

---

### Issue 2 (High): Monolithic Code Complexity in `ui.rs` and `app/mod.rs`
- **Location:** [`crates/rcmd-tui/src/ui.rs`](file:///home/jarda/projects/rcmd/crates/rcmd-tui/src/ui.rs) (6,184 LOC), [`crates/rcmd-tui/src/app/mod.rs`](file:///home/jarda/projects/rcmd/crates/rcmd-tui/src/app/mod.rs) (6,928 LOC)
- **Problem:**
  1. **Extreme File Size:** `ui.rs` and `app/mod.rs` combine for over 13,000 lines of code. `ui.rs` contains layout functions, color calculations, widget definitions for 20+ different dialogs, and low-level C FFI calls.
  2. **Bloated `App` Struct:** [`struct App`](file:///home/jarda/projects/rcmd/crates/rcmd-tui/src/app/mod.rs#L3446) has more than 50 public fields. Every subsystem directly mutates fields on `App`, violating encapsulation and making state transitions hard to audit.
  3. **High Compilation Overhead:** Any minor tweak to a dialog layout invalidates the entire 6,000-line module, triggering long incremental compilation times.
- **Remedy:**
  1. Decompose `ui.rs` into a dedicated `ui/` directory:
     - `ui/dialogs/` (separate files for `find.rs`, `permissions.rs`, `copy.rs`, `menu.rs`)
     - `ui/panels.rs` (panel rendering)
     - `ui/theme.rs` (color definitions and style mapping)
  2. Refactor `App` fields into domain sub-structs:
     - `app.panels: PanelManager`
     - `app.dialogs: DialogManager`
     - `app.jobs: JobManager`

---

### Issue 3 (Medium): Global Static State in `ui.rs`
- **Location:** [`crates/rcmd-tui/src/ui.rs:220-347, 1907-2394`](file:///home/jarda/projects/rcmd/crates/rcmd-tui/src/ui.rs#L220-L347)
- **Problem:**
  `ui.rs` defines eight global mutable statics:
  ```rust
  static HIGHLIGHT: RwLock<Vec<Rule>> = ...;
  static THEME: RwLock<Option<Theme>> = ...;
  static SPEC: RwLock<Option<String>> = ...;
  static SI_UNITS: AtomicBool = ...;
  static TIME_FORMATS: RwLock<Option<(String, String)>> = ...;
  static TAB_SIZE: AtomicUsize = ...;
  static SHOW_WHITESPACE: AtomicBool = ...;
  static MARGIN: AtomicUsize = ...;
  ```
  Every frame read-locks these structures.
  - **Thread-Safety & Testing:** Unit tests executing in parallel across the workspace mutate these shared globals, causing intermittent test race conditions.
  - **Library Embeddability:** Prevents running multiple independent instances or preview windows with distinct themes within the same process.
- **Remedy:**
  Consolidate styling into a `ThemeContext` or `UiContext` passed by reference to `draw()`:
  ```rust
  pub fn draw(frame: &mut Frame, app: &mut App, theme: &Theme, cfg: &Config)
  ```

---

### Issue 4 (Medium): Synchronous NSS User/Group Lookups on UI Thread
- **Location:** [`crates/rcmd-tui/src/ui.rs:1978-2005`](file:///home/jarda/projects/rcmd/crates/rcmd-tui/src/ui.rs#L1978-L2005)
- **Problem:**
  `all_users()` and `all_groups()` invoke `libc::setpwent()`, `libc::getpwent()`, and `libc::endpwent()` directly on the render thread to populate the Chown dialog. In enterprise environments where user authentication queries LDAP, Active Directory, or FreeIPA over the network, iterating through `getpwent()` blocks the UI thread, causing perceptible interface freezing.
- **Remedy:**
  Fetch user and group lists on a background worker thread or lazily cache the NSS database in `rcmd_core::users`.

---

## 5. Summary Scorecard

| Category | Rating | Notes |
| :--- | :---: | :--- |
| **UX & Orthodox Fidelity** | **10 / 10** | Unmatched Midnight Commander fidelity; keyboard-first ergonomics. |
| **Terminal & PTY Integration** | **9.5 / 10** | Exceptional subshell implementation with prompt hooks and DA1 emulation. |
| **Architecture & Structure** | **7.5 / 10** | Excessive monolithic file sizes (`ui.rs` and `app/mod.rs`); massive `App` struct. |
| **Resilience & Safety** | **8.0 / 10** | Stable runtime, but missing a panic hook to restore raw mode on abort. |
| **Test Quality** | **8.5 / 10** | 109 focused unit tests; high coverage of macro expansion and keymaps. |
| **Overall Grade** | **B+** | Phenomenal end-user tool; refactoring giant files will cement long-term health. |

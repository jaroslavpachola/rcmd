# Code Review: `rcmd-egui`

**Crate:** `rcmd-egui`  
**Path:** [`crates/rcmd-egui`](file:///home/jarda/projects/rcmd/crates/rcmd-egui)  
**Version:** 4.62.0  
**Lines of Code:** ~3,812 lines of Rust across 11 files  
**Test Suite:** 39 unit tests  
**Primary Role:** Graphical frontend for `rcmd` built on `eframe` (egui + Glow backend): maps Ratatui buffer cells into egui drawing primitives, provides an embedded `vt100` terminal pane for the PTY subshell, supports desktop drag-and-drop, image previewing, and native font management via `fontdb`.

---

## 1. Executive Summary

`rcmd-egui` is an elegantly engineered graphical wrapper around the orthodox terminal engine. Rather than rewriting the entire application in GUI widgets, it acts as a native window host for Ratatui's cell grid, creating a seamless bridge between terminal speed and modern desktop conveniences.

### Key Highlights
- **100% Safe Rust:** Contains zero `unsafe` blocks.
- **Architectural Reuse:** Fully shares state, configuration, and panels with `rcmd-tui` and `rcmd-core` through clean trait implementations.
- **Pixel-Accurate Monospace Grid:** Avoids text run drift by calculating individual character origins while leveraging egui's galley cache for high performance ([`grid.rs:10-16`](file:///home/jarda/projects/rcmd/crates/rcmd-egui/src/grid.rs#L10-L16)).
- **Rich Desktop Enhancements:**
  - Real image rendering in Quick View and Viewer screens using `egui_extras` and `image` decoders.
  - Drag-and-drop file ingestion directly into active panels.
  - Native clipboard sharing and right-click context menus.
  - Dynamic font picker with system font discovery via `fontdb`.

---

## 2. Architecture & Design

```
rcmd-egui
├── Entry & Application Lifecycle (main.rs, gui.rs)
│   ├── main.rs: eframe::NativeOptions, argument parsing, screenshot harness
│   └── gui.rs: eframe::App loop, frame dispatch, image overlay, context menus
├── Ratatui Canvas Integration
│   ├── grid.rs: EguiBackend implementation of ratatui::backend::Backend
│   └── keys.rs: Translates egui Keyboard/Pointer events to crossterm::event::KeyEvent
├── Subshell & Execution
│   ├── term.rs: vt100 ANSI terminal emulator for the embedded Ctrl+O pane
│   └── exec.rs: GUI command execution fallback
└── Desktop Customization
    ├── font.rs & dialog.rs: fontdb loading and Font Selection dialog
    ├── select.rs: Mouse selection engine across panels and terminal
    ├── settings.rs: TOML window geometry and font state persistence
    └── menu.rs: Native egui top-level menu bar
```

---

## 3. Deep-Dive Technical Analysis

### 3.1 Ratatui-to-Egui Grid Translation ([`grid.rs`](file:///home/jarda/projects/rcmd/crates/rcmd-egui/src/grid.rs))
- **The Drift Problem:** Monospace text laid out in continuous runs often experiences fractional sub-pixel rounding errors across wide columns, misaligning orthodox box-drawing frames (`│`, `┌`, `─`).
- **The Solution:** `rcmd-egui` calculates cell boundaries explicitly (`cell_rect(x, y)`), drawing contiguous background runs in single rectangles and placing glyphs at discrete cell origins.

### 3.2 Image Rendering in Viewer
- Unlike a standard terminal that relies on Sixel, Kitty, or iTerm graphics protocols, `rcmd-egui` intercepts image viewing in [`gui.rs:290-304`](file:///home/jarda/projects/rcmd/crates/rcmd-egui/src/gui.rs#L290-L304), querying `app.image_on_screen()` and painting high-resolution textures directly over the cell grid with aspect ratio preservation.

---

## 4. Identified Issues & Actionable Technical Debt

### Issue 1 (High): Embedded Terminal Pane Has Zero Scrollback
- **Location:** [`crates/rcmd-egui/src/term.rs:67`](file:///home/jarda/projects/rcmd/crates/rcmd-egui/src/term.rs#L67)
- **Problem:**
  The `vt100` terminal emulator is initialized with zero scrollback lines:
  ```rust
  pub fn new(cols: u16, rows: u16) -> Self {
      Self {
          parser: vt100::Parser::new(rows, cols, 0), // 0 scrollback!
          session: None,
          size: (cols, rows),
          fed_command: false,
          moving: false,
      }
  }
  ```
  When the user runs commands in the Ctrl+O subshell (e.g. `git log`, `cargo check`, `find`), any output that scrolls past the current viewport height is permanently discarded. There is no scroll history, no scrollbar, and no way to inspect past lines.
- **Remedy:**
  1. Allocate scrollback lines in `vt100::Parser`:
     ```rust
     parser: vt100::Parser::new(rows, cols, 2000), // e.g. 2,000 lines
     ```
  2. Maintain a scroll offset in `TerminalPane` and bind Mouse Wheel / Shift+PgUp / Shift+PgDn to view historical lines:
     ```rust
     let screen = self.parser.screen(); // vt100 provides access to scrollback lines
     ```

---

### Issue 2 (Medium): High Allocation and Redundant Clones in Cell Rendering Loop
- **Location:** [`crates/rcmd-egui/src/grid.rs:209-220`](file:///home/jarda/projects/rcmd/crates/rcmd-egui/src/grid.rs#L209-L220)
- **Problem:**
  Inside the character rendering loop:
  ```rust
  painter.text(rect.left_top(), Align2::LEFT_TOP, symbol, font.clone(), fg);
  if cell.modifier.contains(Modifier::BOLD) {
      painter.text(
          rect.left_top() + Vec2::new(0.6, 0.0),
          Align2::LEFT_TOP,
          symbol,
          font.clone(), // Cloned again!
          fg,
      );
  }
  ```
  For a typical 160x50 terminal window (8,000 cells), `font.clone()` is called thousands of times per frame. `FontId` contains an enum with an internal `Arc` for custom family names.
- **Remedy:**
  Pass `font` by reference if supported by the painter API, or clone once per frame before entering the cell iteration.

---

### Issue 3 (Low): Artificial Font Boldness Overstrike
- **Location:** [`crates/rcmd-egui/src/grid.rs:214-220`](file:///home/jarda/projects/rcmd/crates/rcmd-egui/src/grid.rs#L214-L220)
- **Problem:**
  Bold text is synthesized by redrawing the regular font glyph offset by `+0.6` pixels to the right. While this simulates bold on bitmap/monolithic faces, modern fonts loaded via `fontdb` often provide authentic bold weights that look crisper on high-DPI displays.
- **Remedy:**
  When bold fonts are available in `fontdb`, register a distinct `FontId` for the bold variant and use it directly instead of overstriking.

---

## 5. Summary Scorecard

| Category | Rating | Notes |
| :--- | :---: | :--- |
| **Architecture & Concept** | **9.5 / 10** | Brilliant backend translation; maximum reuse of core logic. |
| **Desktop Integration** | **9.0 / 10** | High-quality image preview, clipboard integration, and drag-and-drop. |
| **Terminal Subshell Pane** | **7.5 / 10** | Functional vt100 emulation, but crippled by zero scrollback. |
| **Rendering Efficiency** | **8.5 / 10** | Accurate monospace grid alignment; minor per-cell font cloning overhead. |
| **Test Quality** | **8.5 / 10** | 39 tests covering key translation, grid sizing, and menu layout. |
| **Overall Grade** | **B+** | Outstanding concept and execution; needs scrollback in the subshell pane. |

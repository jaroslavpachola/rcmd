# Code Review: `rcmd-edit` (`rcmd-tui-edit`)

**Crate:** `rcmd-tui-edit` (imported as `rcmd_edit`)  
**Path:** [`crates/rcmd-edit`](file:///home/jarda/projects/rcmd/crates/rcmd-edit)  
**Version:** 4.62.0  
**Lines of Code:** ~2,225 lines of Rust across 2 files (`src/lib.rs`, `src/highlight.rs`)  
**Test Suite:** 34 unit tests  
**Primary Role:** Headless text editor core: rope-backed text buffer, cursor/selection positioning, multi-step undo/redo, regex search, syntax highlighting via `syntect`, atomic persistence, and character encoding detection.

---

## 1. Executive Summary

`rcmd-edit` is a compact, focused, and cleanly designed text editing library. It intentionally foregoes complex IDE features (LSP, multi-cursor, AST parsing) in favor of the fast, robust single-file editing required by an orthodox file manager.

### Key Highlights
- **100% Safe Rust:** Contains zero `unsafe` blocks.
- **Rope-Based Architecture:** Leverages the `ropey` crate to handle large files ($O(\log N)$ inserts, deletes, and splits).
- **Accurate Unicode Grapheme Segmentation:** Employs `unicode_segmentation` and `unicode_width` to ensure cursor movement properly respects emoji, combining characters, and variable cell widths.
- **Incremental Syntax Highlighting:** Employs a 32-line checkpoint caching strategy ([`highlight.rs:15`](file:///home/jarda/projects/rcmd/crates/rcmd-edit/src/highlight.rs#L15)), ensuring that keystrokes and scrolling never re-parse files from line 0.
- **Encoding & Line Ending Fidelity:** Accurately preserves CRLF vs. LF line endings and seamlessly supports legacy codepages via `encoding_rs`.

---

## 2. Architecture & Design

```
rcmd-edit
├── Editor (lib.rs)
│   ├── Buffer Storage: ropey::Rope + saved Rope snapshot (for gutter diff)
│   ├── Navigation & Bounds: Pos { line, col }, desired_col, grapheme_left/right
│   ├── Selection Model: anchor: Option<Pos>, sticky (F3 marking)
│   ├── History: undo: Vec<EditGroup>, redo: Vec<EditGroup>
│   ├── Formatting: Prefs (tab_size, fill_tabs, auto_indent, trim_trailing)
│   └── Persistence: Atomic save via tempfile rename, backup files (~)
└── Syntax Highlighting (highlight.rs, optional feature "syntax")
    ├── syntect integration with lazy-loaded default & custom syntaxes
    ├── Checkpoint cache: states: Vec<(ParseState, HighlightState)> every 32 lines
    └── Safety bounds: MAX_BYTES (2 MB) and MAX_LINE_CHARS (2,000)
```

---

## 3. Deep-Dive Technical Analysis

### 3.1 Buffer Management & Undo/Redo Engine
- Changes are tracked atomically in [`EditGroup`](file:///home/jarda/projects/rcmd/crates/rcmd-edit/src/lib.rs#L173), bundling contiguous typing, backspacing, deletion, or batch operations into identifiable revisions.
- Keeps a clone of the original `Rope` ([`saved: Rope`](file:///home/jarda/projects/rcmd/crates/rcmd-edit/src/lib.rs#L186)). Because `ropey::Rope` uses immutable data structures with copy-on-write chunk sharing, cloning the entire document takes $O(1)$ time and near-zero memory until modifications diverge.
- Gutter diffing leverages `saved` to instantly highlight inserted, modified, or deleted lines without external processes.

### 3.2 Cursor Movement & Screen Columns
- Handles tabs, double-width CJK characters, and zero-width combining marks through [`cell_width`](file:///home/jarda/projects/rcmd/crates/rcmd-edit/src/lib.rs#L121), [`screen_col`](file:///home/jarda/projects/rcmd/crates/rcmd-edit/src/lib.rs#L109), and [`col_at_screen`](file:///home/jarda/projects/rcmd/crates/rcmd-edit/src/lib.rs#L130).
- Navigating left and right uses [`grapheme_left`](file:///home/jarda/projects/rcmd/crates/rcmd-edit/src/lib.rs#L612) and [`grapheme_right`](file:///home/jarda/projects/rcmd/crates/rcmd-edit/src/lib.rs#L624), correctly jumping over multibyte grapheme clusters rather than getting stuck inside surrogate pairs or modifier sequences.

### 3.3 Syntax Highlighting & Performance Defense
- In [`highlight.rs`](file:///home/jarda/projects/rcmd/crates/rcmd-edit/src/highlight.rs), `CHECKPOINT = 32` allows `Highlighter::range_spans` to resume from the closest checkpoint preceding the viewport.
- Guardrails prevent UI freeze: files $> 2 \text{ MB}$ or lines $> 2,000$ characters bypass syntect completely to avoid regex backtracking penalties (ReDoS).

---

## 4. Identified Issues & Actionable Technical Debt

### Issue 1 (High): Insecure Temp File Creation and Missing `fsync` in `save()`
- **Location:** [`crates/rcmd-edit/src/lib.rs:286-340`](file:///home/jarda/projects/rcmd/crates/rcmd-edit/src/lib.rs#L286-L340)
- **Problem:**
  1. **Predictable Temporary Name:**
     ```rust
     let tmp = dir.join(format!(".{name}.rcmd-{}", std::process::id()));
     ...
     let mut out = io::BufWriter::new(std::fs::File::create(&tmp)?);
     ```
     `File::create` opens with `O_WRONLY | O_CREAT | O_TRUNC`. If a symlink exists at `.filename.rcmd-<pid>` (for instance, placed maliciously in a shared directory or `/tmp`), `create` will follow the symlink and overwrite an unintended file.
  2. **Missing `fsync` Before Rename:**
     `out.flush()?` pushes bytes from userspace to the operating system's page cache. It does NOT invoke `fsync` / `sync_all()`. On modern filesystems (ext4 with delayed allocation, XFS), an uncommitted file renamed over the original target can be truncated to 0 bytes if a crash, kernel panic, or sudden power outage occurs immediately after saving.
- **Remedy:**
  1. Use atomic, exclusive creation:
     ```rust
     let file = std::fs::OpenOptions::new()
         .write(true)
         .create_new(true) // O_CREAT | O_EXCL
         .open(&tmp)?;
     ```
     Or utilize `tempfile::NamedTempFile::new_in(dir)`.
  2. Explicitly sync metadata and data before rename:
     ```rust
     out.flush()?;
     out.get_ref().sync_all()?; // Guarantees bytes are durable on disk
     std::fs::rename(&tmp, &target)?;
     ```

---

### Issue 2 (Medium): Heap Allocation on Every Keystroke During Grapheme Navigation
- **Location:** [`crates/rcmd-edit/src/lib.rs:493-503`](file:///home/jarda/projects/rcmd/crates/rcmd-edit/src/lib.rs#L493-L503), [`crates/rcmd-edit/src/lib.rs:612-632`](file:///home/jarda/projects/rcmd/crates/rcmd-edit/src/lib.rs#L612-L632)
- **Problem:**
  `Editor::line` extracts a line from the rope and creates an owned `String`:
  ```rust
  pub fn line(&self, idx: usize) -> String {
      let slice = self.rope.line(idx);
      let mut s = slice.to_string(); // Heap allocation!
      ...
  }
  ```
  `grapheme_left` and `grapheme_right` call `self.line(line)` every single time the user presses Left or Right Arrow:
  ```rust
  fn grapheme_left(&self, line: usize, col: usize) -> usize {
      let text = self.line(line); // Allocates a String every cursor step!
      ...
  }
  ```
  Similarly, `guess_indent` calls `self.line(line)` up to 5,000 times on file open, creating 5,000 transient string allocations.
- **Remedy:**
  Operate directly on `ropey::RopeSlice` or borrow when contiguous:
  ```rust
  pub fn with_line<R>(&self, idx: usize, f: impl FnOnce(&str) -> R) -> R {
      if idx >= self.rope.len_lines() {
          return f("");
      }
      let slice = self.rope.line(idx);
      if let Some(s) = slice.as_str() {
          let s = s.strip_suffix('\n').unwrap_or(s);
          f(s)
      } else {
          let mut s = slice.to_string();
          if s.ends_with('\n') { s.pop(); }
          f(&s)
      }
  }
  ```
  Since typical source lines fit inside a single rope node (usually 512–1024 bytes), `slice.as_str()` returns `Some(&str)` with zero allocations.

---

### Issue 3 (Medium): Hardcoded Syntax Theme Uncoupled from UI Theme
- **Location:** [`crates/rcmd-edit/src/highlight.rs:68-72`](file:///home/jarda/projects/rcmd/crates/rcmd-edit/src/highlight.rs#L68-L72)
- **Problem:**
  ```rust
  fn theme() -> &'static Theme {
      static TS: OnceLock<ThemeSet> = OnceLock::new();
      let themes = TS.get_or_init(ThemeSet::load_defaults);
      &themes.themes["base16-eighties.dark"]
  }
  ```
  The syntect theme is permanently fixed to `"base16-eighties.dark"`. When running in black-and-white mode (`-S bw`) or with light themes in the TUI/GUI, syntax highlighting emits dark-theme RGB colors, resulting in severe contrast and legibility issues.
- **Remedy:**
  Expose a method to set or select the active syntax theme (e.g. `set_syntax_theme("base16-ocean.light")` or automatic matching based on terminal/GUI background luminance).

---

### Issue 4 (Low): Global State for User Syntax Directory
- **Location:** [`crates/rcmd-edit/src/highlight.rs:23-33`](file:///home/jarda/projects/rcmd/crates/rcmd-edit/src/highlight.rs#L23-L33)
- **Problem:**
  Uses a `static RwLock<Option<PathBuf>>` to record custom syntax locations. While workable for a CLI tool, this creates hidden shared state across instances if `rcmd-edit` is used as an embedded library.
- **Remedy:**
  Pass syntax configuration as a parameter when creating `Highlighter` instances or embed it into an `EditorEnvironment` context.

---

## 5. Summary Scorecard

| Category | Rating | Notes |
| :--- | :---: | :--- |
| **Architecture & Simplicity** | **9.5 / 10** | Clean, focused text-editing engine without bloat. |
| **Correctness & Unicode** | **9.5 / 10** | Precise grapheme and cell width calculation; CRLF handling. |
| **Memory & Allocations** | **8.0 / 10** | Good rope usage; needs zero-allocation line slicing for cursor steps. |
| **Safety & Durability** | **8.5 / 10** | 100% safe Rust, but `save()` needs `fsync` and `O_EXCL` temp file creation. |
| **Test Quality** | **9.0 / 10** | Strong unit tests for movement, undo/redo, and CRLF edge cases. |
| **Overall Grade** | **A-** | High-quality implementation with straightforward fixes for durability and performance. |

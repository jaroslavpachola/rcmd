# Repository Code Review Index

**Repository:** `rcmd` (Orthodox dual-pane file manager in Rust)  
**Date of Audit:** September 2026  
**Audited Baseline:** Version 4.62.0  
**Overall Workspace Health:** **A-** (Exceptional engineering, systems-level rigor, high test coverage, with clear refactoring and durability opportunities).

---

## 1. Executive Summary Across Crates

The `rcmd` repository comprises four distinct crates in a Cargo workspace:

| Crate | Path | LOC | Tests | Unsafe Blocks | Review Document | Grade |
| :--- | :--- | :---: | :---: | :---: | :--- | :---: |
| [`rcmd-core`](file:///home/jarda/projects/rcmd/crates/rcmd-core) | `crates/rcmd-core` | ~27,057 | 369 | POSIX only (17) | [rcmd-core.md](file:///home/jarda/projects/rcmd/docs/reviews/rcmd-core.md) | **A** |
| [`rcmd-edit`](file:///home/jarda/projects/rcmd/crates/rcmd-edit) | `crates/rcmd-edit` | ~2,225 | 34 | 0 | [rcmd-edit.md](file:///home/jarda/projects/rcmd/docs/reviews/rcmd-edit.md) | **A-** |
| [`rcmd-tui`](file:///home/jarda/projects/rcmd/crates/rcmd-tui) | `crates/rcmd-tui` | ~31,730 | 109 | POSIX PTY (18) | [rcmd-tui.md](file:///home/jarda/projects/rcmd/docs/reviews/rcmd-tui.md) | **B+** |
| [`rcmd-egui`](file:///home/jarda/projects/rcmd/crates/rcmd-egui) | `crates/rcmd-egui` | ~3,812 | 39 | 0 | [rcmd-egui.md](file:///home/jarda/projects/rcmd/docs/reviews/rcmd-egui.md) | **B+** |
| **Total** | | **~64,824** | **551** | **35** | | |

---

## 2. Key Findings Summary by Priority

### High Priority
1. **Leaked Worker Threads on Dropped Handles (`rcmd-core`):**  
   Neither `JobHandle` nor `FindHandle` implement `Drop`. Dropping the UI handle does not set `cancel.store(true)`, and worker loops discard `tx.send(...)` errors via `let _ = ...`, allowing background operations to continue consuming CPU and I/O.
2. **Terminal Raw Mode Left Active on Panic (`rcmd-tui`):**  
   Missing custom `std::panic::set_hook`. Any unexpected panic leaves the user's terminal in an unreadable, non-echoing raw state with mouse escape sequences active.
3. **Insecure Tempfile & Missing `fsync` on Atomic Save (`rcmd-edit`):**  
   Predictable `.file.rcmd-<pid>` temp file paths without `O_EXCL` invite symlink hijacking in shared directories. Lack of `fsync` before rename risks 0-length files upon system crash.
4. **Zero Scrollback in GUI Subshell Pane (`rcmd-egui`):**  
   The `vt100` parser is initialized with 0 scrollback lines, permanently discarding any command output that exceeds screen height.

### Medium Priority
1. **Massive Monolithic Files (`rcmd-tui`):**  
   `ui.rs` (6,184 LOC) and `app/mod.rs` (6,928 LOC) create significant cognitive load, high coupling, and long incremental compile times.
2. **$O(N \log N)$ Heap Allocations in Panel Sorting (`rcmd-core`):**  
   Sorting by extension or owner re-allocates `String` on every comparison inside `decorated.sort_by`.
3. **Sequential Symlink Round-Trip Amplification (`rcmd-core`):**  
   `SftpFs::read_dir` performs synchronous `readlink` + `stat` for each symlink, slowing down directory listings on high-latency SSH connections.
4. **Hardcoded Syntax Theme (`rcmd-edit`):**  
   Syntax highlighting is permanently set to `"base16-eighties.dark"`, causing poor contrast when using light or monochrome UI themes.

---

## 3. Individual Crate Reviews

- [Read the `rcmd-core` Code Review](file:///home/jarda/projects/rcmd/docs/reviews/rcmd-core.md)
- [Read the `rcmd-edit` Code Review](file:///home/jarda/projects/rcmd/docs/reviews/rcmd-edit.md)
- [Read the `rcmd-tui` Code Review](file:///home/jarda/projects/rcmd/docs/reviews/rcmd-tui.md)
- [Read the `rcmd-egui` Code Review](file:///home/jarda/projects/rcmd/docs/reviews/rcmd-egui.md)

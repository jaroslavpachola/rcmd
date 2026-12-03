# Code Review: `rcmd-core` (`rcmd-tui-core`)

**Crate:** `rcmd-tui-core` (imported as `rcmd_core`)  
**Path:** [`crates/rcmd-core`](file:///home/jarda/projects/rcmd/crates/rcmd-core)  
**Version:** 4.62.0  
**Lines of Code:** ~27,057 lines of Rust across 39 files  
**Test Suite:** 369 unit tests  
**Primary Role:** Headless, TUI-free orthodox file manager engine: Virtual File System (VFS), long-running file operations (`fsops`), archive manipulation, remote protocols (SFTP, FTP, FISH), directory diff/patch/compare, file search, duplicate detection, trashcan, and CLI calculator.

---

## 1. Executive Summary

`rcmd-core` serves as the foundational operating engine of `rcmd`. It exhibits an exceptionally high degree of systems-programming craftsmanship, with deliberate adherence to unix semantics, performance-conscious I/O patterns, and zero dependencies on terminal or UI libraries.

### Key Highlights
- **Strict Separation of Concerns:** Complete decoupling from Ratatui and terminal state. Communication with frontends occurs strictly via data structures and thread-safe channels (`mpsc::channel`).
- **No Heavy Async Runtime:** Opts for standard OS threads (`std::thread`) and blocking I/O instead of `tokio` or `async-std`. This drastically simplifies debugging, stack traces, and deterministic lifecycle control.
- **Advanced Linux I/O Optimization:** Implements copy-on-write reflinks (`FICLONE` ioctl), sparse-file preservation using `lseek` (`SEEK_DATA` / `SEEK_HOLE`), extended attributes (`xattr`), file flags (`chattr`/`lsattr`), and defensive FIFO/device open guards (`O_NONBLOCK` validation).
- **Linear-Time Archive Operations:** Employs single-pass central directory parsing and `pread` for zip archives, streaming extraction for deb/rpm/cpio/tar, and bulk prefetching for external tool archives (7z, rar).
- **Resilient Remote Connections:** SFTP and FISH clients feature automatic redial upon socket drop (`Redial`), keepalive pings, and socket-pair forwarding for OpenSSH `ProxyJump` and `ProxyCommand`.

---

## 2. Architecture & Subsystem Decomposition

```
rcmd-core
├── VFS Abstraction (vfs.rs, entry.rs)
│   ├── FsProvider (read, stat, readdir, prefetch, read_order)
│   ├── FsWrite (mkdir, remove, rename, open_write, set_mode, set_owner)
│   └── RemoteFs (prefix, realpath)
├── Local & Remote Backends
│   ├── LocalFs (POSIX syscalls, CoW, sparse files, xattr)
│   ├── SftpFs (ssh2, Redial, Ask trait, ProxyJump / ProxyCommand)
│   ├── FtpFs (RFC 959, MLSD/LIST parser, control connection pool)
│   └── FishFs (FISH protocol over SSH channel)
├── Archive VFS (archive.rs, ar.rs, cpio.rs, iso.rs, rpm.rs, mail.rs)
│   └── Multi-format streaming/seeking container with nested archive support
├── Operations & Background Jobs
│   ├── fsops.rs (JobEvent/Reply state machine, overwrite policies, undo tracking)
│   ├── find.rs (parallel directory walker via jwalk, content regex, archive search)
│   └── dupes.rs (staged size -> head-hash -> full-hash duplicate finder)
└── Utilities & Domain Logic
    ├── diff.rs & patch.rs (unified diff engine, hunk application)
    ├── trashcan.rs (FreeDesktop trash spec implementation)
    ├── tree.rs & mounts.rs (directory tree cache, statvfs /proc/mounts)
    └── calc.rs (recursive-descent CLI calculator)
```

---

## 3. Deep-Dive Code Quality & Architectural Analysis

### 3.1 Filesystem Operations Engine ([`fsops.rs`](file:///home/jarda/projects/rcmd/crates/rcmd-core/src/fsops.rs))

`fsops.rs` (5,932 LOC, of which >2,400 LOC are unit tests) is the core execution engine for user-initiated file manipulation.

#### Strengths
1. **Interactive State Machine:** The worker thread runs in the background and sends [`JobEvent`](file:///home/jarda/projects/rcmd/crates/rcmd-core/src/fsops.rs#L25) messages (`AskOverwrite`, `AskError`, `Progress`, `Total`, `Moved`, `Trashed`, `Done`). When human intervention is required, the worker blocks on a dedicated `mpsc::Receiver<Reply>`, yielding control back to the UI modal dialog.
2. **Comprehensive Conflict Resolution:** Fully supports orthodox file manager options: `Overwrite`, `OverwriteAll`, `UpdateAll` (newer timestamp), `SizeDiffersAll`, `Append`, `Reget` (resuming partial transfer via `open_read_at`), `Skip`, `SkipAll`, and `Retry`.
3. **Hardlink Inode Deduplication:** Tracks visited device and inode pairs (`(u64, u64)`) during recursive directory copies. If two files in the source tree share an inode, the second file is created as a hardlink at the destination rather than copied again.
4. **Copy-on-Write & Sparse File Awareness:**
   - Attempts `libc::ioctl(to, FICLONE, from)` ([`fsops.rs:2257`](file:///home/jarda/projects/rcmd/crates/rcmd-core/src/fsops.rs#L2257)) for instantaneous Btrfs/XFS/ZFS reflinking.
   - Falls back to `lseek(fd, pos, libc::SEEK_DATA)` and `SEEK_HOLE` ([`fsops.rs:2310-2321`](file:///home/jarda/projects/rcmd/crates/rcmd-core/src/fsops.rs#L2310-L2321)) to skip data holes during large sparse file transfers.

---

### 3.2 VFS & Archive Architecture ([`vfs.rs`](file:///home/jarda/projects/rcmd/crates/rcmd-core/src/vfs.rs), [`archive.rs`](file:///home/jarda/projects/rcmd/crates/rcmd-core/src/archive.rs))

#### Strengths
1. **Defensive File Opening:** In [`open_regular`](file:///home/jarda/projects/rcmd/crates/rcmd-core/src/vfs.rs#L148-L167), files are inspected before open, opened with `libc::O_NONBLOCK`, and re-verified via `file.metadata()?.is_file()`. This cleanly avoids hangs on FIFOs or named pipes and prevents device side effects (such as rewinding magnetic tapes).
2. **Linear Time Archive Indexing:** Formats like `.zip` are indexed once into a flat hash map (`HashMap<PathBuf, Vec<Entry>>`), with slot indexes (`slots: HashMap<PathBuf, usize>`). Extracting 40,000 files avoids $O(N^2)$ directory searches.
3. **Nested Archives & Deep Traversal:** Allows archives within archives (or archives on remote SFTP hosts) by downloading to a managed temporary file and stacking provider contexts.

---

### 3.3 Remote Network Protocols ([`sftp.rs`](file:///home/jarda/projects/rcmd/crates/rcmd-core/src/sftp.rs), [`ftp.rs`](file:///home/jarda/projects/rcmd/crates/rcmd-core/src/ftp.rs))

#### Strengths
1. **Self-Healing Connections:** Both `SftpFs` and `FishFs` utilize a [`Redial`](file:///home/jarda/projects/rcmd/crates/rcmd-core/src/sftp.rs#L890-L920) struct that automatically reconnects and replays authentication if the underlying TCP socket resets or drops due to laptop sleep or network timeout.
2. **Process Sandboxing for Bastion Proxies:** When running `ProxyCommand` or `ProxyJump`, `rcmd-core` creates a unix socket pair, wires standard I/O, and calls `libc::setsid()` in `pre_exec` ([`sftp.rs:266-271`](file:///home/jarda/projects/rcmd/crates/rcmd-core/src/sftp.rs#L266-L271)), preventing SSH subprocesses from taking over the terminal or reading keys.
3. **Netrc Integration:** `ftp.rs` gracefully inspects `~/.netrc` for stored credentials.

---

## 4. Safety & Unsafe Code Audit

All `unsafe` blocks in `rcmd-core` are confined to direct POSIX syscalls where standard library APIs are absent or insufficient:
- `attrs.rs`: `FS_IOC_GETFLAGS` / `FS_IOC_SETFLAGS` ioctls; `llistxattr`, `lgetxattr`, `lsetxattr`.
- `fsops.rs`: `FICLONE` ioctl; `lseek(SEEK_DATA/SEEK_HOLE)`; `fchown`; `statvfs`.
- `users.rs`: Reentrant NSS user and group lookups via `libc::getpwuid_r` and `libc::getgrgid_r`.
- `mounts.rs`: `statvfs` on mount points.

**Soundness Evaluation:**
- Buffers passed to `libc::llistxattr` and `getpwuid_r` are properly allocated and checked against return lengths.
- Pointer alignments and null checks are respected.
- Zero-initialized structs (`libc::statvfs`, `libc::tm`) use `std::mem::zeroed()`.

---

## 5. Identified Issues & Actionable Technical Debt

### Issue 1 (High): Missing `Drop` Implementation on `JobHandle` and `FindHandle` Leaking Worker Threads
- **Location:** [`crates/rcmd-core/src/fsops.rs:236-256`](file:///home/jarda/projects/rcmd/crates/rcmd-core/src/fsops.rs#L236-L256), [`crates/rcmd-core/src/find.rs:59-81`](file:///home/jarda/projects/rcmd/crates/rcmd-core/src/find.rs#L59-L81)
- **Problem:**
  Both `JobHandle` and `FindHandle` possess an `Arc<AtomicBool>` cancel flag and an internal thread handle. However, neither struct implements `Drop`. When a UI component drops a `JobHandle` (e.g. dismissing a dialog or switching views), the channel receiver is closed, but `cancel.store(true)` is never called automatically.
  Furthermore, inside the worker loops in `fsops.rs`:
  ```rust
  let _ = self.tx.send(JobEvent::Progress { ... });
  ```
  The return value of `tx.send(...)` is explicitly ignored (`let _ = ...`). Therefore, even when the receiving end is dropped, the worker does NOT abort until it happens to call a prompt requiring a reply. If copying a large directory without collisions, the worker thread continues running in the background, consuming CPU, disk I/O, and file descriptors.
- **Remedy:**
  1. Implement `Drop` for `JobHandle` and `FindHandle`:
     ```rust
     impl Drop for JobHandle {
         fn drop(&mut self) {
             self.cancel();
         }
     }
     ```
  2. In the worker progress loop, check the return value of `tx.send()`:
     ```rust
     if self.tx.send(JobEvent::Progress { .. }).is_err() {
         self.cancel.store(true, Ordering::Relaxed);
         break;
     }
     ```

---

### Issue 2 (Medium): Sequential Symlink Round-Trip Amplification in `SftpFs::read_dir`
- **Location:** [`crates/rcmd-core/src/sftp.rs:927-941`](file:///home/jarda/projects/rcmd/crates/rcmd-core/src/sftp.rs#L927-L941)
- **Problem:**
  During remote directory listing, `entry_from` executes:
  ```rust
  S_IFLNK => {
      link_target = sftp.readlink(path).ok();
      match sftp.stat(path) {
          Ok(t) if t.perm.unwrap_or(0) & S_IFMT == S_IFDIR => EntryKind::SymlinkDir,
          Ok(_) => EntryKind::SymlinkFile,
          Err(_) => EntryKind::SymlinkBroken,
      }
  }
  ```
  For every symlink in a directory, `SftpFs` performs two synchronous round-trips over SSH (`readlink` + `stat`). In directories with hundreds of symlinks (such as `node_modules/.bin` or `/usr/bin`), listing stalls noticeably because all calls are serialized under the shared session mutex.
- **Remedy:**
  Defer target stat resolution lazily, or batch `stat` lookups, or allow the UI to display raw symlink entries until the entry is focused.

---

### Issue 3 (Medium): $O(N \log N)$ Heap Allocations During Panel Sort by Extension or Owner
- **Location:** [`crates/rcmd-core/src/panel.rs:1085-1113`](file:///home/jarda/projects/rcmd/crates/rcmd-core/src/panel.rs#L1085-L1113), [`crates/rcmd-core/src/entry.rs:88-94`](file:///home/jarda/projects/rcmd/crates/rcmd-core/src/entry.rs#L88-L94)
- **Problem:**
  In `decorated.sort_by(|a, b| ...)`:
  ```rust
  SortKey::Ext => a.2.ext().cmp(&b.2.ext()).then_with(|| name_cmp(a, b)),
  SortKey::Owner => owner_of(&a.2).cmp(&owner_of(&b.2)).then_with(|| name_cmp(a, b)),
  ```
  `Entry::ext()` calls `.to_string_lossy().to_lowercase()`, allocating a new `String` on every comparison. Similarly, `owner_of` allocates a string. For a directory of 10,000 files, sorting triggers ~260,000 heap allocations.
- **Remedy:**
  Precompute or borrow sort keys during the initial decoration pass (Schwartzian transform) so sorting makes zero heap allocations:
  ```rust
  // Store lowercased extension as Cow<'a, str> or &str in the decoration tuple
  ```

---

### Issue 4 (Medium): Lack of FTPS (RFC 4217) Support in `ftp.rs`
- **Location:** [`crates/rcmd-core/src/ftp.rs`](file:///home/jarda/projects/rcmd/crates/rcmd-core/src/ftp.rs)
- **Problem:**
  `ftp.rs` exclusively supports unencrypted RFC 959 FTP. Passwords and file contents travel across the wire in plaintext.
- **Remedy:**
  Introduce an optional TLS handshake (explicit FTPS `AUTH TLS`) using `rustls` or `native-tls` to protect credentials and data streams.

---

### Issue 5 (Low): Redundant Vector Allocation on Expression Parsing in `calc.rs`
- **Location:** [`crates/rcmd-core/src/calc.rs:81`](file:///home/jarda/projects/rcmd/crates/rcmd-core/src/calc.rs#L81)
- **Problem:**
  In `Parser::eat(&mut self, want: &str)`:
  ```rust
  let want: Vec<char> = want.chars().collect();
  if self.chars[self.at..].starts_with(&want) {
  ```
  Every token check allocates a `Vec<char>`.
- **Remedy:**
  Compare character-by-character using iterators directly without heap allocation:
  ```rust
  fn eat(&mut self, want: &str) -> bool {
      self.blank();
      if self.chars[self.at..].iter().copied().eq(want.chars()) {
          self.at += want.chars().count();
          true
      } else {
          false
      }
  }
  ```

---

## 6. Summary Scorecard

| Category | Rating | Notes |
| :--- | :---: | :--- |
| **Architecture & Modularity** | **9.5 / 10** | Pristine separation of VFS and backend logic from UI; clean thread model. |
| **I/O & Performance** | **9.0 / 10** | Excellent CoW, sparse file, and archive handling; minor sorting allocation issue. |
| **Safety & Concurrency** | **9.0 / 10** | Safe libc abstractions; needs `Drop` on handles to guarantee thread cancellation. |
| **Network Protocols** | **8.5 / 10** | Highly resilient SFTP/FISH auto-reconnect; unencrypted FTP only. |
| **Test Quality** | **9.5 / 10** | Over 360 unit tests covering edge cases, sparse files, and archive streaming. |
| **Overall Grade** | **A** | Production-ready, robust engine. |

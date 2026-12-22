# rcmd

A Midnight Commander replacement in Rust: a terminal build (`rcmd`) and
a window (`rcmd-egui`) over one application library.

## Where things are

- `docs/CODE-GUIDE.md` - how the code is built and where it falls short:
  the crates, ownership, types, errors, text, concurrency, the two front
  ends, unsafe, testing. Read it before a change of any size. It was
  first drafted as a Claude Doc; this copy is the one kept up to date.
- `docs/PLAN*.md` - the plans, one per release line; the highest-numbered
  one is current (`docs/PLAN11.md` now). Each item is marked DONE with
  its date and version once shipped, and its "Standing constraints" apply
  to every change.
- `docs/MANUAL-TESTING.md` - manual walk-through paired with
  `tests/manual/playground.sh`, for things a pty harness cannot see.
- `docs/HANDOFF.md` - if present, a disposable snapshot for picking up
  mid-plan (checkpoint, next queue, local environment quirks).
- `CHANGELOG.md` - one entry per version, newest first, written for users.
- `tests/e2e/run.py` - the end-to-end suite: the real binary in a pty.

## Commands

```sh
just test                 # cargo test --workspace
just lint                 # clippy -D warnings and rustfmt --check
just e2e                  # builds, then the e2e suite with the subshell off and on
just e2e -j 1 sftp git    # one test at a time, only those with these words in the name
just check                # all of the above
```

The e2e suite runs its tests in parallel, each in a process of its own
(`run.py -j N`, the CPU count by default). A check that reads the screen
after a fixed wait fails now and then under that load: wait for the
text with `wait_for(s, "...")` instead.

The SFTP and `fish://` tests are skipped where Python has no `paramiko`,
which is so on the development machine: for a change there, make a venv
in a scratch directory (`uv venv`, `uv pip install paramiko`) and put
its `bin` first on PATH.

Before a push that touches code, check the older toolchains CI builds
with:

```sh
cargo +1.88 check --locked -p rcmd-tui --all-targets
cargo +1.95 check --locked --workspace --all-targets
```

## How a change is made

- **A test that fails first.** A bug fix starts with a unit test that
  fails on the old code, and an e2e test where the bug shows in the UI.
  Run the new test against the unfixed code once to see it fail.
- **The e2e suite passes in both modes**, subshell off and on, before a
  commit (`just e2e`).
- **Every commit that changes behaviour bumps the version**: minor for
  a feature, patch for a bug fix, in the same commit. The version is in
  four places - `version` in the root `Cargo.toml` and the `version =`
  of the path dependencies in `crates/rcmd-tui/Cargo.toml` and
  `crates/rcmd-egui/Cargo.toml` - and `Cargo.lock` follows after a
  build. Release tags are cut separately.
- **A CHANGELOG entry** under a new `## x.y.z - YYYY-MM-DD` heading: a
  bold one-line summary, then what the user saw go wrong and what
  happens now, in plain words.
- **The plan item marked DONE** in the current PLAN file, with the date
  and the version, and the Status line at its top updated.
- **Commit messages**: `summary (vX.Y.Z): what was wrong, why, what
  changed and what the tests hold (PLAN11 D1.4)` - one long line in
  plain words, as `git log` shows. Changes that ship nothing to users
  (tests, docs, plans, lockfile) name their area instead - `e2e: ...`,
  `README: ...`, `PLAN11: ...`, `deps: ...` - and bump nothing. No
  `Co-Authored-By` or other attribution trailer: the message ends with
  the message.
- **Defects found on the way** go in the commit that meets them if they
  are small and in the same place, or into the plan if not.

## Releasing

The user decides when. Commit and push master and let CI finish, then
`cargo publish --workspace` (it orders the four crates itself), then
push an annotated tag `vX.Y.Z` whose message is the version, which
starts the Release workflow for the binaries. A release can also be
tagged and not published. A crates.io version can only be yanked, never
replaced.

## Code

- `rcmd-core` stays free of terminal code; background work is threads
  and `std::sync::mpsc`, no async.
- Errors in `rcmd-core` are `io::Result` with an `io::ErrorKind` callers
  can branch on; never decide anything from an error's words, which
  sudo, coreutils and friends translate.
- A size, count or offset read from a file is the file's word: read as
  far as the bytes go (`take()`), never allocate it up front.
- Write files the user owns whole: a temp file beside it, renamed over
  (`rcmd_tui::state::write_whole`), unless that would change the file's
  owner or split its hard links (see `rcmd-edit`'s save).
- MSRV and targets: `rcmd-core`, `rcmd-edit` and `rcmd-tui` target Rust
  1.88 (`rcmd-egui` targets 1.95). CI builds glibc, static musl and macOS
  on every push, so guard OS-specific `libc` calls and types with `#[cfg]`.
- Narrow every `unsafe` block to the FFI call and put a `// SAFETY:`
  comment above it (`undocumented_unsafe_blocks` fails CI).
- No `unwrap()` outside tests (`unwrap_used` fails CI). What can fail
  is handled. An invariant is an `expect` that says why it holds:
  `expect("piped")`, not a silent fallback that hides a broken one.
  Gate a test module with `#[cfg(test)]` and a second `#[cfg(..)]`,
  not `cfg(all(test, ..))`. clippy does not see the latter as test
  code, so the module's helpers fail the lint.
- A setting that belongs to one `App` lives on the `App`, not in a
  `static`. A static is for what is the same for the whole process:
  caches of system lookups, loaded syntax sets, constant tables, the
  terminal's own modes. The settings that are statics today are listed
  in PLAN11's "Not in this plan".
- Flush `FsWrite::open_write` writers before treating an upload as done
  (`flush()` carries the remote verdict), treat a failed `stat` as a free
  target only on `io::ErrorKind::NotFound`, and strip control characters
  and bidi overrides before writing names into terminal escapes.
- Use `App::new_in` for in-process `rcmd-tui` tests in a temp directory,
  and never call `std::env::set_var` in tests.

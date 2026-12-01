# rcmd

A Midnight Commander replacement in Rust: a terminal build (`rcmd`) and
a window (`rcmd-egui`) over one application library.

## Where things are

- `docs/CODE-GUIDE.md` - how the code is built and where it falls short:
  the crates, ownership, types, errors, text, concurrency, the two front
  ends, unsafe, testing. Read it before a change of any size. It was
  first drafted as a Claude Doc; this copy is the one kept up to date.
- `docs/PLAN*.md` - the plans, one per release line. The current one is
  **`docs/PLAN10.md`, code health**: rounds C1 to C7, each item marked
  DONE with its date and version once shipped. C1 (the defects) is done
  except C1.7's handling of special files; C2 (lints and hygiene) is
  next. Its "Standing constraints" apply to every change.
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
  changed and what the tests hold (PLAN10 C1.4)` - one long line in
  plain words, as `git log` shows. Changes that ship nothing to users
  (tests, docs, plans) name their area instead - `e2e: ...`,
  `README: ...`, `PLAN10: ...` - and bump nothing. No `Co-Authored-By`
  or other attribution trailer: the message ends with the message.
- **Defects found on the way** go in the commit that meets them if they
  are small and in the same place, or into the plan if not.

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

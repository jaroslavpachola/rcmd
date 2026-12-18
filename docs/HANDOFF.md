# Handoff - 2026-12-18, after 4.76.2

A disposable snapshot for whoever picks this up next. Delete it when the
open items below are closed or moved into the plan. CLAUDE.md has the
rules of the repo; docs/PLAN11.md is the current plan.

## Where things stand

4.76.2 (a2f6800) is on GitHub master, tagged `v4.76.2`, and all four
crates are on crates.io at it. When this was written, two runs had not
finished:

- CI on a2f6800 (`gh run view 50276056823`): **the Linux job failed** in
  the unit tests, on item 2 below, so its e2e steps did not run there.
  The macOS jobs were still queued.
- the release binaries: `gh run view 50276235859`, then
  `gh release view v4.76.2`, which should list four files

What shipped since 4.75.12:

- 4.76.0 - quick search matches the start of a name, as mc's does;
  `quick_search_anywhere` for anywhere in it (D7.7).
- 4.76.1 - lynx-like Right enters directories only (D7.8).
- 4.76.2 - closing the subshell no longer waits without a limit (D2.19).

4.76.0 and 4.76.1 were never tagged or published on their own.

**4.76.2 was released at the user's word before CI had passed.** The two
items below were open when it went out.

## Open, most important first

### 1. The macOS hang fix is not confirmed on macOS

`subshell::tests::the_windows_shell_has_a_term_of_its_own` hung the
macOS CI job on all four runs that reached it (d323cfe, the re-run of
e2f1b6f, 954f82d, ce728eb).

- Seen: the test hangs; it ends by typing `exit` and dropping the shell.
- Read, not seen: `Drop for Subshell` ended in `child.wait()` without a
  limit, and a macOS process does not finish exiting while its terminal
  holds unread output. If that is the cause, 4.75.12 itself can freeze
  on macOS: `rcmd-egui` as it starts (`App::set_subshell_headless` drops
  a shell just started), either build as it quits. Nobody has seen the
  app do it.
- The fix: `Subshell::reap` reads the pty while it waits, and gives up
  after `HANGUP_GRACE`, once after the SIGHUP and once after the kill.
- The check: the macOS job of the CI run on the 4.76.2 commit. The new
  `closing_a_shell_with_unread_output_does_not_hang` fails there rather
  than hangs if the cause is right and the fix is not. It passes on the
  old code on Linux, which has no such wait.

If that job still hangs, the cause is elsewhere. The test jobs now stop
after 45 minutes (`timeout-minutes` in ci.yml) instead of six hours.

### 2. Subshell tests sometimes time out waiting for a prompt

`Subshell::ready()` stays false for the whole 10 s wait. Counted on this
Linux machine, the `subshell` unit tests run as one binary, 40 times:

| Code | Runs with a failure |
|---|---|
| ce728eb (4.76.1) | 1 of 40 |
| 4.76.2 | 7 of 40 |

An earlier ten runs of 4.76.2's code, before a lint cleanup in `reap`,
had 2 failures. So it was there before, and 4.76.2 may make it more
frequent: either the change to `Drop`, or only the load of the new test,
which starts four more shells. That is not known, and is the first thing
to find out (run 4.76.2 with that test skipped, 40 times or more).

Seen failing, in different runs: `a_command_of_several_lines_is_one_step`
(old and new code here, and on macOS at ce728eb),
`bash_running_a_program_typed_raw_is_busy` (here, and on macOS at
954f82d), `bash_prompt_commands_see_the_commands_status`,
`the_windows_shell_has_a_term_of_its_own` and
`closing_a_shell_with_unread_output_does_not_hang` (both at a wait for a
prompt or for the close; read the line in the panic). The macOS logs
have no panic message for these, as the job hung before printing it.

CI's Linux job on a2f6800 failed on it too, in two tests at once:
`a_command_of_several_lines_is_one_step` (subshell.rs:1203) and
`a_directory_name_is_bytes_both_ways` (:1224), both with bash. **Both
lines are the first wait, before anything is typed:** a bash just
started did not report its first prompt in 20 s. The same job passed on ce728eb. Until this is fixed, CI on master can fail at
random.

It matters beyond the tests: if a shell can really miss a prompt, a
command run from the panels waits for it. Nothing has shown that in the
app; the e2e suite passed in both modes.

Ideas, none of them checked. The CI failure points at the start of a
shell among others starting (the second), not at typing (the first):

- The bash hook reports the prompt from `PROMPT_COMMAND`, before
  readline has set the terminal up, so a line fed at once can arrive in
  between.
- The control pipe is moved onto the fixed fd 27 (`CTL_FD`) in the
  child, while other tests fork at the same time.

What to capture when it happens: in the tests' `wait_until`, on timeout,
print `prompt_seen`, `fg_is_shell()`, `buf`, `pipe_acc`, and `ps` and
`/proc/PID/fd` of the shell. This was prepared but never ran.

To repeat the tests, take the test binary's path from

```sh
cargo test -p rcmd-tui --lib --no-run
```

and run that binary with `subshell` from `crates/rcmd-tui` in a loop. It
is under `target/debug/build/.../out/` with this cargo, not in
`target/debug/deps/`.

### 3. The 4.75.12 GitHub release has no Apple Silicon build

Its job was cancelled; the other three files are there. Not worth a
re-run if 4.76.2's release has all four. Check that release's files too:
the macOS jobs depend on GitHub having a runner.

### 4. Navigation differences from mc, left as they are

Compared with mc 4.8.33's `panel.c`; the user was told and has not asked
for a change:

- In a listing of several columns, mc's Left and Right move a column
  even with text on the command line; rcmd moves the line's cursor.
- Backspace on an empty command line goes to the parent directory; mc's
  does nothing.
- mc's quick search takes case from the panel's sort; rcmd's uses
  smartcase.

## Next in the plan

What is left in PLAN11: D2.1, D2.15, D2.17, D2.18, then D3 to D6. D3.10,
D5.8 and D6.13 came out of the outside review of 2026-12-16
(docs/REFACTOR-REVIEW.md and the two files beside it).

## Releasing

The user decides when. 4.76.2 went: commit and push master,
`cargo publish --workspace` (it orders the four crates itself), then an
annotated tag `vX.Y.Z` whose message is the version, pushed, which
starts the Release workflow for the binaries. A crates.io version can
only be yanked, never replaced.

# Handoff - 2026-12-18, after 4.77.1

A disposable snapshot for whoever picks this up next. Delete it when the
open items below are closed or moved into the plan. CLAUDE.md has the
rules of the repo; docs/PLAN11.md is the current plan.

## Where things stand

The latest release is 4.77.1 (875de49), tagged `v4.77.1`, all four
crates on crates.io. New since 4.76.2; 4.76.3 and 4.77.0 were never
tagged or published on their own:

- 4.76.3 - rcmd-egui reaches the desktop clipboard (D7.9).
- 4.77.0 - a terminal's copy and paste keys in rcmd-egui (D7.10).
- 4.77.1 - the subshell tests' prompt timeouts, and a plain sh taken
  for idle between two commands (D2.20, D2.21).

Closed since this was first written: the macOS hang fix of 4.76.2
passed on the macOS CI job at 4.77.0, and the random prompt timeouts in
the subshell tests are found and fixed (D2.20 has the cause and the
counts).

## Open

### Navigation differences from mc, left as they are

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

The user decides when. 4.76.2 and 4.77.1 went: commit and push master,
`cargo publish --workspace` (it orders the four crates itself), then an
annotated tag `vX.Y.Z` whose message is the version, pushed, which
starts the Release workflow for the binaries. A crates.io version can
only be yanked, never replaced.

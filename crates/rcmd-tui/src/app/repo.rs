//! Git in the panels: each side's status scan, a refresh after
//! whatever may have changed the repository, staging, and the
//! branch list.

use super::*;

impl App {
    /// Collect finished git scans and dispatch new ones when a local
    /// panel sits in a directory we have no (fresh) status for.
    pub(super) fn git_tick(&mut self) {
        while let Ok(git::Scanned { side, dir, status }) = self.git_rx.try_recv() {
            let panel = &self.panels[side];
            if panel.is_local() && panel.cwd == dir {
                self.git_info[side] = status.map(|s| (dir, s));
                self.dirty = true;
            }
        }
        if !git::ENABLED || !self.config.git {
            return;
        }
        for side in Side::BOTH {
            let panel = &self.panels[side];
            if !panel.is_local() {
                self.git_info[side] = None;
                self.git_seen[side] = None;
                continue;
            }
            if panel.is_loading() || self.git_seen[side].as_ref() == Some(&panel.cwd) {
                continue;
            }
            self.git_seen[side] = Some(panel.cwd.clone());
            if self.git_info[side]
                .as_ref()
                .is_some_and(|(dir, _)| dir != &panel.cwd)
            {
                self.git_info[side] = None;
            }
            self.git_scanners[side].ask(panel.cwd.clone());
        }
    }

    /// Something may have changed repo state (job, shell, editor save):
    /// rescan both sides on the next tick.
    pub(super) fn git_refresh(&mut self) {
        self.git_seen = [None, None];
        // a job or a shell may have changed what the sizes add up to
        self.du_cache.clear();
        self.du_seen = [None, None];
    }

    /// Stage the targets in git's index, or take them back out.
    pub(super) fn git_index(&mut self, stage: bool) {
        let panel = &self.panels[self.active];
        if !panel.is_local() {
            self.status = Some(" git works on local files ".into());
            return;
        }
        let targets = panel.targets();
        let done = match stage {
            true => crate::git::stage(&targets),
            false => crate::git::unstage(&targets),
        };
        self.status = Some(match done {
            Ok(n) => format!(
                " {} {n} item(s) ",
                if stage { "staged" } else { "unstaged" }
            ),
            Err(err) => format!(" git: {err} "),
        });
        self.git_refresh();
    }

    pub(super) fn open_branches(&mut self) {
        let panel = &self.panels[self.active];
        if !panel.is_local() {
            self.status = Some(" git works on local files ".into());
            return;
        }
        let dir = panel.cwd.clone();
        match crate::git::branches(&dir) {
            Ok((names, _)) if names.is_empty() => {
                self.status = Some(" no branches yet - nothing has been committed ".into());
            }
            Ok((names, current)) => {
                let row = names
                    .iter()
                    .position(|n| Some(n) == current.as_ref())
                    .unwrap_or(0);
                let rows = names
                    .iter()
                    // the name first, so a letter finds it
                    .map(|n| match Some(n) == current.as_ref() {
                        true => format!("{n}  (checked out)"),
                        false => n.clone(),
                    })
                    .collect();
                self.dialog = Some(Dialog::Branches(Box::new(BranchPick {
                    dir,
                    rows,
                    names,
                    row,
                })));
            }
            Err(err) => self.status = Some(format!(" git: {err} ")),
        }
    }
}

//! The places rcmd keeps: the directory hotlist, the log of
//! directories visited, and the files opened lately.

use super::*;

impl App {
    /// Note where the panels are now. A directory counts once per
    /// arrival, not once per redraw, which is what `visited` is for.
    pub(super) fn note_visits(&mut self) {
        let now = Self::unix_now();
        for at in Side::BOTH {
            let here = self.panels[at].display_path();
            if here == self.visited[at] || self.panels[at].is_loading() {
                continue;
            }
            self.visited[at] = here.clone();
            state::merge_visit(&mut self.visits, &here, 1, now);
            state::trim_visits(&mut self.visits, now);
        }
    }

    /// Seconds since the epoch; 0 if the clock is before it, which no
    /// ranking has to survive gracefully.
    fn unix_now() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
    }

    /// This session's visit log, for the exit-time merge into the state
    /// file.
    pub fn visit_log(&self) -> &[state::Visit] {
        &self.visits
    }

    /// Recent directories for the hotlist dialog: everywhere rcmd has
    /// been, ranked by frecency - how often, weighted by how recently -
    /// rather than by arrival order, so the directory that is actually
    /// yours is at the top and is still there next session. Pinned
    /// entries and the place we are standing are left out, and the list
    /// is capped.
    pub fn hotlist_recent(&self) -> Vec<String> {
        let here = self.panels[self.active].display_path();
        let now = Self::unix_now();
        let mut ranked: Vec<(f64, &str)> = self
            .visits
            .iter()
            .filter(|v| v.path != here && !HotEntry::holds(&self.config.hotlist, &v.path))
            .map(|v| (state::frecency(v, now), v.path.as_str()))
            .collect();
        ranked.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.1.cmp(b.1))
        });
        ranked
            .into_iter()
            .take(15)
            .map(|(_, path)| path.to_string())
            .collect()
    }

    /// Hotlist edits write through to the state file like the options
    /// form - never to the user's config.
    /// The group the dialog is looking at.
    pub fn hot_group(&self, group: &[usize]) -> &Vec<HotEntry> {
        let mut here = &self.config.hotlist;
        for &at in group {
            match here.get(at) {
                Some(entry) => here = &entry.entries,
                None => break,
            }
        }
        here
    }

    /// The group names on the way down, for the dialog's title.
    pub fn hotlist_group_path(&self, d: &HotlistDialog) -> String {
        let mut names = Vec::new();
        let mut here = &self.config.hotlist;
        for &at in &d.group {
            match here.get(at) {
                Some(entry) => {
                    names.push(entry.label.as_str());
                    here = &entry.entries;
                }
                None => break,
            }
        }
        names.join(" / ")
    }

    pub(super) fn hot_group_mut(&mut self, group: &[usize]) -> &mut Vec<HotEntry> {
        let mut here = &mut self.config.hotlist;
        for &at in group {
            match here.get(at).is_some() {
                true => here = &mut here[at].entries,
                false => break,
            }
        }
        here
    }

    /// What the dialog draws, and what each row answers to. The recent
    /// directories are rcmd's own and stay at the top level - they are
    /// a log of where you have been, not a list you arrange.
    pub fn hotlist_rows(&self, d: &HotlistDialog) -> Vec<HotRow> {
        let mut rows = Vec::new();
        if !d.group.is_empty() {
            rows.push(HotRow::Up);
        }
        for (at, entry) in self.hot_group(&d.group).iter().enumerate() {
            rows.push(match entry.is_group() {
                true => HotRow::Group(at),
                false => HotRow::Entry(at),
            });
        }
        if d.group.is_empty() {
            rows.extend(self.hotlist_recent().into_iter().map(HotRow::Recent));
        }
        // C-s narrows what is on screen. The Up row stays: it is how
        // you get out of a group, not a place to go
        if let Some(needle) = d.filter.as_ref().filter(|n| !n.is_empty()) {
            let needle = needle.to_lowercase();
            let group = self.hot_group(&d.group);
            rows.retain(|row| match row {
                HotRow::Up => true,
                HotRow::Recent(loc) => loc.to_lowercase().contains(&needle),
                HotRow::Entry(at) | HotRow::Group(at) => group.get(*at).is_some_and(|e| {
                    e.label.to_lowercase().contains(&needle)
                        || e.path.to_lowercase().contains(&needle)
                }),
            });
        }
        rows
    }

    /// Alt+Up / Alt+Down: move the entry under the cursor within its
    /// group, the cursor going with it.
    pub(super) fn hotlist_reorder(&mut self, d: &mut HotlistDialog, rows: &[HotRow], down: bool) {
        let Some(HotRow::Entry(at) | HotRow::Group(at)) = rows.get(d.row) else {
            return;
        };
        let at = *at;
        let entries = self.hot_group_mut(&d.group);
        let to = match down {
            true if at + 1 < entries.len() => at + 1,
            false if at > 0 => at - 1,
            _ => return,
        };
        entries.swap(at, to);
        d.row = match down {
            true => d.row + 1,
            false => d.row - 1,
        };
        self.save_hotlist();
    }

    pub(super) fn hotlist_drop(&mut self, group: &[usize], at: usize) {
        let entries = self.hot_group_mut(group);
        if at < entries.len() {
            entries.remove(at);
        }
        self.save_hotlist();
    }

    /// Enter on a hotlist entry: go there, wherever there is.
    pub(super) fn hotlist_go(&mut self, path: &str) {
        if path.is_empty() {
            return;
        }
        if is_remote_url(path) {
            self.connect_remote(path);
            return;
        }
        let target = self.resolve(path);
        let panel = &mut self.panels[self.active];
        let moved = match panel.is_remote() {
            true => panel.to_local(target),
            false => panel.cd(target),
        };
        if let Err(err) = moved {
            self.status = Some(format!(" hotlist: {err} "));
        }
    }

    /// Ask for a label - to add, to name a group, or to rename.
    pub(super) fn ask_hotlist_label(
        &mut self,
        title: &str,
        value: String,
        group: Vec<usize>,
        index: Option<usize>,
        path: String,
    ) {
        self.dialog = Some(Dialog::Input(InputDialog::new(
            title.to_string(),
            value,
            InputAction::HotlistLabel { group, index, path },
        )));
    }

    /// ...and what the answer does. Either way the hotlist comes back
    /// up, which is where mc leaves you too.
    pub(super) fn finish_hotlist_label(
        &mut self,
        label: &str,
        group: Vec<usize>,
        index: Option<usize>,
        path: String,
    ) {
        let label = label.trim().to_string();
        if !label.is_empty() {
            let entries = self.hot_group_mut(&group);
            match index {
                Some(at) if at < entries.len() => entries[at].label = label,
                // a new entry, or a new group when there is no path
                _ => entries.push(HotEntry {
                    label,
                    path,
                    entries: Vec::new(),
                }),
            }
            self.save_hotlist();
        }
        let row = self.hot_group(&group).len().saturating_sub(1) + usize::from(!group.is_empty());
        self.dialog = Some(Dialog::Hotlist(HotlistDialog::at(group, row)));
    }

    /// `m` the second time: the entry picked up goes from its place to
    /// the end of the group being looked at, and is saved there. A
    /// group is not put inside itself. Taking it out of a group the
    /// way down passes through shifts that step of the way, which the
    /// dialog follows so it stays in the group it is showing.
    pub(super) fn hotlist_put_down(&mut self, d: &mut HotlistDialog, from: HotMove) {
        let mut inside = from.group.clone();
        inside.push(from.index);
        if d.group.starts_with(&inside) {
            self.status = Some(format!(" \"{}\" cannot go inside itself ", from.label));
            return;
        }
        let source = self.hot_group_mut(&from.group);
        if from.index >= source.len() || source[from.index].label != from.label {
            // the list changed under the move: nothing is taken
            self.status = Some(format!(" \"{}\" is not where it was ", from.label));
            return;
        }
        let entry = source.remove(from.index);
        let depth = from.group.len();
        if d.group.len() > depth && d.group.starts_with(&from.group) && d.group[depth] > from.index
        {
            d.group[depth] -= 1;
        }
        self.hot_group_mut(&d.group).push(entry);
        self.save_hotlist();
    }

    pub(super) fn save_hotlist(&mut self) {
        let hotlist = self.config.hotlist.clone();
        if let Err(err) = self.update_state(move |s| s.hotlist = Some(hotlist)) {
            self.status = Some(format!(" could not save state: {err} "));
        }
    }

    /// The viewed/edited list, for the dialog to draw.
    pub fn file_history(&self) -> &[String] {
        &self.file_history
    }
}

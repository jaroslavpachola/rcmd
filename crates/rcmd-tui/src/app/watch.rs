//! The filesystem watcher: a panel reloads on its own when what it
//! shows changes on disk, debounced so a burst of changes is one
//! reload.

use super::*;

/// A watched directory reloads after this long without another change,
/// or at the latest this long after the first of a burst.
const WATCH_QUIET: Duration = Duration::from_millis(250);
const WATCH_LONGEST: Duration = Duration::from_secs(2);

/// Filesystem watcher: auto-reload panels on external changes, debounced.
pub(super) struct WatchState {
    watcher: notify::RecommendedWatcher,
    rx: std::sync::mpsc::Receiver<notify::Result<notify::Event>>,
    watched: [Option<PathBuf>; 2],
    /// When the first / most recent unprocessed event arrived.
    pub(super) dirty: [Option<std::time::Instant>; 2],
    last: [Option<std::time::Instant>; 2],
}

/// Whether a watch event says the directory changed. notify reports a
/// file being opened, read and closed too - and a reload opens the
/// directory, and the git scan after it opens the files it hashes, so
/// counting those reloaded the panel over and over, four times a
/// second, for as long as it stood there.
fn is_change(event: &notify::Event) -> bool {
    !matches!(event.kind, notify::EventKind::Access(_))
}

/// A fresh filesystem watcher for panel auto-reload; the warning is
/// set when the platform watcher cannot start.
pub(super) fn build_watch() -> (Option<WatchState>, Option<String>) {
    let (tx, rx) = std::sync::mpsc::channel();
    match notify::recommended_watcher(move |event| {
        let _ = tx.send(event);
    }) {
        Ok(watcher) => (
            Some(WatchState {
                watcher,
                rx,
                watched: [None, None],
                dirty: [None, None],
                last: [None, None],
            }),
            None,
        ),
        Err(err) => (None, Some(format!("watch disabled: {err}"))),
    }
}

impl App {
    /// Watch the panels' current directories; rewire on cd.
    pub(super) fn update_watches(&mut self) {
        let Some(watch) = self.watch.as_mut() else {
            return;
        };
        let desired = Side::BOTH.map(|i| {
            let panel = &self.panels[i];
            (panel.is_local() && panel.panelized.is_none()).then(|| panel.cwd.clone())
        });
        if desired == watch.watched {
            return;
        }
        // notify keeps one watch per path, whoever asked for it: with
        // both panels on one directory, unwatching it for the panel that
        // left would leave the other one deaf. A path is unwatched when
        // neither panel wants it any more, and watched once.
        let mut gone: Vec<&PathBuf> = watch.watched.iter().flatten().collect();
        gone.dedup();
        for old in gone {
            if !desired.iter().flatten().any(|d| d == old) {
                let _ = watch.watcher.unwatch(old);
            }
        }
        let mut new: Vec<&PathBuf> = desired.iter().flatten().collect();
        new.dedup();
        for dir in new {
            if !watch.watched.iter().flatten().any(|w| w == dir) {
                let _ = watch
                    .watcher
                    .watch(dir, notify::RecursiveMode::NonRecursive);
            }
        }
        for i in Side::BOTH {
            if desired[i] != watch.watched[i] {
                watch.dirty[i] = None;
                watch.last[i] = None;
            }
        }
        watch.watched = desired;
    }

    /// Whether a pending directory reload could fire right now. While
    /// a dialog is up, the listing underneath is left alone - and
    /// until it can be reloaded, the pending flag must not keep the
    /// event loop awake either.
    pub(super) fn watch_can_fire(&self) -> bool {
        self.fg_job().is_none()
            && self.find.is_none()
            && self.dialog.is_none()
            && self.quick_search.is_none()
    }

    /// Debounced auto-reload: fire after 250 ms of quiet, or at the
    /// latest 2 s after the first event of a burst.
    pub(super) fn tick_watch(&mut self) {
        use std::time::Instant;
        let can_fire = self.watch_can_fire();
        let Some(watch) = self.watch.as_mut() else {
            return;
        };
        while let Ok(Ok(event)) = watch.rx.try_recv() {
            if !is_change(&event) {
                continue;
            }
            for i in Side::BOTH {
                if let Some(dir) = &watch.watched[i]
                    && event
                        .paths
                        .iter()
                        .any(|p| p.parent() == Some(dir) || p == dir)
                {
                    let now = Instant::now();
                    watch.dirty[i].get_or_insert(now);
                    watch.last[i] = Some(now);
                }
            }
        }
        if !can_fire {
            return;
        }
        for i in Side::BOTH {
            let fire = match (watch.dirty[i], watch.last[i]) {
                (Some(first), Some(last)) => {
                    last.elapsed() >= WATCH_QUIET || first.elapsed() >= WATCH_LONGEST
                }
                _ => false,
            };
            if fire && !self.panels[i].is_loading() {
                watch.dirty[i] = None;
                watch.last[i] = None;
                let cwd = self.panels[i].cwd.clone();
                let _ = self.panels[i].request_dir(cwd, LoadKind::Reload);
                self.git_seen[i] = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reading a directory or a file in it is no change to it: the
    /// reload that followed one reopened the directory, and so on.
    #[test]
    fn opening_and_reading_is_no_change() {
        use notify::event::{AccessKind, AccessMode, CreateKind, ModifyKind};
        use notify::{Event, EventKind};
        let opened = Event::new(EventKind::Access(AccessKind::Open(AccessMode::Any)));
        let closed = Event::new(EventKind::Access(AccessKind::Close(AccessMode::Read)));
        assert!(!is_change(&opened) && !is_change(&closed));
        assert!(is_change(&Event::new(EventKind::Create(CreateKind::File))));
        assert!(is_change(&Event::new(EventKind::Modify(ModifyKind::Any))));
        assert!(is_change(&Event::new(EventKind::Remove(
            notify::event::RemoveKind::Any
        ))));
    }
}

use super::dialog::Next;
use super::*;

impl App {
    /// Start (or resume) a connection for the active panel. The scheme
    /// picks the protocol; everything after that - the password
    /// prompt, the cache, the panel switch - is the same either way.
    pub(super) fn connect_remote(&mut self, input: &str) {
        if self.connect.is_some() {
            self.status = Some(" a connection attempt is already running ".into());
            return;
        }
        let handle = if let Some(rest) = input.strip_prefix(rcmd_core::trashcan::PREFIX) {
            // on this machine and always there: the "connection" is the
            // first listing
            let path = PathBuf::from("/").join(rest.trim_start_matches('/'));
            remote::spawn_reuse(self.trash_fs(), path, "the trash".into())
        } else if input.starts_with(rcmd_core::procs::PREFIX) {
            // one directory, and the first listing is the connection
            remote::spawn_reuse(self.proc_fs(), PathBuf::from("/"), "the processes".into())
        } else if input.starts_with(rcmd_core::disks::PREFIX) {
            let disks = self
                .disks
                .get_or_insert_with(|| Arc::new(rcmd_core::disks::DisksFs::new()))
                .clone();
            remote::spawn_reuse(disks, PathBuf::from("/"), "the disks".into())
        } else if let Some(url) = fish::ShellUrl::parse(input) {
            // a container, a pod, a phone, root: a local command is the
            // way in, and there is nothing to log in to
            match self.connection(&url.prefix()) {
                Some(fs) => {
                    let prefix = url.prefix();
                    remote::spawn_reuse(fs, url.path, prefix)
                }
                None => fish::spawn_shell(url),
            }
        } else if input.starts_with("rclone://") {
            let Some(url) = rcmd_core::rclone::RcloneUrl::parse(input) else {
                self.status = Some(" bad URL - rclone://remote[/path] ".into());
                return;
            };
            // no login and no host key: rclone's own config did that
            // already, so the connection is the first listing
            let fs = match self.connection(&url.prefix()) {
                Some(fs) => fs,
                None => std::sync::Arc::new(rcmd_core::rclone::RcloneFs::new(&url.remote)),
            };
            remote::spawn_reuse(fs, url.path, url.remote)
        } else if input.starts_with("ftp://") {
            let Some(url) = FtpUrl::parse(input).map(FtpUrl::with_netrc) else {
                self.status = Some(" bad URL - ftp://[user[:password]@]host[:port][/path] ".into());
                return;
            };
            match self.connection(&url.prefix()) {
                Some(fs) => remote::spawn_reuse(fs, url.path, url.host),
                None => ftp::spawn_connect(url),
            }
        } else {
            let fish = input.starts_with("fish://");
            let scheme = if fish { "fish" } else { "sftp" };
            let Some(mut url) = SftpUrl::parse_as(scheme, input).map(SftpUrl::with_ssh_config)
            else {
                self.status = Some(format!(" bad URL - {scheme}://[user@]host[:port][/path] "));
                return;
            };
            // a saved connection's key goes first
            if let Some(key) = self.pending_key.clone() {
                url.identities.insert(0, key);
            }
            match (self.connection(&url.prefix()), fish) {
                (Some(fs), _) => remote::spawn_reuse(fs, url.path, url.host),
                (None, true) => fish::spawn_connect(url),
                (None, false) => sftp::spawn_connect(url),
            }
        };
        self.status = Some(format!(" connecting to {}… - Esc cancels ", handle.host));
        self.connect = Some(ConnectState {
            handle,
            panel: self.active,
            ask: None,
            keyring: None,
            keyring_tried: false,
            typed: None,
        });
    }

    /// Connect through a saved connection: its key tried first, and
    /// its password from the keyring when it keeps one there.
    pub(super) fn connect_saved(&mut self, saved: &crate::state::SavedConnection) {
        self.pending_key = saved
            .key
            .as_deref()
            .map(|key| match key.strip_prefix("~/") {
                Some(rest) => home_dir().join(rest),
                None => PathBuf::from(key),
            });
        self.connect_remote(&saved.url);
        self.pending_key = None;
        if saved.keyring
            && let Some(connect) = self.connect.as_mut()
        {
            connect.keyring = Some(saved.url.clone());
        }
    }

    /// F9 > Command > Connections.
    pub(super) fn open_connections(&mut self) {
        self.dialog = Some(Dialog::Connections(0));
    }

    pub fn saved_connections(&self) -> Vec<crate::state::SavedConnection> {
        self.load_state().connections
    }

    pub(super) fn on_connections_key(&mut self, mut row: usize, key: KeyEvent) -> Next {
        let saved = self.saved_connections();
        let last = saved.len().saturating_sub(1);
        match key.code {
            KeyCode::Esc => Next::Close,
            KeyCode::Enter => {
                if let Some(conn) = saved.get(row) {
                    self.connect_saved(conn);
                }
                Next::Close
            }
            KeyCode::Insert | KeyCode::Char('a') => {
                // the panel's own server, if it is on one, is the
                // likeliest thing to save
                let here = match self.panels[self.active].is_remote() {
                    true => format!("name {}", self.panels[self.active].display_path()),
                    false => String::new(),
                };
                Next::Show(Dialog::Input(InputDialog::new(
                    " New connection: name, URL, and a key file if any ",
                    &here,
                    InputAction::SaveConnection,
                )))
            }
            KeyCode::Delete | KeyCode::F(8) => {
                if let Some(conn) = saved.get(row) {
                    let name = conn.name.clone();
                    crate::keyring::forget(&conn.url);
                    let _ = self.update_state(|s| s.connections.retain(|c| c.name != name));
                    self.status = Some(format!(" forgot {name} "));
                }
                Next::Show(Dialog::Connections(row.min(last.saturating_sub(1))))
            }
            // k: keep the password in the keyring, or stop keeping it
            KeyCode::Char('k') => {
                if let Some(conn) = saved.get(row) {
                    let (name, url, keep) = (conn.name.clone(), conn.url.clone(), !conn.keyring);
                    if !keep {
                        crate::keyring::forget(&url);
                    }
                    let _ = self.update_state(|s| {
                        for c in s.connections.iter_mut().filter(|c| c.name == name) {
                            c.keyring = keep;
                        }
                    });
                    self.status = Some(match keep {
                        true => {
                            format!(" {name}: the keyring keeps its password from the next login ")
                        }
                        false => format!(" {name}: the keyring keeps nothing for it "),
                    });
                }
                Next::Show(Dialog::Connections(row))
            }
            KeyCode::Up => {
                row = row.saturating_sub(1);
                Next::Show(Dialog::Connections(row))
            }
            KeyCode::Down => {
                row = (row + 1).min(last);
                Next::Show(Dialog::Connections(row))
            }
            _ => Next::Show(Dialog::Connections(row)),
        }
    }

    /// `name URL [key]` from the new-connection field.
    pub(super) fn save_connection(&mut self, value: &str) {
        let mut words = value.split_whitespace();
        let (Some(name), Some(url)) = (words.next(), words.next()) else {
            self.status = Some(" a name, then the URL ".into());
            return;
        };
        if !is_remote_url(url) {
            self.status = Some(format!(" {url} is not a URL rcmd can connect to "));
            return;
        }
        let saved = crate::state::SavedConnection {
            name: name.to_string(),
            url: url.to_string(),
            key: words.next().map(str::to_string),
            keyring: false,
        };
        let _ = self.update_state(|s| {
            s.connections.retain(|c| c.name != saved.name);
            s.connections.push(saved.clone());
        });
        let row = self
            .saved_connections()
            .iter()
            .position(|c| c.name == name)
            .unwrap_or(0);
        self.dialog = Some(Dialog::Connections(row));
    }

    /// What the panels are sitting on that is not the local filesystem,
    /// plus any SFTP connection still cached. An archive belongs to the
    /// panel that opened it and disappears with it; a connection is
    /// kept so that going back to the same host does not mean logging
    /// in again, which is why one can be listed with no panel on it.
    pub(super) fn vfs_rows(&mut self) -> Vec<VfsRow> {
        self.connections.retain(|(_, weak)| weak.strong_count() > 0);
        let mut rows: Vec<VfsRow> = Vec::new();
        for (prefix, _) in &self.connections {
            let used_by = (0..self.panels.len())
                .filter(|i| self.panels[*i].remote.as_deref() == Some(prefix.as_str()))
                .collect();
            rows.push(VfsRow {
                label: prefix.clone(),
                detail: String::new(),
                target: prefix.clone(),
                used_by,
                kind: VfsKind::Remote,
            });
        }
        for (index, panel) in self.panels.iter().enumerate() {
            let Some(archive) = &panel.archive else {
                continue;
            };
            let target = archive.display().to_string();
            if let Some(row) = rows
                .iter_mut()
                .find(|row| row.kind == VfsKind::Archive && row.target == target)
            {
                row.used_by.push(index);
                continue;
            }
            rows.push(VfsRow {
                label: format!("{target}://"),
                detail: String::new(),
                target,
                used_by: vec![index],
                kind: VfsKind::Archive,
            });
        }
        // ...and under rcmd's own doing, the machine's: what is
        // mounted, and how much room is left on it. Far keeps this on
        // M-F1 / M-F2 and calls it the drive menu; on a unix the drives
        // are mount points, and the archives and connections are the
        // rest of the same question - where can this panel go
        // the disks, as disks:// has them: not the kernel's own, the
        // ones in memory or bind mounts
        let disks: Vec<_> = rcmd_core::disks::volumes()
            .into_iter()
            .filter(|v| !v.pseudo)
            .collect();
        // a panel is on the one disk its directory is on: the deepest
        // mount point above it, not / as well as /boot
        let on = |panel: &Panel| -> Option<usize> {
            let cwd = panel.local_cwd();
            (panel.is_local() && panel.archive.is_none())
                .then(|| {
                    disks
                        .iter()
                        .enumerate()
                        .filter(|(_, v)| cwd.starts_with(&v.point))
                        .max_by_key(|(_, v)| v.point.len())
                        .map(|(i, _)| i)
                })
                .flatten()
        };
        let on: Vec<Option<usize>> = self.panels.iter().map(on).collect();
        for (i, v) in disks.iter().enumerate() {
            let room = match (v.stalled, v.total) {
                (true, _) => "not answering".to_string(),
                (false, 0) => String::new(),
                (false, total) => format!(
                    "{:>7} free of {:>7}",
                    rcmd_core::disks::human_in(v.free, crate::ui::size_base()),
                    rcmd_core::disks::human_in(total, crate::ui::size_base())
                ),
            };
            rows.push(VfsRow {
                label: v.point.clone(),
                detail: format!("{:<8} {room}", v.fstype),
                target: v.point.clone(),
                used_by: (0..on.len()).filter(|&p| on[p] == Some(i)).collect(),
                kind: VfsKind::Mount,
            });
        }
        rows
    }

    /// Send whichever panels are on this entry back to a local
    /// directory, and forget the connection if it was one. mc calls
    /// this "free"; what it frees is the panel as much as the handle.
    pub(super) fn free_vfs(&mut self, row: &VfsRow) {
        for index in row.used_by.iter().copied() {
            let home = self.panels[index].local_cwd();
            if let Err(err) = self.panels[index].to_local(home) {
                self.status = Some(format!(" {err} "));
                return;
            }
        }
        if row.kind == VfsKind::Remote {
            self.connections.retain(|(prefix, _)| prefix != &row.target);
        }
        self.status = Some(format!(" freed {} ", row.label));
    }

    /// Look up a live connection by URL prefix, dropping dead ones.
    pub(super) fn connection(&mut self, prefix: &str) -> Option<Arc<dyn RemoteFs>> {
        self.connections.retain(|(_, weak)| weak.strong_count() > 0);
        self.connections
            .iter()
            .find(|(p, _)| p == prefix)
            .and_then(|(_, weak)| weak.upgrade())
    }

    pub(super) fn drain_connect(&mut self) {
        let Some(connect) = self.connect.as_mut() else {
            return;
        };
        while let Ok(event) = connect.handle.events.try_recv() {
            // whatever came - a question, the panel, a failure - the
            // screen has to show it now, not at the next idle frame
            self.dirty = true;
            match event {
                ConnectEvent::Info(msg) => self.status = Some(format!(" {msg} ")),
                ConnectEvent::AskHostKey { fingerprint } => {
                    connect.ask = Some(ConnectAsk::HostKey {
                        fingerprint,
                        yes: false, // safe default
                    });
                }
                ConnectEvent::AskPassword { prompt, echo } => {
                    // the keyring answers once; if that is refused, the
                    // person does, and what they type is kept
                    if let Some(account) = connect.keyring.clone()
                        && !std::mem::replace(&mut connect.keyring_tried, true)
                        && let Some(password) = crate::keyring::lookup(&account)
                    {
                        let _ = connect
                            .handle
                            .replies
                            .send(ConnectReply::Password(password));
                        continue;
                    }
                    let prompt = match connect.keyring.is_some() {
                        true => format!("{prompt} (kept in the keyring)"),
                        false => prompt,
                    };
                    connect.ask = Some(ConnectAsk::Password {
                        prompt,
                        value: String::new(),
                        cursor: 0,
                        echo,
                    });
                }
                ConnectEvent::Ok { fs, start, entries } => {
                    let connect = self.connect.take().expect("connect present");
                    let kept = match (&connect.keyring, &connect.typed) {
                        (Some(account), Some(password)) => crate::keyring::store(account, password),
                        _ => false,
                    };
                    let prefix = fs.prefix().to_string();
                    self.connections.retain(|(p, _)| p != &prefix);
                    self.connections.push((prefix.clone(), Arc::downgrade(&fs)));
                    self.panels[connect.panel].adopt_remote(fs, prefix.clone(), start, entries);
                    let processes = prefix == rcmd_core::procs::PREFIX;
                    let disks = prefix == rcmd_core::disks::PREFIX;
                    self.status = Some(match (prefix == rcmd_core::trashcan::PREFIX, kept) {
                        (true, _) => " the trash: F6 puts back, F8 deletes for good ".into(),
                        _ if disks => {
                            " the disks: Enter opens one in the other panel, F3 tells more, \
                             M-. the kernel's own "
                                .into()
                        }
                        _ if processes => {
                            " the processes: F3 shows one, F8 ends it, S-F8 kills it, C-r again "
                                .into()
                        }
                        (false, true) => {
                            format!(" connected to {prefix} - the keyring keeps the password ")
                        }
                        (false, false) => format!(" connected to {prefix} "),
                    });
                    return;
                }
                ConnectEvent::Err(msg) => {
                    let host = connect.handle.host.clone();
                    self.connect = None;
                    self.status = Some(format!(" {host}: {msg} "));
                    return;
                }
            }
        }
    }

    pub(super) fn on_connect_key(&mut self, key: KeyEvent) {
        let Some(connect) = self.connect.as_mut() else {
            return;
        };
        match connect.ask.as_mut() {
            None => {
                if key.code == KeyCode::Esc {
                    // dropping the handle closes the reply channel; the
                    // worker unblocks and gives up
                    self.connect = None;
                    self.status = Some(" connection cancelled ".into());
                }
            }
            Some(ConnectAsk::HostKey { yes, .. }) => {
                let reply = match key.code {
                    KeyCode::Left | KeyCode::Right | KeyCode::Tab => {
                        *yes = !*yes;
                        None
                    }
                    KeyCode::Enter => Some(*yes),
                    KeyCode::Char('y' | 'Y') => Some(true),
                    KeyCode::Char('n' | 'N') | KeyCode::Esc => Some(false),
                    _ => None,
                };
                if let Some(accept) = reply {
                    let _ = connect.handle.replies.send(ConnectReply::Accept(accept));
                    connect.ask = None;
                    if !accept {
                        self.connect = None;
                        self.status = Some(" host key rejected ".into());
                    }
                }
            }
            Some(ConnectAsk::Password { value, cursor, .. }) => match key.code {
                KeyCode::Esc => {
                    let _ = connect.handle.replies.send(ConnectReply::Cancel);
                    self.connect = None;
                    self.status = Some(" connection cancelled ".into());
                }
                KeyCode::Enter => {
                    let password = std::mem::take(value);
                    if connect.keyring.is_some() {
                        connect.typed = Some(password.clone());
                    }
                    let _ = connect
                        .handle
                        .replies
                        .send(ConnectReply::Password(password));
                    connect.ask = None;
                }
                code => {
                    edit_line(value, cursor, code, key.modifiers);
                }
            },
        }
    }

    /// After F4 on a remote file: upload the scratch copy back if the
    /// editor modified it, then clean up.
    /// The external editor's copy, once the child has exited.
    pub fn finish_remote_edit(&mut self) {
        let Some(edit) = self.remote_edit.take() else {
            return;
        };
        self.upload_remote_edit(edit);
    }

    /// Send a scratch copy back where it came from, if it changed.
    pub(super) fn upload_remote_edit(&mut self, edit: RemoteEdit) {
        if edit.changed() {
            let uploaded = edit.upload();
            self.status = Some(match &uploaded {
                Ok(()) => format!(" uploaded {} ", edit.remote_path.display()),
                Err(err) => format!(
                    " upload failed: {err} - local copy kept at {} ",
                    edit.temp.display()
                ),
            });
            if uploaded.is_err() {
                return; // keep the scratch file for rescue
            }
        }
        let _ = std::fs::remove_file(&edit.temp);
    }
}

impl RemoteEdit {
    /// Whether the scratch copy was saved since it was fetched.
    pub(super) fn changed(&self) -> bool {
        let mtime_now = std::fs::metadata(&self.temp)
            .and_then(|m| m.modified())
            .ok();
        mtime_now != self.mtime_before
    }

    /// Write the scratch copy over the file it came from.
    pub(super) fn upload(&self) -> std::io::Result<()> {
        let writer = self
            .fs
            .writer()
            .ok_or_else(|| std::io::Error::other("read-only filesystem"))?;
        let mut input = std::fs::File::open(&self.temp)?;
        let mut output = writer.open_write(&self.remote_path)?;
        std::io::copy(&mut input, &mut output)?;
        // the flush is the upload's verdict (FsWrite::open_write)
        std::io::Write::flush(&mut output)
    }
}

impl App {
    /// On the way out: the remote files still open in an editor, saved
    /// since they were fetched, go up now - their scratch copies are in
    /// the directory rcmd removes as it exits. One that cannot go up is
    /// copied out of there first, and [`App::take_exit_notes`] says
    /// where. Safe to call twice: each edit is taken as it is done.
    pub fn finish_remote_edits(&mut self) {
        let mut edits: Vec<RemoteEdit> = self.remote_edit.take().into_iter().collect();
        for screen in &mut self.screens {
            if let Screen::Editor(st) = screen
                && matches!(st.follow_up, Some(EditFollowUp::Remote(_)))
                && let Some(EditFollowUp::Remote(edit)) = st.follow_up.take()
            {
                edits.push(edit);
            }
        }
        for edit in edits {
            let failed = match edit.changed() {
                true => edit.upload().err(),
                false => None,
            };
            if let Some(err) = failed {
                let kept = match self.rescue(&edit.temp) {
                    Ok(path) => format!("your changes are kept in {}", path.display()),
                    Err(keep) => format!("and they could not be kept either: {keep}"),
                };
                self.exit_notes.push(format!(
                    "could not upload {}: {err} - {kept}",
                    edit.remote_path.display()
                ));
            }
            let _ = std::fs::remove_file(&edit.temp);
        }
    }

    /// A copy of a scratch file somewhere it outlives rcmd: `rescued/`
    /// beside the state file, private to the user, under a name of its
    /// own that ends in the file's.
    fn rescue(&self, temp: &Path) -> std::io::Result<PathBuf> {
        use std::os::unix::fs::DirBuilderExt as _;
        let base = match &self.files.state {
            Some(state) => state.parent().map(Path::to_path_buf),
            None => state::state_path().and_then(|p| p.parent().map(Path::to_path_buf)),
        };
        let dir = base
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no state directory"))?
            .join("rescued");
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
        // the scratch name is `<random>-<name>`: the name is what counts
        let name = temp
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let name = name.split_once('-').map_or(name.as_str(), |(_, n)| n);
        let (mut out, path) = tempfile::Builder::new()
            .prefix("")
            .suffix(&format!("-{name}"))
            .tempfile_in(&dir)?
            .keep()
            .map_err(|err| err.error)?;
        std::io::copy(&mut std::fs::File::open(temp)?, &mut out)?;
        out.sync_all()?;
        Ok(path)
    }

    /// What the way out has to tell the user once the screen is theirs
    /// again: uploads that failed at quit, and where their copies are.
    pub fn take_exit_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.exit_notes)
    }

    pub(super) fn remote_mkdir(&mut self, value: &str) {
        let panel = &mut self.panels[self.active];
        let path = {
            let raw = Path::new(value);
            if raw.is_absolute() {
                raw.to_path_buf()
            } else {
                panel.cwd.join(raw)
            }
        };
        let made = panel
            .fs
            .writer()
            .ok_or_else(|| std::io::Error::other("read-only filesystem"))
            .and_then(|w| w.mkdir(&normalize(&path)));
        match made {
            Ok(()) => self.fallible(|p| p.reload().map(|()| true)),
            Err(err) => self.status = Some(format!(" mkdir: {err} ")),
        }
    }
}

//! Remote control: the socket `rcmd --remote` talks to, the requests
//! it carries, and the subscribers told when a panel moves.

use super::*;

impl App {
    /// Start listening for `rcmd --remote`. A failure here is worth a
    /// warning and nothing more: the panels work without it.
    pub fn serve_remote(&mut self) -> Option<String> {
        match crate::remote::serve() {
            Ok(server) => {
                self.remote = Some(server);
                None
            }
            Err(err) => Some(format!("remote control off: {err}")),
        }
    }

    /// Whatever arrived on the socket since the last turn of the loop.
    pub(super) fn drain_remote(&mut self) {
        let mut requests = Vec::new();
        if let Some(server) = &self.remote {
            while let Ok(request) = server.requests.try_recv() {
                requests.push(request);
            }
        }
        for request in requests {
            let reply = request.reply.clone();
            if let Some(answer) = self.run_remote(request) {
                let _ = reply.send(answer);
            }
            self.dirty = true;
        }
        self.tell_subscribers();
    }

    /// Tell each subscriber what changed since the last time: where the
    /// active panel is, what the cursor is on, how many are marked.
    fn tell_subscribers(&mut self) {
        if self.subscribers.is_empty() {
            return;
        }
        let panel = &self.panels[self.active];
        let now = Told {
            dir: panel.display_path(),
            cursor: panel
                .selected()
                .map(|e| panel.name_of(e))
                .unwrap_or_default(),
            marked: panel.marked.len(),
        };
        if now == self.told {
            return;
        }
        let mut events = Vec::new();
        if now.dir != self.told.dir {
            events.push(("cd", format!("cd {}", now.dir)));
        }
        if now.cursor != self.told.cursor || now.dir != self.told.dir {
            events.push(("cursor", format!("cursor {}", now.cursor)));
        }
        if now.marked != self.told.marked {
            events.push(("marks", format!("marks {}", now.marked)));
        }
        self.told = now;
        // a subscriber that has gone away is found out by the send
        self.subscribers.retain(|(kinds, tx)| {
            events
                .iter()
                .filter(|(kind, _)| kinds.iter().any(|k| k == kind))
                .all(|(_, line)| tx.send(line.clone()).is_ok())
        });
    }

    /// One request from the socket. The vocabulary is deliberately
    /// small, because `action` is the whole keymap: anything rcmd can be
    /// told to do by a key can be asked for by name. `None` = the answer
    /// comes later - from the person a prompt or a menu asks, or as a
    /// stream of events.
    fn run_remote(&mut self, request: crate::remote::Request) -> Option<String> {
        let line = request.line.as_str();
        let (verb, rest) = match line.split_once(char::is_whitespace) {
            Some((verb, rest)) => (verb, rest.trim()),
            None => (line, ""),
        };
        Some(match verb {
            "" => "error: nothing to do".into(),
            "pwd" => self.panels[self.active].display_path(),
            "other" => self.panels[self.active.other()].display_path(),
            "cursor" => self.panels[self.active]
                .selected()
                .map(|entry| entry.name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            // one path a line, or with -0 one path a NUL: a name with a
            // space in it is still one name
            "marked" => {
                let paths: Vec<String> = self.panels[self.active]
                    .targets()
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect();
                match rest {
                    "-0" => paths.iter().map(|p| format!("{p}\0")).collect(),
                    _ => paths.join("\n"),
                }
            }
            "cd" if !rest.is_empty() => {
                self.navigate(rest);
                "ok".into()
            }
            "select" | "unselect" if !rest.is_empty() => {
                let pattern = rcmd_core::pattern::Pattern {
                    text: rest.to_string(),
                    ..Default::default()
                };
                match self.panels[self.active].mark_pattern(&pattern, verb == "select") {
                    Ok(moved) => format!("{moved}"),
                    Err(err) => format!("error: {err}"),
                }
            }
            "action" if !rest.is_empty() => match keymap::parse_action(rest) {
                Some(action) => {
                    self.run_action(action);
                    "ok".into()
                }
                None => format!("error: no action called {rest}"),
            },
            "status" if !rest.is_empty() => {
                self.status = Some(format!(" {rest} "));
                "ok".into()
            }
            // a list of paths, one a line, becomes the panel's listing
            "panelize" => {
                let panel = &mut self.panels[self.active];
                if !panel.is_local() {
                    return Some("error: panelize needs a local panel".into());
                }
                let cwd = panel.cwd.clone();
                let entries: Vec<_> = request
                    .data
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .filter_map(|l| {
                        let path = cwd.join(l);
                        let mut entry = rcmd_core::entry::stat(&path).ok()?;
                        entry.name = path
                            .strip_prefix(&cwd)
                            .map(|rel| rel.as_os_str().to_os_string())
                            .unwrap_or_else(|_| path.clone().into_os_string());
                        Some(entry)
                    })
                    .collect();
                let count = entries.len();
                let label = if rest.is_empty() {
                    "from a script"
                } else {
                    rest
                };
                panel.panelize(entries, label.to_string());
                format!("{count}")
            }
            "prompt" | "menu" if self.dialog.is_some() || self.fg_job().is_some() => {
                "error: rcmd is busy with a dialog".into()
            }
            "prompt" => {
                let question = if rest.is_empty() { "Answer" } else { rest };
                self.dialog = Some(Dialog::Input(InputDialog::new(
                    format!(" {question} "),
                    "",
                    InputAction::RemoteAnswer(request.reply),
                )));
                return None;
            }
            "menu" => {
                let items: Vec<String> = request
                    .data
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .map(str::to_string)
                    .collect();
                if items.is_empty() {
                    return Some("error: a menu needs its items on stdin, one a line".into());
                }
                self.dialog = Some(Dialog::RemoteMenu(Box::new(RemoteMenu {
                    title: if rest.is_empty() {
                        "Pick one".into()
                    } else {
                        rest.into()
                    },
                    items,
                    selected: 0,
                    reply: request.reply,
                })));
                return None;
            }
            "subscribe" => {
                let mut kinds: Vec<String> = rest.split_whitespace().map(str::to_string).collect();
                if kinds.is_empty() {
                    kinds = vec!["cd".into(), "cursor".into(), "marks".into()];
                }
                if let Some(bad) = kinds
                    .iter()
                    .find(|k| !["cd", "cursor", "marks"].contains(&k.as_str()))
                {
                    return Some(format!("error: {bad} is not one of cd, cursor, marks"));
                }
                self.subscribers.push((kinds, request.reply));
                // what it would have heard had it been listening all along
                self.told = Default::default();
                return None;
            }
            other => format!(
                "error: {other} is not one of cd, select, unselect, action, status, \
                 pwd, other, cursor, marked, panelize, prompt, menu, subscribe"
            ),
        })
    }
}

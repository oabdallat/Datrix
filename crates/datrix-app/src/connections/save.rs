//! Saving a connection, with its password in the OS keyring.

use crate::app::{App, Msg};
use crate::connections::After;
use crate::sessions::SessionsMsg;
use datrix_core::FieldKind;
use iced::Task;

/// `sess` is connection `conn` or one of its databases.
fn nested(sess: &str, conn: &str) -> bool {
    sess == conn || sess.strip_prefix(conn).is_some_and(|r| r.starts_with(" / "))
}

impl App {
    /// Why the form's connection cannot be saved under its name.
    pub(super) fn name_problem(&self) -> Option<String> {
        let f = self.form.as_ref()?;
        let name = f.name.trim();
        if name.is_empty() {
            Some("Give the connection a name".into())
        } else if self.name_taken(name, &f.folder, f.original.as_deref()) {
            Some("A connection with that name already exists in this folder".into())
        } else {
            None
        }
    }

    /// Another connection than `except` is shown as `label` in `folder`.
    pub(crate) fn name_taken(&self, label: &str, folder: &str, except: Option<&str>) -> bool {
        let l = &self.sidebar.layout;
        self.saved.iter().any(|c| Some(c.name.as_str()) != except && l.label_of(&c.name) == label && l.folder_of(&c.name) == folder)
    }

    /// The name to save a connection shown as `label` under. Its password, tabs and history hang on that name, so it is
    /// unique in all folders ("prod (2)"), and stays the same until the label changes. A name something else still goes by is
    /// not free: a connection another window saved, a session open or being opened, or the history of a deleted connection.
    pub(super) fn own_name(&self, label: &str, original: Option<&str>) -> String {
        if let Some(o) = original.filter(|o| self.sidebar.layout.label_of(o) == label) {
            return o.to_string();
        }
        let store = self.store.as_ref();
        // (When the list cannot be read, saving fails too.)
        let stored = store.and_then(|s| s.list().ok()).unwrap_or_default();
        let history = store.and_then(|s| s.history().ok()).unwrap_or_default();
        let sessions = self.connecting.iter().chain(self.sessions.iter().map(|s| &s.name)).chain(history.iter().map(|e| &e.conn));
        let used: std::collections::BTreeSet<&String> = sessions.collect();
        let free = |n: &String| Some(n.as_str()) == original || (self.saved.iter().chain(&stored).all(|c| c.name != *n) && !used.iter().any(|s| nested(s, n)));
        std::iter::once(label.to_string()).chain((2..).map(|i| format!("{label} ({i})"))).find(free).unwrap_or_default()
    }

    /// What to call a session in messages: its connection's shown name, with the folder when another has the same.
    pub(crate) fn conn_title(&self, sess: &str) -> String {
        let l = &self.sidebar.layout;
        let Some(c) = self.saved_of(sess) else {
            // In the history: not to be taken for the connection that has the name now.
            let base = sess.split_once(" / ").map_or(sess, |(b, _)| b);
            let again = self.saved.iter().any(|o| l.label_of(&o.name) == base);
            return if again { format!("{sess} (no longer saved)") } else { sess.to_string() };
        };
        let (label, folder) = (l.label_of(&c.name), l.folder_of(&c.name));
        let db = &sess[c.name.len()..];
        let shared = self.saved.iter().any(|o| o.name != c.name && l.label_of(&o.name) == label);
        if shared && !folder.is_empty() { format!("{folder}/{label}{db}") } else { format!("{label}{db}") }
    }

    pub(super) fn save_connection(&mut self) -> Task<Msg> {
        let Some(cfg) = self.form_config() else { return Task::none() };
        if self.driver_missing(&cfg.driver, &cfg.options) {
            return self.need_driver(After::Save);
        }
        let original = self.form.as_ref().and_then(|f| f.original.clone());
        let fields = self.fields_for(&cfg.driver, &cfg.options);
        let clear_pw = self.form.as_ref().is_some_and(|f| f.clear_pw);
        let mut cfg = cfg;
        // A rename stores the secret under the new name: carry the old one over when the
        // password field was left blank, or the delete of the old entry would destroy it.
        let mut carry_err = None;
        if let (Some(o), Some(s)) = (original.as_deref().filter(|o| *o != cfg.name), &self.store)
            && !clear_pw
            && let Some(old) = self.saved.iter().find(|c| c.name == o)
        {
            match s.resolve(old, &fields) {
                Ok(full) => {
                    for f in fields.iter().filter(|f| f.kind == FieldKind::Password) {
                        if cfg.options.get(f.key).is_none_or(|v| v.is_empty())
                            && let Some(v) = full.options.get(f.key)
                        {
                            cfg.options.insert(f.key.to_string(), v.clone());
                        }
                    }
                    // A password written inside the connection string / URL lives in the keyring under the
                    // old name: put the real text back so saving stores it under the new one.
                    for key in datrix_store::EMBEDDED_KEYS {
                        if cfg.options.get(key).is_some_and(|v| v.contains(datrix_store::PLACEHOLDER))
                            && let Some(v) = full.options.get(key)
                        {
                            cfg.options.insert(key.to_string(), v.clone());
                        }
                    }
                }
                Err(e) => {
                    let blank = fields.iter().any(|f| f.kind == FieldKind::Password && cfg.options.get(f.key).is_none_or(|v| v.is_empty()))
                        || datrix_store::EMBEDDED_KEYS.iter().any(|k| cfg.options.get(*k).is_some_and(|v| v.contains(datrix_store::PLACEHOLDER)));
                    if blank {
                        carry_err = Some(format!("Cannot read the saved password to move it to the new name: {e}. Type the password again or rename later."));
                    }
                }
            }
        }
        let renaming_pending = original.as_deref().filter(|o| *o != cfg.name).is_some_and(|o| !self.pending_sessions(o).is_empty());
        // An open session keeps the mode it was opened with, so the switch closes it.
        let relock = self.saved.iter().find(|c| Some(&c.name) == original.as_ref()).filter(|c| c.read_only() != cfg.read_only()).map(|c| c.name.clone());
        let err = if let Some(e) = carry_err {
            Some(e)
        } else if renaming_pending {
            Some("This connection has uncommitted changes: commit or roll them back before renaming it".to_string())
        } else if relock.as_ref().is_some_and(|o| !self.pending_sessions(o).is_empty()) {
            Some("This connection has uncommitted changes: commit or roll them back before changing Read-only".to_string())
        } else if relock.as_ref().is_some_and(|o| self.connecting.iter().any(|n| nested(n, o))) {
            Some("This connection is being opened: wait for it before changing Read-only".to_string())
        } else if let Some(running) = original.as_deref().filter(|o| *o != cfg.name || relock.is_some()).and_then(|o| self.queries_on(o)) {
            // Both close the connection, which stops what runs on it.
            Some(format!("Still running on this connection: {running}. Wait for it or stop it before changing the name or Read-only"))
        } else if let Some(e) = self.name_problem() {
            Some(e)
        } else {
            match &self.store {
                None => Some("Saved connections are unavailable on this system".to_string()),
                Some(s) => s
                    .save(&cfg, &fields)
                    .and_then(|_| if clear_pw { s.clear_secrets(&cfg.name, &fields) } else { Ok(()) })
                    .and_then(|_| match &original {
                        Some(o) if *o != cfg.name => s.delete(o, &fields),
                        _ => Ok(()),
                    })
                    .and_then(|_| s.list().map(|l| self.saved = l))
                    .err()
                    .map(|e| e.to_string()),
            }
        };
        match err {
            Some(e) => {
                if let Some(f) = &mut self.form {
                    f.note = Some(Err(e));
                }
            }
            None => {
                let mut closed = "";
                if let Some(o) = relock.filter(|o| self.sessions.iter().any(|s| nested(&s.name, o))) {
                    let _ = self.update(Msg::Sessions(SessionsMsg::DisconnectNow(o)));
                    closed = " \u{b7} disconnected, because Read-only changed: connect again";
                }
                if let Some(o) = original.filter(|o| *o != cfg.name) {
                    self.sidebar.layout.rename_conn(&o, &cfg.name);
                    let _ = self.update(Msg::Sessions(SessionsMsg::DisconnectNow(o.clone())));
                    self.move_tabs(&o, Some(&cfg.name));
                }
                if let Some(f) = self.form.take() {
                    self.sidebar.layout.place(&cfg.name, &f.folder);
                    self.sidebar.layout.set_label(&cfg.name, f.name.trim());
                    self.reveal_folder(&f.folder);
                }
                self.save_layout();
                self.status = format!("Saved {}{closed}", self.conn_title(&cfg.name));
            }
        }
        Task::none()
    }
}

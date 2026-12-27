//! The connection fields: opening a saved connection, typing, testing.

use crate::app::{App, Msg};
use crate::connections::{After, CONN_NAME, ConnectionsMsg, Form, FormUi, Step};
use crate::sessions::{SessionsMsg, blocking};
use datrix_core::FieldKind;
use datrix_plugins as plugins;
use datrix_tunnel as tunnel;
use iced::Task;

impl App {
    pub(super) fn edit_connection(&mut self, name: String) -> Task<Msg> {
        let Some(cfg) = self.saved.iter().find(|c| c.name == name).cloned() else { return Task::none() };
        let fields = self.fields_for(&cfg.driver, &cfg.options);
        // A missing driver still opens the form: it shows the install prompt, and the
        // fields (and saved password) fill in once the driver is installed.
        let (full, pw_note) = match self.store.as_ref().map(|s| s.resolve(&cfg, &fields)) {
            Some(Ok(c)) => (c, None),
            Some(Err(e)) => (cfg.clone(), Some(format!("Saved password unavailable ({e}). Leave it blank to keep it."))),
            None => (cfg.clone(), None),
        };
        self.drivers.open = false;
        let need_install = self.driver_missing(&cfg.driver, &cfg.options);
        let ssh_on = full.options.get("ssh_host").is_some_and(|h| !h.trim().is_empty());
        self.form = Some(Form {
            folder: self.sidebar.layout.folder_of(&name).to_string(),
            name: self.sidebar.layout.label_of(&name).to_string(),
            original: Some(name),
            driver: cfg.driver,
            values: full.options,
            note: None,
            busy: false,
            test: 0,
            save_after: false,
            step: Step::Fields,
            need_install,
            after: None,
            ssh_on,
            ui: FormUi::default(),
            pw_note,
            clear_pw: false,
        });
        Task::batch([iced::widget::operation::focus(CONN_NAME), self.ensure_catalog()])
    }

    pub(super) fn duplicate_connection(&mut self, name: String) -> Task<Msg> {
        let t = self.edit_connection(name.clone());
        let (label, folder) = (self.sidebar.layout.label_of(&name), self.sidebar.layout.folder_of(&name));
        let free = std::iter::once(format!("{label} copy")).chain((2..).map(|n| format!("{label} copy {n}"))).find(|n| !self.name_taken(n, folder, None));
        let title = self.conn_title(&name);
        if let Some(f) = self.form.as_mut().filter(|f| f.original.as_ref() == Some(&name)) {
            f.original = None;
            f.name = free.unwrap_or_default();
            // There is no saved password to keep under the new name.
            if f.pw_note.take().is_some() {
                f.note = Some(Err(format!("The password of '{title}' could not be read: type it again.")));
            }
        }
        t
    }

    pub(super) fn delete_connection(&mut self, name: String) -> Task<Msg> {
        if let (Some(store), Some(cfg)) = (&self.store, self.saved.iter().find(|c| c.name == name)) {
            let fields = self.fields_for(&cfg.driver, &cfg.options);
            if let Err(e) = store.delete(&name, &fields) {
                self.status = format!("Delete failed: {e}");
                return Task::none();
            }
        }
        self.saved.retain(|c| c.name != name);
        self.sidebar.layout.forget_conn(&name);
        self.save_layout();
        let t = self.update(Msg::Sessions(SessionsMsg::DisconnectNow(name.clone())));
        self.move_tabs(&name, None);
        t
    }

    pub(super) fn form_field(&mut self, k: String, v: String) -> Task<Msg> {
        let kind = self.form.as_ref().and_then(|f| self.fields_for(&f.driver, &f.values).iter().find(|s| s.key == k).map(|s| s.kind));
        let number = k == "ssh_port" || kind == Some(FieldKind::Number);
        if let Some(f) = &mut self.form {
            let embedded = datrix_store::EMBEDDED_KEYS.contains(&k.as_str()) && datrix_store::extract_embedded_secret(&v).is_some();
            if embedded || (!v.is_empty() && kind == Some(FieldKind::Password)) {
                f.clear_pw = false; // typing a new password replaces the clear request
            }
            f.values.insert(k, if number { v.chars().filter(char::is_ascii_digit).collect() } else { v });
        }
        Task::none()
    }

    pub(super) fn test_connection(&mut self) -> Task<Msg> {
        let Some(mut cfg) = self.form_config() else { return Task::none() };
        if self.driver_missing(&cfg.driver, &cfg.options) {
            return self.need_driver(After::Test);
        }
        let id = self.next_id;
        self.next_id += 1;
        if let Some(f) = &mut self.form {
            f.test = id;
            f.busy = true;
            f.note = None;
        }
        let reg = self.registry.clone();
        Task::perform(
            blocking(move || {
                let _tunnel = tunnel::apply(&mut cfg.options)?; // closed when this returns
                plugins::jdbc::prepare(&mut cfg.options)?;
                reg.connect(&cfg).map(|_| ()).map_err(|e| e.to_string())
            }),
            move |v| Msg::Connections(ConnectionsMsg::TestDone(id, v)),
        )
    }

    /// Tried first with the form still open: when it fails, what was typed is there to be corrected.
    pub(super) fn save_and_connect(&mut self) -> Task<Msg> {
        if self.form.as_ref().is_none_or(|f| f.busy) {
            return Task::none();
        }
        let bad = self.name_problem();
        let t = if bad.is_some() { Task::none() } else { self.test_connection() };
        if let Some(f) = &mut self.form {
            f.save_after = f.busy;
            if let Some(e) = bad {
                f.note = Some(Err(e));
            }
        }
        t
    }

    pub(super) fn tested(&mut self, id: u64, r: Result<(), String>) -> Task<Msg> {
        let Some(f) = self.form.as_mut().filter(|f| f.test == id) else { return Task::none() };
        f.busy = false;
        let save = std::mem::take(&mut f.save_after) && r.is_ok();
        f.note = Some(r.map(|_| "Connection successful".to_string()));
        if !save {
            return Task::none();
        }
        let name = self.form_config().map(|c| c.name).unwrap_or_default();
        let t = self.update(Msg::Connections(ConnectionsMsg::FormSave));
        if self.form.is_none() { Task::batch([t, self.update(Msg::Sessions(SessionsMsg::Connect(name)))]) } else { t }
    }

    pub(super) fn clear_password(&mut self) -> Task<Msg> {
        let keys: Vec<String> = match self.form.as_ref() {
            Some(f) => self.fields_for(&f.driver, &f.values).iter().filter(|s| s.kind == FieldKind::Password).map(|s| s.key.to_string()).collect(),
            None => vec![],
        };
        if let Some(f) = &mut self.form {
            for k in keys {
                f.values.remove(&k);
            }
            f.clear_pw = true;
            f.pw_note = None;
        }
        Task::none()
    }
}

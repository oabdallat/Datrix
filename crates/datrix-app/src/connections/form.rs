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
            original: Some(name.clone()),
            name,
            driver: cfg.driver,
            values: full.options,
            note: None,
            busy: false,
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
        self.update(Msg::Sessions(SessionsMsg::DisconnectNow(name)))
    }

    pub(super) fn form_field(&mut self, k: String, v: String) -> Task<Msg> {
        if let Some(f) = &mut self.form {
            if !v.is_empty() {
                f.clear_pw = false; // typing a new password replaces the clear request
            }
            f.values.insert(k, v);
        }
        Task::none()
    }

    pub(super) fn test_connection(&mut self) -> Task<Msg> {
        let Some(mut cfg) = self.form_config() else { return Task::none() };
        if self.driver_missing(&cfg.driver, &cfg.options) {
            return self.need_driver(After::Test);
        }
        if let Some(f) = &mut self.form {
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
            |v| Msg::Connections(ConnectionsMsg::TestDone(v)),
        )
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

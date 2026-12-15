//! New connection, steps 1 and 2: the database, then the way to reach it.

use crate::app::{App, Msg};
use crate::connections::wizard_view::DRIVER_SEARCH;
use crate::connections::{CONN_NAME, ConnectionsMsg, Form, FormTab, FormUi, Step, providers};
use iced::Task;
use std::collections::BTreeMap;
use std::time::Instant;

impl App {
    pub(super) fn select_driver(&mut self, id: String) -> Task<Msg> {
        let now = Instant::now();
        let twice = self.form.as_ref().and_then(|f| f.ui.last.as_ref()).is_some_and(|(l, at)| *l == id && now.duration_since(*at).as_millis() < 450);
        if let Some(f) = &mut self.form {
            f.ui.sel = Some(id.clone());
            f.ui.last = Some((id.clone(), now));
        }
        if twice { self.update(Msg::Connections(ConnectionsMsg::PickDriver(id))) } else { Task::none() }
    }

    pub(super) fn new_connection(&mut self) -> Task<Msg> {
        self.drivers.open = false;
        self.form = Some(Form {
            original: None,
            name: String::new(),
            values: BTreeMap::new(),
            driver: String::new(),
            note: None,
            busy: false,
            test: 0,
            save_after: false,
            folder: String::new(),
            step: Step::Pick,
            need_install: false,
            after: None,
            ssh_on: false,
            ui: FormUi::default(),
            pw_note: None,
            clear_pw: false,
        });
        Task::batch([iced::widget::operation::focus(DRIVER_SEARCH), self.ensure_catalog()])
    }

    pub(super) fn pick_driver(&mut self, id: String) -> Task<Msg> {
        let several = providers::PROVIDERS.iter().any(|p| p.id == id);
        let id = providers::default_pick(&id);
        let (driver, defaults) = self.pick_defaults(&id);
        let missing = self.driver_missing(&driver, &defaults);
        if let Some(f) = &mut self.form {
            f.driver = driver;
            f.note = None;
            f.values = defaults;
            f.step = if several { Step::Driver } else { Step::Fields };
            f.need_install = false;
            f.after = None;
        }
        Task::batch([iced::widget::operation::focus(CONN_NAME), if missing { self.ensure_catalog() } else { Task::none() }])
    }

    /// Switch the open form to another way of reaching the same database (native, JDBC, ODBC).
    pub(super) fn set_variant(&mut self, pick: String) -> Task<Msg> {
        let Some(f) = &self.form else { return Task::none() };
        let (old_driver, old_values) = (f.driver.clone(), f.values.clone());
        let old_defaults = self.pick_defaults(&providers::pick_of(&old_driver, &old_values)).1;
        let (driver, mut values) = self.pick_defaults(&pick);
        // Keep what was typed: connection details carry over, a port still at its default follows the driver.
        for k in ["host", "database", "user", "password", "tls", "verify", "ssh_host", "ssh_port", "ssh_user", "ssh_key"] {
            if let Some(v) = old_values.get(k).filter(|v| !v.is_empty()) {
                values.insert(k.into(), v.clone());
            }
        }
        if old_values.get("port") != old_defaults.get("port")
            && let Some(p) = old_values.get("port")
        {
            values.insert("port".into(), p.clone());
        }
        // Into a provider's ODBC variant: the typed server details go into its connection string.
        if let (Some(p), Some(d)) = (values.get("odbc_provider").cloned(), values.get("odbc_provider").and_then(|p| providers::odbc_driver(p)))
            && let Some(host) = old_values.get("host").filter(|h| !h.is_empty())
        {
            let (def_port, def_db) = providers::odbc_defaults(&p);
            let get = |k: &str, def: &str| old_values.get(k).filter(|v| !v.is_empty()).cloned().unwrap_or_else(|| def.to_string());
            values.insert("connection_string".into(), providers::odbc_conn_string(&p, d, host, &get("port", def_port), &get("database", def_db)));
        }
        let missing = self.driver_missing(&driver, &values);
        if let Some(f) = &mut self.form {
            f.driver = driver;
            f.values = values;
            f.note = None;
            f.need_install = false;
            f.after = None;
            f.ui.tab = FormTab::General;
        }
        if missing { self.ensure_catalog() } else { Task::none() }
    }

    pub(super) fn form_back(&mut self) -> Task<Msg> {
        if let Some(f) = &mut self.form {
            let pick = providers::pick_of(&f.driver, &f.values);
            let several = providers::provider_of(&pick).is_some();
            f.step = if f.step == Step::Fields && several { Step::Driver } else { Step::Pick };
            f.note = None;
            f.need_install = false;
            f.after = None;
        }
        Task::none()
    }

    /// A pick id (`postgres`, `jdbc:oracle`) whose driver or jars are not installed.
    pub(super) fn pick_missing(&self, pick: &str) -> bool {
        let (d, p) = providers::split_pick(pick);
        let o: BTreeMap<String, String> = p.map(|(k, v)| (k.to_string(), v)).into_iter().collect();
        self.driver_missing(&d, &o)
    }

    /// Driver id and starting field values of a pick id.
    fn pick_defaults(&self, pick: &str) -> (String, BTreeMap<String, String>) {
        let (driver, preset) = providers::split_pick(pick);
        let mut defaults: BTreeMap<String, String> = BTreeMap::new();
        if let Some((k, v)) = &preset {
            defaults.insert(k.to_string(), v.clone());
        }
        for f in self.fields_for(&driver, &defaults) {
            defaults.insert(f.key.to_string(), f.default.to_string());
        }
        // A provider's ODBC variant starts from a connection string naming its installed driver.
        if let Some(("odbc_provider", p)) = preset.as_ref().map(|(k, v)| (*k, v.as_str()))
            && let Some(d) = providers::odbc_driver(p)
        {
            let (port, db) = providers::odbc_defaults(p);
            defaults.insert("connection_string".into(), providers::odbc_conn_string(p, d, "localhost", port, db));
        }
        // The catalog's port when it is loaded, else the built-in table, so the field is never blank.
        if let Some(p) = preset.as_ref().filter(|(k, _)| *k == "jdbc_driver").map(|(_, v)| v.as_str()) {
            let port = self.jdbc_def(p).map(|d| d.default_port.clone()).filter(|s| !s.is_empty()).or_else(|| providers::jdbc_default_port(p).map(String::from));
            if let Some(port) = port {
                defaults.insert("port".into(), port);
            }
        }
        (driver, defaults)
    }
}

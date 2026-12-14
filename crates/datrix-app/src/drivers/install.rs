//! Loading the catalog, installing and removing drivers, and carrying on with what needed one.

use crate::app::{App, Msg};
use crate::connections::{After, ConnectionsMsg};
use crate::drivers::DriversMsg;
use crate::drivers::trust::{PUBLISHER_KEY, catalog_source};
use crate::sessions::{SessionsMsg, blocking};
use datrix_core::Registry;
use datrix_plugins as plugins;
use iced::Task;
use std::sync::Arc;

/// SQLite is built in; every other driver is an installed plugin.
pub(crate) fn build_registry() -> (Registry, Vec<String>) {
    let mut r = Registry::default();
    r.register(Box::new(datrix_sqlite::SqliteDriver));
    let warnings = plugins::plugins_dir().map(|d| plugins::register_installed(&mut r, &d)).unwrap_or_default();
    (r, warnings)
}

impl App {
    pub(super) fn plugin_installed(&mut self, r: Result<plugins::Manifest, String>) -> Task<Msg> {
        self.drivers.busy = None;
        self.drivers.progress = None;
        let mut next = None;
        self.drivers.note = Some(match r {
            Ok(m) => {
                self.reload_registry();
                next = self.driver_ready(&m.id);
                Ok(format!("Installed {} {}", m.name, m.version))
            }
            Err(e) => Err(e),
        });
        match next {
            Some(m) => self.update(m),
            None => Task::none(),
        }
    }

    /// Install a catalog JDBC driver's jars (and the generic JDBC plugin first, when it is missing).
    pub(super) fn install_jdbc(&mut self, def: Box<plugins::JdbcDef>, plugin: Option<plugins::CatalogEntry>, java: Option<Box<plugins::JavaDef>>) -> Task<Msg> {
        let Some(dir) = plugins::jdbc::jdbc_dir() else { return Task::none() };
        let (pdir, jdir) = (plugins::plugins_dir(), plugins::java::java_dir());
        let prog = self.start_job(format!("jdbc:{}", def.id));
        Task::perform(
            blocking(move || {
                if let (Some(j), Some(jd)) = (&java, &jdir) {
                    plugins::java::install_java(jd, j, &prog)?; // Java runtime, when the computer has none
                }
                if let (Some(entry), Some(pd)) = (&plugin, &pdir) {
                    plugins::install(pd, entry, &prog)?; // the generic JDBC plugin itself
                }
                plugins::jdbc::install_jdbc(&dir, &def, "", &prog)?; // jar urls were resolved when the catalog loaded
                Ok(format!("{} {}", def.name, def.version))
            }),
            |v| Msg::Drivers(DriversMsg::JdbcInstalled(v)),
        )
    }

    pub(super) fn jdbc_installed(&mut self, r: Result<String, String>) -> Task<Msg> {
        self.drivers.busy = None;
        self.drivers.progress = None;
        self.reload_registry();
        let next = if r.is_ok() { self.driver_ready("jdbc") } else { None };
        self.drivers.note = Some(r.map(|n| format!("Installed {n}")));
        match next {
            Some(m) => self.update(m),
            None => Task::none(),
        }
    }

    pub(super) fn remove_plugin(&mut self, id: String) -> Task<Msg> {
        if let Some(dir) = plugins::plugins_dir() {
            self.drivers.note = Some(match plugins::uninstall(&dir, &id) {
                Ok(()) => {
                    self.reload_registry();
                    Ok(format!("Removed {id}"))
                }
                Err(e) => Err(e),
            });
        }
        Task::none()
    }

    /// Loads the signed catalog once (and again after a failure when asked to retry).
    pub(super) fn load_catalog(&mut self) -> Task<Msg> {
        let Some(src) = catalog_source() else {
            // No signed catalog: offer what ships with this build (plugins beside the app, pinned JDBC/Java).
            self.drivers.catalog = None;
            self.drivers.catalog_loading = true;
            return Task::perform(
                blocking(|| {
                    let dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())).ok_or("cannot locate the app folder")?;
                    Ok(plugins::bundled_catalog(&dir))
                }),
                |v| Msg::Drivers(DriversMsg::CatalogLoaded(v)),
            );
        };
        self.drivers.catalog = None;
        self.drivers.catalog_loading = true;
        Task::perform(
            blocking(move || {
                let key = plugins::parse_pubkey(PUBLISHER_KEY)?;
                plugins::load_catalog(&src, &key)
            }),
            |v| Msg::Drivers(DriversMsg::CatalogLoaded(v)),
        )
    }

    pub(crate) fn ensure_catalog(&mut self) -> Task<Msg> {
        if self.drivers.catalog.is_none() && !self.drivers.catalog_loading { self.load_catalog() } else { Task::none() }
    }

    /// After an install: fills the open form for that driver (defaults, saved password) and, when
    /// the form was opened by Connect, closes it and returns the connection to connect.
    fn driver_ready(&mut self, id: &str) -> Option<Msg> {
        let opts = self.form.as_ref().map(|f| f.values.clone()).unwrap_or_default();
        let fields = self.fields_for(id, &opts);
        let f = self.form.as_mut().filter(|f| f.driver == id)?;
        for spec in &fields {
            f.values.entry(spec.key.to_string()).or_insert_with(|| spec.default.to_string());
        }
        let saved = f.original.as_ref().and_then(|o| self.saved.iter().find(|c| c.name == *o));
        if let (Some(cfg), Some(store)) = (saved, &self.store)
            && let Ok(full) = store.resolve(cfg, &fields)
        {
            for (k, v) in full.options {
                f.values.entry(k).or_insert(v);
            }
        }
        f.need_install = false;
        match f.after.take()? {
            After::Test => Some(Msg::Connections(ConnectionsMsg::FormTest)),
            After::Save => Some(Msg::Connections(ConnectionsMsg::FormSave)),
            After::Connect => {
                let name = f.original.clone()?;
                self.form = None;
                Some(Msg::Sessions(SessionsMsg::Connect(name)))
            }
        }
    }

    /// Test or Save needs a driver that is not installed: ask to install it, then carry on.
    pub(crate) fn need_driver(&mut self, after: After) -> Task<Msg> {
        if let Some(f) = &mut self.form {
            f.need_install = true;
            f.after = Some(after);
            f.note = None;
        }
        self.drivers.note = None;
        self.ensure_catalog()
    }

    /// Marks `key` busy and returns the progress handle the worker thread reports into.
    pub(super) fn start_job(&mut self, key: String) -> Arc<plugins::Progress> {
        let p = plugins::Progress::new();
        self.drivers.busy = Some(key);
        self.drivers.progress = Some(p.clone());
        self.drivers.note = None;
        p
    }

    pub(super) fn refresh_java(&mut self) {
        self.drivers.system_java = plugins::java::system_java().is_some();
        self.drivers.java = plugins::java::java_dir().and_then(|d| plugins::java::installed_java(&d)).map(|(d, _)| d);
    }

    /// The runtime to download alongside a JDBC driver: only when neither the OS nor Datrix has Java.
    pub(crate) fn java_needed(&self) -> Option<plugins::JavaDef> {
        let cat = self.drivers.catalog.as_ref().and_then(|c| c.as_ref().ok())?;
        if self.drivers.system_java || self.drivers.java.is_some() { None } else { cat.java.first().cloned() }
    }

    pub(super) fn reload_registry(&mut self) {
        let (reg, warnings) = build_registry();
        self.registry = Arc::new(reg);
        self.drivers.installed = plugins::plugins_dir().map(|d| plugins::installed(&d).0).unwrap_or_default();
        self.drivers.jdbc = plugins::jdbc::jdbc_dir().map(|d| plugins::jdbc::installed_jdbc(&d)).unwrap_or_default();
        self.refresh_java();
        if let Some(w) = warnings.first() {
            self.status = w.clone();
        }
    }
}

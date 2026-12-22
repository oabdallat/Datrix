//! Drivers & plugins: what is installed, what the catalog offers, and which fields a driver needs.

pub(crate) mod install;
pub(crate) mod trust;
mod view;

use crate::app::{App, Msg};
use crate::sessions::blocking;
use datrix_plugins as plugins;
use iced::Task;
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub(crate) enum DriversMsg {
    Filter(DrvFilter),
    Search(String),
    Show,
    Close,
    CatalogLoaded(Result<plugins::Catalog, String>),
    InstallPlugin(plugins::CatalogEntry),
    PluginInstalled(Result<plugins::Manifest, String>),
    /// Install a catalog JDBC driver's jars (and the generic JDBC plugin first, when it is missing).
    InstallJdbc(Box<plugins::JdbcDef>, Option<plugins::CatalogEntry>, Option<Box<plugins::JavaDef>>),
    InstallJava(Box<plugins::JavaDef>),
    RemoveJava,
    CancelInstall,
    JdbcInstalled(Result<String, String>),
    RemoveJdbc(String),
    RemovePlugin(String),
    RetryCatalog,
}

/// The catalog JDBC driver a connection uses, if any (`jdbc_driver` option of the generic JDBC plugin).
pub(crate) fn jdbc_preset<'a>(driver: &str, options: &'a BTreeMap<String, String>) -> Option<&'a str> {
    if driver == "jdbc" { options.get("jdbc_driver").map(String::as_str).filter(|s| !s.is_empty()) } else { None }
}

/// Filter of the Drivers page.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub(crate) enum DrvFilter {
    #[default]
    All,
    Installed,
    Updates,
}

/// The Drivers page and what is installed.
#[derive(Default)]
pub(crate) struct State {
    pub(crate) open: bool,
    pub(crate) catalog: Option<Result<plugins::Catalog, String>>,
    pub(crate) catalog_loading: bool,
    pub(crate) installed: Vec<plugins::Manifest>,
    /// Catalog JDBC drivers whose jars are installed.
    pub(crate) jdbc: Vec<plugins::JdbcDef>,
    pub(crate) busy: Option<String>,
    /// Live download state while something installs (shown as a bar with Cancel).
    pub(crate) progress: Option<Arc<plugins::Progress>>,
    /// The Java runtime Datrix downloaded, if any.
    pub(crate) java: Option<plugins::JavaDef>,
    /// Java the OS already has (JAVA_HOME / PATH).
    pub(crate) system_java: bool,
    pub(crate) note: Option<Result<String, String>>,
    pub(crate) filter: DrvFilter,
    pub(crate) search: String,
}

impl App {
    pub(crate) fn update_drivers(&mut self, msg: DriversMsg) -> Task<Msg> {
        match msg {
            DriversMsg::Filter(f) => {
                self.drivers.filter = f;
                Task::none()
            }
            DriversMsg::Search(s) => {
                self.drivers.search = s;
                Task::none()
            }
            DriversMsg::Show => {
                self.form = None;
                self.drivers.open = true;
                self.drivers.note = None;
                self.reload_registry();
                self.load_catalog()
            }
            DriversMsg::Close => {
                self.drivers.open = false;
                Task::none()
            }
            DriversMsg::CatalogLoaded(r) => {
                self.drivers.catalog = Some(r);
                self.drivers.catalog_loading = false;
                Task::none()
            }
            DriversMsg::RetryCatalog => self.load_catalog(),
            DriversMsg::InstallPlugin(entry) => {
                let Some(dir) = plugins::plugins_dir() else { return Task::none() };
                let prog = self.start_job(entry.id.clone());
                Task::perform(blocking(move || plugins::install(&dir, &entry, &prog)), |v| Msg::Drivers(DriversMsg::PluginInstalled(v)))
            }
            DriversMsg::PluginInstalled(r) => self.plugin_installed(r),
            DriversMsg::InstallJdbc(def, plugin, java) => self.install_jdbc(def, plugin, java),
            DriversMsg::JdbcInstalled(r) => self.jdbc_installed(r),
            DriversMsg::InstallJava(def) => {
                let Some(dir) = plugins::java::java_dir() else { return Task::none() };
                let prog = self.start_job("java".into());
                Task::perform(blocking(move || plugins::java::install_java(&dir, &def, &prog).map(|_| format!("Java runtime {}", def.version))), |v| Msg::Drivers(DriversMsg::JdbcInstalled(v)))
            }
            DriversMsg::RemoveJava => {
                if let Some(dir) = plugins::java::java_dir() {
                    self.drivers.note = Some(plugins::java::uninstall_java(&dir).map(|_| "Removed the Java runtime".to_string()));
                    self.refresh_java();
                }
                Task::none()
            }
            DriversMsg::CancelInstall => {
                if let Some(p) = &self.drivers.progress {
                    p.cancel();
                }
                Task::none()
            }
            DriversMsg::RemoveJdbc(id) => {
                if let Some(dir) = plugins::jdbc::jdbc_dir() {
                    self.drivers.note = Some(plugins::jdbc::uninstall_jdbc(&dir, &id).map(|_| format!("Removed {id}")));
                    self.reload_registry();
                }
                Task::none()
            }
            DriversMsg::RemovePlugin(id) => self.remove_plugin(id),
        }
    }

    /// The driver's own fields once installed; the built-in table before that, so the form can be
    /// filled in (and the password stored) before any download.
    fn fields_of(&self, driver: &str) -> Vec<datrix_core::FieldSpec> {
        self.registry.get(driver).map(|d| d.fields()).unwrap_or_else(|| datrix_core::known_fields(driver))
    }

    /// Like [`Self::fields_of`], but a catalog JDBC connection (`jdbc_driver` set) has its own list.
    pub(crate) fn fields_for(&self, driver: &str, options: &BTreeMap<String, String>) -> Vec<datrix_core::FieldSpec> {
        match jdbc_preset(driver, options) {
            Some(p) => {
                let mut v = datrix_core::known_fields("jdbc-preset");
                v.retain(|s| s.key != "tls" || plugins::jdbc::tls_off_suffix(p).is_some());
                v
            }
            None => self.fields_of(driver),
        }
    }

    /// The plugin itself, or (for a catalog JDBC driver) its jars, are not installed.
    pub(crate) fn driver_missing(&self, driver: &str, options: &BTreeMap<String, String>) -> bool {
        self.registry.get(driver).is_none() || jdbc_preset(driver, options).is_some_and(|id| !self.drivers.jdbc.iter().any(|d| d.id == id))
    }

    /// A catalog JDBC definition: the newest one from the catalog, else the installed copy.
    pub(crate) fn jdbc_def(&self, id: &str) -> Option<&plugins::JdbcDef> {
        let cat = self.drivers.catalog.as_ref().and_then(|c| c.as_ref().ok());
        cat.and_then(|c| c.jdbc.iter().find(|d| d.id == id)).or_else(|| self.drivers.jdbc.iter().find(|d| d.id == id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_jdbc_connections_are_recognised() {
        let with = |k: &str, v: &str| BTreeMap::from([(k.to_string(), v.to_string())]);
        assert_eq!(jdbc_preset("jdbc", &with("jdbc_driver", "oracle")), Some("oracle"));
        assert_eq!(jdbc_preset("jdbc", &with("jdbc_driver", "")), None); // custom JDBC
        assert_eq!(jdbc_preset("jdbc", &BTreeMap::new()), None);
        assert_eq!(jdbc_preset("postgres", &with("jdbc_driver", "oracle")), None);
    }
}

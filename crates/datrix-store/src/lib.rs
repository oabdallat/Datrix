//! Saved connections. Non-secret options go to `connections.json` in the user config dir;
//! every `Password` field goes to the OS keyring. If the keyring is unavailable, saving fails
//! rather than silently writing secrets to disk.

mod layout;
pub use layout::Layout;

use datrix_core::{ConnectionConfig, FieldKind, FieldSpec};
use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("io: {0}")]
    Io(String),
    #[error("keyring: {0}")]
    Keyring(String),
}
type Result<T> = std::result::Result<T, StoreError>;

pub trait SecretStore {
    fn set(&self, key: &str, value: &str) -> Result<()>;
    fn get(&self, key: &str) -> Result<Option<String>>;
    fn delete(&self, key: &str) -> Result<()>;
}

pub struct OsKeyring;

impl OsKeyring {
    fn entry(key: &str) -> Result<keyring::Entry> {
        keyring::Entry::new("datrix", key).map_err(|e| StoreError::Keyring(e.to_string()))
    }
}

impl SecretStore for OsKeyring {
    fn set(&self, key: &str, value: &str) -> Result<()> {
        Self::entry(key)?.set_password(value).map_err(|e| StoreError::Keyring(e.to_string()))
    }
    fn get(&self, key: &str) -> Result<Option<String>> {
        match Self::entry(key)?.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(StoreError::Keyring(e.to_string())),
        }
    }
    fn delete(&self, key: &str) -> Result<()> {
        match Self::entry(key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(StoreError::Keyring(e.to_string())),
        }
    }
}

pub struct Store<S: SecretStore = OsKeyring> {
    file: PathBuf,
    secrets: S,
}

fn secret_key(conn: &str, field: &str) -> String {
    format!("{conn}/{field}")
}

impl Store<OsKeyring> {
    pub fn open_default() -> Result<Self> {
        let dir = dirs::config_dir().ok_or_else(|| StoreError::Io("no config directory".into()))?.join("datrix");
        Ok(Self::new(dir.join("connections.json"), OsKeyring))
    }
}

/// Preferences of the desktop UI.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct UiSettings {
    /// The theme in effect last time (used until the system theme is known).
    pub dark: bool,
    /// "system" (default), "dark" or "light".
    pub mode: String,
    /// Accent identity: "amber", "cobalt" or "coral".
    pub look: String,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self { dark: true, mode: "system".into(), look: "amber".into() }
    }
}

impl<S: SecretStore> Store<S> {
    pub fn new(file: PathBuf, secrets: S) -> Self {
        Self { file, secrets }
    }

    /// Folder layout of the connection list (`layout.json` beside `connections.json`).
    pub fn layout(&self) -> Result<Layout> {
        match std::fs::read(self.file.with_file_name("layout.json")) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| StoreError::Io(e.to_string())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Layout::default()),
            Err(e) => Err(StoreError::Io(e.to_string())),
        }
    }

    pub fn save_layout(&self, l: &Layout) -> Result<()> {
        let io = |e: std::io::Error| StoreError::Io(e.to_string());
        let file = self.file.with_file_name("layout.json");
        if let Some(p) = file.parent() {
            std::fs::create_dir_all(p).map_err(io)?;
        }
        let tmp = file.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(l).map_err(|e| StoreError::Io(e.to_string()))?).map_err(io)?;
        std::fs::rename(&tmp, &file).map_err(io)
    }

    /// UI preferences (`ui.json` beside `connections.json`); defaults when missing or unreadable.
    pub fn ui_settings(&self) -> UiSettings {
        std::fs::read(self.file.with_file_name("ui.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save_ui_settings(&self, s: &UiSettings) -> Result<()> {
        let io = |e: std::io::Error| StoreError::Io(e.to_string());
        let file = self.file.with_file_name("ui.json");
        if let Some(p) = file.parent() {
            std::fs::create_dir_all(p).map_err(io)?;
        }
        std::fs::write(&file, serde_json::to_vec_pretty(s).map_err(|e| StoreError::Io(e.to_string()))?).map_err(io)
    }

    /// Saved connections without secrets.
    pub fn list(&self) -> Result<Vec<ConnectionConfig>> {
        match std::fs::read(&self.file) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| StoreError::Io(e.to_string())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
            Err(e) => Err(StoreError::Io(e.to_string())),
        }
    }

    fn write(&self, all: &[ConnectionConfig]) -> Result<()> {
        let io = |e: std::io::Error| StoreError::Io(e.to_string());
        if let Some(p) = self.file.parent() {
            std::fs::create_dir_all(p).map_err(io)?;
        }
        let tmp = self.file.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(all).map_err(|e| StoreError::Io(e.to_string()))?).map_err(io)?;
        std::fs::rename(&tmp, &self.file).map_err(io) // atomic replace: no torn file on crash
    }

    /// Inserts or replaces by name. `fields` are the driver's form fields (to find secrets).
    pub fn save(&self, cfg: &ConnectionConfig, fields: &[FieldSpec]) -> Result<()> {
        let mut clean = cfg.clone();
        for f in fields.iter().filter(|f| f.kind == FieldKind::Password) {
            if let Some(v) = clean.options.remove(f.key) {
                if v.is_empty() {
                    self.secrets.delete(&secret_key(&cfg.name, f.key))?;
                } else {
                    self.secrets.set(&secret_key(&cfg.name, f.key), &v)?;
                }
            }
        }
        let mut all = self.list()?;
        all.retain(|c| c.name != cfg.name);
        all.push(clean);
        all.sort_by_key(|a| a.name.to_lowercase());
        self.write(&all)
    }

    /// Returns the config with secrets filled in, ready to connect.
    pub fn resolve(&self, cfg: &ConnectionConfig, fields: &[FieldSpec]) -> Result<ConnectionConfig> {
        let mut full = cfg.clone();
        for f in fields.iter().filter(|f| f.kind == FieldKind::Password) {
            if let Some(v) = self.secrets.get(&secret_key(&cfg.name, f.key))? {
                full.options.insert(f.key.to_string(), v);
            }
        }
        Ok(full)
    }

    pub fn delete(&self, name: &str, fields: &[FieldSpec]) -> Result<()> {
        for f in fields.iter().filter(|f| f.kind == FieldKind::Password) {
            self.secrets.delete(&secret_key(name, f.key))?;
        }
        let mut all = self.list()?;
        all.retain(|c| c.name != name);
        self.write(&all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, collections::HashMap};

    #[derive(Default)]
    struct Mem(RefCell<HashMap<String, String>>);
    impl SecretStore for Mem {
        fn set(&self, k: &str, v: &str) -> Result<()> {
            self.0.borrow_mut().insert(k.into(), v.into());
            Ok(())
        }
        fn get(&self, k: &str) -> Result<Option<String>> {
            Ok(self.0.borrow().get(k).cloned())
        }
        fn delete(&self, k: &str) -> Result<()> {
            self.0.borrow_mut().remove(k);
            Ok(())
        }
    }

    #[test]
    fn ui_settings_round_trip_and_default() {
        let dir = std::env::temp_dir().join(format!("datrix-ui-test-{}", std::process::id()));
        let store = Store::new(dir.join("c.json"), Mem::default());
        assert!(store.ui_settings().dark, "dark by default");
        store.save_ui_settings(&UiSettings { dark: false, mode: "light".into(), look: "coral".into() }).unwrap();
        assert!(!store.ui_settings().dark);
        assert_eq!(store.ui_settings().look, "coral");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn secrets_never_hit_disk() {
        let dir = std::env::temp_dir().join(format!("datrix-store-test-{}", std::process::id()));
        let store = Store::new(dir.join("c.json"), Mem::default());
        let fields = [
            FieldSpec::new("host", "Host", FieldKind::Text, ""),
            FieldSpec::new("password", "Password", FieldKind::Password, ""),
        ];
        let cfg = ConnectionConfig {
            name: "prod".into(),
            driver: "postgres".into(),
            options: [("host", "h"), ("password", "hunter2")].into_iter().map(|(a, b)| (a.into(), b.into())).collect(),
        };
        store.save(&cfg, &fields).unwrap();
        let raw = std::fs::read_to_string(dir.join("c.json")).unwrap();
        assert!(!raw.contains("hunter2") && raw.contains("\"host\""));
        assert!(!store.list().unwrap()[0].options.contains_key("password"));
        assert_eq!(store.resolve(&store.list().unwrap()[0], &fields).unwrap().options["password"], "hunter2");
        store.delete("prod", &fields).unwrap();
        assert!(store.list().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }
}

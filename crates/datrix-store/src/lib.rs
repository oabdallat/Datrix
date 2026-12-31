//! Saved connections. Non-secret options go to `connections.json` in the user config dir;
//! every `Password` field goes to the OS keyring. If the keyring is unavailable, saving fails
//! rather than silently writing secrets to disk.

mod history;
mod layout;
pub use history::{HISTORY_MAX, HistoryEntry};
pub use layout::Layout;

use datrix_core::{ConnectionConfig, FieldKind, FieldSpec};
use std::collections::BTreeMap;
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

fn keyring_error(e: keyring::Error) -> StoreError {
    // A snap reaches the keyring only after the user allows it, and the keyring crate remembers its first failure until
    // the program ends.
    let snap = cfg!(target_os = "linux") && std::env::current_exe().is_ok_and(|p| p.starts_with("/snap"));
    StoreError::Keyring(if snap { format!("{e}. To let Datrix use it, run: sudo snap connect datrix:password-manager-service, then restart Datrix") } else { e.to_string() })
}

impl OsKeyring {
    fn entry(key: &str) -> Result<keyring::Entry> {
        keyring::Entry::new("datrix", key).map_err(keyring_error)
    }
}

impl SecretStore for OsKeyring {
    fn set(&self, key: &str, value: &str) -> Result<()> {
        Self::entry(key)?.set_password(value).map_err(keyring_error)
    }
    fn get(&self, key: &str) -> Result<Option<String>> {
        match Self::entry(key)?.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(keyring_error(e)),
        }
    }
    fn delete(&self, key: &str) -> Result<()> {
        match Self::entry(key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(keyring_error(e)),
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

/// Text fields that may carry a password inside them (ODBC connection string, JDBC URL).
pub const EMBEDDED_KEYS: [&str; 2] = ["connection_string", "url"];
/// Stands in for the password in the saved file; the real value lives in the keyring.
pub const PLACEHOLDER: &str = "${DATRIX_SECRET}";

fn embedded_key(field: &str) -> String {
    format!("{field}.embedded")
}

/// Finds `pwd=...` / `password=...` in a connection string or URL. Returns the text with the value
/// replaced by [`PLACEHOLDER`], and the value itself (`{braced;value}` kept whole).
pub fn extract_embedded_secret(s: &str) -> Option<(String, String)> {
    let lower = s.to_ascii_lowercase();
    for needle in ["password=", "pwd="] {
        let mut from = 0;
        while let Some(i) = lower[from..].find(needle).map(|i| i + from) {
            from = i + needle.len();
            let boundary = i == 0 || matches!(s.as_bytes()[i - 1], b';' | b'&' | b'?' | b',' | b' ');
            if !boundary {
                continue;
            }
            let rest = &s[from..];
            let len = if rest.starts_with('{') {
                rest.find('}').map_or(rest.len(), |e| e + 1)
            } else {
                rest.find([';', '&']).unwrap_or(rest.len())
            };
            let value = &rest[..len];
            if value.is_empty() || value == PLACEHOLDER {
                continue;
            }
            return Some((format!("{}{PLACEHOLDER}{}", &s[..from], &rest[len..]), value.to_string()));
        }
    }
    None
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
    /// UI zoom: 1.0 small (the original size), 1.15 medium (default), 1.3 large.
    pub scale: f32,
    /// Where the window was when Datrix last closed (none: centered at the default size).
    pub window: Option<WindowState>,
    /// Width of the sidebar in UI units.
    pub sidebar: Option<f32>,
    /// Keep the statements that were run (see [`Store::history`]).
    pub history: bool,
    /// Look for a new version of Datrix at startup.
    pub updates: bool,
}

/// The window's normal (not maximized) rectangle in screen points, and whether it was maximized.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WindowState {
    /// Outer position; none: centered (the window was only ever seen maximized).
    pub x: Option<f32>,
    pub y: Option<f32>,
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self { dark: true, mode: "system".into(), look: "amber".into(), scale: 1.15, window: None, sidebar: None, history: true, updates: true }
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

    /// Which database each ODBC connection was last seen to be (`odbc-products.json`), for its sidebar logo.
    pub fn products(&self) -> BTreeMap<String, String> {
        std::fs::read(self.file.with_file_name("odbc-products.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save_products(&self, p: &BTreeMap<String, String>) -> Result<()> {
        let file = self.file.with_file_name("odbc-products.json");
        std::fs::write(&file, serde_json::to_vec_pretty(p).map_err(|e| StoreError::Io(e.to_string()))?).map_err(|e| StoreError::Io(e.to_string()))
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
        // Replaced in one step: another window reads it, and must not find it half written.
        let tmp = file.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(s).map_err(|e| StoreError::Io(e.to_string()))?).map_err(io)?;
        std::fs::rename(&tmp, &file).map_err(io)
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
                // An empty value means "keep what is stored"; removing a secret is `clear_secrets`.
                if !v.is_empty() {
                    self.secrets.set(&secret_key(&cfg.name, f.key), &v)?;
                }
            }
        }
        self.protect_embedded(&mut clean)?;
        let mut all = self.list()?;
        all.retain(|c| c.name != cfg.name);
        all.push(clean);
        all.sort_by_key(|a| a.name.to_lowercase());
        self.write(&all)
    }

    /// Moves a password written inside a text field (`PWD=` in an ODBC string, `password=` in a JDBC URL)
    /// to the keyring and leaves a placeholder in the saved config. Returns whether anything changed.
    fn protect_embedded(&self, cfg: &mut ConnectionConfig) -> Result<bool> {
        let mut changed = false;
        for key in EMBEDDED_KEYS {
            let Some(v) = cfg.options.get(key).cloned() else { continue };
            match extract_embedded_secret(&v) {
                Some((text, secret)) => {
                    self.secrets.set(&secret_key(&cfg.name, &embedded_key(key)), &secret)?;
                    cfg.options.insert(key.to_string(), text);
                    changed = true;
                }
                // No password in the text any more: do not leave a stale one behind. A placeholder means
                // "already protected", keep its secret.
                None if !v.contains(PLACEHOLDER) => self.secrets.delete(&secret_key(&cfg.name, &embedded_key(key)))?,
                None => {}
            }
        }
        Ok(changed)
    }

    /// Protects passwords that older versions saved in plain text inside connection strings / URLs.
    /// Returns how many connections were rewritten.
    pub fn migrate_embedded(&self) -> Result<usize> {
        let mut all = self.list()?;
        let mut n = 0;
        for c in &mut all {
            if self.protect_embedded(c)? {
                n += 1;
            }
        }
        if n > 0 {
            self.write(&all)?;
        }
        Ok(n)
    }

    /// Explicitly removes the stored password(s) of a connection.
    pub fn clear_secrets(&self, name: &str, fields: &[FieldSpec]) -> Result<()> {
        for f in fields.iter().filter(|f| f.kind == FieldKind::Password) {
            self.secrets.delete(&secret_key(name, f.key))?;
        }
        for key in EMBEDDED_KEYS {
            self.secrets.delete(&secret_key(name, &embedded_key(key)))?;
        }
        // The saved text still holds the placeholder: blank the password there too, or every later
        // connect would fail with "missing from the keyring".
        let mut all = self.list()?;
        let mut changed = false;
        for c in all.iter_mut().filter(|c| c.name == name) {
            for key in EMBEDDED_KEYS {
                if let Some(v) = c.options.get_mut(key).filter(|v| v.contains(PLACEHOLDER)) {
                    *v = v.replace(PLACEHOLDER, "");
                    changed = true;
                }
            }
        }
        if changed {
            self.write(&all)?;
        }
        Ok(())
    }

    /// Returns the config with secrets filled in, ready to connect.
    pub fn resolve(&self, cfg: &ConnectionConfig, fields: &[FieldSpec]) -> Result<ConnectionConfig> {
        let mut full = cfg.clone();
        for f in fields.iter().filter(|f| f.kind == FieldKind::Password) {
            if let Some(v) = self.secrets.get(&secret_key(&cfg.name, f.key))? {
                full.options.insert(f.key.to_string(), v);
            }
        }
        for key in EMBEDDED_KEYS {
            if full.options.get(key).is_some_and(|v| v.contains(PLACEHOLDER)) {
                let secret = self.secrets.get(&secret_key(&cfg.name, &embedded_key(key)))?.ok_or_else(|| StoreError::Keyring(format!("the saved password inside '{key}' is missing from the keyring")))?;
                if let Some(v) = full.options.get_mut(key) {
                    *v = v.replace(PLACEHOLDER, &secret);
                }
            }
        }
        Ok(full)
    }

    pub fn delete(&self, name: &str, fields: &[FieldSpec]) -> Result<()> {
        for f in fields.iter().filter(|f| f.kind == FieldKind::Password) {
            self.secrets.delete(&secret_key(name, f.key))?;
        }
        let mut all = self.list()?;
        for key in EMBEDDED_KEYS {
            let gone = self.secrets.delete(&secret_key(name, &embedded_key(key)));
            // A connection without this field (SQLite) has no such secret: a missing keyring must not block it.
            if all.iter().any(|c| c.name == name && c.options.contains_key(key)) {
                gone?;
            }
        }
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
        assert!(store.ui_settings().history, "history is kept by default");
        let w = WindowState { x: Some(10.0), y: Some(20.0), width: 900.0, height: 600.0, maximized: true };
        store.save_ui_settings(&UiSettings { dark: false, mode: "light".into(), look: "coral".into(), scale: 1.3, window: Some(w), sidebar: Some(300.0), history: false, updates: false }).unwrap();
        assert!(!store.ui_settings().history && !store.ui_settings().updates);
        assert_eq!(store.ui_settings().window, Some(w));
        assert_eq!(store.ui_settings().sidebar, Some(300.0));
        assert!(!store.ui_settings().dark);
        assert_eq!(store.ui_settings().look, "coral");
        assert_eq!(store.ui_settings().scale, 1.3);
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
        // Saving with an empty password keeps the stored secret; clearing is explicit.
        let mut blank = cfg.clone();
        blank.options.insert("password".into(), String::new());
        store.save(&blank, &fields).unwrap();
        assert_eq!(store.resolve(&store.list().unwrap()[0], &fields).unwrap().options["password"], "hunter2");
        store.clear_secrets("prod", &fields).unwrap();
        assert!(!store.resolve(&store.list().unwrap()[0], &fields).unwrap().options.contains_key("password"));
        store.delete("prod", &fields).unwrap();
        assert!(store.list().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A computer without a keyring (no Secret Service on Linux).
    struct NoKeyring;
    impl SecretStore for NoKeyring {
        fn set(&self, _: &str, _: &str) -> Result<()> {
            Err(StoreError::Keyring("none".into()))
        }
        fn get(&self, _: &str) -> Result<Option<String>> {
            Err(StoreError::Keyring("none".into()))
        }
        fn delete(&self, _: &str) -> Result<()> {
            Err(StoreError::Keyring("none".into()))
        }
    }

    #[test]
    fn without_a_keyring_only_connections_that_may_have_a_password_refuse_deletion() {
        let dir = std::env::temp_dir().join(format!("datrix-nokeyring-test-{}", std::process::id()));
        let store = Store::new(dir.join("c.json"), NoKeyring);
        let cfg = |name: &str, key: &str, v: &str| ConnectionConfig { name: name.into(), driver: "x".into(), options: [(key.to_string(), v.to_string())].into() };
        store.write(&[cfg("file", "path", ":memory:"), cfg("odbc", "connection_string", "DSN=x;PWD=${DATRIX_SECRET}")]).unwrap();
        store.delete("file", &[]).unwrap();
        assert!(store.delete("odbc", &[]).is_err(), "its password would stay behind unnoticed");
        assert_eq!(store.list().unwrap().into_iter().map(|c| c.name).collect::<Vec<_>>(), ["odbc"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn embedded_passwords_move_to_the_keyring() {
        let (t, s) = extract_embedded_secret("Driver={X};Server=h;UID=u;PWD=p@ss;Database=d").unwrap();
        assert_eq!((t.as_str(), s.as_str()), ("Driver={X};Server=h;UID=u;PWD=${DATRIX_SECRET};Database=d", "p@ss"));
        let (t, s) = extract_embedded_secret("jdbc:postgresql://h/d?user=u&password=a;b").unwrap();
        assert_eq!((t.as_str(), s.as_str()), ("jdbc:postgresql://h/d?user=u&password=${DATRIX_SECRET};b", "a"));
        assert_eq!(extract_embedded_secret("UID=u;PWD={se;cret}").unwrap().1, "{se;cret}");
        assert!(extract_embedded_secret("DSN=mydb").is_none());
        assert!(extract_embedded_secret("Server=h;XPWD=nope").is_none(), "only whole keys count");
        assert!(extract_embedded_secret("PWD=${DATRIX_SECRET}").is_none(), "already protected");
    }

    #[test]
    fn saved_connection_string_has_no_password_on_disk_and_resolves_back() {
        let dir = std::env::temp_dir().join(format!("datrix-embed-test-{}", std::process::id()));
        let store = Store::new(dir.join("c.json"), Mem::default());
        let cfg = ConnectionConfig {
            name: "o".into(),
            driver: "odbc".into(),
            options: [("connection_string", "DSN=x;UID=u;PWD=hunter2")].into_iter().map(|(a, b)| (a.into(), b.into())).collect(),
        };
        store.save(&cfg, &[]).unwrap();
        let raw = std::fs::read_to_string(dir.join("c.json")).unwrap();
        assert!(!raw.contains("hunter2") && raw.contains("DATRIX_SECRET"), "{raw}");
        let saved = store.list().unwrap().remove(0);
        assert_eq!(store.resolve(&saved, &[]).unwrap().options["connection_string"], "DSN=x;UID=u;PWD=hunter2");
        // Saving the protected form again (nothing edited) keeps the secret; removing the password drops it.
        store.save(&saved, &[]).unwrap();
        assert_eq!(store.resolve(&store.list().unwrap()[0], &[]).unwrap().options["connection_string"], "DSN=x;UID=u;PWD=hunter2");
        let mut edited = cfg.clone();
        edited.options.insert("connection_string".into(), "DSN=x;Trusted_Connection=yes".into());
        store.save(&edited, &[]).unwrap();
        assert_eq!(store.resolve(&store.list().unwrap()[0], &[]).unwrap().options["connection_string"], "DSN=x;Trusted_Connection=yes");
        store.delete("o", &[]).unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn old_plaintext_connections_are_migrated() {
        let dir = std::env::temp_dir().join(format!("datrix-migrate-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("c.json"), r#"[{"name":"j","driver":"jdbc","options":{"url":"jdbc:x://h/d?password=oldpw"}}]"#).unwrap();
        let store = Store::new(dir.join("c.json"), Mem::default());
        assert_eq!(store.migrate_embedded().unwrap(), 1);
        assert!(!std::fs::read_to_string(dir.join("c.json")).unwrap().contains("oldpw"));
        assert_eq!(store.migrate_embedded().unwrap(), 0, "idempotent");
        assert_eq!(store.resolve(&store.list().unwrap()[0], &[]).unwrap().options["url"], "jdbc:x://h/d?password=oldpw");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn clearing_an_embedded_password_leaves_a_connectable_config() {
        let dir = std::env::temp_dir().join(format!("datrix-clear-test-{}", std::process::id()));
        let store = Store::new(dir.join("c.json"), Mem::default());
        let cfg = ConnectionConfig {
            name: "o".into(),
            driver: "odbc".into(),
            options: [("connection_string", "DSN=x;UID=u;PWD=hunter2")].into_iter().map(|(a, b)| (a.into(), b.into())).collect(),
        };
        store.save(&cfg, &[]).unwrap();
        store.clear_secrets("o", &[]).unwrap();
        // No placeholder left behind, so resolving does not fail on a missing keyring entry.
        assert_eq!(store.resolve(&store.list().unwrap()[0], &[]).unwrap().options["connection_string"], "DSN=x;UID=u;PWD=");
        let _ = std::fs::remove_dir_all(dir);
    }
}

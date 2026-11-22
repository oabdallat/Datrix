//! JDBC driver definitions (the `jdbc` list of the signed catalog) and their jar installs.
//!
//! A definition says which jars a database needs, from where, and with which SHA-256. Maven Central
//! is only a mirror: the hashes live in the *signed* catalog, so a changed or substituted jar is
//! refused. Installed jars sit in `jdbc-drivers/<id>/<version>/` next to a copy of the definition, are
//! re-hashed every time a connection starts, and are never shared between drivers or versions.

use crate::install::{fetch_with, resolve, sha, valid_id, Progress};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const MAX_JAR: u64 = 128 * 1024 * 1024;
const MAX_JARS: usize = 16;
const MANIFEST: &str = "jdbc.json";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JarRef {
    /// File name it is stored under.
    pub file: String,
    /// https URL (normally Maven Central), or a path/URL relative to the catalog.
    pub url: String,
    pub sha256: String,
    pub size: u64,
    /// `group:artifact:version[:classifier]`, for people and the publisher tool; not used at runtime.
    #[serde(default)]
    pub coords: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JdbcDef {
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    /// Fully qualified `java.sql.Driver` class.
    pub class: String,
    /// `jdbc:...` with `{host}`, `{port}` and `{database}` placeholders.
    pub url_template: String,
    pub default_port: String,
    pub jars: Vec<JarRef>,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub license_url: String,
    #[serde(default)]
    pub min_java: u32,
}

impl JdbcDef {
    pub fn size(&self) -> u64 {
        self.jars.iter().map(|j| j.size).sum()
    }
}

pub fn jdbc_dir() -> Option<PathBuf> {
    Some(dirs::data_dir()?.join("datrix").join("jdbc-drivers"))
}

fn valid_version(v: &str) -> bool {
    !v.is_empty() && v.len() <= 40 && !v.starts_with('.') && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_')
}

fn valid_jar_name(n: &str) -> bool {
    n.len() <= 120 && n.ends_with(".jar") && !n.starts_with('.') && !n.contains("..") && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_')
}

fn valid_class(c: &str) -> bool {
    !c.is_empty() && c.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'$' || b == b'_')
}

/// Everything a catalog (or an installed copy of one) must satisfy before any of it touches the disk.
pub fn validate(def: &JdbcDef) -> Result<(), String> {
    let bad = |what: &str| Err(format!("JDBC driver '{}': invalid {what}", def.id));
    if !valid_id(&def.id) {
        return bad("id");
    }
    if !valid_version(&def.version) {
        return bad("version");
    }
    if !valid_class(&def.class) {
        return bad("driver class");
    }
    let mut rest = def.url_template.as_str();
    if !rest.starts_with("jdbc:") {
        return bad("URL template");
    }
    while let Some(i) = rest.find('{') {
        let Some(j) = rest[i..].find('}') else { return bad("URL template") };
        if !matches!(&rest[i + 1..i + j], "host" | "port" | "database") {
            return bad("URL template");
        }
        rest = &rest[i + j + 1..];
    }
    if def.default_port.len() > 5 || !def.default_port.bytes().all(|b| b.is_ascii_digit()) {
        return bad("default port");
    }
    if def.jars.is_empty() || def.jars.len() > MAX_JARS {
        return bad("jar list");
    }
    let mut seen = std::collections::BTreeSet::new();
    for j in &def.jars {
        let hash_ok = j.sha256.len() == 64 && j.sha256.bytes().all(|b| b.is_ascii_hexdigit());
        if !valid_jar_name(&j.file) || !seen.insert(&j.file) || !hash_ok || j.size == 0 || j.size > MAX_JAR || j.url.is_empty() {
            return Err(format!("JDBC driver '{}': invalid jar entry '{}'", def.id, j.file));
        }
    }
    Ok(())
}

fn plain(v: &str, extra: &[u8]) -> bool {
    v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_' || extra.contains(&b))
}

/// Fills the URL template. Host, port and database go into a URL, so anything that could smuggle in
/// extra driver properties (`;`, `?`, `&`, `=`, `/`, spaces...) is refused; the JDBC URL override in
/// Advanced is the place for unusual values.
pub fn expand_url(template: &str, host: &str, port: &str, database: &str) -> Result<String, String> {
    if !(plain(host, b":[]") && port.bytes().all(|b| b.is_ascii_digit()) && port.len() <= 5 && plain(database, b"$")) {
        return Err("Host, port or database contain characters that are not allowed in a generated URL. Use the JDBC URL override under Advanced.".into());
    }
    Ok(template.replace("{host}", host).replace("{port}", port).replace("{database}", database))
}

fn temp_dir(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.tmp"))
}

/// Downloads every jar, checks each against the pinned hash, and only then moves them into place.
/// Nothing is left behind on failure.
pub fn install_jdbc(dir: &Path, def: &JdbcDef, catalog_src: &str, p: &Progress) -> Result<(), String> {
    validate(def)?;
    p.begin(&def.name, def.size());
    let tmp = temp_dir(dir, &def.id);
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let run = || -> Result<(), String> {
        for j in &def.jars {
            let bytes = fetch_with(&resolve(catalog_src, &j.url), j.size.min(MAX_JAR) as usize, p)?;
            if bytes.len() as u64 != j.size || sha(&bytes) != j.sha256.to_lowercase() {
                return Err(format!("{} does not match the catalog hash; refusing to install", j.file));
            }
            std::fs::write(tmp.join(&j.file), &bytes).map_err(|e| e.to_string())?;
        }
        std::fs::write(tmp.join(MANIFEST), serde_json::to_vec_pretty(def).expect("serializes")).map_err(|e| e.to_string())?;
        let parent = dir.join(&def.id);
        std::fs::create_dir_all(&parent).map_err(|e| e.to_string())?;
        let dest = parent.join(&def.version);
        crate::install::swap_in(&tmp, &dest)?;
        // One version stays installed; failing to delete an older one (still open) is harmless.
        for e in std::fs::read_dir(&parent).into_iter().flatten().flatten() {
            if e.file_name() != def.version.as_str() {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
        Ok(())
    };
    let r = run();
    if r.is_err() {
        let _ = std::fs::remove_dir_all(&tmp);
    }
    r
}

fn version_dir(dir: &Path, id: &str) -> Option<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir.join(id)).ok()?.flatten().map(|e| e.path()).filter(|p| !crate::install::is_leftover(p) && p.join(MANIFEST).is_file()).collect();
    // The newest install wins. Names are not comparable as text ("9.4" sorts after "10.1"), and an
    // older folder can linger when it could not be deleted while in use.
    v.sort_by_key(|p| (p.metadata().and_then(|m| m.modified()).ok(), p.clone()));
    v.pop()
}

fn read_manifest(vdir: &Path, id: &str) -> Result<JdbcDef, String> {
    let def: JdbcDef = serde_json::from_slice(&std::fs::read(vdir.join(MANIFEST)).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    validate(&def)?;
    if def.id != id || vdir.file_name().and_then(|n| n.to_str()) != Some(def.version.as_str()) {
        return Err("manifest does not match its folder".into());
    }
    Ok(def)
}

/// Installed drivers (manifest present, jar sizes match). The full hash check happens in [`load`].
pub fn installed_jdbc(dir: &Path) -> Vec<JdbcDef> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let id = e.file_name().to_string_lossy().to_string();
        if !valid_id(&id) {
            continue; // `<id>.tmp` leftovers and strangers
        }
        let Some(v) = version_dir(dir, &id) else { continue };
        match read_manifest(&v, &id) {
            Ok(def) if def.jars.iter().all(|j| std::fs::metadata(v.join(&j.file)).is_ok_and(|m| m.len() == j.size)) => out.push(def),
            _ => {}
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// The installed definition and its jar paths, after re-hashing every jar.
pub fn load(dir: &Path, id: &str) -> Result<(JdbcDef, Vec<PathBuf>), String> {
    if !valid_id(id) {
        return Err("invalid JDBC driver id".into());
    }
    let v = version_dir(dir, id).ok_or_else(|| format!("The '{id}' JDBC driver is not installed."))?;
    let def = read_manifest(&v, id)?;
    let mut paths = vec![];
    for j in &def.jars {
        let p = v.join(&j.file);
        let bytes = std::fs::read(&p).map_err(|e| format!("{}: {e}", j.file))?;
        if sha(&bytes) != j.sha256.to_lowercase() {
            return Err(format!("{} changed since it was installed (hash mismatch). Reinstall the driver.", j.file));
        }
        paths.push(p);
    }
    Ok((def, paths))
}

pub fn uninstall_jdbc(dir: &Path, id: &str) -> Result<(), String> {
    if !valid_id(id) {
        return Err("invalid JDBC driver id".into());
    }
    std::fs::remove_dir_all(dir.join(id)).map_err(|e| e.to_string())
}

/// Turns connection options of a catalog-driven JDBC connection (`jdbc_driver = <id>`) into what the
/// generic JDBC plugin understands: `jars`, `driver_class` and `url`. Options the user typed under
/// Advanced win; an empty `jdbc_driver` leaves the options alone (custom JDBC).
pub fn prepare_in(dir: &Path, options: &mut BTreeMap<String, String>) -> Result<(), String> {
    let Some(id) = options.get("jdbc_driver").filter(|s| !s.is_empty()).cloned() else { return Ok(()) };
    let (def, paths) = load(dir, &id)?;
    let get = |o: &BTreeMap<String, String>, k: &str| o.get(k).map(|s| s.trim().to_string()).unwrap_or_default();
    if get(options, "url").is_empty() {
        let mut url = expand_url(&def.url_template, &get(options, "host"), &get(options, "port"), &get(options, "database"))?;
        // "On" must be explicit: driver defaults range from unverified (pgjdbc `prefer`) to no TLS.
        let suffix = if get(options, "tls") == "off" { tls_off_suffix(&id) } else { tls_on_suffix(&id) };
        url.push_str(suffix.unwrap_or_default());
        options.insert("url".into(), url);
    }
    if get(options, "driver_class").is_empty() {
        options.insert("driver_class".into(), def.class.clone());
    }
    let mut jars: Vec<String> = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    jars.extend(get(options, "jars").split(';').filter(|s| !s.is_empty()).map(String::from));
    options.insert("jars".into(), jars.join(";"));
    Ok(())
}

/// What to append to a catalog driver's URL when "Use TLS" is off; `None` = the driver has no such switch.
pub fn tls_off_suffix(id: &str) -> Option<&'static str> {
    match id {
        "sqlserver" => Some(";encrypt=false"),
        "postgresql" => Some("?sslmode=disable"),
        "mariadb" => Some("?sslMode=disable"),
        _ => None,
    }
}

/// What to append when "Use TLS (verify server certificate)" is on: the driver's strictest mode.
pub fn tls_on_suffix(id: &str) -> Option<&'static str> {
    match id {
        "sqlserver" => Some(";encrypt=true;trustServerCertificate=false"),
        "postgresql" => Some("?sslmode=verify-full"),
        "mariadb" => Some("?sslMode=verify-full"),
        _ => None,
    }
}

/// Connect-time fix-up for JDBC connections: catalog drivers become url/class/jars, and a Java that
/// Datrix downloaded is used when the system has none (the user's own `java` option always wins).
pub fn prepare(options: &mut BTreeMap<String, String>) -> Result<(), String> {
    let set = |o: &BTreeMap<String, String>, k: &str| o.get(k).is_some_and(|s| !s.is_empty());
    let (catalog, custom) = (set(options, "jdbc_driver"), set(options, "jars"));
    if !(catalog || custom) {
        return Ok(());
    }
    if catalog {
        prepare_in(&jdbc_dir().ok_or("no user data directory")?, options)?;
    }
    // The form pre-fills the bare command `java`; only a real path counts as the user's own choice.
    if options.get("java").is_none_or(|j| matches!(j.trim(), "" | "java")) {
        if let Some(j) = crate::java::java_dir().and_then(|d| crate::java::java_for_connect(&d)) {
            options.insert("java".into(), j.to_string_lossy().into_owned());
        } else if let Some(old) = crate::java::system_java() {
            if let Some(m) = crate::java::java_major(&old).filter(|m| *m < crate::java::MIN_JAVA) {
                return Err(format!("Java {m} was found at {} but JDBC drivers need Java {} or newer. Install a runtime from Drivers & plugins.", old.display(), crate::java::MIN_JAVA));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("datrix-jdbc-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A definition whose jars are local files, as a test catalog would reference them.
    fn def(src: &Path, jars: &[(&str, &[u8])]) -> JdbcDef {
        JdbcDef {
            id: "pg".into(),
            name: "PostgreSQL".into(),
            description: "d".into(),
            version: "1.0".into(),
            class: "org.postgresql.Driver".into(),
            url_template: "jdbc:postgresql://{host}:{port}/{database}".into(),
            default_port: "5432".into(),
            jars: jars
                .iter()
                .map(|(n, b)| {
                    std::fs::write(src.join(n), b).unwrap();
                    JarRef { file: n.to_string(), url: n.to_string(), sha256: hex::encode(Sha256::digest(b)), size: b.len() as u64, coords: String::new() }
                })
                .collect(),
            license: String::new(),
            license_url: String::new(),
            min_java: 11,
        }
    }

    fn opts(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn tls_off_only_touches_drivers_with_a_switch() {
        assert_eq!(tls_off_suffix("sqlserver"), Some(";encrypt=false"));
        assert_eq!(tls_off_suffix("postgresql"), Some("?sslmode=disable"));
        assert_eq!(tls_off_suffix("oracle"), None);
        assert_eq!(tls_on_suffix("sqlserver"), Some(";encrypt=true;trustServerCertificate=false"));
        assert_eq!(tls_on_suffix("postgresql"), Some("?sslmode=verify-full"));
        assert_eq!(tls_on_suffix("mariadb"), Some("?sslMode=verify-full"));
        assert_eq!(tls_on_suffix("oracle"), None);
        for id in ["sqlserver", "postgresql", "mariadb"] {
            assert!(tls_on_suffix(id).is_some() && tls_off_suffix(id).is_some(), "{id}: both switch positions defined");
        }
        // A driver without a switch keeps its plain URL even if the option is set.
        let root = tmp("tls");
        let src = root.join("src");
        std::fs::create_dir_all(&src).unwrap();
        let store = root.join("store");
        install_jdbc(&store, &def(&src, &[("a.jar", b"aaaa")]), &src.join("c.json").to_string_lossy(), &Progress::default()).unwrap();
        let mut o = opts(&[("jdbc_driver", "pg"), ("host", "h"), ("port", "1"), ("database", "d"), ("tls", "off")]);
        prepare_in(&store, &mut o).unwrap();
        assert_eq!(o["url"], "jdbc:postgresql://h:1/d");
    }

    #[test]
    fn install_prepare_and_tamper_detection() {
        let root = tmp("ok");
        let src = root.join("src");
        std::fs::create_dir_all(&src).unwrap();
        let d = def(&src, &[("a.jar", b"aaaa"), ("b.jar", b"bbbbbb")]);
        let cat = src.join("catalog.json").to_string_lossy().into_owned();
        let store = root.join("store");
        install_jdbc(&store, &d, &cat, &Progress::default()).unwrap();
        assert_eq!(installed_jdbc(&store), std::slice::from_ref(&d));
        assert!(!store.join("pg.tmp").exists());

        let mut o = opts(&[("jdbc_driver", "pg"), ("host", "db.local"), ("port", "5432"), ("database", "app"), ("jars", "/x/extra.jar")]);
        prepare_in(&store, &mut o).unwrap();
        assert_eq!(o["url"], "jdbc:postgresql://db.local:5432/app");
        assert_eq!(o["driver_class"], "org.postgresql.Driver");
        let jars: Vec<&str> = o["jars"].split(';').collect();
        assert_eq!((jars.len(), jars[2]), (3, "/x/extra.jar"));
        assert!(jars[0].ends_with("a.jar") && jars[1].ends_with("b.jar"));

        // Advanced overrides win; options without a catalog driver are left alone.
        let mut o = opts(&[("jdbc_driver", "pg"), ("url", "jdbc:custom"), ("driver_class", "x.Y")]);
        prepare_in(&store, &mut o).unwrap();
        assert_eq!((o["url"].as_str(), o["driver_class"].as_str()), ("jdbc:custom", "x.Y"));
        let mut o = opts(&[("url", "jdbc:z")]);
        prepare_in(&store, &mut o).unwrap();
        assert_eq!(o, opts(&[("url", "jdbc:z")]));

        // A jar edited after install is caught when a connection starts.
        let jar = store.join("pg").join("1.0").join("a.jar");
        std::fs::write(&jar, b"evil").unwrap();
        let err = load(&store, "pg").unwrap_err();
        assert!(err.contains("hash mismatch"), "{err}");

        uninstall_jdbc(&store, "pg").unwrap();
        assert!(installed_jdbc(&store).is_empty());
        assert!(load(&store, "pg").unwrap_err().contains("not installed"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn wrong_hash_installs_nothing() {
        let root = tmp("bad");
        let src = root.join("src");
        std::fs::create_dir_all(&src).unwrap();
        let mut d = def(&src, &[("a.jar", b"aaaa"), ("b.jar", b"bbbb")]);
        d.jars[1].sha256 = "00".repeat(32);
        let cat = src.join("catalog.json").to_string_lossy().into_owned();
        let store = root.join("store");
        let err = install_jdbc(&store, &d, &cat, &Progress::default()).unwrap_err();
        assert!(err.contains("hash"), "{err}");
        assert!(installed_jdbc(&store).is_empty());
        assert!(!store.join("pg").exists() && !store.join("pg.tmp").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn upgrade_replaces_the_old_version() {
        let root = tmp("up");
        let src = root.join("src");
        std::fs::create_dir_all(&src).unwrap();
        let cat = src.join("catalog.json").to_string_lossy().into_owned();
        let store = root.join("store");
        let mut d = def(&src, &[("a.jar", b"aaaa")]);
        install_jdbc(&store, &d, &cat, &Progress::default()).unwrap();
        d.version = "2.0".into();
        install_jdbc(&store, &d, &cat, &Progress::default()).unwrap();
        let versions: Vec<_> = std::fs::read_dir(store.join("pg")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(versions, ["2.0"]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn hostile_definitions_are_rejected() {
        let src = tmp("val");
        let good = def(&src, &[("a.jar", b"aaaa")]);
        assert!(validate(&good).is_ok());
        let tweak = |f: &dyn Fn(&mut JdbcDef)| {
            let mut d = good.clone();
            f(&mut d);
            validate(&d).is_err()
        };
        assert!(tweak(&|d| d.id = "../x".into()));
        assert!(tweak(&|d| d.version = "..".into()));
        assert!(tweak(&|d| d.jars[0].file = "../evil.jar".into()));
        assert!(tweak(&|d| d.jars[0].file = "a.exe".into()));
        assert!(tweak(&|d| d.jars[0].sha256 = "zz".into()));
        assert!(tweak(&|d| d.jars.clear()));
        assert!(tweak(&|d| d.url_template = "http://x".into()));
        assert!(tweak(&|d| d.url_template = "jdbc:x://{password}".into()));
        assert!(tweak(&|d| d.class = "a b".into()));
        let _ = std::fs::remove_dir_all(src);
    }

    #[test]
    fn urls_cannot_smuggle_properties() {
        let t = "jdbc:sqlserver://{host}:{port};databaseName={database}";
        assert_eq!(expand_url(t, "10.0.0.1", "1433", "my_db").unwrap(), "jdbc:sqlserver://10.0.0.1:1433;databaseName=my_db");
        assert_eq!(expand_url(t, "[::1]", "1433", "").unwrap(), "jdbc:sqlserver://[::1]:1433;databaseName=");
        for (h, p, d) in [("h;x=1", "1", "d"), ("h", "1a", "d"), ("h", "1", "d;trustServerCertificate=true"), ("h/x", "1", "d"), ("h", "1", "d?x=1")] {
            assert!(expand_url(t, h, p, d).is_err(), "{h} {p} {d}");
        }
    }
}

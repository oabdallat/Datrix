//! Installing plugins from a signed catalog.
//!
//! Trust chain: the catalog is signed (ed25519) by the publisher key compiled into the app; each
//! catalog entry pins the SHA-256 of its executable; the installer refuses anything that doesn't
//! match, and only then runs the binary once (`Hello`) to check it really is the plugin it claims.

use crate::host::{probe, ProcessDriver};
use crate::java::JavaDef;
use crate::jdbc::{self, JdbcDef};
use crate::update::{self, AppPackage};
use datrix_core::Registry;
use datrix_plugin_api::WireField;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

const MAX_CATALOG: usize = 1024 * 1024;
const MAX_PLUGIN: usize = 256 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogEntry {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    /// e.g. `windows-x86_64`, `linux-x86_64`, `macos-aarch64`.
    pub platform: String,
    /// Absolute https URL, or a path/URL relative to the catalog.
    pub url: String,
    pub sha256: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Catalog {
    pub plugins: Vec<CatalogEntry>,
    /// JDBC drivers (jar sets) for the generic JDBC plugin. Absent in older catalogs.
    #[serde(default)]
    pub jdbc: Vec<JdbcDef>,
    /// Java runtimes (one per platform) the app may download for the JDBC plugin.
    #[serde(default)]
    pub java: Vec<JavaDef>,
    /// Packages of the app itself, for its updates.
    #[serde(default)]
    pub app: Vec<AppPackage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub exe: String,
    pub sha256: String,
    pub fields: Vec<WireField>,
}

pub fn platform() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

pub fn plugins_dir() -> Option<PathBuf> {
    Some(dirs::data_dir()?.join("datrix").join("plugins"))
}

/// Ids become directory and file names, so keep them boring.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 32 && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

pub fn exe_name(id: &str) -> String {
    format!("datrix-plugin-{id}{}", std::env::consts::EXE_SUFFIX)
}

pub(crate) fn sha(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub fn parse_pubkey(hex_key: &str) -> Result<[u8; 32], String> {
    hex::decode(hex_key.trim()).ok().and_then(|v| v.try_into().ok()).ok_or_else(|| "invalid public key".to_string())
}

/// Shared between a download running on a worker thread and the UI that shows/cancels it.
#[derive(Debug, Default)]
pub struct Progress {
    done: AtomicU64,
    total: AtomicU64,
    cancel: AtomicBool,
    label: std::sync::Mutex<String>,
}

impl Progress {
    pub fn new() -> Arc<Self> {
        Arc::default()
    }
    /// Starts a download stage: what is being fetched and its expected size (0 = unknown).
    pub fn begin(&self, label: &str, total: u64) {
        *self.label.lock().unwrap_or_else(|e| e.into_inner()) = label.to_string();
        self.done.store(0, Ordering::Relaxed);
        self.total.store(total, Ordering::Relaxed);
    }
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
    pub fn label(&self) -> String {
        self.label.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    /// Bytes so far and expected total (0 when unknown).
    pub fn bytes(&self) -> (u64, u64) {
        (self.done.load(Ordering::Relaxed), self.total.load(Ordering::Relaxed))
    }
}

pub(crate) const CANCELLED: &str = "Download cancelled.";

/// Reads a local path or an https URL, refusing anything over `max` bytes. Plain http is rejected.
pub fn fetch(src: &str, max: usize) -> Result<Vec<u8>, String> {
    fetch_with(src, max, &Progress::default())
}

/// [`fetch`] that reports bytes to `p` and stops early when `p` is cancelled.
pub fn fetch_with(src: &str, max: usize, p: &Progress) -> Result<Vec<u8>, String> {
    if p.cancelled() {
        return Err(CANCELLED.into());
    }
    if src.starts_with("https://") {
        // Connect and per-read deadlines: a stalled server must not hold the installer (and its cancel button) for ever,
        // but a slow, steady download has no total limit (timeout_recv_body would cap the whole body).
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_connect(Some(std::time::Duration::from_secs(15)))
            .timeout_recv_response(Some(std::time::Duration::from_secs(30)))
            .timeout_per_read(Some(std::time::Duration::from_secs(30)))
            .build()
            .into();
        let resp = agent.get(src).call().map_err(|e| format!("download failed: {e}"))?;
        let mut raw = resp.into_body();
        let mut body = raw.with_config().limit(max as u64).reader();
        let (mut out, mut buf) = (Vec::new(), [0u8; 64 * 1024]);
        loop {
            if p.cancelled() {
                return Err(CANCELLED.into());
            }
            let n = body.read(&mut buf).map_err(|e| format!("download failed: {e}"))?;
            if n == 0 {
                return Ok(out);
            }
            out.extend_from_slice(&buf[..n]);
            p.done.fetch_add(n as u64, Ordering::Relaxed);
        }
    } else if src.starts_with("http://") {
        Err("refusing insecure http:// source".into())
    } else {
        let len = std::fs::metadata(src).map_err(|e| format!("{src}: {e}"))?.len() as usize;
        if len > max {
            return Err(format!("{src}: too large"));
        }
        let bytes = std::fs::read(src).map_err(|e| format!("{src}: {e}"))?;
        p.done.fetch_add(len as u64, Ordering::Relaxed);
        Ok(bytes)
    }
}

pub(crate) fn resolve(base: &str, url: &str) -> String {
    if url.starts_with("https://") || url.starts_with("http://") || Path::new(url).is_absolute() {
        return url.to_string();
    }
    match base.rfind(['/', '\\']) {
        Some(i) => format!("{}{}", &base[..=i], url),
        None => url.to_string(),
    }
}

pub fn verify_signature(data: &[u8], sig: &[u8], pubkey: &[u8; 32]) -> Result<(), String> {
    let key = VerifyingKey::from_bytes(pubkey).map_err(|_| "bad publisher key".to_string())?;
    let sig: [u8; 64] = sig.try_into().map_err(|_| "bad signature length".to_string())?;
    key.verify(data, &Signature::from_bytes(&sig)).map_err(|_| "catalog signature is invalid".to_string())
}

/// Publisher side: merges per-platform entry lists into one catalog (one entry per id+platform,
/// later lists win) and signs the exact bytes that are written out. Returns `(catalog.json, sig)`.
pub fn sign_catalog(lists: Vec<Vec<CatalogEntry>>, jdbc: Vec<JdbcDef>, java: Vec<JavaDef>, app: Vec<AppPackage>, key: &SigningKey) -> (Vec<u8>, Vec<u8>) {
    let mut all: Vec<CatalogEntry> = vec![];
    for e in lists.into_iter().flatten() {
        all.retain(|o| !(o.id == e.id && o.platform == e.platform));
        all.push(e);
    }
    all.sort_by(|a, b| (&a.id, &a.platform).cmp(&(&b.id, &b.platform)));
    let mut jdbc = jdbc;
    jdbc.sort_by(|a, b| a.id.cmp(&b.id));
    let json = serde_json::to_vec_pretty(&Catalog { plugins: all, jdbc, java, app }).expect("catalog serializes");
    let sig = key.sign(&json).to_bytes().to_vec();
    (json, sig)
}

/// Fetches `src` and `src + ".sig"`, verifies, and returns the entries for this platform.
pub fn load_catalog(src: &str, pubkey: &[u8; 32]) -> Result<Catalog, String> {
    let data = fetch(src, MAX_CATALOG)?;
    let sig = fetch(&format!("{src}.sig"), 128)?;
    verify_signature(&data, &sig, pubkey)?;
    let mut cat: Catalog = serde_json::from_slice(&data).map_err(|e| format!("bad catalog: {e}"))?;
    let me = platform();
    cat.plugins.retain(|p| p.platform == me && valid_id(&p.id));
    for p in &mut cat.plugins {
        p.url = resolve(src, &p.url);
    }
    // JDBC definitions are platform independent; drop (rather than fail on) any that are malformed.
    cat.jdbc.retain(|d| jdbc::validate(d).is_ok());
    for j in cat.jdbc.iter_mut().flat_map(|d| &mut d.jars) {
        j.url = resolve(src, &j.url);
    }
    cat.java.retain(|j| j.platform == me && crate::java::validate(j).is_ok());
    cat.app.retain(|a| a.platform == me && update::validate(a).is_ok());
    for a in &mut cat.app {
        a.url = resolve(src, &a.url);
    }
    Ok(cat)
}

/// Installed plugins whose executable still matches the recorded hash, plus warnings for the rest.
pub fn installed(dir: &Path) -> (Vec<Manifest>, Vec<String>) {
    let (mut ok, mut warn) = (vec![], vec![]);
    let Ok(rd) = std::fs::read_dir(dir) else { return (ok, warn) };
    for e in rd.flatten() {
        let p = e.path();
        if !p.is_dir() || p.extension().is_some() {
            continue; // skips `<id>.tmp` leftovers
        }
        let id = e.file_name().to_string_lossy().to_string();
        let res: Result<Manifest, String> = (|| {
            let m: Manifest = serde_json::from_slice(&std::fs::read(p.join("plugin.json")).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
            if m.id != id || !valid_id(&m.id) || m.exe != exe_name(&m.id) {
                return Err("manifest does not match its folder".into());
            }
            let bytes = std::fs::read(p.join(&m.exe)).map_err(|e| e.to_string())?;
            if sha(&bytes) != m.sha256 {
                return Err("executable changed since install (hash mismatch)".into());
            }
            Ok(m)
        })();
        match res {
            Ok(m) => ok.push(m),
            Err(e) => warn.push(format!("plugin '{id}' skipped: {e}")),
        }
    }
    ok.sort_by(|a, b| a.id.cmp(&b.id));
    (ok, warn)
}

/// Registers every healthy installed plugin; returns warnings for the broken ones.
pub fn register_installed(reg: &mut Registry, dir: &Path) -> Vec<String> {
    let (list, mut warn) = installed(dir);
    for m in list {
        if !reg.register(Box::new(ProcessDriver::new(&m.id, &m.name, &m.fields, dir.join(&m.id).join(&m.exe)))) {
            warn.push(format!("plugin '{}' skipped: a driver with that id already exists", m.id));
        }
    }
    warn
}

pub fn install(dir: &Path, entry: &CatalogEntry, p: &Progress) -> Result<Manifest, String> {
    if !valid_id(&entry.id) {
        return Err("invalid plugin id".into());
    }
    p.begin(&entry.name, 0);
    let bytes = fetch_with(&entry.url, MAX_PLUGIN, p)?;
    if sha(&bytes) != entry.sha256.to_lowercase() {
        return Err("downloaded file does not match the catalog hash; refusing to install".into());
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let tmp = dir.join(format!("{}.tmp", entry.id));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let result = (|| {
        let exe = tmp.join(exe_name(&entry.id));
        std::fs::write(&exe, &bytes).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
        }
        let (id, name, fields) = probe(&exe, Duration::from_secs(10))?;
        if id != entry.id {
            return Err(format!("plugin identifies as '{id}', expected '{}'", entry.id));
        }
        let m = Manifest { id, name, version: entry.version.clone(), exe: exe_name(&entry.id), sha256: entry.sha256.to_lowercase(), fields };
        std::fs::write(tmp.join("plugin.json"), serde_json::to_vec_pretty(&m).unwrap()).map_err(|e| e.to_string())?;
        swap_in(&tmp, &dir.join(&entry.id))?;
        Ok(m)
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&tmp);
    }
    result
}

/// Puts the fully prepared `new` directory at `dest` without ever leaving `dest` half-deleted: the old
/// version is renamed aside first (a rename fails cleanly when a file in it is open on Windows), the new
/// one renamed in, and only then is the old one deleted. On any failure the old version is restored.
pub(crate) fn swap_in(new: &Path, dest: &Path) -> Result<(), String> {
    let aside = {
        let mut n = dest.file_name().unwrap_or_default().to_os_string();
        n.push(".old");
        dest.with_file_name(n)
    };
    let _ = std::fs::remove_dir_all(&aside); // leftover of an earlier interrupted upgrade
    let had_old = dest.exists();
    if had_old {
        std::fs::rename(dest, &aside).map_err(|e| format!("cannot replace the installed version (is it in use? close its connections and retry): {e}"))?;
    }
    if let Err(e) = std::fs::rename(new, dest) {
        if had_old {
            let _ = std::fs::rename(&aside, dest);
        }
        return Err(format!("cannot put the new version in place, the old one is kept: {e}"));
    }
    let _ = std::fs::remove_dir_all(&aside); // best effort: a locked file just stays until next time
    Ok(())
}

/// `<name>.old` / `<name>.tmp`: what an interrupted or half-cleaned upgrade leaves beside the real folder.
/// Scans of version folders (Java, JDBC drivers, whose names contain dots) must skip them.
pub(crate) fn is_leftover(p: &Path) -> bool {
    p.extension().is_some_and(|e| e == "old" || e == "tmp")
}

pub fn uninstall(dir: &Path, id: &str) -> Result<(), String> {
    if !valid_id(id) {
        return Err("invalid plugin id".into());
    }
    std::fs::remove_dir_all(dir.join(id)).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    #[test]
    fn ids_cannot_traverse() {
        assert!(valid_id("postgres") && valid_id("my-db_2"));
        for bad in ["", "..", "a/b", "a\\b", "A", "x.exe", &"a".repeat(33)] {
            assert!(!valid_id(bad), "{bad}");
        }
    }

    #[test]
    fn signature_checks() {
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let pk = sk.verifying_key().to_bytes();
        let data = br#"{"plugins":[]}"#;
        let sig = sk.sign(data).to_bytes();
        assert!(verify_signature(data, &sig, &pk).is_ok());
        assert!(verify_signature(br#"{"plugins":[1]}"#, &sig, &pk).is_err());
        let other = SigningKey::from_bytes(&[8u8; 32]).verifying_key().to_bytes();
        assert!(verify_signature(data, &sig, &other).is_err());
    }

    #[test]
    fn hash_mismatch_refused_before_anything_runs() {
        let tmp = std::env::temp_dir().join(format!("datrix-inst-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let f = tmp.join("p.bin");
        std::fs::write(&f, b"not really a plugin").unwrap();
        let entry = CatalogEntry {
            id: "evil".into(),
            name: "x".into(),
            version: "1".into(),
            description: "".into(),
            platform: platform(),
            url: f.to_string_lossy().into(),
            sha256: "00".repeat(32),
        };
        let err = install(&tmp.join("plugins"), &entry, &Progress::default()).unwrap_err();
        assert!(err.contains("hash"), "{err}");
        assert!(!tmp.join("plugins").join("evil").exists());
        let _ = std::fs::remove_dir_all(tmp);
    }

    #[test]
    fn http_is_refused() {
        assert!(fetch("http://example.com/catalog.json", 10).unwrap_err().contains("insecure"));
    }
}

#[cfg(test)]
mod sign_tests {
    use super::*;

    fn entry(id: &str, platform: &str, version: &str) -> CatalogEntry {
        CatalogEntry { id: id.into(), name: id.into(), version: version.into(), description: String::new(), platform: platform.into(), url: format!("{id}-{platform}"), sha256: "00".into() }
    }

    fn app(platform: &str, url: &str) -> AppPackage {
        AppPackage { version: "1.0.0".into(), platform: platform.into(), kind: "tgz".into(), url: url.into(), sha256: "0".repeat(64), size: 1, page: "https://example.invalid/r".into() }
    }

    /// One signed catalog serves every platform; each client keeps only its own entries.
    #[test]
    fn merged_catalog_verifies_and_filters_by_platform() {
        let key = SigningKey::from_bytes(&[7u8; 32]);
        let me = platform();
        let (json, sig) = sign_catalog(
            vec![vec![entry("pg", "plan9-x86", "1"), entry("pg", &me, "1")], vec![entry("pg", &me, "2"), entry("my", &me, "1")]],
            vec![],
            vec![],
            vec![app("plan9-x86", "a"), app(&me, "a")],
            &key,
        );
        let dir = std::env::temp_dir().join(format!("datrix-catalog-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("catalog.json"), &json).unwrap();
        std::fs::write(dir.join("catalog.json.sig"), &sig).unwrap();
        let src = dir.join("catalog.json").to_string_lossy().into_owned();
        let cat = load_catalog(&src, &key.verifying_key().to_bytes()).unwrap();
        let got: Vec<_> = cat.plugins.iter().map(|e| (e.id.as_str(), e.version.as_str())).collect();
        assert_eq!(got, [("my", "1"), ("pg", "2")]); // other platform dropped, later list won
        assert_eq!(cat.app, [app(&me, &dir.join("a").to_string_lossy())]);
        assert!(load_catalog(&src, &SigningKey::from_bytes(&[8u8; 32]).verifying_key().to_bytes()).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Catalog used when no signed one is configured (local builds, offline installs). The JDBC and
/// Java definitions are compiled in with their pinned hashes; native plugins are the executables
/// that sit next to the app, hashed here. Everything is trusted exactly as much as the app itself.
pub fn bundled_catalog(exe_dir: &Path) -> Catalog {
    let me = platform();
    let mut cat = Catalog {
        jdbc: serde_json::from_str(include_str!("../../../catalog/jdbc-lock.json")).unwrap_or_default(),
        java: serde_json::from_str(include_str!("../../../catalog/jre-lock.json")).unwrap_or_default(),
        ..Catalog::default()
    };
    cat.jdbc.retain(|d| jdbc::validate(d).is_ok());
    cat.java.retain(|j| j.platform == me && crate::java::validate(j).is_ok());
    let known = [("duckdb", "DuckDB"), ("postgres", "PostgreSQL"), ("mysql", "MySQL / MariaDB"), ("redis", "Redis / Valkey"), ("elastic", "Elasticsearch / OpenSearch"), ("mongodb", "MongoDB"), ("jdbc", "JDBC (generic)"), ("odbc", "ODBC")];
    for e in std::fs::read_dir(exe_dir).into_iter().flatten().flatten() {
        let file = e.file_name().to_string_lossy().to_string();
        let Some(id) = file.strip_prefix("datrix-plugin-").and_then(|r| r.strip_suffix(std::env::consts::EXE_SUFFIX)) else { continue };
        if !valid_id(id) || file != exe_name(id) {
            continue;
        }
        let Ok(bytes) = std::fs::read(e.path()) else { continue };
        let name = known.iter().find(|(k, _)| *k == id).map_or(id, |(_, n)| n);
        let sha = sha(&bytes);
        cat.plugins.push(CatalogEntry {
            id: id.into(),
            name: name.into(),
            // the hash suffix makes a rebuilt plugin show up as an update
            version: format!("{}+{}", env!("CARGO_PKG_VERSION"), &sha[..7]),
            description: "Shipped with this build of Datrix.".into(),
            platform: me.clone(),
            url: e.path().to_string_lossy().to_string(),
            sha256: sha,
        });
    }
    cat.plugins.sort_by(|a, b| a.id.cmp(&b.id));
    cat
}

#[cfg(test)]
mod bundled_tests {
    use super::*;

    #[test]
    fn bundled_catalog_has_pinned_drivers_and_local_plugins() {
        let d = std::env::temp_dir().join(format!("datrix-bundled-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join(exe_name("postgres")), b"x").unwrap();
        std::fs::write(d.join("notes.txt"), b"x").unwrap();
        let c = bundled_catalog(&d);
        assert!(c.jdbc.iter().any(|j| j.id == "postgresql"));
        assert_eq!(c.plugins.len(), 1);
        assert_eq!(c.plugins[0].sha256, sha(b"x"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn swap_in_replaces_and_restores() {
        let root = std::env::temp_dir().join(format!("datrix-swap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (dest, new) = (root.join("p"), root.join("p.tmp"));
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("v"), "old").unwrap();
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(new.join("v"), "new").unwrap();
        swap_in(&new, &dest).unwrap();
        assert_eq!(std::fs::read_to_string(dest.join("v")).unwrap(), "new");
        assert!(!root.join("p.old").exists());
        // The replacement is missing: the installed version must survive.
        assert!(is_leftover(&root.join("21.0.3.old")) && is_leftover(&root.join("p.tmp")) && !is_leftover(&root.join("21.0.3")));
        assert!(swap_in(&root.join("absent"), &dest).is_err());
        assert_eq!(std::fs::read_to_string(dest.join("v")).unwrap(), "new");
        let _ = std::fs::remove_dir_all(&root);
    }
}

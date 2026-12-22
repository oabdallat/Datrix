//! A Java runtime the app can download for the JDBC plugin when none is installed.
//!
//! Same trust model as JDBC jars: the runtime archive (Eclipse Temurin JRE) is pinned by SHA-256 in
//! the signed catalog (`Catalog.java`), downloaded over https, verified, unpacked into a temp dir and
//! only then moved into place. Nothing is touched on failure.

use crate::install::{fetch_with, platform, sha, Progress};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

const MAX_ARCHIVE: u64 = 300 * 1024 * 1024;
const MARKER: &str = "datrix-java.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct JavaDef {
    /// e.g. `windows-x86_64`; same naming as plugin entries.
    pub platform: String,
    /// e.g. `21.0.5+11`.
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
    /// `zip` or `tgz`.
    pub kind: String,
    #[serde(default)]
    pub license: String,
}

/// The app has no console of its own on Windows, so a child console program would flash a window.
pub(crate) fn no_window(cmd: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

/// True when `exe arg` exits successfully within `limit`; a hung program is killed.
pub(crate) fn runs_within(exe: &std::path::Path, arg: &str, limit: std::time::Duration) -> bool {
    let mut cmd = std::process::Command::new(exe);
    cmd.arg(arg).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    no_window(&mut cmd);
    let Ok(mut child) = cmd.spawn() else {
        return false;
    };
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(st)) => return st.success(),
            Ok(None) if start.elapsed() < limit => std::thread::sleep(std::time::Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

pub fn java_dir() -> Option<PathBuf> {
    Some(dirs::data_dir()?.join("datrix").join("java"))
}

fn exe() -> &'static str {
    if cfg!(windows) { "java.exe" } else { "java" }
}

pub fn validate(d: &JavaDef) -> Result<(), String> {
    let ver_ok = !d.version.is_empty() && d.version.len() <= 32 && d.version.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'+' || b == b'-' || b == b'_');
    let hash_ok = d.sha256.len() == 64 && d.sha256.bytes().all(|b| b.is_ascii_hexdigit());
    if !ver_ok || !hash_ok || d.size == 0 || d.size > MAX_ARCHIVE || !matches!(d.kind.as_str(), "zip" | "tgz") || !d.url.starts_with("https://") {
        return Err(format!("invalid Java runtime entry '{}'", d.version));
    }
    Ok(())
}

/// A Java the OS already provides (`JAVA_HOME`, then `PATH`). `None` means the user needs one.
pub fn system_java() -> Option<PathBuf> {
    let home = std::env::var_os("JAVA_HOME").map(|h| PathBuf::from(h).join("bin").join(exe()));
    let path = std::env::var_os("PATH").into_iter().flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>()).map(|d| d.join(exe()));
    home.into_iter().chain(path).find(|p| p.is_file())
}

/// The runtime installed by Datrix, if its folder is intact.
pub fn installed_java(dir: &Path) -> Option<(JavaDef, PathBuf)> {
    let mut found = vec![];
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let root = e.path();
        if crate::install::is_leftover(&root) {
            continue;
        }
        let Ok(bytes) = std::fs::read(root.join(MARKER)) else { continue };
        let Ok(def) = serde_json::from_slice::<JavaDef>(&bytes) else { continue };
        if let Some(java) = find_exe(&root).filter(|_| validate(&def).is_ok()) {
            found.push((def, java));
        }
    }
    found.sort_by(|a, b| a.0.version.cmp(&b.0.version));
    found.pop()
}

/// `bin/java` somewhere under the unpacked archive (its top folder differs per OS: macOS nests `Contents/Home`).
fn find_exe(root: &Path) -> Option<PathBuf> {
    let mut stack = vec![(root.to_path_buf(), 0)];
    while let Some((d, depth)) = stack.pop() {
        let cand = d.join("bin").join(exe());
        if cand.is_file() {
            return Some(cand);
        }
        if depth < 4 {
            for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                if e.path().is_dir() {
                    stack.push((e.path(), depth + 1));
                }
            }
        }
    }
    None
}

/// Java to use: the system's when it has one (full path, so a JAVA_HOME-only install works), else the one Datrix installed.
pub fn java_for_connect(dir: &Path) -> Option<PathBuf> {
    system_java().filter(|j| java_major(j).is_none_or(|m| m >= MIN_JAVA)).or_else(|| installed_java(dir).map(|(_, p)| p))
}

/// The sidecar is compiled for Java 11.
pub const MIN_JAVA: u32 = 11;

/// Major version from `java -version` output (`1.8.0_392` is 8, `21.0.2` is 21).
pub fn parse_java_major(output: &str) -> Option<u32> {
    let v = output.split('"').nth(1)?;
    let mut parts = v.split(|c: char| !c.is_ascii_digit());
    let first: u32 = parts.next()?.parse().ok()?;
    if first == 1 { parts.next()?.parse().ok() } else { Some(first) }
}

/// Runs `java -version` (bounded to 10 s) and returns its major version, if it can be read.
pub fn java_major(java: &Path) -> Option<u32> {
    let java = java.to_path_buf();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut cmd = std::process::Command::new(java);
        cmd.arg("-version");
        no_window(&mut cmd);
        let out = cmd.output().ok();
        let _ = tx.send(out.and_then(|o| parse_java_major(&String::from_utf8_lossy(&o.stderr))));
    });
    rx.recv_timeout(std::time::Duration::from_secs(10)).ok().flatten()
}

pub fn install_java(dir: &Path, def: &JavaDef, p: &Progress) -> Result<(), String> {
    validate(def)?;
    if def.platform != platform() {
        return Err("this Java runtime is for a different platform".into());
    }
    p.begin("Java runtime", def.size);
    let bytes = fetch_with(&def.url, def.size as usize, p)?;
    if bytes.len() as u64 != def.size || sha(&bytes) != def.sha256.to_lowercase() {
        return Err("downloaded Java runtime does not match the catalog hash; refusing to install".into());
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let tmp = dir.join(format!("{}.tmp", def.version));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let run = || -> Result<(), String> {
        match def.kind.as_str() {
            "zip" => unzip(&bytes, &tmp)?,
            _ => untgz(&bytes, &tmp)?,
        }
        std::fs::write(tmp.join(MARKER), serde_json::to_vec_pretty(def).expect("serializes")).map_err(|e| e.to_string())?;
        let java = find_exe(&tmp).ok_or("the runtime archive has no bin/java")?;
        if !runs_within(&java, "-version", std::time::Duration::from_secs(20)) {
            return Err("the downloaded Java does not run".into());
        }
        // The new runtime goes in first; the working one is only removed once its replacement is in place.
        let dest = dir.join(&def.version);
        crate::install::swap_in(&tmp, &dest)?;
        // One runtime at a time: drop the older ones (best effort, a runtime still in use stays).
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if e.path() != dest && e.path().is_dir() {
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

pub fn uninstall_java(dir: &Path) -> Result<(), String> {
    std::fs::remove_dir_all(dir).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e.to_string()) })
}

/// Only plain relative names; rejects `..`, absolute paths and drive letters.
fn safe(name: &Path) -> bool {
    name.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

pub(crate) fn unzip(bytes: &[u8], to: &Path) -> Result<(), String> {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())?;
    let mut total = 0u64;
    for i in 0..z.len() {
        let mut f = z.by_index(i).map_err(|e| e.to_string())?;
        let rel = f.enclosed_name().filter(|r| safe(r) && !f.is_symlink()).ok_or_else(|| format!("unsafe path in archive (entry {i})"))?;
        let dest = to.join(&rel);
        if f.is_dir() {
            std::fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
            continue;
        }
        total += f.size();
        if total > 1024 * 1024 * 1024 {
            return Err("the archive is larger than expected".into());
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut out = std::fs::File::create(&dest).map_err(|e| e.to_string())?;
        let n = f.size();
        std::io::copy(&mut f.by_ref().take(n), &mut out).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub(crate) fn untgz(bytes: &[u8], to: &Path) -> Result<(), String> {
    let mut ar = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
    ar.set_preserve_permissions(true);
    let mut total = 0u64;
    for e in ar.entries().map_err(|e| e.to_string())? {
        let mut e = e.map_err(|e| e.to_string())?;
        let rel = e.path().map_err(|e| e.to_string())?.into_owned();
        let kind = e.header().entry_type();
        if !safe(&rel) {
            return Err(format!("unsafe path in archive: {}", rel.display()));
        }
        if kind.is_symlink() || kind.is_hard_link() {
            // A link could point outside the folder; the JRE does not need them.
            continue;
        }
        total += e.size();
        if total > 1024 * 1024 * 1024 {
            return Err("the archive is larger than expected".into());
        }
        e.unpack_in(to).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn def(kind: &str, bytes: &[u8]) -> JavaDef {
        JavaDef { platform: platform(), version: "21.0.0+1".into(), url: "https://example.invalid/jre".into(), sha256: sha(bytes), size: bytes.len() as u64, kind: kind.into(), license: String::new() }
    }

    fn zip_with(names: &[&str]) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for n in names {
            w.start_file(*n, zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(b"x").unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    #[test]
    fn rejects_bad_definitions() {
        let ok = def("zip", b"abc");
        assert!(validate(&ok).is_ok());
        let mut bad = ok.clone();
        bad.url = "http://x/y".into();
        assert!(validate(&bad).is_err());
        bad = ok.clone();
        bad.kind = "exe".into();
        assert!(validate(&bad).is_err());
        bad = ok;
        bad.version = "../x".into();
        assert!(validate(&bad).is_err());
    }

    #[test]
    fn zip_slip_is_refused() {
        let tmp = std::env::temp_dir().join(format!("datrix-java-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        // The zip writer refuses nothing, so a hostile name can be built; the reader must refuse it.
        let evil = zip_with(&["jdk/bin/java", "../evil.txt"]);
        assert!(unzip(&evil, &tmp).unwrap_err().contains("unsafe path"));
        assert!(!tmp.parent().unwrap().join("evil.txt").exists());
        let fine = zip_with(&["jdk/bin/java.exe", "jdk/bin/java", "jdk/lib/x"]);
        unzip(&fine, &tmp).unwrap();
        assert!(find_exe(&tmp).is_some());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn tgz_unpacks_and_skips_links() {
        let tmp = std::env::temp_dir().join(format!("datrix-java-t-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let mut b = tar::Builder::new(Vec::new());
        for (name, link) in [("jdk/bin/java", false), ("jdk/bin/java.exe", false), ("jdk/bin/alias", true)] {
            let mut h = tar::Header::new_gnu();
            if link {
                h.set_entry_type(tar::EntryType::Symlink);
                h.set_size(0);
                b.append_link(&mut h, name, "/etc/passwd").unwrap();
            } else {
                h.set_size(1);
                h.set_mode(0o755);
                b.append_data(&mut h, name, &b"x"[..]).unwrap();
            }
        }
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&b.into_inner().unwrap()).unwrap();
        untgz(&gz.finish().unwrap(), &tmp).unwrap();
        assert!(find_exe(&tmp).is_some());
        assert!(!tmp.join("jdk/bin/alias").exists());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn download_must_be_https() {
        let d = def("zip", b"abc");
        let mut http = d.clone();
        http.url = "http://example.invalid/jre.zip".into();
        let tmp = std::env::temp_dir().join(format!("datrix-java-h-{}", std::process::id()));
        assert!(install_java(&tmp, &http, &Progress::default()).is_err());
        assert!(!tmp.exists());
    }

    #[test]
    fn java_major_is_parsed_from_version_output() {
        assert_eq!(parse_java_major("openjdk version \"21.0.2\" 2024-01-16"), Some(21));
        assert_eq!(parse_java_major("java version \"1.8.0_392\""), Some(8));
        assert_eq!(parse_java_major("openjdk version \"11\" 2018-09-25"), Some(11));
        assert_eq!(parse_java_major("garbage"), None);
    }
}

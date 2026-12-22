//! Publisher tool.
//!   datrix-pack keygen <key-file>
//!   datrix-pack entries <out-dir> <version> <id>|<Display Name>|<description>|<path-to-exe> ...
//!       per build platform, no key needed: copies the executables and writes entries-<platform>.json
//!   datrix-pack app <out-dir> <version> <release-page-url> <download-url> <platform>|<kind>|<path-to-package> ...
//!       lists the app's own packages (kinds: setup, dmg, appimage, zip, tgz) in app.json, for its updates
//!   datrix-pack sign <dir> <key-file>
//!       merges every entries-*.json in <dir> into catalog.json + catalog.json.sig
//!   datrix-pack catalog <out-dir> <key-file> <version> <spec>...   (entries + sign, for local use)
//!   datrix-pack jdbc-lock <drivers.json> <lock.json>
//!       resolves the Maven coordinates in <drivers.json> against Maven Central and writes the pinned
//!       jar list (URL, SHA-256, size) that `sign` embeds in the catalog; commit the lock file
//!   datrix-pack jdbc-lock --verify <drivers.json> <lock.json>
//!       fails if the lock file no longer matches <drivers.json> and what Maven Central serves
//!       (`sign` also merges <dir>/jdbc-lock.json and <dir>/app.json when they exist)
//!       A driver with `"resolve": true` also gets its compile/runtime Maven dependencies locked.
//!   datrix-pack jre-lock [--verify] <feature> <jre-lock.json>
//!       pins the Eclipse Temurin <feature> JRE (e.g. 21) for each platform from the Adoptium API;
//!       `sign` merges <dir>/jre-lock.json so the app can download a Java runtime when none is installed

mod pom;

use datrix_plugins::{platform, sign_catalog, AppPackage, CatalogEntry, JarRef, JavaDef, JdbcDef};
use serde::Deserialize;
use ed25519_dalek::SigningKey;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;

fn load_key(path: &str) -> Result<SigningKey, String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let bytes: [u8; 32] = hex::decode(raw.trim()).ok().and_then(|v| v.try_into().ok()).ok_or("key file must hold 64 hex chars")?;
    Ok(SigningKey::from_bytes(&bytes))
}

fn write_entries(out: &Path, version: &str, specs: &[String]) -> Result<(), String> {
    fs::create_dir_all(out).map_err(|e| e.to_string())?;
    let mut entries = vec![];
    for spec in specs {
        let p: Vec<&str> = spec.splitn(4, '|').collect();
        if p.len() != 4 {
            return Err(format!("bad spec '{spec}' (id|name|description|path)"));
        }
        let bytes = fs::read(p[3]).map_err(|e| format!("{}: {e}", p[3]))?;
        let file = format!("{}-{}-{}{}", p[0], platform(), version, std::env::consts::EXE_SUFFIX);
        fs::write(out.join(&file), &bytes).map_err(|e| e.to_string())?;
        entries.push(CatalogEntry {
            id: p[0].into(),
            name: p[1].into(),
            version: version.into(),
            description: p[2].into(),
            platform: platform(),
            url: file, // relative: resolved against wherever catalog.json is served from
            sha256: hex::encode(Sha256::digest(&bytes)),
        });
    }
    let json = serde_json::to_vec_pretty(&entries).map_err(|e| e.to_string())?;
    fs::write(out.join(format!("entries-{}.json", platform())), json).map_err(|e| e.to_string())?;
    println!("packed {} plugin(s) for {} into {}", entries.len(), platform(), out.display());
    Ok(())
}

/// `base`: the release's own download folder. Not relative like the plugins: the catalog is read from the latest
/// release, and an offer must still download after a newer one is out.
fn write_app(out: &Path, version: &str, page: &str, base: &str, specs: &[String]) -> Result<(), String> {
    let mut list = vec![];
    for spec in specs {
        let p: Vec<&str> = spec.splitn(3, '|').collect();
        let [platform, kind, path] = p[..] else { return Err(format!("bad spec '{spec}' (platform|kind|path)")) };
        let bytes = fs::read(path).map_err(|e| format!("{path}: {e}"))?;
        let file = Path::new(path).file_name().ok_or_else(|| format!("{path}: no file name"))?;
        let pkg = AppPackage {
            version: version.into(),
            platform: platform.into(),
            kind: kind.into(),
            url: format!("{}/{}", base.trim_end_matches('/'), file.to_string_lossy()),
            sha256: hex::encode(Sha256::digest(&bytes)),
            size: bytes.len() as u64,
            page: page.into(),
        };
        datrix_plugins::update::validate(&pkg)?;
        list.push(pkg);
    }
    fs::create_dir_all(out).map_err(|e| e.to_string())?;
    fs::write(out.join("app.json"), serde_json::to_vec_pretty(&list).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    println!("listed {} app package(s)", list.len());
    Ok(())
}

fn sign(dir: &Path, key_file: &str) -> Result<(), String> {
    let key = load_key(key_file)?;
    let mut names: Vec<_> = fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("entries-") && n.ends_with(".json"))
        .collect();
    names.sort();
    let lists = names
        .iter()
        .map(|n| serde_json::from_slice(&fs::read(dir.join(n)).map_err(|e| e.to_string())?).map_err(|e| format!("{n}: {e}")))
        .collect::<Result<Vec<Vec<CatalogEntry>>, String>>()?;
    if lists.is_empty() {
        return Err(format!("no entries-*.json in {}", dir.display()));
    }
    let lock = dir.join("jdbc-lock.json");
    let jdbc: Vec<JdbcDef> = if lock.exists() { read_json(&lock)? } else { vec![] };
    let jre = dir.join("jre-lock.json");
    let java: Vec<JavaDef> = if jre.exists() { read_json(&jre)? } else { vec![] };
    let own = dir.join("app.json");
    let app: Vec<AppPackage> = if own.exists() { read_json(&own)? } else { vec![] };
    let (json, sig) = sign_catalog(lists, jdbc, java, app, &key);
    fs::write(dir.join("catalog.json"), json).map_err(|e| e.to_string())?;
    fs::write(dir.join("catalog.json.sig"), sig).map_err(|e| e.to_string())?;
    println!("signed catalog from {} platform list(s)", names.len());
    Ok(())
}

fn read_json<T: serde::de::DeserializeOwned>(p: &Path) -> Result<T, String> {
    serde_json::from_slice(&fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?).map_err(|e| format!("{}: {e}", p.display()))
}

/// One line of the hand-written driver list; `maven` holds `group:artifact:version[:classifier]`.
#[derive(Deserialize)]
struct Source {
    id: String,
    name: String,
    description: String,
    version: String,
    class: String,
    url_template: String,
    default_port: String,
    #[serde(default)]
    license: String,
    #[serde(default)]
    license_url: String,
    #[serde(default)]
    min_java: u32,
    maven: Vec<String>,
    /// Also lock the Maven compile/runtime dependencies of every coordinate in `maven`.
    #[serde(default)]
    resolve: bool,
}

const CENTRAL: &str = "https://repo1.maven.org/maven2";

/// `group:artifact:version[:classifier]` -> (file name, Maven Central URL).
fn central(coords: &str) -> Result<(String, String), String> {
    let p: Vec<&str> = coords.split(':').collect();
    if !(3..=4).contains(&p.len()) || p.iter().any(|s| s.is_empty() || s.contains(['/', '\\', ' '])) {
        return Err(format!("bad Maven coordinates '{coords}' (group:artifact:version[:classifier])"));
    }
    let file = match p.get(3) {
        Some(c) => format!("{}-{}-{c}.jar", p[1], p[2]),
        None => format!("{}-{}.jar", p[1], p[2]),
    };
    Ok((file.clone(), format!("{CENTRAL}/{}/{}/{}/{file}", p[0].replace('.', "/"), p[1], p[2])))
}

fn resolve_all(src: &Path) -> Result<Vec<JdbcDef>, String> {
    let sources: Vec<Source> = read_json(src)?;
    let mut out = vec![];
    for s in sources {
        let mut jars = vec![];
        let mut all = s.maven.clone();
        if s.resolve {
            for root in &s.maven {
                let mut get = |g: &str, a: &str, v: &str| -> Result<String, String> {
                    let url = format!("{CENTRAL}/{}/{a}/{v}/{a}-{v}.pom", g.replace('.', "/"));
                    String::from_utf8(datrix_plugins::fetch(&url, 1024 * 1024)?).map_err(|e| e.to_string())
                };
                for dep in pom::resolve(root, &mut get)? {
                    if !all.contains(&dep) {
                        all.push(dep);
                    }
                }
            }
        }
        for coords in &all {
            let (file, url) = central(coords)?;
            let bytes = datrix_plugins::fetch(&url, 128 * 1024 * 1024).map_err(|e| format!("{coords}: {e}"))?;
            println!("  {} {} ({} bytes)", s.id, file, bytes.len());
            jars.push(JarRef { file, url, sha256: hex::encode(Sha256::digest(&bytes)), size: bytes.len() as u64, coords: coords.clone() });
        }
        let def = JdbcDef {
            id: s.id,
            name: s.name,
            description: s.description,
            version: s.version,
            class: s.class,
            url_template: s.url_template,
            default_port: s.default_port,
            jars,
            license: s.license,
            license_url: s.license_url,
            min_java: s.min_java,
        };
        datrix_plugins::jdbc::validate(&def)?;
        out.push(def);
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

fn jdbc_lock(verify: bool, src: &Path, lock: &Path) -> Result<(), String> {
    let fresh = resolve_all(src)?;
    if verify {
        let have: Vec<JdbcDef> = read_json(lock)?;
        if have != fresh {
            return Err(format!("{} is out of date; run `datrix-pack jdbc-lock {} {}` and review the diff", lock.display(), src.display(), lock.display()));
        }
        println!("{} matches {} driver(s)", lock.display(), fresh.len());
    } else {
        fs::write(lock, serde_json::to_vec_pretty(&fresh).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        println!("locked {} driver(s) into {}", fresh.len(), lock.display());
    }
    Ok(())
}

/// (Adoptium os, Adoptium arch, Datrix platform, archive kind)
const JRES: [(&str, &str, &str, &str); 5] = [
    ("windows", "x64", "windows-x86_64", "zip"),
    ("linux", "x64", "linux-x86_64", "tgz"),
    ("linux", "aarch64", "linux-aarch64", "tgz"),
    ("mac", "aarch64", "macos-aarch64", "tgz"),
    ("mac", "x64", "macos-x86_64", "tgz"),
];

fn adoptium(url: &str) -> Result<serde_json::Value, String> {
    let body = ureq::get(url).call().map_err(|e| format!("{url}: {e}"))?.into_body().read_to_string().map_err(|e| e.to_string())?;
    let v: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    // `latest` answers with an array of {binary}; a named release with {binaries: [..]}.
    let first = if v.is_array() { v[0].clone() } else { v };
    Ok(match first.get("binaries") {
        Some(b) => serde_json::json!({ "release_name": first["release_name"], "binary": b[0] }),
        None => first,
    })
}

/// `locked` None = latest of `feature`; Some(lock) = each platform's exact locked release (to re-check it).
fn jre_defs(feature: &str, locked: Option<&[JavaDef]>) -> Result<Vec<JavaDef>, String> {
    let mut out = vec![];
    for (os, arch, plat, kind) in JRES {
        let release = match locked {
            None => None,
            Some(l) => Some(format!("jdk-{}", l.iter().find(|d| d.platform == plat).ok_or(format!("{plat} missing from the lock"))?.version)),
        };
        let q = format!("architecture={arch}&image_type=jre&os={os}&vendor=eclipse&heap_size=normal&jvm_impl=hotspot");
        let url = match release.as_deref() {
            None => format!("https://api.adoptium.net/v3/assets/latest/{feature}/hotspot?{q}"),
            Some(r) => format!("https://api.adoptium.net/v3/assets/release_name/eclipse/{}?{q}", r.replace('+', "%2B")),
        };
        let v = adoptium(&url)?;
        let pkg = &v["binary"]["package"];
        let name = v["release_name"].as_str().ok_or("no release_name")?.trim_start_matches("jdk-").to_string();
        let def = JavaDef {
            platform: plat.into(),
            version: name,
            url: pkg["link"].as_str().ok_or("no link")?.into(),
            sha256: pkg["checksum"].as_str().ok_or("no checksum")?.into(),
            size: pkg["size"].as_u64().ok_or("no size")?,
            kind: kind.into(),
            license: "GPL-2.0 with Classpath Exception (Eclipse Temurin)".into(),
        };
        datrix_plugins::java::validate(&def)?;
        println!("  {plat} {} ({} MB)", def.version, def.size / 1_048_576);
        out.push(def);
    }
    Ok(out)
}

fn jre_lock(verify: bool, feature: &str, lock: &Path) -> Result<(), String> {
    if verify {
        let have: Vec<JavaDef> = read_json(lock)?;
        if have != jre_defs(feature, Some(&have))? {
            return Err(format!("{} no longer matches what Adoptium serves for the locked releases", lock.display()));
        }
        println!("{} matches Adoptium", lock.display());
    } else {
        let defs = jre_defs(feature, None)?;
        fs::write(lock, serde_json::to_vec_pretty(&defs).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        println!("locked {} runtimes into {}", defs.len(), lock.display());
    }
    Ok(())
}

fn run() -> Result<(), String> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    match a.first().map(String::as_str) {
        Some("keygen") if a.len() == 2 => {
            if Path::new(&a[1]).exists() {
                return Err("refusing to overwrite an existing key file".into());
            }
            let mut seed = [0u8; 32];
            getrandom::fill(&mut seed).map_err(|e| e.to_string())?;
            fs::write(&a[1], hex::encode(seed)).map_err(|e| e.to_string())?;
            println!("private key written to {} (keep it secret, never commit it)", a[1]);
            println!("public key (compile into the app): {}", hex::encode(SigningKey::from_bytes(&seed).verifying_key().to_bytes()));
            Ok(())
        }
        Some("entries") if a.len() >= 4 => write_entries(Path::new(&a[1]), &a[2], &a[3..]),
        Some("app") if a.len() >= 6 => write_app(Path::new(&a[1]), &a[2], &a[3], &a[4], &a[5..]),
        Some("jdbc-lock") if a.len() == 3 => jdbc_lock(false, Path::new(&a[1]), Path::new(&a[2])),
        Some("jdbc-lock") if a.len() == 4 && a[1] == "--verify" => jdbc_lock(true, Path::new(&a[2]), Path::new(&a[3])),
        Some("jre-lock") if a.len() == 3 => jre_lock(false, &a[1], Path::new(&a[2])),
        Some("jre-lock") if a.len() == 4 && a[1] == "--verify" => jre_lock(true, &a[2], Path::new(&a[3])),
        Some("sign") if a.len() == 3 => sign(Path::new(&a[1]), &a[2]),
        Some("catalog") if a.len() >= 5 => {
            write_entries(Path::new(&a[1]), &a[3], &a[4..])?;
            sign(Path::new(&a[1]), &a[2])
        }
        _ => Err("usage: datrix-pack keygen <key-file> | entries <out-dir> <version> <id|name|desc|exe>... | app <out-dir> <version> <page-url> <download-url> <platform|kind|file>... | jdbc-lock [--verify] <drivers.json> <lock.json> | jre-lock [--verify] <feature> <lock.json> | sign <dir> <key-file>".into()),
    }
}

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::central;

    #[test]
    fn maven_coordinates_map_to_central_urls() {
        assert_eq!(
            central("org.postgresql:postgresql:42.7.4").unwrap(),
            ("postgresql-42.7.4.jar".into(), "https://repo1.maven.org/maven2/org/postgresql/postgresql/42.7.4/postgresql-42.7.4.jar".into())
        );
        assert_eq!(central("com.clickhouse:clickhouse-jdbc:0.8.0:all").unwrap().0, "clickhouse-jdbc-0.8.0-all.jar");
        for bad in ["a:b", "a:b:c:d:e", "a/b:c:1", "a::1", "a:b:1 "] {
            assert!(central(bad).is_err(), "{bad}");
        }
    }
}

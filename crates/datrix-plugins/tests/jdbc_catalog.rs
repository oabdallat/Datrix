//! The committed `catalog/jdbc-lock.json` end to end: sign it, load it as a client would, download
//! every driver's real jars from Maven Central, and build connection options from them.
//! Needs the network, so it only runs with DATRIX_TEST_NET=1 (CI sets it).

use datrix_plugins::jdbc::{install_jdbc, installed_jdbc, prepare_in};
use datrix_plugins::java::{install_java, installed_java};
use datrix_plugins::{load_catalog, sign_catalog, JavaDef, JdbcDef};
use ed25519_dalek::SigningKey;
use std::fs;

#[test]
fn committed_lock_installs_from_maven_central() {
    let lock = concat!(env!("CARGO_MANIFEST_DIR"), "/../../catalog/jdbc-lock.json");
    let defs: Vec<JdbcDef> = serde_json::from_slice(&fs::read(lock).expect("catalog/jdbc-lock.json")).expect("lock parses");
    assert!(defs.len() >= 5);
    // The lock itself must be valid even offline.
    for d in &defs {
        datrix_plugins::jdbc::validate(d).unwrap();
    }
    let jre: Vec<JavaDef> = serde_json::from_slice(&fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../catalog/jre-lock.json")).expect("catalog/jre-lock.json")).expect("jre lock parses");
    for j in &jre {
        datrix_plugins::java::validate(j).unwrap();
    }
    if std::env::var("DATRIX_TEST_NET").is_err() {
        return;
    }

    let root = std::env::temp_dir().join(format!("datrix-jdbc-net-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let key = SigningKey::from_bytes(&[9u8; 32]);
    let (json, sig) = sign_catalog(vec![], defs.clone(), jre, vec![], &key);
    fs::write(root.join("catalog.json"), json).unwrap();
    fs::write(root.join("catalog.json.sig"), sig).unwrap();
    let cat = load_catalog(&root.join("catalog.json").to_string_lossy(), &key.verifying_key().to_bytes()).unwrap();
    assert_eq!(cat.jdbc.len(), defs.len());

    let store = root.join("drivers");
    for d in &cat.jdbc {
        install_jdbc(&store, d, "", &datrix_plugins::Progress::default()).unwrap_or_else(|e| panic!("{}: {e}", d.id));
    }
    assert_eq!(installed_jdbc(&store).len(), defs.len());

    let mut o: std::collections::BTreeMap<String, String> = [("jdbc_driver", "postgresql"), ("host", "db"), ("port", "5432"), ("database", "app")].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let plain = o.clone();
    prepare_in(&store, &mut o).unwrap();
    // TLS is on unless the form says "off" (DTX-108), and then the driver's strictest mode is requested.
    assert_eq!(o["url"], "jdbc:postgresql://db:5432/app?sslmode=verify-full");
    let mut off = plain;
    off.insert("tls".into(), "off".into());
    prepare_in(&store, &mut off).unwrap();
    assert!(off["url"].starts_with("jdbc:postgresql://db:5432/app") && !off["url"].contains("verify-full"), "{}", off["url"]);
    assert!(o["jars"].ends_with("postgresql-42.7.14.jar"), "{}", o["jars"]);

    // The Java runtime for this platform: download, verify, unpack, and it must actually run.
    if let Some(j) = cat.java.first() {
        let dir = root.join("java");
        install_java(&dir, j, &datrix_plugins::Progress::default()).unwrap();
        let (def, exe) = installed_java(&dir).expect("installed runtime is found");
        assert_eq!(def.version, j.version);
        assert!(std::process::Command::new(exe).arg("-version").output().unwrap().status.success());
    }
    let _ = fs::remove_dir_all(root);
}

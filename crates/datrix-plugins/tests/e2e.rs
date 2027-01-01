//! Needs: DATRIX_TEST_PLUGIN_PG=<path to datrix-plugin-postgres exe> and DATRIX_TEST_PG=host:port.

use datrix_core::{Connection, ConnectionConfig, Registry, Value};
use datrix_plugins::*;
use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};
use datrix_plugin_api::{read_frame, write_frame, Request, Response};
use std::fs;
use std::process::Stdio;
use std::time::{Duration, Instant};

#[test]
fn signed_install_connect_isolate_and_tamper() {
    let (Ok(exe), Ok(hp)) = (std::env::var("DATRIX_TEST_PLUGIN_PG"), std::env::var("DATRIX_TEST_PG")) else { return };
    let root = std::env::temp_dir().join(format!("datrix-e2e-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let (cat_dir, plug_dir) = (root.join("cat"), root.join("plugins"));
    fs::create_dir_all(&cat_dir).unwrap();

    // Publisher side: catalog + signature.
    let sk = SigningKey::from_bytes(&[42u8; 32]);
    let pk = sk.verifying_key().to_bytes();
    let bytes = fs::read(&exe).unwrap();
    fs::write(cat_dir.join("pg.bin"), &bytes).unwrap();
    let catalog = Catalog {
        plugins: vec![CatalogEntry {
            id: "postgres".into(),
            name: "PostgreSQL".into(),
            version: "0.1.0".into(),
            description: "".into(),
            platform: platform(),
            url: "pg.bin".into(),
            sha256: hex::encode(Sha256::digest(&bytes)),
        }],
        ..Default::default()
    };
    let json = serde_json::to_vec(&catalog).unwrap();
    let cat_path = cat_dir.join("catalog.json");
    fs::write(&cat_path, &json).unwrap();
    fs::write(cat_dir.join("catalog.json.sig"), sk.sign(&json).to_bytes()).unwrap();
    let src = cat_path.to_string_lossy().to_string();

    // A catalog altered after signing is rejected.
    let tampered = cat_dir.join("t.json");
    fs::write(&tampered, String::from_utf8(json.clone()).unwrap().replace("0.1.0", "9.9.9")).unwrap();
    fs::copy(cat_dir.join("catalog.json.sig"), cat_dir.join("t.json.sig")).unwrap();
    assert!(load_catalog(&tampered.to_string_lossy(), &pk).unwrap_err().contains("signature"));

    // Install, then register.
    let cat = load_catalog(&src, &pk).unwrap();
    let m = install(&plug_dir, &cat.plugins[0], &Progress::default()).unwrap();
    assert_eq!(m.id, "postgres");
    assert!(m.fields.iter().any(|f| f.key == "password"));
    let mut reg = Registry::default();
    assert!(register_installed(&mut reg, &plug_dir).is_empty());
    assert!(reg.get("postgres").unwrap().fields().iter().any(|f| f.key == "host"));

    // Use it through the plugin process.
    let (h, p) = hp.split_once(':').unwrap();
    let cfg = ConnectionConfig {
        name: "t".into(),
        driver: "postgres".into(),
        options: [("host", h), ("port", p), ("database", "datrix"), ("user", "postgres"), ("password", "datrix"), ("tls", "off")]
            .into_iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect(),
    };
    let mut c = reg.connect(&cfg).unwrap();
    let rs = c.execute("SELECT g, 'x' || g AS s FROM generate_series(1, 5) g", 3).unwrap();
    assert!(rs.truncated && rs.rows.len() == 3 && rs.rows[0][0] == Value::Int(1));
    assert!(c.execute("SELEC nope", 3).is_err()); // driver errors cross the boundary intact

    // A dotted table name crosses the boundary whole, both ways.
    c.execute("DROP TABLE IF EXISTS \"v1.0_e2e\"", 1).unwrap();
    c.execute("CREATE TABLE \"v1.0_e2e\"(id int PRIMARY KEY)", 1).unwrap();
    let dotted = datrix_core::TableRef::new("", "v1.0_e2e");
    assert!(c.tables().unwrap().iter().any(|t| t.name == dotted));
    assert_eq!(c.columns(&dotted).unwrap().len(), 1);
    c.execute("DROP TABLE \"v1.0_e2e\"", 1).unwrap();

    // Streaming crosses the process boundary in flow-controlled batches, and can be stopped.
    let (mut batches, mut rows) = (0, 0);
    let end = c
        .stream("SELECT g FROM generate_series(1, 1200) g", 100_000, &mut |b| {
            batches += 1;
            rows += b.rows.len();
            std::ops::ControlFlow::Continue(())
        })
        .unwrap();
    assert_eq!((rows, end.truncated), (1200, false));
    assert!(batches >= 3, "{batches} batches");
    let mut seen = 0;
    let end = c
        .stream("SELECT g FROM generate_series(1, 1200) g", 100_000, &mut |b| {
            seen += b.rows.len();
            if seen >= 500 { std::ops::ControlFlow::Break(()) } else { std::ops::ControlFlow::Continue(()) }
        })
        .unwrap();
    assert!(end.truncated && seen < 1200);
    assert_eq!(c.execute("SELECT 1", 1).unwrap().rows.len(), 1, "plugin still answers after an early stop");

    cancels_on_the_server(&reg, &cfg, c.as_mut(), &plug_dir.join("postgres").join(exe_name("postgres")));

    // Crash isolation: kill the plugin process; the host survives and reports an error.
    #[cfg(windows)]
    let _ = std::process::Command::new("taskkill").args(["/F", "/IM", "datrix-plugin-postgres.exe"]).output();
    #[cfg(not(windows))]
    let _ = std::process::Command::new("pkill").args(["-9", "-f", "datrix-e2e-.*datrix-plugin-postgres"]).output();
    let err = c.execute("SELECT 1", 1).unwrap_err().to_string();
    assert!(err.contains("plugin"), "{err}");
    drop(c);

    // A modified executable is refused at load time.
    let installed_exe = plug_dir.join("postgres").join(exe_name("postgres"));
    let mut b = fs::read(&installed_exe).unwrap();
    b.push(0);
    fs::write(&installed_exe, b).unwrap();
    let mut reg2 = Registry::default();
    let warn = register_installed(&mut reg2, &plug_dir);
    assert!(warn.iter().any(|w| w.contains("hash mismatch")) && reg2.get("postgres").is_none());

    uninstall(&plug_dir, "postgres").unwrap();
    assert!(installed(&plug_dir).0.is_empty());
    let _ = fs::remove_dir_all(root);
}

fn cancels_on_the_server(reg: &Registry, cfg: &ConnectionConfig, c: &mut dyn Connection, exe: &std::path::Path) {
    // Cancel stops the statement on the server, not only the plugin: a write that went on would be committed.
    let cancel = c.canceller().unwrap();
    let mut other = reg.connect(cfg).unwrap();
    let mut left = |what: &str| {
        let n = other.execute("SELECT (SELECT count(*) FROM e2e_cancel), (SELECT count(*) FROM pg_stat_activity WHERE state = 'active' AND query LIKE 'INSERT INTO e2e_cancel%')", 1).unwrap();
        assert_eq!(n.rows[0], [Value::Int(0), Value::Int(0)], "{what}: rows written, statements still running");
    };
    let slow = "INSERT INTO e2e_cancel SELECT 1 FROM pg_sleep(8)";
    let later = |ms, f: Box<dyn Fn() + Send>| std::thread::spawn(move || { std::thread::sleep(Duration::from_millis(ms)); f() });
    c.execute("DROP TABLE IF EXISTS e2e_cancel", 1).unwrap();
    c.execute("CREATE TABLE e2e_cancel(a int)", 1).unwrap();
    cancel(); // nothing runs: no effect on what comes next
    for _ in 0..2 {
        let (cancel, t) = (cancel.clone(), Instant::now());
        let stop = later(500, Box::new(move || cancel()));
        let err = c.execute(slow, 1).unwrap_err().to_string();
        stop.join().unwrap();
        assert!(err.contains("cancel") && t.elapsed() < Duration::from_secs(4), "{err} after {:?}", t.elapsed());
        assert!(!c.closed() && !c.reopen().unwrap(), "the connection stays");
        left("cancelled");
    }

    // The host goes away (it crashed, say) while a statement runs: the plugin cancels it and ends.
    {
        let mut p = std::process::Command::new(exe).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let (mut tx, mut rx) = (p.stdin.take().unwrap(), p.stdout.take().unwrap());
        write_frame(&mut tx, &Request::Connect(cfg.clone())).unwrap();
        assert!(matches!(read_frame(&mut rx).unwrap(), Response::Ok));
        write_frame(&mut tx, &Request::Execute { sql: slow.into(), limit: 1 }).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        drop((tx, rx));
        let t = Instant::now();
        p.wait().unwrap();
        assert!(t.elapsed() < Duration::from_secs(4), "{:?}", t.elapsed());
        left("host gone");
    }

    // A plugin that does not react to Cancel is ended; the connection can be opened again.
    #[cfg(unix)]
    {
        let cancel = cancel.clone();
        let stuck = later(500, Box::new(move || {
            let _ = std::process::Command::new("pkill").args(["-STOP", "-f", "datrix-e2e-.*datrix-plugin-postgres"]).output();
            cancel()
        }));
        assert!(c.execute("SELECT pg_sleep(30)", 1).is_err());
        stuck.join().unwrap();
        let _ = std::process::Command::new("pkill").args(["-CONT", "-f", "datrix-e2e-.*datrix-plugin-postgres"]).output();
        assert!(c.closed() && c.reopen().unwrap() && !c.closed());
        assert_eq!(c.execute("SELECT 1", 1).unwrap().rows.len(), 1);
    }
    c.execute("DROP TABLE e2e_cancel", 1).unwrap();

    // The server ends the session: that is known at once, and the connection can be opened again.
    assert!(c.execute("SELEC nope", 1).is_err() && !c.lost());
    let e = c.execute("SELECT pg_terminate_backend(pg_backend_pid())", 1).unwrap_err().to_string();
    assert!(e.starts_with("connection lost: ") && c.lost() && c.closed(), "{e}");
    assert!(c.reopen().unwrap() && !c.lost() && !c.closed());
    assert_eq!(c.execute("SELECT 1", 1).unwrap().rows.len(), 1);
}

/// Cancel read after the command's reply was sent (it just finished): the plugin, which cannot cancel, goes on.
fn late_cancel_is_ignored(exe: &str, cfg: &ConnectionConfig) {
    let mut p = std::process::Command::new(exe).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let (mut tx, mut rx) = (p.stdin.take().unwrap(), p.stdout.take().unwrap());
    write_frame(&mut tx, &Request::Connect(cfg.clone())).unwrap();
    assert!(matches!(read_frame(&mut rx).unwrap(), Response::Ok));
    for _ in 0..20 {
        write_frame(&mut tx, &Request::Execute { sql: "PING".into(), limit: 1 }).unwrap();
        assert!(matches!(read_frame(&mut rx).expect("the plugin is gone"), Response::Result(_)));
        write_frame(&mut tx, &Request::Cancel).unwrap();
    }
    drop((tx, rx));
    p.wait().unwrap();
}

/// Needs: DATRIX_TEST_PLUGIN_REDIS=<path to datrix-plugin-redis exe> and DATRIX_TEST_REDIS=host:port (TLS off).
#[test]
fn redis_plugin_console_and_keys_cross_the_process_boundary() {
    let (Ok(exe), Ok(hp)) = (std::env::var("DATRIX_TEST_PLUGIN_REDIS"), std::env::var("DATRIX_TEST_REDIS")) else { return };
    let (id, name, fields) = host::probe(exe.as_ref(), std::time::Duration::from_secs(10)).unwrap();
    assert_eq!(id, "redis");
    let mut reg = Registry::default();
    reg.register(Box::new(ProcessDriver::new(&id, &name, &fields, (&exe).into())));
    let (h, p) = hp.split_once(':').unwrap();
    let options = [("host", h), ("port", p), ("database", "db14"), ("tls", "off")].into_iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
    let cfg = ConnectionConfig { name: "t".into(), driver: "redis".into(), options };
    late_cancel_is_ignored(&exe, &cfg);
    let mut c = reg.connect(&cfg).unwrap();
    c.execute("FLUSHDB\nRPUSH e2e:l a b c", 1).unwrap();
    assert_eq!(c.execute("LRANGE e2e:l 0 -1", 10).unwrap().rows, vec![vec![Value::Text("a".into())], vec![Value::Text("b".into())], vec![Value::Text("c".into())]]);
    assert!(c.execute("NOSUCHCOMMAND", 1).unwrap_err().to_string().to_lowercase().contains("unknown"));
    let objs = c.objects().unwrap();
    assert!(objs.iter().any(|o| o.kind == "key" && o.name == "e2e:l" && o.ddl == "LRANGE \"e2e:l\" 0 999"), "{objs:?}");
    assert!(!reg.get("redis").unwrap().capabilities().transactions);
    c.execute("FLUSHDB", 1).unwrap();
    assert!(!c.lost());
    let _ = c.execute("CLIENT KILL TYPE normal SKIPME no", 1);
    assert!(c.execute("PING", 1).is_err() && c.lost() && c.reopen().unwrap());
    c.execute("PING", 1).unwrap();
}

/// Needs: DATRIX_TEST_PLUGIN_DUCKDB=<path to datrix-plugin-duckdb exe>. (DuckDB needs no server.)
#[test]
fn duckdb_plugin_types_transactions_and_cancel_cross_the_process_boundary() {
    let Ok(exe) = std::env::var("DATRIX_TEST_PLUGIN_DUCKDB") else { return };
    let (id, name, fields) = host::probe(exe.as_ref(), std::time::Duration::from_secs(10)).unwrap();
    assert_eq!((id.as_str(), fields.len()), ("duckdb", 1));
    let mut reg = Registry::default();
    reg.register(Box::new(ProcessDriver::new(&id, &name, &fields, (&exe).into())));
    let path = std::env::temp_dir().join(format!("datrix-e2e-{}.duckdb", std::process::id()));
    let cfg = ConnectionConfig { name: "t".into(), driver: "duckdb".into(), options: [("path".to_string(), path.to_string_lossy().into_owned())].into() };
    let mut c = reg.connect(&cfg).unwrap();
    c.execute("CREATE TABLE t AS SELECT 1 AS a, [1, 2] AS l", 1).unwrap();
    assert_eq!(c.execute("FROM t", 10).unwrap().rows, vec![vec![Value::Int(1), Value::Text("[1, 2]".into())]]);
    let e = reg.connect(&cfg).err().expect("a second process may not write").to_string();
    assert!(e.contains("make every connection to this file Read-only"), "{e}");

    // Stopped in the transaction, and the connection lives on.
    c.execute("BEGIN", 1).unwrap();
    let (cancel, since) = (c.canceller().unwrap(), std::time::Instant::now());
    let t = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(500));
        cancel();
    });
    assert!(c.execute("SELECT count(*) FROM range(10000000) a(i), range(10000000) b(j) WHERE hash(i, j) = 1", 1).is_err());
    t.join().unwrap();
    assert!(since.elapsed().as_secs() < 4 && !c.closed());
    c.execute("ROLLBACK", 1).unwrap();
    assert_eq!(c.execute("DELETE FROM t", 1).unwrap().affected, Some(1));
    drop(c);
    std::fs::remove_file(path).unwrap();
}

/// Needs: DATRIX_TEST_PLUGIN_ELASTIC=<path to datrix-plugin-elastic exe> and DATRIX_TEST_ELASTIC=host:port (plain HTTP).
#[test]
fn elastic_plugin_console_and_indices_cross_the_process_boundary() {
    let (Ok(exe), Ok(hp)) = (std::env::var("DATRIX_TEST_PLUGIN_ELASTIC"), std::env::var("DATRIX_TEST_ELASTIC")) else { return };
    let (id, name, fields) = host::probe(exe.as_ref(), std::time::Duration::from_secs(10)).unwrap();
    assert_eq!(id, "elastic");
    let mut reg = Registry::default();
    reg.register(Box::new(ProcessDriver::new(&id, &name, &fields, exe.into())));
    let (h, p) = hp.rsplit_once(':').unwrap();
    let options = [("host", h), ("port", p), ("tls", "off")].into_iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
    let mut c = reg.connect(&ConnectionConfig { name: "t".into(), driver: "elastic".into(), options }).unwrap();
    let _ = c.execute("DELETE /dx-e2e", 1);
    c.execute("PUT /dx-e2e/_doc/1?refresh=true\n{\"name\": \"ann\"}", 1).unwrap();
    let rs = c.execute("GET /dx-e2e/_search", 10).unwrap();
    assert_eq!((rs.columns, rs.rows), (vec!["_id".to_string(), "name".into()], vec![vec![Value::Text("1".into()), Value::Text("ann".into())]]));
    assert!(c.execute("GET /dx-nope/_search", 1).unwrap_err().to_string().contains("index_not_found"));
    let objs = c.objects().unwrap();
    assert!(objs.iter().any(|o| o.kind == "docindex" && o.name == "dx-e2e"), "{objs:?}");
    assert!(!reg.get("elastic").unwrap().capabilities().transactions);
    c.execute("DELETE /dx-e2e", 1).unwrap();
}

/// Needs: DATRIX_TEST_PLUGIN_MONGO=<path to datrix-plugin-mongodb exe> and DATRIX_TEST_MONGO=host:port (no auth, no TLS).
#[test]
fn mongo_plugin_console_and_collections_cross_the_process_boundary() {
    let (Ok(exe), Ok(hp)) = (std::env::var("DATRIX_TEST_PLUGIN_MONGO"), std::env::var("DATRIX_TEST_MONGO")) else { return };
    let (id, name, fields) = host::probe(exe.as_ref(), std::time::Duration::from_secs(10)).unwrap();
    assert_eq!(id, "mongodb");
    let mut reg = Registry::default();
    reg.register(Box::new(ProcessDriver::new(&id, &name, &fields, exe.into())));
    let (h, p) = hp.rsplit_once(':').unwrap();
    let options = [("host", h), ("port", p), ("database", "dx_e2e"), ("tls", "off")].into_iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
    let mut c = reg.connect(&ConnectionConfig { name: "t".into(), driver: "mongodb".into(), options }).unwrap();
    c.execute(r#"{"dropDatabase": 1}"#, 1).unwrap();
    assert_eq!(c.execute(r#"{"insert": "people", "documents": [{"_id": 1, "name": "ann"}]}"#, 1).unwrap().affected, Some(1));
    let rs = c.execute(r#"{"find": "people"}"#, 10).unwrap();
    assert_eq!((rs.columns, rs.rows), (vec!["_id".to_string(), "name".into()], vec![vec![Value::Int(1), Value::Text("ann".into())]]));
    assert!(c.execute(r#"{"find": 1}"#, 1).is_err());
    let objs = c.objects().unwrap();
    assert!(objs.iter().any(|o| o.kind == "collection" && o.name == "people"), "{objs:?}");
    assert!(!reg.get("mongodb").unwrap().capabilities().transactions);
    c.execute(r#"{"dropDatabase": 1}"#, 1).unwrap();
}

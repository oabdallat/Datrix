//! Adds one saved connection per provider, pointing at the Docker test containers, in a "docker test" folder.
//! Passwords go to the OS keyring like any saved connection. Safe to re-run: connections are replaced by name.
//!
//!   cargo run -p datrix-store --example docker_connections
//!
//! Ports and logins match the containers the live tests use (datrix-pg 55432, datrix-my 53306, dx-maria 53307,
//! dx-mssql 51433, dx-ora 51521, dx-ch 58123, dx-db2 50000,
//! datrix-redis 56379, datrix-valkey 56380, dx-es 59200, dx-os 59201, datrix-mongo 57017). ODBC rows use the user DSNs `datrix-test-*`.
use datrix_core::{ConnectionConfig, FieldKind, FieldSpec};
use datrix_store::Store;

const FOLDER: &str = "docker test";

fn main() {
    let store = Store::open_default().expect("store");
    let pw = [FieldSpec::new("password", "Password", FieldKind::Password, "")];
    fn jdbc<'a>(id: &'a str, port: &'a str, db: &'a str, user: &'a str, pass: &'a str) -> Vec<(&'a str, &'a str)> {
        vec![("jdbc_driver", id), ("host", "127.0.0.1"), ("port", port), ("database", db), ("user", user), ("password", pass), ("tls", "off")]
    }
    type Row<'a> = (&'a str, &'a str, Vec<(&'a str, &'a str)>); // (name, driver, options)
    let rows: Vec<Row> = vec![
        ("PostgreSQL native", "postgres", vec![("host", "127.0.0.1"), ("port", "55432"), ("database", "datrix"), ("user", "postgres"), ("password", "datrix"), ("tls", "off")]),
        ("MySQL native", "mysql", vec![("host", "127.0.0.1"), ("port", "53306"), ("database", "datrix"), ("user", "root"), ("password", "datrix"), ("tls", "off")]),
        ("Redis native", "redis", vec![("host", "127.0.0.1"), ("port", "56379"), ("tls", "off")]),
        ("Valkey native", "redis", vec![("host", "127.0.0.1"), ("port", "56380"), ("tls", "off")]),
        ("Elasticsearch native", "elastic", vec![("host", "127.0.0.1"), ("port", "59200"), ("tls", "off")]),
        ("OpenSearch native", "elastic", vec![("host", "127.0.0.1"), ("port", "59201"), ("tls", "off")]),
        ("MongoDB native", "mongodb", vec![("host", "127.0.0.1"), ("port", "57017"), ("database", "datrix"), ("tls", "off")]),
        ("PostgreSQL JDBC", "jdbc", jdbc("postgresql", "55432", "datrix", "postgres", "datrix")),
        ("MariaDB JDBC", "jdbc", jdbc("mariadb", "53307", "datrix", "root", "datrix")),
        ("SQL Server JDBC", "jdbc", jdbc("sqlserver", "51433", "master", "sa", "Datrix_pass1")),
        ("Oracle JDBC", "jdbc", jdbc("oracle", "51521", "FREEPDB1", "datrix", "datrix")),
        ("ClickHouse JDBC", "jdbc", jdbc("clickhouse", "58123", "datrix", "datrix", "datrix")),
        ("Db2 JDBC", "jdbc", jdbc("db2", "50000", "datrix", "db2inst1", "datrix")),
        ("SQL Server ODBC", "odbc", vec![("connection_string", "Driver={ODBC Driver 17 for SQL Server};Server=127.0.0.1,51433;UID=sa;PWD=Datrix_pass1;TrustServerCertificate=yes;")]),
        ("PostgreSQL ODBC", "odbc", vec![("connection_string", "DSN=datrix-test-pg")]),
        ("MySQL ODBC", "odbc", vec![("connection_string", "DSN=datrix-test-mysql")]),
        ("MariaDB ODBC", "odbc", vec![("connection_string", "DSN=datrix-test-maria")]),
    ];
    let mut layout = store.layout().unwrap_or_default();
    layout.folders.insert(FOLDER.into());
    for (name, driver, opts) in rows {
        let cfg = ConnectionConfig { name: format!("dx {name}"), driver: driver.into(), options: opts.into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() };
        store.save(&cfg, &pw).unwrap_or_else(|e| panic!("{name}: {e}"));
        layout.placement.insert(cfg.name.clone(), FOLDER.into());
        println!("saved {}", cfg.name);
    }
    store.save_layout(&layout).expect("layout");
}

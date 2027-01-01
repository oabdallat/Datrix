//! The test servers that are running (`DATRIX_TEST_PG`, `DATRIX_TEST_MYSQL`), connected.

use datrix_core::{Connection, ConnectionConfig, Dialect, Driver};

/// DuckDB needs no server.
pub(crate) fn duckdb() -> (Box<dyn Connection>, Dialect) {
    let cfg = ConnectionConfig { name: "t".into(), driver: "duckdb".into(), options: [("path".to_string(), ":memory:".to_string())].into() };
    (datrix_duckdb::DuckDbDriver.connect(&cfg).unwrap(), Dialect::DuckDb)
}

pub(crate) fn servers() -> Vec<(Box<dyn Connection>, Dialect)> {
    let cfg = |driver: &str, env: &str, user: &str| {
        let hp = std::env::var(env).ok()?;
        let (h, p) = hp.split_once(':')?;
        Some(ConnectionConfig {
            name: "t".into(),
            driver: driver.into(),
            options: [("host", h), ("port", p), ("database", "datrix"), ("user", user), ("password", "datrix"), ("tls", "off")]
                .into_iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect(),
        })
    };
    let mut conns: Vec<(Box<dyn Connection>, Dialect)> = vec![];
    if let Some(c) = cfg("postgres", "DATRIX_TEST_PG", "postgres") {
        conns.push((datrix_postgres::PostgresDriver.connect(&c).unwrap(), Dialect::Postgres));
    }
    if let Some(c) = cfg("mysql", "DATRIX_TEST_MYSQL", "root") {
        conns.push((datrix_mysql::MysqlDriver.connect(&c).unwrap(), Dialect::MySql));
    }
    conns
}

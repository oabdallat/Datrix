//! Runs the contract against every driver we can reach. Live servers are opt-in by env var.

use datrix_core::ConnectionConfig;

fn live(driver: &str, env: &str, user: &str) -> Option<ConnectionConfig> {
    let hp = std::env::var(env).ok()?;
    let (h, p) = hp.split_once(':')?;
    Some(ConnectionConfig {
        name: "contract".into(),
        driver: driver.into(),
        options: [("host", h), ("port", p), ("database", "datrix"), ("user", user), ("password", "datrix"), ("tls", "off")]
            .into_iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect(),
    })
}

#[test]
fn sqlite() {
    let cfg = ConnectionConfig { name: "contract".into(), driver: "sqlite".into(), options: [("path".to_string(), ":memory:".to_string())].into() };
    datrix_contract::run(&datrix_sqlite::SqliteDriver, &cfg);
}

#[test]
fn postgres() {
    if let Some(cfg) = live("postgres", "DATRIX_TEST_PG", "postgres") {
        datrix_contract::run(&datrix_postgres::PostgresDriver, &cfg);
        datrix_contract::losing(&datrix_postgres::PostgresDriver, &cfg, "SELECT pg_terminate_backend(pg_backend_pid())");
        datrix_contract::refused(&datrix_postgres::PostgresDriver, &cfg, "SELECT 'a\0b'");
    }
}

#[test]
fn mysql() {
    if let Some(cfg) = live("mysql", "DATRIX_TEST_MYSQL", "root") {
        datrix_contract::run(&datrix_mysql::MysqlDriver, &cfg);
        datrix_contract::losing(&datrix_mysql::MysqlDriver, &cfg, "KILL CONNECTION_ID()");
        datrix_contract::refused(&datrix_mysql::MysqlDriver, &cfg, &format!("SELECT LENGTH('{}')", "x".repeat(70 << 20)));
    }
}

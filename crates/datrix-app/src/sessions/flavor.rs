//! Which database a connection really talks to, and what follows from that: dialect, language, abilities.

use crate::app::App;
use crate::connections::providers;
use crate::drivers::jdbc_preset;
use datrix_core::{Connection, ConnectionConfig, Dialect, Value};

/// Best guess of the database behind an ODBC connection string from the driver or DSN it names.
fn odbc_guess(cs: &str) -> Option<&'static str> {
    // Only what names the driver or the data source: `Database=postgres_copy` must not make a MySQL look like PostgreSQL.
    let l = cs
        .split(';')
        .filter_map(|p| p.split_once('='))
        .filter(|(k, _)| matches!(k.trim().to_ascii_lowercase().as_str(), "driver" | "dsn"))
        .map(|(_, v)| v.trim().to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join(" ");
    [("sql server", "sqlserver"), ("sqlserver", "sqlserver"), ("mssql", "sqlserver"), ("postgres", "postgresql"), ("mariadb", "mariadb"), ("maria", "mariadb"), ("mysql", "mysql"), ("oracle", "oracle"), ("db2", "db2"), ("clickhouse", "clickhouse"), ("sqlite", "sqlite")]
        .into_iter()
        .find(|(k, _)| l.contains(k))
        .map(|(_, id)| id)
}

/// Asks a generic (ODBC / custom JDBC) server what it is, so quoting matches the real database:
/// a MySQL behind ODBC needs backslash escaping, SQL Server needs `N''`. None = unknown (ANSI).
pub(super) fn probe_dialect(c: &mut dyn Connection) -> Option<Dialect> {
    // A stock MySQL answers VERSION() with just "8.0.36", so the last probe asks for the server's comment
    // ("MySQL Community Server - GPL", "mariadb.org binary distribution"), which names the product.
    for q in ["SELECT VERSION()", "SELECT @@VERSION", "SELECT @@version_comment"] {
        if let Ok(rs) = c.execute(q, 1)
            && let Some(Value::Text(t)) = rs.rows.first().and_then(|r| r.first())
            && let Some(d) = Dialect::from_server(t)
        {
            return Some(d);
        }
    }
    None
}

impl App {
    /// Pick id used for a connection's logo and family: JDBC catalog drivers are `jdbc:<id>`, and an ODBC
    /// connection is whatever database it was last seen to be, or what its connection string names.
    pub(crate) fn pick(&self, c: &ConnectionConfig) -> String {
        if c.driver == "odbc" {
            let guess = c.options.get("connection_string").map(|s| odbc_guess(s));
            if let Some(p) = self.products.get(&c.name).map(String::as_str).or(guess.flatten()) {
                return format!("jdbc:{p}"); // the same ids as the catalog JDBC drivers, so logos and providers line up
            }
        }
        // A custom JDBC URL shows the logo of its `jdbc:<product>:` prefix.
        let url_product = c.options.get("url").filter(|_| c.driver == "jdbc" && jdbc_preset("jdbc", &c.options).is_none()).and_then(|u| u.strip_prefix("jdbc:")?.split(':').next());
        match url_product {
            Some(p) => format!("jdbc:{p}"),
            None => providers::pick_of(&c.driver, &c.options),
        }
    }

    /// Database family of a session (`postgres`, `sqlserver`...), whichever way it is reached.
    pub(crate) fn flavor(&self, sess: &str) -> &'static str {
        let Some(c) = self.saved_of(sess) else { return "other" };
        match providers::provider_of(&self.pick(c)).map(|p| p.id) {
            Some("sqlite") => "sqlite",
            Some("postgres") => "postgres",
            Some("mysql") => "mysql",
            Some("sqlserver") => "sqlserver",
            Some("oracle") => "oracle",
            Some("clickhouse") => "clickhouse",
            Some("db2") => "db2",
            Some("redis") => "redis",
            Some("elastic") => "elastic",
            _ => "other",
        }
    }

    /// What the session's driver can do (transactions...); unknown drivers get the SQL defaults.
    pub(crate) fn caps(&self, sess: &str) -> datrix_core::Capabilities {
        let id = self.saved_of(sess).map(|c| c.driver.as_str()).unwrap_or_default();
        self.registry.get(id).map_or_else(|| datrix_core::Capabilities::for_driver(id), |d| d.capabilities())
    }

    /// Label of what the session's editor holds: SQL, commands for a Redis / Valkey console, or requests (and SQL)
    /// for an Elasticsearch / OpenSearch console.
    pub(crate) fn lang(&self, sess: Option<&str>) -> &'static str {
        match sess.map(|s| self.flavor(s)) {
            Some("redis") => "CMD",
            Some("elastic") => "REST",
            _ => "SQL",
        }
    }

    /// Statement prefix that asks the session's database for a query plan, when Datrix supports one there.
    pub(crate) fn explain_prefix(&self, sess: Option<&str>) -> Option<&'static str> {
        match sess.and_then(|s| self.saved_of(s)).map(|c| c.driver.as_str()) {
            Some("sqlite") => Some("EXPLAIN QUERY PLAN "),
            Some("postgres" | "mysql") => Some("EXPLAIN "),
            _ => None,
        }
    }

    pub(crate) fn dialect(&self, sess: &str) -> Dialect {
        if let Some(d) = self.session(sess).and_then(|s| s.dialect) {
            return d;
        }
        let saved = self.saved_of(sess);
        let id = saved.map(|x| x.driver.as_str()).unwrap_or_default();
        if let Some(p) = saved.and_then(|x| jdbc_preset(&x.driver, &x.options)) {
            return Dialect::for_jdbc(p); // a catalog JDBC driver: its database's SQL, not the generic plugin's
        }
        self.registry.get(id).map_or_else(|| Dialect::for_driver(id), |d| d.dialect())
    }
}

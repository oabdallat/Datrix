//! Backup and restore of a whole database through the vendor's own tools (`pg_dump`, `mysqldump`, `mongodump`...).
//!
//! Files stay in the vendor's format, so they work without Datrix. SQLite needs no tool: `datrix-sqlite` copies its files.

mod command;
mod file;
mod run;
mod tools;

use datrix_core::{ConnectionConfig, parse_port};
pub use file::{FileInfo, inspect};
pub use run::{Control, backup, restore};

/// The error of work that the user stopped.
pub const STOPPED: &str = "Stopped";

/// A database product whose backups Datrix can make and restore.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    Postgres,
    /// MySQL or MariaDB: see [`Version::mariadb`].
    MySql,
    Mongo,
    Sqlite,
}

impl Engine {
    pub fn name(self, mariadb: bool) -> &'static str {
        match self {
            Engine::Postgres => "PostgreSQL",
            Engine::MySql if mariadb => "MariaDB",
            Engine::MySql => "MySQL",
            Engine::Mongo => "MongoDB",
            Engine::Sqlite => "SQLite",
        }
    }
}

/// What a server says it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Version {
    pub major: u32,
    pub mariadb: bool,
}

fn opt<'a>(cfg: &'a ConnectionConfig, key: &str) -> &'a str {
    cfg.options.get(key).map_or("", |v| v.trim())
}

/// Whether a connection's database can be backed up. `Err(None)`: not a product Datrix can back up yet. `Err(Some(why))`: it
/// is one, but this connection does not say where the server is in a form the tools take.
pub fn engine_of(cfg: &ConnectionConfig) -> Result<Engine, Option<&'static str>> {
    match cfg.driver.as_str() {
        "postgres" => Ok(Engine::Postgres),
        "mysql" => Ok(Engine::MySql),
        "mongodb" => Ok(Engine::Mongo),
        "sqlite" if opt(cfg, "path") == ":memory:" => Err(Some("an in-memory database has no file")),
        "sqlite" => Ok(Engine::Sqlite),
        "jdbc" => {
            let e = match opt(cfg, "jdbc_driver") {
                "postgresql" => Engine::Postgres,
                "mariadb" => Engine::MySql,
                _ => return Err(None),
            };
            if opt(cfg, "url").is_empty() { Ok(e) } else { Err(Some("needs Host and Port instead of a JDBC URL")) }
        }
        "odbc" if matches!(opt(cfg, "odbc_provider"), "postgres" | "mysql") => Err(Some("needs a native or JDBC connection")),
        _ => Err(None),
    }
}

/// The database in a MongoDB connection string.
fn uri_database(uri: &str) -> Option<&str> {
    let rest = uri.split_once("://")?.1;
    let db = rest.split_once('/')?.1.split('?').next()?;
    (!db.is_empty()).then_some(db)
}

/// The database a connection opens; None when it names none. For SQLite, its file.
pub fn default_database(cfg: &ConnectionConfig) -> Option<String> {
    let named = Some(opt(cfg, "database")).filter(|d| !d.is_empty());
    match engine_of(cfg).ok()? {
        Engine::Sqlite => Some(opt(cfg, "path")).filter(|p| !p.is_empty()),
        Engine::MySql => named,
        Engine::Postgres => named.or_else(|| Some(opt(cfg, "user")).filter(|u| !u.is_empty())),
        Engine::Mongo => named.or_else(|| uri_database(opt(cfg, "uri"))).or(Some("test")),
    }
    .map(String::from)
}

/// Where the tools connect to.
pub struct Server {
    pub engine: Engine,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub tls: bool,
    /// MongoDB: wins over host and port.
    pub uri: String,
    pub auth_source: String,
}

/// Without the password and the connection string, which may hold one.
impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Server({:?} {}:{})", self.engine, self.host, self.port)
    }
}

impl Server {
    /// From a connection whose SSH tunnel is open: `host` and `port` are then its local end.
    pub fn new(cfg: &ConnectionConfig) -> Result<Self, String> {
        let engine = engine_of(cfg).map_err(|why| why.unwrap_or("this database cannot be backed up yet").to_string())?;
        let port = match engine {
            Engine::Postgres => 5432,
            Engine::MySql => 3306,
            Engine::Mongo => 27017,
            Engine::Sqlite => return Err("SQLite has no server".into()),
        };
        let text = |k: &str| opt(cfg, k).to_string();
        Ok(Self {
            engine,
            host: Some(text("host")).filter(|h| !h.is_empty()).unwrap_or_else(|| "localhost".into()),
            port: parse_port(opt(cfg, "port"), port).map_err(|e| e.to_string())?,
            user: text("user"),
            password: cfg.options.get("password").cloned().unwrap_or_default(),
            tls: opt(cfg, "tls") != "off",
            uri: text("uri"),
            auth_source: text("auth_source"),
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn cfg(driver: &str, options: &[(&str, &str)]) -> ConnectionConfig {
        ConnectionConfig { name: "c".into(), driver: driver.into(), options: options.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() }
    }

    #[test]
    fn engine_follows_the_driver_and_its_options() {
        type Case = (&'static str, Vec<(&'static str, &'static str)>, Engine);
        let cases: [Case; 6] = [
            ("postgres", vec![], Engine::Postgres),
            ("mysql", vec![], Engine::MySql),
            ("mongodb", vec![], Engine::Mongo),
            ("sqlite", vec![("path", "/a.db")], Engine::Sqlite),
            ("jdbc", vec![("jdbc_driver", "postgresql")], Engine::Postgres),
            ("jdbc", vec![("jdbc_driver", "mariadb"), ("url", " ")], Engine::MySql),
        ];
        for (driver, options, want) in cases {
            assert_eq!(engine_of(&cfg(driver, &options)), Ok(want), "{driver} {options:?}");
        }
    }

    #[test]
    fn a_reason_is_given_where_only_the_way_to_the_server_is_missing() {
        for c in [
            cfg("jdbc", &[("jdbc_driver", "postgresql"), ("url", "jdbc:postgresql://h/d")]),
            cfg("odbc", &[("odbc_provider", "postgres")]),
            cfg("odbc", &[("odbc_provider", "mysql")]),
            cfg("sqlite", &[("path", ":memory:")]),
        ] {
            assert!(matches!(engine_of(&c), Err(Some(_))), "{c:?}");
        }
        for c in [cfg("redis", &[]), cfg("elastic", &[]), cfg("jdbc", &[("jdbc_driver", "oracle")]), cfg("odbc", &[("odbc_provider", "sqlserver")]), cfg("odbc", &[])] {
            assert_eq!(engine_of(&c), Err(None), "{c:?}");
        }
    }

    #[test]
    fn default_database_is_the_one_the_driver_opens() {
        let db = |d: &str, o: &[(&str, &str)]| default_database(&cfg(d, o));
        assert_eq!(db("mysql", &[]), None);
        assert_eq!(db("mysql", &[("database", "shop")]).as_deref(), Some("shop"));
        assert_eq!(db("postgres", &[("user", "bob")]).as_deref(), Some("bob"), "libpq and the driver fall back to the user");
        assert_eq!(db("mongodb", &[]).as_deref(), Some("test"));
        assert_eq!(db("mongodb", &[("uri", "mongodb://h1,h2/shop?replicaSet=r")]).as_deref(), Some("shop"));
        assert_eq!(db("mongodb", &[("uri", "mongodb://h/?replicaSet=r")]).as_deref(), Some("test"));
        assert_eq!(db("mongodb", &[("uri", "mongodb://h/shop"), ("database", "other")]).as_deref(), Some("other"));
        assert_eq!(db("sqlite", &[("path", "/a.db")]).as_deref(), Some("/a.db"));
    }

    #[test]
    fn a_server_never_prints_its_secrets() {
        let s = Server::new(&cfg("mongodb", &[("password", "s3cret"), ("uri", "mongodb://u:hunter2@h/d")])).unwrap();
        let shown = format!("{s:?}");
        assert!(!shown.contains("s3cret") && !shown.contains("hunter2"), "{shown}");
    }

    #[test]
    fn a_server_has_the_standard_port_and_refuses_a_bad_one() {
        let port = |d: &str| Server::new(&cfg(d, &[])).unwrap().port;
        assert_eq!((port("postgres"), port("mysql"), port("mongodb")), (5432, 3306, 27017));
        assert!(Server::new(&cfg("mysql", &[("port", "x")])).is_err());
        assert!(Server::new(&cfg("mysql", &[])).unwrap().tls && !Server::new(&cfg("mysql", &[("tls", "off")])).unwrap().tls);
    }
}

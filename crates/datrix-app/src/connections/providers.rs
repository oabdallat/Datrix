//! Databases ("providers") and the ways Datrix can reach each one ("variants": native, JDBC, ODBC).
//!
//! Saved connections are unchanged: a variant is just a (driver, options) pair, written here as a
//! *pick id* (`postgres`, `jdbc:postgresql`, `odbc:sqlserver`, `odbc`, `jdbc`).

use std::collections::BTreeMap;

pub struct Variant {
    pub label: &'static str,
    /// Pick id: a driver id, `jdbc:<catalog id>` for a catalog JDBC driver, or `odbc:<provider id>` for a
    /// system ODBC driver (offered only when one is installed, see [`visible`]).
    pub pick: &'static str,
    pub note: &'static str,
}

pub struct Provider {
    pub id: &'static str,
    pub name: &'static str,
    /// The first variant is the recommended one (see [`default_pick`] for the exception).
    pub variants: &'static [Variant],
}

const fn v(label: &'static str, pick: &'static str, note: &'static str) -> Variant {
    Variant { label, pick, note }
}

const ODBC: &str = "Installed system ODBC driver, no Java needed";

pub const PROVIDERS: &[Provider] = &[
    Provider { id: "sqlite", name: "SQLite", variants: &[v("Native", "sqlite", "Built in")] },
    Provider { id: "duckdb", name: "DuckDB", variants: &[v("Native", "duckdb", "DuckDB files, no Java needed")] },
    Provider {
        id: "postgres",
        name: "PostgreSQL",
        variants: &[v("Native", "postgres", "Fastest, no Java needed"), v("JDBC", "jdbc:postgresql", "Official pgjdbc driver, needs Java"), v("ODBC", "odbc:postgres", ODBC)],
    },
    Provider {
        id: "mysql",
        name: "MySQL / MariaDB",
        variants: &[v("Native", "mysql", "Fastest, no Java needed"), v("JDBC", "jdbc:mariadb", "MariaDB Connector/J, needs Java"), v("ODBC", "odbc:mysql", ODBC)],
    },
    Provider {
        id: "sqlserver",
        name: "SQL Server",
        variants: &[v("JDBC", "jdbc:sqlserver", "Microsoft JDBC driver, needs Java"), v("ODBC", "odbc:sqlserver", "Microsoft ODBC driver, no Java needed")],
    },
    Provider { id: "oracle", name: "Oracle", variants: &[v("JDBC", "jdbc:oracle", "Oracle JDBC driver, needs Java"), v("ODBC", "odbc:oracle", ODBC)] },
    Provider {
        id: "clickhouse",
        name: "ClickHouse",
        variants: &[v("JDBC", "jdbc:clickhouse", "ClickHouse JDBC driver, needs Java"), v("ODBC", "odbc:clickhouse", ODBC)],
    },
    Provider { id: "redis", name: "Redis / Valkey", variants: &[v("Native", "redis", "Redis and Valkey servers, no Java needed")] },
    Provider { id: "elastic", name: "Elastic / OpenSearch", variants: &[v("Native", "elastic", "Elasticsearch and OpenSearch over HTTP, no Java needed")] },
    Provider { id: "mongodb", name: "MongoDB", variants: &[v("Native", "mongodb", "MongoDB servers and Atlas, no Java needed")] },
    Provider { id: "db2", name: "IBM Db2", variants: &[v("JDBC", "jdbc:db2", "IBM JDBC driver, needs Java"), v("ODBC", "odbc:db2", ODBC)] },
    Provider {
        id: "other",
        name: "Other (ODBC / JDBC)",
        variants: &[v("ODBC", "odbc", "Any database with an ODBC driver"), v("JDBC jar", "jdbc", "Point Datrix at a JDBC jar, needs Java")],
    },
];

/// Standard port of a catalog JDBC driver, known without the downloaded catalog (offline, 404, driver not
/// installed yet). A test keeps this in step with `catalog/jdbc-drivers.json`.
pub fn jdbc_default_port(id: &str) -> Option<&'static str> {
    Some(match id {
        "postgresql" => "5432",
        "mariadb" => "3306",
        "sqlserver" => "1433",
        "oracle" => "1521",
        "clickhouse" => "8123",
        "db2" => "50000",
        _ => return None,
    })
}

/// The provider a pick id belongs to.
pub fn provider_of(pick: &str) -> Option<&'static Provider> {
    PROVIDERS.iter().find(|p| p.variants.iter().any(|v| v.pick == pick))
}

/// A provider id (as shown on a tile) becomes its recommended pick; any other id is already a pick.
pub fn default_pick(id: &str) -> String {
    PROVIDERS.iter().find(|p| p.id == id).map_or_else(|| id.to_string(), |p| recommended(p, odbc_drivers()).to_string())
}

/// The first variant, except SQL Server with Microsoft's current "ODBC Driver N" installed: that is
/// Microsoft's own native driver and needs no Java. Windows' built-in legacy "SQL Server" driver is not.
fn recommended(p: &Provider, installed: &[String]) -> &'static str {
    if p.id == "sqlserver" && pick_odbc_driver("sqlserver", installed).is_some_and(|d| d.starts_with("ODBC Driver")) {
        return "odbc:sqlserver";
    }
    p.variants[0].pick
}

/// Variants worth showing: an `odbc:<provider>` one only when a matching driver is installed (or it is
/// what the connection already uses).
pub fn visible<'a>(p: &'a Provider, cur_pick: &'a str) -> impl Iterator<Item = &'a Variant> {
    p.variants.iter().filter(move |v| v.pick == cur_pick || v.pick.strip_prefix("odbc:").is_none_or(|id| odbc_driver(id).is_some()))
}

/// There is a choice of drivers for the database of this pick, so the wizard asks.
pub fn several(pick: &str) -> bool {
    provider_of(pick).is_some_and(|p| visible(p, pick).count() > 1)
}

/// Driver id of a pick, plus the option that selects its preset: `jdbc:oracle` is the generic JDBC plugin
/// with `jdbc_driver=oracle`, `odbc:sqlserver` the ODBC plugin with `odbc_provider=sqlserver`.
pub fn split_pick(pick: &str) -> (String, Option<(&'static str, String)>) {
    if let Some(p) = pick.strip_prefix("jdbc:") {
        return ("jdbc".into(), Some(("jdbc_driver", p.into())));
    }
    if let Some(p) = pick.strip_prefix("odbc:") {
        return ("odbc".into(), Some(("odbc_provider", p.into())));
    }
    (pick.into(), None)
}

/// The pick id of a saved connection.
pub fn pick_of(driver: &str, options: &BTreeMap<String, String>) -> String {
    let key = match driver {
        "jdbc" => "jdbc_driver",
        "odbc" => "odbc_provider",
        _ => return driver.to_string(),
    };
    match options.get(key).filter(|s| !s.is_empty()) {
        Some(p) => format!("{driver}:{p}"),
        None => driver.to_string(),
    }
}

/// Best installed ODBC driver for a provider: Unicode builds and Microsoft's "ODBC Driver N for SQL Server"
/// (newest N) win over ANSI and legacy ones ("SQL Server", "SQL Server Native Client 11.0").
pub fn pick_odbc_driver<'a>(provider: &str, installed: &'a [String]) -> Option<&'a str> {
    let words: &[&str] = match provider {
        "postgres" => &["postgres"],
        "mysql" => &["mysql", "mariadb"],
        "sqlserver" => &["sql server"],
        "oracle" => &["oracle"],
        "clickhouse" => &["clickhouse"],
        "db2" => &["db2"],
        _ => &[],
    };
    installed
        .iter()
        .filter(|n| words.iter().any(|w| n.to_ascii_lowercase().contains(w)))
        .max_by_key(|n| {
            let l = n.to_ascii_lowercase();
            (l.contains("unicode") || l.starts_with("odbc driver"), !l.contains("ansi"), n.as_str())
        })
        .map(String::as_str)
}

/// Installed system ODBC driver to use for a provider.
pub fn odbc_driver(provider: &str) -> Option<&'static str> {
    pick_odbc_driver(provider, odbc_drivers())
}

/// ODBC drivers registered with the OS driver manager.
// ponytail: read once per run; a driver installed while Datrix is open shows after a restart.
pub fn odbc_drivers() -> &'static [String] {
    static D: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    D.get_or_init(read_odbc_drivers)
}

#[cfg(windows)]
fn read_odbc_drivers() -> Vec<String> {
    use std::os::windows::process::CommandExt;
    // The driver manager's list, the same one SQLDrivers reads: `<name>    REG_SZ    Installed` per driver.
    let out = std::process::Command::new("reg")
        .args(["query", r"HKLM\SOFTWARE\ODBC\ODBCINST.INI\ODBC Drivers"])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output();
    let Ok(out) = out else { return vec![] };
    String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| l.split_once("REG_SZ")).map(|(n, _)| n.trim().to_string()).filter(|n| !n.is_empty()).collect()
}

#[cfg(not(windows))]
fn read_odbc_drivers() -> Vec<String> {
    // unixODBC / iODBC: every `[section]` of odbcinst.ini but `[ODBC]` is a driver. System files, the
    // user's own (~/.odbcinst.ini for unixODBC, ~/Library/ODBC for iODBC on macOS) and $ODBCSYSINI.
    let home = std::env::var("HOME").unwrap_or_default();
    let files = std::env::var("ODBCSYSINI")
        .into_iter()
        .chain(["/etc", "/etc/unixODBC", "/usr/local/etc", "/opt/homebrew/etc", "/Library/ODBC"].map(String::from))
        .map(|d| format!("{d}/odbcinst.ini"))
        .chain([format!("{home}/.odbcinst.ini"), format!("{home}/Library/ODBC/odbcinst.ini")]);
    let mut names: Vec<String> = files
        .filter_map(|f| std::fs::read_to_string(f).ok())
        .flat_map(|s| s.lines().filter_map(|l| l.trim().strip_prefix('[')?.strip_suffix(']').map(String::from)).collect::<Vec<_>>())
        .filter(|n| !n.eq_ignore_ascii_case("ODBC") && !n.eq_ignore_ascii_case("ODBC Drivers"))
        .collect();
    names.sort();
    names.dedup();
    names
}

/// Standard port and database of a provider, for a fresh ODBC connection string.
pub fn odbc_defaults(provider: &str) -> (&'static str, &'static str) {
    match provider {
        "postgres" => ("5432", "postgres"),
        "mysql" => ("3306", ""),
        "sqlserver" => ("1433", "master"),
        "oracle" => ("1521", "FREEPDB1"),
        "clickhouse" => ("8123", "default"),
        "db2" => ("50000", ""),
        _ => ("", ""),
    }
}

/// Starting connection string for a provider's ODBC driver; each driver names its keys differently.
pub fn odbc_conn_string(provider: &str, driver: &str, host: &str, port: &str, db: &str) -> String {
    let d = format!("Driver={{{driver}}};");
    match provider {
        "sqlserver" => format!("{d}Server={host},{port};Database={db};"),
        "oracle" => format!("{d}DBQ={host}:{port}/{db};"),
        "db2" => format!("{d}Hostname={host};Port={port};Database={db};Protocol=TCPIP;"),
        "clickhouse" => format!("{d}Host={host};Port={port};Database={db};"),
        _ => format!("{d}Server={host};Port={port};Database={db};"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every shipped driver (built-in list and JDBC catalog) must belong to a provider, or it vanishes from the grouped UI.
    #[test]
    fn every_shipped_driver_has_a_provider() {
        for k in datrix_core::KNOWN_DRIVERS {
            assert!(provider_of(k.id).is_some(), "no provider for driver {}", k.id);
        }
        let cat = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../catalog/jdbc-drivers.json")).unwrap();
        let mut n = 0;
        for id in cat.lines().filter_map(|l| l.trim().strip_prefix("\"id\": \"")).filter_map(|l| l.split('"').next()) {
            assert!(provider_of(&format!("jdbc:{id}")).is_some(), "no provider for jdbc:{id}");
            n += 1;
        }
        assert!(n >= 6, "catalog ids not found");
    }

    /// Every catalog JDBC driver has a built-in default port, and it equals the catalog's.
    #[test]
    fn jdbc_default_ports_match_the_catalog() {
        let cat = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../catalog/jdbc-drivers.json")).unwrap();
        let (mut id, mut n) = (String::new(), 0);
        for l in cat.lines().map(str::trim) {
            if let Some(i) = l.strip_prefix("\"id\": \"").and_then(|l| l.split('"').next()) {
                id = i.to_string();
            } else if let Some(p) = l.strip_prefix("\"default_port\": \"").and_then(|l| l.split('"').next()) {
                assert_eq!(jdbc_default_port(&id), Some(p), "default port of jdbc:{id} differs from the catalog");
                n += 1;
            }
        }
        assert!(n >= 6, "catalog ports not found");
    }

    /// Server databases offered natively start with their standard port too.
    #[test]
    fn native_server_drivers_have_a_default_port() {
        for (id, port) in [("postgres", "5432"), ("mysql", "3306"), ("redis", "6379"), ("elastic", "9200"), ("mongodb", "27017")] {
            let f = datrix_core::known_fields(id);
            assert_eq!(f.iter().find(|f| f.key == "port").map(|f| f.default), Some(port), "{id}");
        }
    }

    #[test]
    fn picks_round_trip() {
        assert_eq!(default_pick("oracle"), "jdbc:oracle");
        assert_eq!(default_pick("postgres"), "postgres");
        assert_eq!(default_pick("jdbc:oracle"), "jdbc:oracle");
        assert_eq!(split_pick("jdbc:oracle"), ("jdbc".into(), Some(("jdbc_driver", "oracle".into()))));
        assert_eq!(split_pick("odbc:sqlserver"), ("odbc".into(), Some(("odbc_provider", "sqlserver".into()))));
        assert_eq!(split_pick("mysql"), ("mysql".into(), None));
        let o: BTreeMap<_, _> = [("jdbc_driver".to_string(), "mariadb".to_string())].into();
        assert_eq!(pick_of("jdbc", &o), "jdbc:mariadb");
        let o: BTreeMap<_, _> = [("odbc_provider".to_string(), "sqlserver".to_string())].into();
        assert_eq!(pick_of("odbc", &o), "odbc:sqlserver");
        assert_eq!(pick_of("odbc", &BTreeMap::new()), "odbc");
        assert_eq!(provider_of("jdbc:mariadb").unwrap().id, "mysql");
        assert_eq!(provider_of("odbc:sqlserver").unwrap().id, "sqlserver");
        assert_eq!(provider_of("jdbc").unwrap().id, "other");
        assert_eq!(provider_of("odbc").unwrap().id, "other");
    }

    /// Microsoft's newest driver beats legacy ones, Unicode beats ANSI, and no driver matches another database.
    #[test]
    fn odbc_driver_choice() {
        let n = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let i = n(&[
            "SQL Server",
            "SQL Server Native Client 11.0",
            "ODBC Driver 17 for SQL Server",
            "ODBC Driver 18 for SQL Server",
            "PostgreSQL ANSI(x64)",
            "PostgreSQL Unicode(x64)",
            "MySQL ODBC 8.0 ANSI Driver",
            "MySQL ODBC 8.0 Unicode Driver",
        ]);
        assert_eq!(pick_odbc_driver("sqlserver", &i), Some("ODBC Driver 18 for SQL Server"));
        assert_eq!(pick_odbc_driver("postgres", &i), Some("PostgreSQL Unicode(x64)"));
        assert_eq!(pick_odbc_driver("mysql", &i), Some("MySQL ODBC 8.0 Unicode Driver"));
        assert_eq!(pick_odbc_driver("oracle", &i), None);
        assert_eq!(pick_odbc_driver("sqlserver", &n(&["SQL Server"])), Some("SQL Server"));
        let ss = PROVIDERS.iter().find(|p| p.id == "sqlserver").unwrap();
        assert_eq!(recommended(ss, &i), "odbc:sqlserver");
        assert_eq!(recommended(ss, &n(&["PostgreSQL Unicode(x64)"])), "jdbc:sqlserver");
        assert_eq!(recommended(ss, &n(&["SQL Server"])), "jdbc:sqlserver");
        assert_eq!(odbc_conn_string("sqlserver", "ODBC Driver 18 for SQL Server", "h", "1433", "master"), "Driver={ODBC Driver 18 for SQL Server};Server=h,1433;Database=master;");

        // Names the Linux packages register in odbcinst.ini (tested against live servers by scripts/version-matrix.sh odbc).
        let l = n(&[
            "PostgreSQL ANSI",
            "PostgreSQL Unicode",
            "MariaDB Unicode",
            "MySQL ODBC 26.10 Unicode Driver",
            "ODBC Driver 18 for SQL Server",
            "Oracle 23 ODBC driver",
            "IBM DB2 ODBC DRIVER",
            "ClickHouse ODBC Driver (ANSI)",
            "ClickHouse ODBC Driver (Unicode)",
        ]);
        for (p, d) in [
            ("postgres", "PostgreSQL Unicode"),
            ("mysql", "MySQL ODBC 26.10 Unicode Driver"),
            ("sqlserver", "ODBC Driver 18 for SQL Server"),
            ("oracle", "Oracle 23 ODBC driver"),
            ("db2", "IBM DB2 ODBC DRIVER"),
            ("clickhouse", "ClickHouse ODBC Driver (Unicode)"),
        ] {
            assert_eq!(pick_odbc_driver(p, &l), Some(d), "{p}");
        }
    }
}

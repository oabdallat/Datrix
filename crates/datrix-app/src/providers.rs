//! Databases ("providers") and the ways Datrix can reach each one ("variants": native, JDBC, ODBC).
//!
//! Saved connections are unchanged: a variant is just a (driver, options) pair, written here as a
//! *pick id* (`postgres`, `jdbc:postgresql`, `odbc`, `jdbc`).

use std::collections::BTreeMap;

pub struct Variant {
    pub label: &'static str,
    /// Pick id: a driver id, or `jdbc:<catalog id>` for a catalog JDBC driver.
    pub pick: &'static str,
    pub note: &'static str,
}

pub struct Provider {
    pub id: &'static str,
    pub name: &'static str,
    /// The first variant is the recommended one.
    pub variants: &'static [Variant],
}

const fn v(label: &'static str, pick: &'static str, note: &'static str) -> Variant {
    Variant { label, pick, note }
}

pub const PROVIDERS: &[Provider] = &[
    Provider { id: "sqlite", name: "SQLite", variants: &[v("Native", "sqlite", "Built in")] },
    Provider {
        id: "postgres",
        name: "PostgreSQL",
        variants: &[v("Native", "postgres", "Fastest, no Java needed"), v("JDBC", "jdbc:postgresql", "Official pgjdbc driver, needs Java")],
    },
    Provider {
        id: "mysql",
        name: "MySQL / MariaDB",
        variants: &[v("Native", "mysql", "Fastest, no Java needed"), v("JDBC", "jdbc:mariadb", "MariaDB Connector/J, needs Java")],
    },
    Provider { id: "sqlserver", name: "SQL Server", variants: &[v("JDBC", "jdbc:sqlserver", "Microsoft JDBC driver, needs Java")] },
    Provider { id: "oracle", name: "Oracle", variants: &[v("JDBC", "jdbc:oracle", "Oracle JDBC driver, needs Java")] },
    Provider { id: "clickhouse", name: "ClickHouse", variants: &[v("JDBC", "jdbc:clickhouse", "ClickHouse JDBC driver, needs Java")] },
    Provider { id: "db2", name: "IBM Db2", variants: &[v("JDBC", "jdbc:db2", "IBM JDBC driver, needs Java")] },
    Provider {
        id: "other",
        name: "Other (ODBC / custom JDBC)",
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
    PROVIDERS.iter().find(|p| p.id == id).map_or_else(|| id.to_string(), |p| p.variants[0].pick.to_string())
}

/// `jdbc:oracle` is the generic JDBC plugin with `jdbc_driver=oracle`.
pub fn split_pick(pick: &str) -> (String, Option<String>) {
    match pick.strip_prefix("jdbc:") {
        Some(p) => ("jdbc".into(), Some(p.into())),
        None => (pick.into(), None),
    }
}

/// The pick id of a saved connection.
pub fn pick_of(driver: &str, options: &BTreeMap<String, String>) -> String {
    match (driver, options.get("jdbc_driver").filter(|s| !s.is_empty())) {
        ("jdbc", Some(p)) => format!("jdbc:{p}"),
        _ => driver.to_string(),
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
        for (id, port) in [("postgres", "5432"), ("mysql", "3306")] {
            let f = datrix_core::known_fields(id);
            assert_eq!(f.iter().find(|f| f.key == "port").map(|f| f.default), Some(port), "{id}");
        }
    }

    #[test]
    fn picks_round_trip() {
        assert_eq!(default_pick("oracle"), "jdbc:oracle");
        assert_eq!(default_pick("postgres"), "postgres");
        assert_eq!(default_pick("jdbc:oracle"), "jdbc:oracle");
        assert_eq!(split_pick("jdbc:oracle"), ("jdbc".into(), Some("oracle".into())));
        assert_eq!(split_pick("mysql"), ("mysql".into(), None));
        let o: BTreeMap<_, _> = [("jdbc_driver".to_string(), "mariadb".to_string())].into();
        assert_eq!(pick_of("jdbc", &o), "jdbc:mariadb");
        assert_eq!(provider_of("jdbc:mariadb").unwrap().id, "mysql");
        assert_eq!(provider_of("jdbc").unwrap().id, "other");
    }
}

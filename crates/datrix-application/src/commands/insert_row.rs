//! Insert one row. Empty fields are left to the column default.

use super::run_one;
use crate::Result;
use datrix_core::{Connection, Dialect, TableRef};
use std::collections::BTreeMap;

pub fn sql(table: &TableRef, vals: &BTreeMap<String, String>, d: Dialect) -> String {
    let set: Vec<_> = vals.iter().filter(|(_, v)| !v.is_empty()).collect();
    if set.is_empty() {
        return match d {
            Dialect::MySql => format!("INSERT INTO {} () VALUES ()", d.quote_table(table)),
            Dialect::Ansi | Dialect::Postgres | Dialect::DuckDb | Dialect::SqlServer | Dialect::Fetch | Dialect::ClickHouse => format!("INSERT INTO {} DEFAULT VALUES", d.quote_table(table)),
        };
    }
    let cols = set.iter().map(|(k, _)| d.quote_ident(k)).collect::<Vec<_>>().join(", ");
    let vs = set.iter().map(|(_, v)| d.quote_str(v)).collect::<Vec<_>>().join(", ");
    format!("INSERT INTO {} ({cols}) VALUES ({vs})", d.quote_table(table))
}

pub fn execute(conn: &mut dyn Connection, d: Dialect, table: &TableRef, vals: &BTreeMap<String, String>) -> Result<()> {
    run_one(conn, d, &sql(table, vals, d))
}

#[cfg(test)]
mod tests {
    use super::*;
    use datrix_core::{ConnectionConfig, Driver, Value};

    #[test]
    fn inserts_values_and_defaults() {
        let cfg = ConnectionConfig { name: "m".into(), driver: "sqlite".into(), options: [("path".to_string(), ":memory:".to_string())].into() };
        let mut c = datrix_sqlite::SqliteDriver.connect(&cfg).unwrap();
        c.execute("CREATE TABLE t(id INTEGER PRIMARY KEY, name TEXT DEFAULT 'd')", 10).unwrap();
        let vals: BTreeMap<String, String> = [("id".to_string(), String::new()), ("name".to_string(), "it's".to_string())].into();
        execute(c.as_mut(), Dialect::Ansi, &"t".into(), &vals).unwrap();
        let none: BTreeMap<String, String> = [("name".to_string(), String::new())].into();
        execute(c.as_mut(), Dialect::Ansi, &"t".into(), &none).unwrap();
        let rs = c.execute("SELECT * FROM t ORDER BY id", 10).unwrap();
        assert_eq!(rs.rows[0][1], Value::Text("it's".into()));
        assert_eq!(rs.rows[1][1], Value::Text("d".into()));
        assert_eq!(sql(&"a.b".into(), &none, Dialect::MySql), "INSERT INTO `a`.`b` () VALUES ()");
    }
}

//! Delete one keyed row.

use super::{ensure_one_row, run_one, where_pk};
use crate::Result;
use datrix_core::{Connection, Dialect, ResultSet};

pub fn sql(table: &str, rows: &ResultSet, pks: &[&str], row: usize, d: Dialect) -> Result<String> {
    Ok(format!("DELETE FROM {} WHERE {}", d.quote_table(table), where_pk(rows, pks, row, d)?))
}

pub fn execute(conn: &mut dyn Connection, d: Dialect, table: &str, rows: &ResultSet, pks: &[&str], row: usize) -> Result<()> {
    let sql = sql(table, rows, pks, row, d)?;
    ensure_one_row(conn, d, table, &where_pk(rows, pks, row, d)?)?;
    run_one(conn, &sql)
}

#[cfg(test)]
mod tests {
    use super::*;
    use datrix_core::{ConnectionConfig, Driver};

    #[test]
    fn deletes_only_the_keyed_row() {
        let cfg = ConnectionConfig { name: "m".into(), driver: "sqlite".into(), options: [("path".to_string(), ":memory:".to_string())].into() };
        let mut c = datrix_sqlite::SqliteDriver.connect(&cfg).unwrap();
        c.execute("CREATE TABLE t(id INTEGER PRIMARY KEY, name TEXT)", 10).unwrap();
        c.execute("INSERT INTO t VALUES (1,'a'),(2,'b')", 10).unwrap();
        let rs = c.execute("SELECT * FROM t ORDER BY id", 10).unwrap();
        execute(c.as_mut(), Dialect::Ansi, "t", &rs, &["id"], 0).unwrap();
        assert_eq!(c.execute("SELECT * FROM t", 10).unwrap().rows.len(), 1);
        assert!(sql("t", &rs, &[], 0, Dialect::Ansi).is_err());
        assert!(sql("t", &rs, &["id"], 9, Dialect::Ansi).is_err(), "out-of-range row is an error, not a panic");
    }
}

//! Delete one keyed row.

use super::{begin_sql, ensure_one_row, run_one, where_pk};
use crate::Result;
use datrix_core::{Connection, Dialect, ResultSet};
use std::ops::RangeInclusive;

pub fn sql(table: &str, rows: &ResultSet, pks: &[&str], row: usize, d: Dialect) -> Result<String> {
    Ok(d.delete(&d.quote_table(table), &where_pk(rows, pks, row, d)?))
}

pub fn execute(conn: &mut dyn Connection, d: Dialect, table: &str, rows: &ResultSet, pks: &[&str], row: usize) -> Result<()> {
    let sql = sql(table, rows, pks, row, d)?;
    ensure_one_row(conn, d, table, &where_pk(rows, pks, row, d)?)?;
    run_one(conn, d, &sql)
}

/// Deletes a block of keyed rows. With `own_tx` they go all-or-nothing in a transaction of their own; without it
/// (a manual transaction is open, so the user's Commit/Rollback decides) or when the database refuses BEGIN
/// (ClickHouse...) they go one by one and the error says how many were deleted before the failure.
pub fn execute_rows(conn: &mut dyn Connection, d: Dialect, table: &str, rows: &ResultSet, pks: &[&str], span: RangeInclusive<usize>, own_tx: bool) -> Result<()> {
    let first = *span.start();
    let tx = own_tx && begin_sql(d).is_some_and(|b| conn.execute(b, 1).is_ok());
    for row in span {
        if let Err(e) = execute(conn, d, table, rows, pks, row) {
            let kept = if tx {
                let _ = conn.execute("ROLLBACK", 1);
                "none were deleted".to_string()
            } else {
                format!("{} before it were deleted", row - first)
            };
            return Err(format!("{e} (row {}; {kept})", row + 1).into());
        }
    }
    if tx && let Err(e) = conn.execute("COMMIT", 1) {
        let _ = conn.execute("ROLLBACK", 1); // never leave the transaction open
        return Err(format!("{e} (commit failed; none were deleted)").into());
    }
    Ok(())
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

    #[test]
    fn a_block_of_rows_is_all_or_nothing() {
        let cfg = ConnectionConfig { name: "m".into(), driver: "sqlite".into(), options: [("path".to_string(), ":memory:".to_string())].into() };
        let mut c = datrix_sqlite::SqliteDriver.connect(&cfg).unwrap();
        c.execute("CREATE TABLE t(id INTEGER PRIMARY KEY)", 10).unwrap();
        c.execute("INSERT INTO t VALUES (1),(2),(3),(4)", 10).unwrap();
        let rs = c.execute("SELECT * FROM t ORDER BY id", 10).unwrap();
        let count = |c: &mut Box<dyn Connection>| c.execute("SELECT * FROM t", 10).unwrap().rows.len();
        c.execute("DELETE FROM t WHERE id = 2", 1).unwrap(); // row 2 of the block is already gone
        let e = execute_rows(c.as_mut(), Dialect::Ansi, "t", &rs, &["id"], 0..=2, true).unwrap_err();
        assert!(e.to_string().contains("row 2; none were deleted"), "{e}");
        assert_eq!(count(&mut c), 3, "rolled back");
        let e = execute_rows(c.as_mut(), Dialect::Ansi, "t", &rs, &["id"], 0..=2, false).unwrap_err();
        assert!(e.to_string().contains("row 2; 1 before it were deleted"), "{e}");
        assert_eq!(count(&mut c), 2);
        execute_rows(c.as_mut(), Dialect::Ansi, "t", &rs, &["id"], 2..=3, true).unwrap();
        assert_eq!(count(&mut c), 0);
    }
}

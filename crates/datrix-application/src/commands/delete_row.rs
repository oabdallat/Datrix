//! Delete one keyed row.

use super::transaction::{Failed, atomic};
use super::{ensure_one_row, run_one, where_pk};
use crate::Result;
use datrix_core::{Connection, Dialect, ResultSet, TableRef};
use std::ops::RangeInclusive;

pub fn sql(table: &TableRef, rows: &ResultSet, pks: &[&str], row: usize, d: Dialect) -> Result<String> {
    Ok(d.delete(&d.quote_table(table), &where_pk(rows, pks, row, d)?))
}

pub fn execute(conn: &mut dyn Connection, d: Dialect, table: &TableRef, rows: &ResultSet, pks: &[&str], row: usize) -> Result<()> {
    let sql = sql(table, rows, pks, row, d)?;
    ensure_one_row(conn, d, table, &where_pk(rows, pks, row, d)?)?;
    run_one(conn, d, &sql)
}

/// Deletes a block of keyed rows, all-or-nothing (see [`atomic`]).
pub fn execute_rows(conn: &mut dyn Connection, d: Dialect, table: &TableRef, rows: &ResultSet, pks: &[&str], span: RangeInclusive<usize>, in_user_tx: bool) -> std::result::Result<(), Failed> {
    atomic(conn, d, table, in_user_tx, |conn, done| {
        for row in span {
            execute(conn, d, table, rows, pks, row).map_err(|e| format!("{e} (row {})", row + 1))?;
            *done += 1;
        }
        Ok(())
    })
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
        execute(c.as_mut(), Dialect::Ansi, &"t".into(), &rs, &["id"], 0).unwrap();
        assert_eq!(c.execute("SELECT * FROM t", 10).unwrap().rows.len(), 1);
        assert!(sql(&"t".into(), &rs, &[], 0, Dialect::Ansi).is_err());
        assert!(sql(&"t".into(), &rs, &["id"], 9, Dialect::Ansi).is_err(), "out-of-range row is an error, not a panic");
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
        let e = execute_rows(c.as_mut(), Dialect::Ansi, &"t".into(), &rs, &["id"], 0..=2, false).unwrap_err();
        assert!(e.error.contains("(row 2); nothing was changed") && e.kept == 0, "{e:?}");
        assert_eq!(count(&mut c), 3, "rolled back");
        // Inside the user's transaction: only this block is undone, and the transaction stays open.
        c.execute("BEGIN", 1).unwrap();
        execute_rows(c.as_mut(), Dialect::Ansi, &"t".into(), &rs, &["id"], 3..=3, true).unwrap();
        execute_rows(c.as_mut(), Dialect::Ansi, &"t".into(), &rs, &["id"], 0..=2, true).unwrap_err();
        assert_eq!(count(&mut c), 2);
        // BEGIN is refused (a transaction is open): the rows go one by one and the error says what was kept.
        let e = execute_rows(c.as_mut(), Dialect::Ansi, &"t".into(), &rs, &["id"], 0..=2, false).unwrap_err();
        assert!(e.error.contains("(row 2); 1 change before it was kept") && e.kept == 1, "{e:?}");
        assert_eq!(count(&mut c), 1);
    }
}

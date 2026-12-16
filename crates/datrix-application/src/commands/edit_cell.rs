//! Change one cell of a keyed row.

use super::transaction::{Failed, atomic};
use super::{ensure_one_row, run_one, where_pk};
use crate::Result;
use datrix_core::{Connection, Dialect, ResultSet, TableRef};

pub struct EditCell<'a> {
    pub table: &'a TableRef,
    pub rows: &'a ResultSet,
    pub pks: &'a [&'a str],
    pub row: usize,
    pub col: usize,
    /// `None` writes NULL.
    pub new: Option<&'a str>,
}

/// `UPDATE t SET col = new WHERE pk = ...`
pub fn sql(c: &EditCell, d: Dialect) -> Result<String> {
    let col = c.rows.columns.get(c.col).ok_or("column is out of range")?;
    let val = c.new.map_or("NULL".to_string(), |v| d.quote_str(v));
    Ok(d.update(&d.quote_table(c.table), &format!("{} = {val}", d.quote_ident(col)), &where_pk(c.rows, c.pks, c.row, d)?))
}

pub fn execute(conn: &mut dyn Connection, d: Dialect, c: &EditCell) -> Result<()> {
    let sql = sql(c, d)?;
    ensure_one_row(conn, d, c.table, &where_pk(c.rows, c.pks, c.row, d)?)?;
    run_one(conn, d, &sql)
}

/// Writes several edits of one table, in this order, all-or-nothing (see [`atomic`]).
pub fn execute_all(conn: &mut dyn Connection, d: Dialect, table: &TableRef, edits: &[EditCell], in_user_tx: bool) -> std::result::Result<(), Failed> {
    atomic(conn, d, table, in_user_tx, |conn, done| {
        for c in edits {
            execute(conn, d, c).map_err(|e| format!("{e} (row {}, column {})", c.row + 1, c.rows.columns.get(c.col).map_or("?", String::as_str)))?;
            *done += 1;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use datrix_core::{ConnectionConfig, Driver, Value};

    fn rs() -> ResultSet {
        ResultSet { columns: vec!["id".into(), "name".into()], rows: vec![vec![Value::Int(7), Value::Text("x".into())]], ..Default::default() }
    }
    fn cell<'a>(table: &'a TableRef, rs: &'a ResultSet, pks: &'a [&'a str], new: Option<&'a str>) -> EditCell<'a> {
        EditCell { table, rows: rs, pks, row: 0, col: 1, new }
    }

    #[test]
    fn update_is_keyed_and_escaped() {
        let rs = rs();
        let q = sql(&cell(&"public.t".into(), &rs, &["id"], Some("O'Re\\illy")), Dialect::Ansi).unwrap();
        assert_eq!(q, "UPDATE \"public\".\"t\" SET \"name\" = 'O''Re\\illy' WHERE \"id\" = 7");
        let q = sql(&cell(&"public.t".into(), &rs, &["id"], Some("a\\' OR 1=1 --")), Dialect::MySql).unwrap();
        assert!(q.contains("'a\\\\'' OR 1=1 --'"), "{q}");
        assert!(sql(&cell(&"public.t".into(), &rs, &["missing"], None), Dialect::Ansi).is_err());
        assert!(sql(&cell(&"public.t".into(), &rs, &[], None), Dialect::Ansi).is_err());
        assert!(sql(&cell(&"public.t".into(), &rs, &["id"], None), Dialect::Ansi).unwrap().contains("= NULL WHERE"));
    }

    #[test]
    fn roundtrips_hostile_text_on_sqlite() {
        let cfg = ConnectionConfig { name: "m".into(), driver: "sqlite".into(), options: [("path".to_string(), ":memory:".to_string())].into() };
        let mut c = datrix_sqlite::SqliteDriver.connect(&cfg).unwrap();
        c.execute("CREATE TABLE t(id INTEGER PRIMARY KEY, name TEXT)", 10).unwrap();
        c.execute("INSERT INTO t VALUES (1,'a'),(2,'b')", 10).unwrap();
        let rs = c.execute("SELECT * FROM t", 10).unwrap();
        let evil = "x'); DROP TABLE t; --";
        let e = EditCell { table: &"t".into(), rows: &rs, pks: &["id"], row: 1, col: 1, new: Some(evil) };
        execute(c.as_mut(), Dialect::Ansi, &e).unwrap();
        let rs = c.execute("SELECT name FROM t ORDER BY id", 10).unwrap();
        assert_eq!(rs.rows, vec![vec![Value::Text("a".into())], vec![Value::Text(evil.into())]]);
    }

    #[test]
    fn non_unique_key_changes_nothing() {
        let cfg = ConnectionConfig { name: "m".into(), driver: "sqlite".into(), options: [("path".to_string(), ":memory:".to_string())].into() };
        let mut c = datrix_sqlite::SqliteDriver.connect(&cfg).unwrap();
        c.execute("CREATE TABLE t(k INT, v TEXT)", 1).unwrap();
        c.execute("INSERT INTO t VALUES (1,'a'),(1,'b')", 1).unwrap();
        let rs = c.execute("SELECT * FROM t", 10).unwrap();
        let e = EditCell { table: &"t".into(), rows: &rs, pks: &["k"], row: 0, col: 1, new: Some("X") };
        let err = execute(c.as_mut(), Dialect::Ansi, &e).unwrap_err().to_string();
        assert!(err.contains("2 rows") && err.contains("nothing was changed"), "{err}");
        let after = c.execute("SELECT v FROM t ORDER BY v", 10).unwrap();
        assert_eq!((&after.rows[0][0], &after.rows[1][0]), (&Value::Text("a".into()), &Value::Text("b".into())), "no row was modified");
    }
}

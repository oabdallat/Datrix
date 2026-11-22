//! Change one cell of a keyed row.

use super::{run_one, where_pk};
use crate::Result;
use datrix_core::{Connection, Dialect, ResultSet};

pub struct EditCell<'a> {
    pub table: &'a str,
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
    Ok(format!("UPDATE {} SET {} = {val} WHERE {}", d.quote_table(c.table), d.quote_ident(col), where_pk(c.rows, c.pks, c.row, d)?))
}

pub fn execute(conn: &mut dyn Connection, d: Dialect, c: &EditCell) -> Result<()> {
    run_one(conn, &sql(c, d)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use datrix_core::{ConnectionConfig, Driver, Value};

    fn rs() -> ResultSet {
        ResultSet { columns: vec!["id".into(), "name".into()], rows: vec![vec![Value::Int(7), Value::Text("x".into())]], ..Default::default() }
    }
    fn cell<'a>(rs: &'a ResultSet, pks: &'a [&'a str], new: Option<&'a str>) -> EditCell<'a> {
        EditCell { table: "public.t", rows: rs, pks, row: 0, col: 1, new }
    }

    #[test]
    fn update_is_keyed_and_escaped() {
        let rs = rs();
        let q = sql(&cell(&rs, &["id"], Some("O'Re\\illy")), Dialect::Ansi).unwrap();
        assert_eq!(q, "UPDATE \"public\".\"t\" SET \"name\" = 'O''Re\\illy' WHERE \"id\" = 7");
        let q = sql(&cell(&rs, &["id"], Some("a\\' OR 1=1 --")), Dialect::MySql).unwrap();
        assert!(q.contains("'a\\\\'' OR 1=1 --'"), "{q}");
        assert!(sql(&cell(&rs, &["missing"], None), Dialect::Ansi).is_err());
        assert!(sql(&cell(&rs, &[], None), Dialect::Ansi).is_err());
        assert!(sql(&cell(&rs, &["id"], None), Dialect::Ansi).unwrap().contains("= NULL WHERE"));
    }

    #[test]
    fn roundtrips_hostile_text_on_sqlite() {
        let cfg = ConnectionConfig { name: "m".into(), driver: "sqlite".into(), options: Default::default() };
        let mut c = datrix_sqlite::SqliteDriver.connect(&cfg).unwrap();
        c.execute("CREATE TABLE t(id INTEGER PRIMARY KEY, name TEXT)", 10).unwrap();
        c.execute("INSERT INTO t VALUES (1,'a'),(2,'b')", 10).unwrap();
        let rs = c.execute("SELECT * FROM t", 10).unwrap();
        let evil = "x'); DROP TABLE t; --";
        let e = EditCell { table: "t", rows: &rs, pks: &["id"], row: 1, col: 1, new: Some(evil) };
        execute(c.as_mut(), Dialect::Ansi, &e).unwrap();
        let rs = c.execute("SELECT name FROM t ORDER BY id", 10).unwrap();
        assert_eq!(rs.rows, vec![vec![Value::Text("a".into())], vec![Value::Text(evil.into())]]);
    }
}

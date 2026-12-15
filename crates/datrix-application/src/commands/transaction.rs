//! Opening and ending a transaction.

use crate::Result;
use datrix_core::{Connection, Dialect};

/// Statement that opens a transaction, or None when the database starts one implicitly (Oracle, Db2).
fn begin_sql(d: Dialect) -> Option<&'static str> {
    match d {
        Dialect::SqlServer => Some("BEGIN TRANSACTION"),
        Dialect::Fetch => None,
        _ => Some("BEGIN"),
    }
}

/// Opens a transaction. False when the database needs no BEGIN (Oracle, Db2): one is already implied.
pub fn begin(conn: &mut dyn Connection, d: Dialect) -> Result<bool> {
    let Some(b) = begin_sql(d) else { return Ok(false) };
    conn.execute(b, 1)?;
    Ok(true)
}

/// Commits (or rolls back) the open transaction.
pub fn end(conn: &mut dyn Connection, commit: bool) -> Result<()> {
    conn.execute(if commit { "COMMIT" } else { "ROLLBACK" }, 1)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use datrix_core::{ConnectionConfig, Driver};

    #[test]
    fn rollback_undoes_and_commit_keeps() {
        let cfg = ConnectionConfig { name: "m".into(), driver: "sqlite".into(), options: [("path".to_string(), ":memory:".to_string())].into() };
        let mut c = datrix_sqlite::SqliteDriver.connect(&cfg).unwrap();
        c.execute("CREATE TABLE t(id INTEGER)", 1).unwrap();
        assert!(begin(c.as_mut(), Dialect::Ansi).unwrap());
        c.execute("INSERT INTO t VALUES (1)", 1).unwrap();
        end(c.as_mut(), false).unwrap();
        assert!(begin(c.as_mut(), Dialect::Ansi).unwrap());
        c.execute("INSERT INTO t VALUES (2)", 1).unwrap();
        end(c.as_mut(), true).unwrap();
        assert_eq!(c.execute("SELECT id FROM t", 10).unwrap().rows.len(), 1);
        assert!(!begin(c.as_mut(), Dialect::Fetch).unwrap(), "Oracle and Db2 send no BEGIN");
    }
}

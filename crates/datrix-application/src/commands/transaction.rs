//! Opening and ending a transaction.

use super::import_csv::{guard, rolls_back};
use crate::Result;
use datrix_core::{Connection, Dialect, TableRef};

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

/// Why [`atomic`] failed, and how many of its writes are in the database all the same.
#[derive(Debug, Clone)]
pub struct Failed {
    pub error: String,
    pub kept: usize,
}

/// Runs the writes of `f` all-or-nothing: in a transaction of their own, or behind a savepoint in the one the user has
/// open (on PostgreSQL a failed statement would otherwise make the user's earlier work impossible to commit). `f` counts
/// its finished writes. Where nothing can be undone (ClickHouse, MyISAM...) they stay, and the error says so.
pub fn atomic(conn: &mut dyn Connection, d: Dialect, table: &TableRef, in_user_tx: bool, f: impl FnOnce(&mut dyn Connection, &mut usize) -> Result<()>) -> std::result::Result<(), Failed> {
    let g = guard(in_user_tx, d);
    let began = conn.execute(g.begin, 1).is_ok();
    let mut done = 0;
    let mut r = f(conn, &mut done);
    if let (Ok(()), true, Some(end)) = (&r, began, g.commit) {
        r = conn.execute(end, 1).map(|_| ()).map_err(|e| format!("commit failed: {e}").into());
    }
    let Err(e) = r else { return Ok(()) };
    let undone = began && conn.execute(g.rollback, 1).is_ok() && rolls_back(conn, table, d);
    let kept = if undone { 0 } else { done };
    let note = match (done, kept) {
        (0, _) => String::new(),
        (_, 0) => "; nothing was changed".to_string(),
        (_, 1) => "; 1 change before it was kept".to_string(),
        (_, n) => format!("; {n} changes before it were kept"),
    };
    Err(Failed { error: format!("{e}{note}"), kept })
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

    #[test]
    fn live_a_failed_write_takes_back_only_itself() {
        for (mut c, d) in crate::live::servers() {
            let mut run = |q: &str| c.execute(q, 10).unwrap_or_else(|e| panic!("{q}: {e}"));
            run("DROP TABLE IF EXISTS dx_atomic");
            run("CREATE TABLE dx_atomic(id INT PRIMARY KEY)");
            assert!(begin(c.as_mut(), d).unwrap());
            let insert = |c: &mut dyn Connection, ids: &[i32]| {
                atomic(c, d, &"dx_atomic".into(), true, |c, done| {
                    for i in ids {
                        c.execute(&format!("INSERT INTO dx_atomic VALUES ({i})"), 1)?;
                        *done += 1;
                    }
                    Ok(())
                })
            };
            insert(c.as_mut(), &[1]).unwrap();
            assert_eq!(insert(c.as_mut(), &[2, 1]).unwrap_err().kept, 0, "{d:?}");
            insert(c.as_mut(), &[3]).unwrap();
            end(c.as_mut(), true).unwrap();
            let ids: Vec<String> = c.execute("SELECT id FROM dx_atomic ORDER BY id", 10).unwrap().rows.iter().map(|r| r[0].to_string()).collect();
            assert_eq!(ids, ["1", "3"], "{d:?}");
            c.execute("DROP TABLE dx_atomic", 1).unwrap();
        }
    }
}

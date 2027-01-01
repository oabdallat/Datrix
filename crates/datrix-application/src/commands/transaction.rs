//! Opening and ending a transaction.

use super::import_csv::{guard, rolls_back};
use crate::Result;
use datrix_core::{Connection, Dialect, TableRef};

/// Statement that opens a transaction. Oracle and Db2 have none; their JDBC and ODBC drivers take this BEGIN and the
/// COMMIT or ROLLBACK after it as calls.
fn begin_sql(d: Dialect) -> &'static str {
    if d == Dialect::SqlServer { "BEGIN TRANSACTION" } else { "BEGIN" }
}

/// Opens a transaction, or takes over the one that a typed BEGIN opened on DuckDB, also if it has failed: then it waits for
/// its ROLLBACK, and would answer BEGIN with an error.
pub fn begin(conn: &mut dyn Connection, d: Dialect) -> Result<()> {
    if d == Dialect::DuckDb && (typed(conn, d) || broken(conn, d)) {
        return Ok(());
    }
    conn.execute(begin_sql(d), 1)?;
    Ok(())
}

/// What an error in the user's transaction means where nothing smaller than all of it can be undone.
pub(super) const ALL_LOST: &str = "; the open transaction ended with this error, so nothing in it will be saved: press Rollback, or run ROLLBACK if you typed the BEGIN";

/// PostgreSQL and DuckDB refuse everything but ROLLBACK after a statement of the transaction failed or was stopped.
pub fn broken(conn: &mut dyn Connection, d: Dialect) -> bool {
    matches!(d, Dialect::Postgres | Dialect::DuckDb) && conn.execute("SELECT 1", 1).is_err()
}

/// A transaction the app does not know of, as its BEGIN was typed. DuckDB's would end with the error a second BEGIN
/// gives. (Outside of one, every statement there has a number of its own.)
pub(super) fn typed(conn: &mut dyn Connection, d: Dialect) -> bool {
    let mut number = || conn.execute("SELECT txid_current()", 1).ok().and_then(|r| r.rows.into_iter().next());
    d == Dialect::DuckDb && number().is_some_and(|n| number() == Some(n))
}

/// Commits (or rolls back) the open transaction. False when it could only be rolled back: PostgreSQL and DuckDB
/// answer COMMIT with a rollback then, and no error.
pub fn end(conn: &mut dyn Connection, d: Dialect, commit: bool) -> Result<bool> {
    let commits = commit && !broken(conn, d);
    conn.execute(if commits { "COMMIT" } else { "ROLLBACK" }, 1)?;
    Ok(commits == commit)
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
    let g = guard(in_user_tx || typed(conn, d), d);
    let began = g.begin.is_some_and(|sql| conn.execute(sql, 1).is_ok());
    let mut done = 0;
    let mut r = f(conn, &mut done);
    if let (Ok(()), true, Some(end)) = (&r, began, g.commit) {
        r = conn.execute(end, 1).map(|_| ()).map_err(|e| format!("commit failed: {e}").into());
    }
    let Err(e) = r else { return Ok(()) };
    if g.begin.is_none() && broken(conn, d) {
        return Err(Failed { error: format!("{e}{ALL_LOST}"), kept: 0 });
    }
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
        begin(c.as_mut(), Dialect::Ansi).unwrap();
        c.execute("INSERT INTO t VALUES (1)", 1).unwrap();
        assert!(end(c.as_mut(), Dialect::Ansi, false).unwrap());
        begin(c.as_mut(), Dialect::Ansi).unwrap();
        c.execute("INSERT INTO t VALUES (2)", 1).unwrap();
        assert!(end(c.as_mut(), Dialect::Ansi, true).unwrap());
        assert_eq!(c.execute("SELECT id FROM t", 10).unwrap().rows.len(), 1);
        assert_eq!(begin_sql(Dialect::Fetch), "BEGIN", "the JDBC and ODBC drivers turn it into a call for Oracle and Db2");
    }

    /// Without savepoints an error costs all of it, which has to be said, and COMMIT must not pass for one.
    #[test]
    fn a_failed_write_on_duckdb_ends_the_transaction() {
        use crate::commands::import_csv;
        let (mut c, d) = crate::live::duckdb();
        c.execute("CREATE TABLE t(id INTEGER PRIMARY KEY)", 1).unwrap();
        let t: TableRef = "t".into();
        let csv = |ids: &[&str]| import_csv::Parsed { columns: vec!["id".into()], rows: ids.iter().map(|i| vec![i.to_string()]).collect(), quoted_empty: Default::default() };
        let insert = |c: &mut dyn Connection, id: i32| c.execute(&format!("INSERT INTO t VALUES ({id})"), 1).map(drop);
        let count = |c: &mut dyn Connection| c.execute("SELECT id FROM t", 10).unwrap().rows.len();

        begin(c.as_mut(), d).unwrap();
        atomic(c.as_mut(), d, &t, true, |c, _| Ok(insert(c, 1)?)).unwrap();
        assert_eq!(import_csv::run(c.as_mut(), &t, &csv(&["2", "3"]), d, true).unwrap(), (2, true));
        // Refused by Datrix, not by DuckDB: the transaction goes on, with what was done before.
        let e = atomic(c.as_mut(), d, &t, true, |c, done| {
            insert(c, 4)?;
            *done += 1;
            Err("no".into())
        });
        assert_eq!(e.unwrap_err().kept, 1);
        assert!(end(c.as_mut(), d, true).unwrap());
        assert_eq!(count(c.as_mut()), 4);

        for import in [true, false] {
            begin(c.as_mut(), d).unwrap();
            insert(c.as_mut(), 9).unwrap();
            let e = if import { import_csv::run(c.as_mut(), &t, &csv(&["10", "1"]), d, true).unwrap_err() } else { atomic(c.as_mut(), d, &t, true, |c, _| Ok(insert(c, 1)?)).unwrap_err().error };
            assert!(e.contains("Constraint Error") && e.contains("nothing in it will be saved"), "{e}");
            assert!(!end(c.as_mut(), d, true).unwrap(), "it was not a commit");
            assert_eq!(count(c.as_mut()), 4);
        }
        // A BEGIN that was typed: the app says there is no transaction, and it goes on all the same.
        c.execute("BEGIN", 1).unwrap();
        insert(c.as_mut(), 20).unwrap();
        atomic(c.as_mut(), d, &t, false, |c, _| Ok(insert(c, 21)?)).unwrap();
        assert_eq!(import_csv::run(c.as_mut(), &t, &csv(&["22"]), d, false).unwrap(), (1, true));
        c.execute("ROLLBACK", 1).unwrap();
        assert_eq!(count(c.as_mut()), 4);
        c.execute("BEGIN", 1).unwrap();
        assert!(import_csv::run(c.as_mut(), &t, &csv(&["1"]), d, false).unwrap_err().contains("nothing in it will be saved"));
        c.execute("ROLLBACK", 1).unwrap();
        // Manual commit takes a typed one over, also after an error in it.
        for id in [30, 1] {
            c.execute("BEGIN", 1).unwrap();
            assert_eq!(insert(c.as_mut(), id).is_ok(), id == 30);
            begin(c.as_mut(), d).unwrap();
            assert_eq!(end(c.as_mut(), d, true).unwrap(), id == 30);
            assert_eq!(count(c.as_mut()), 5);
        }
        c.execute("DELETE FROM t WHERE id = 30", 1).unwrap();
        // In a transaction of its own an import takes back only itself.
        assert!(import_csv::run(c.as_mut(), &t, &csv(&["10", "1"]), d, false).unwrap_err().contains("Constraint Error"));
        assert_eq!(count(c.as_mut()), 4);
    }

    #[test]
    fn live_a_failed_write_takes_back_only_itself() {
        for (mut c, d) in crate::live::servers() {
            let mut run = |q: &str| c.execute(q, 10).unwrap_or_else(|e| panic!("{q}: {e}"));
            run("DROP TABLE IF EXISTS dx_atomic");
            run("CREATE TABLE dx_atomic(id INT PRIMARY KEY)");
            begin(c.as_mut(), d).unwrap();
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
            assert!(end(c.as_mut(), d, true).unwrap());
            let ids: Vec<String> = c.execute("SELECT id FROM dx_atomic ORDER BY id", 10).unwrap().rows.iter().map(|r| r[0].to_string()).collect();
            assert_eq!(ids, ["1", "3"], "{d:?}");
            // A failed statement: PostgreSQL commits nothing, and that is not reported as a commit.
            begin(c.as_mut(), d).unwrap();
            c.execute("INSERT INTO dx_atomic VALUES (9)", 1).unwrap();
            assert!(c.execute("INSERT INTO dx_atomic VALUES (1)", 1).is_err());
            let committed = end(c.as_mut(), d, true).unwrap();
            let kept = c.execute("SELECT id FROM dx_atomic WHERE id = 9", 1).unwrap().rows.len() == 1;
            assert_eq!((committed, kept), (d != Dialect::Postgres, d != Dialect::Postgres), "{d:?}");
            c.execute("DROP TABLE dx_atomic", 1).unwrap();
        }
    }
}

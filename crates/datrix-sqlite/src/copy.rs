//! Copies a whole database file through SQLite, so that it is right even while others use it.

use datrix_core::{Error, Result};
use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, OpenFlags};
use std::path::Path;
use std::time::{Duration, Instant};

/// Pages per step: a step holds the source's read lock, and Stop works between two.
const PAGES: i32 = 1000;
/// How long another program may keep a file locked.
const PATIENCE: Duration = Duration::from_secs(10);

/// Gets the bytes copied so far; returns false to stop.
pub type Step<'a> = &'a mut dyn FnMut(u64) -> bool;

fn q(e: impl std::fmt::Display) -> Error {
    Error::Query(e.to_string())
}

fn open_source(path: &Path) -> Result<Connection> {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(|e| q(format!("cannot open {}: {e}", path.display())))
}

fn copy(from: &Connection, to: &mut Connection, step: Step) -> Result<()> {
    let page: u64 = from.query_row("PRAGMA page_size", [], |r| r.get::<_, i64>(0)).map_err(q)? as u64;
    let b = Backup::new(from, to).map_err(q)?;
    let mut waiting: Option<Instant> = None;
    loop {
        let state = b.step(PAGES).map_err(q)?;
        let p = b.progress();
        let copied = (p.pagecount - p.remaining) as u64 * page;
        match state {
            StepResult::Done => {
                step(copied); // too late to stop: it is committed
                return Ok(());
            }
            StepResult::More => waiting = None,
            _ if waiting.get_or_insert_with(Instant::now).elapsed() > PATIENCE => return Err(q("the database is locked: another program is using it")),
            _ => std::thread::sleep(Duration::from_millis(50)),
        }
        if !step(copied) {
            return Err(q("Stopped")); // dropping `b` rolls the target back
        }
    }
}

fn check(c: &Connection) -> std::result::Result<(), String> {
    let verdict: String = c.query_row("PRAGMA quick_check(1)", [], |r| r.get(0)).map_err(|e| e.to_string())?;
    if verdict == "ok" { Ok(()) } else { Err(verdict) }
}

fn same_file(a: &Path, b: &Path) -> Result<()> {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) if a == b => Err(q("the backup and the database are the same file")),
        _ => Ok(()),
    }
}

/// Writes a copy of the database `db` to `to`, which gets its name only when the copy is complete.
pub fn backup(db: &Path, to: &Path, step: Step) -> Result<()> {
    same_file(db, to)?;
    let from = open_source(db)?;
    let mut part = to.as_os_str().to_owned();
    part.push(".part");
    let part = Path::new(&part);
    let _ = std::fs::remove_file(part); // from a copy that was cut off
    let done = Connection::open(part).map_err(|e| q(format!("cannot write {}: {e}", part.display()))).and_then(|mut c| {
        copy(&from, &mut c, step)?;
        check(&c).map_err(|e| q(format!("the database is damaged, so no backup was made: {e}")))?;
        c.close().map_err(|(_, e)| q(e))
    });
    let done = done.and_then(|_| std::fs::rename(part, to).map_err(|e| q(format!("cannot finish {}: {e}", to.display()))));
    if done.is_err() {
        let _ = std::fs::remove_file(part);
    }
    done
}

/// Replaces everything in the database `db` with the backup `from`, in one transaction.
pub fn restore(from: &Path, db: &Path, step: Step) -> Result<()> {
    same_file(from, db)?;
    let source = open_source(from)?;
    check(&source).map_err(|e| q(format!("the backup file is damaged: {e}")))?;
    let is_new = !db.exists();
    let done = Connection::open(db).map_err(|e| q(format!("cannot open {}: {e}", db.display()))).and_then(|mut c| copy(&source, &mut c, step));
    if done.is_err() && is_new {
        let _ = std::fs::remove_file(db);
    }
    done
}

/// How many tables, views and triggers a restore would replace; none for a file that is not there.
pub fn objects(db: &Path) -> Result<u64> {
    if !db.exists() {
        return Ok(0);
    }
    let n: i64 = open_source(db)?.query_row("SELECT count(*) FROM sqlite_master WHERE type <> 'index' AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\'", [], |r| r.get(0)).map_err(q)?;
    Ok(n as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct Dir(PathBuf);
    impl Dir {
        fn new(name: &str) -> Self {
            let d = std::env::temp_dir().join(format!("datrix-copy-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&d).unwrap();
            Self(d)
        }
        /// A database with one of everything and `rows` rows.
        fn db(&self, name: &str, rows: usize) -> PathBuf {
            let p = self.0.join(name);
            let c = Connection::open(&p).unwrap();
            c.execute_batch(&format!(
                "CREATE TABLE t(id INTEGER PRIMARY KEY, n TEXT, b BLOB); CREATE INDEX i ON t(n); CREATE VIEW v AS SELECT n FROM t;
                 CREATE TRIGGER g AFTER INSERT ON t BEGIN UPDATE t SET n = coalesce(n, 'none') WHERE id = new.id; END;
                 WITH RECURSIVE x(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM x WHERE i < {rows}) INSERT INTO t SELECT i, 'caf\u{e9} \u{1f600} ' || i, zeroblob(100) FROM x;"
            ))
            .unwrap();
            p
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn rows(p: &Path) -> i64 {
        Connection::open(p).unwrap().query_row("SELECT count(*) FROM t", [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn a_backup_restores_everything() {
        let d = Dir::new("all");
        let (db, file, new) = (d.db("a.db", 5000), d.0.join("a.backup"), d.0.join("new.db"));
        let mut bytes = 0;
        backup(&db, &file, &mut |n| {
            bytes = n;
            true
        })
        .unwrap();
        assert!(bytes > 500_000, "{bytes}");
        restore(&file, &new, &mut |_| true).unwrap();
        let c = Connection::open(&new).unwrap();
        c.execute("INSERT INTO t(id) VALUES (9999)", []).unwrap();
        let got: (String, i64, String) = c.query_row("SELECT (SELECT n FROM t WHERE id = 7), (SELECT count(*) FROM sqlite_master), (SELECT n FROM t WHERE id = 9999)", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
        assert_eq!(got, ("caf\u{e9} \u{1f600} 7".into(), 4, "none".into()));
        assert_eq!((objects(&db).unwrap(), objects(&d.0.join("no.db")).unwrap()), (3, 0), "a table, a view, a trigger");
        assert!(!d.0.join("no.db").exists());
    }

    #[test]
    fn a_program_that_has_the_target_open_sees_the_new_rows() {
        let d = Dir::new("open");
        let (from, target) = (d.db("from.db", 10), d.db("target.db", 3));
        let other = Connection::open(&target).unwrap();
        other.pragma_update(None, "journal_mode", "wal").unwrap();
        let count = || other.query_row("SELECT count(*) FROM t", [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(count(), 3);
        restore(&from, &target, &mut |_| true).unwrap();
        assert_eq!(count(), 10);
    }

    #[test]
    fn a_stopped_copy_changes_nothing() {
        let d = Dir::new("stop");
        let (from, target) = (d.db("from.db", 100_000), d.db("target.db", 3));
        let mut calls = 0;
        let e = restore(&from, &target, &mut |_| {
            calls += 1;
            calls < 2
        });
        assert!(e.is_err() && calls == 2);
        assert_eq!(rows(&target), 3);
        let file = d.0.join("x.backup");
        std::fs::write(&file, "old").unwrap();
        assert!(backup(&from, &file, &mut |_| false).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"old");
        assert!(!d.0.join("x.backup.part").exists());
    }

    #[test]
    fn a_damaged_or_missing_backup_is_refused() {
        let d = Dir::new("bad");
        let (from, target) = (d.db("from.db", 5000), d.db("target.db", 3));
        let mut bytes = std::fs::read(&from).unwrap();
        let n = bytes.len();
        bytes[n / 2..n / 2 + 20_000].fill(0xAB);
        std::fs::write(&from, bytes).unwrap();
        // Nor is a backup of it taken for a good one.
        let last_good = d.db("last.backup", 7);
        assert!(backup(&from, &last_good, &mut |_| true).unwrap_err().to_string().contains("damaged"));
        assert_eq!(rows(&last_good), 7);
        let e = restore(&from, &target, &mut |_| true).unwrap_err().to_string();
        assert!(e.contains("damaged"), "{e}");
        assert_eq!(rows(&target), 3);
        let missing = d.0.join("missing");
        assert!(restore(&missing, &target, &mut |_| true).is_err() && backup(&missing, &target, &mut |_| true).is_err());
        assert!(!missing.exists());
        assert_eq!(rows(&target), 3);
    }

    #[test]
    fn a_database_is_not_backed_up_over_itself() {
        let d = Dir::new("self");
        let db = d.db("a.db", 3);
        for r in [backup(&db, &db, &mut |_| true), restore(&db, &db, &mut |_| true)] {
            assert!(r.unwrap_err().to_string().contains("same file"));
        }
        assert_eq!(rows(&db), 3);
    }
}

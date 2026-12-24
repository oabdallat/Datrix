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
/// How often a copy may start again because another program wrote to the source.
const RESTARTS: u32 = 3;

/// Gets the bytes copied so far; returns false to stop.
pub type Step<'a> = &'a mut dyn FnMut(u64) -> bool;

fn q(e: impl std::fmt::Display) -> Error {
    Error::Query(e.to_string())
}

fn open_source(path: &Path) -> Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let err = |e: rusqlite::Error| q(format!("cannot open {}: {e}", path.display()));
    let c = Connection::open_with_flags(path, flags).map_err(err)?;
    let mut log = path.as_os_str().to_owned();
    log.push("-wal");
    // In WAL mode even a reader writes files beside it, which a read-only folder refuses. Without a log nobody writes to the
    // database, and it is whole by itself.
    if let (Err(_), Some(name), false) = (journal_mode(&c), path.to_str(), Path::new(&log).exists()) {
        let name = name.replace('%', "%25").replace('?', "%3f").replace('#', "%23");
        let slash = if cfg!(windows) && !name.starts_with(['/', '\\']) { "/" } else { "" };
        let c = Connection::open_with_flags(format!("file:{slash}{name}?immutable=1"), flags | OpenFlags::SQLITE_OPEN_URI).map_err(err)?;
        if journal_mode(&c).is_ok() {
            return Ok(c);
        }
    }
    Ok(c)
}

/// (Reads the file, so it also tells whether that is possible.)
fn journal_mode(c: &Connection) -> rusqlite::Result<String> {
    c.query_row("SELECT count(*) FROM sqlite_master", [], |_| Ok(()))?;
    c.query_row("PRAGMA journal_mode", [], |r| r.get(0))
}

fn page_size(c: &Connection) -> Result<i64> {
    c.query_row("PRAGMA page_size", [], |r| r.get(0)).map_err(q)
}

fn copy(from: &Connection, to: &mut Connection, step: Step) -> Result<()> {
    let page = page_size(from)? as u64;
    // A write by another program between two steps makes SQLite start again, unless one read goes on all the time. In WAL
    // mode that hinders nobody; otherwise writers must then wait, so it is only done when the copy gets nowhere.
    let hold = || from.execute_batch("BEGIN; SELECT count(*) FROM sqlite_master").map_err(q);
    let mut held = journal_mode(from).map_err(q)? == "wal";
    if held {
        hold()?;
    }
    let b = Backup::new(from, to).map_err(q)?;
    let mut waiting: Option<Instant> = None;
    let (mut before, mut restarts) = (0, 0);
    loop {
        let state = b.step(PAGES).map_err(q)?;
        let p = b.progress();
        let copied = (p.pagecount - p.remaining) as u64 * page;
        match state {
            StepResult::Done => {
                step(copied); // too late to stop: it is committed
                return Ok(());
            }
            StepResult::More => {
                waiting = None;
                restarts += u32::from(copied <= before);
                before = copied;
                if restarts > RESTARTS && !held {
                    hold()?;
                    held = true;
                }
            }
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
    let done = Connection::open(db).map_err(|e| q(format!("cannot open {}: {e}", db.display()))).and_then(|mut c| replace(&source, &mut c, step));
    if done.is_err() && is_new {
        let _ = std::fs::remove_file(db);
    }
    done
}

/// [`copy`] into a database that may be in use. SQLite cannot change the page size of one in WAL mode.
fn replace(source: &Connection, c: &mut Connection, step: Step) -> Result<()> {
    if journal_mode(c).map_err(q)? != "wal" || page_size(source)? == page_size(c)? {
        return copy(source, c, step);
    }
    // Refused while another connection has the database open.
    if c.query_row("PRAGMA journal_mode = delete", [], |r| r.get::<_, String>(0)).is_ok_and(|m| m == "delete") {
        let done = copy(source, c, step);
        let back = c.query_row("PRAGMA journal_mode = wal", [], |r| r.get::<_, String>(0));
        return done.and(back.map(drop).map_err(|e| q(format!("restored, but the database could not go back to WAL mode: {e}"))));
    }
    Err(q("the backup has another page size than the database, which can only change while nobody else has the database open: close it in Datrix and in other programs, then restore again"))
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
    fn a_wal_target_takes_a_backup_with_another_page_size() {
        let d = Dir::new("pages");
        let (from, target) = (d.0.join("from.db"), d.db("target.db", 3));
        let c = Connection::open(&from).unwrap();
        c.execute_batch("PRAGMA page_size = 8192; CREATE TABLE t(id INTEGER PRIMARY KEY, b BLOB); INSERT INTO t VALUES (1, zeroblob(20000000)), (2, NULL)").unwrap();
        let mode = |c: &Connection| c.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0)).unwrap();
        let other = Connection::open(&target).unwrap();
        other.pragma_update(None, "journal_mode", "wal").unwrap();
        other.query_row("SELECT count(*) FROM t", [], |_| Ok(())).unwrap();
        // Another program has it open: only then is it impossible, and the message says what to do.
        let e = restore(&from, &target, &mut |_| true).unwrap_err().to_string();
        assert!(e.contains("page size") && e.contains("close"), "{e}");
        assert_eq!((rows(&target), mode(&other).as_str()), (3, "wal"));
        drop(other);
        assert!(restore(&from, &target, &mut |_| false).is_err());
        assert_eq!((rows(&target), mode(&Connection::open(&target).unwrap()).as_str()), (3, "wal"), "stopped");
        restore(&from, &target, &mut |_| true).unwrap();
        assert_eq!((rows(&target), mode(&Connection::open(&target).unwrap()).as_str()), (2, "wal"));
    }

    #[test]
    fn a_database_that_is_written_to_all_the_time_is_backed_up() {
        for mode in ["wal", "delete"] {
            let d = Dir::new(&format!("busy-{mode}"));
            let (db, file) = (d.db("a.db", 100_000), d.0.join("a.backup"));
            let other = Connection::open(&db).unwrap();
            other.pragma_update(None, "journal_mode", mode).unwrap();
            other.busy_timeout(Duration::ZERO).unwrap();
            let mut steps = 0;
            backup(&db, &file, &mut |_| {
                steps += 1;
                let _ = other.execute("UPDATE t SET n = 'x' WHERE id = 1", []); // refused while the copy holds the lock
                steps < 200
            })
            .unwrap_or_else(|e| panic!("{mode}: {e} after {steps} steps"));
            assert_eq!(rows(&file), 100_000);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_backup_in_a_folder_that_cannot_be_written_to_is_restored() {
        use std::os::unix::fs::PermissionsExt;
        let d = Dir::new("ro");
        let db = d.db("a.db", 5);
        Connection::open(&db).unwrap().pragma_update(None, "journal_mode", "wal").unwrap();
        let folder = d.0.join("odd ?#% name");
        std::fs::create_dir(&folder).unwrap();
        backup(&db, &folder.join("a.backup"), &mut |_| true).unwrap();
        let allow = |mode| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
        allow(0o555);
        let r = restore(&folder.join("a.backup"), &d.0.join("new.db"), &mut |_| true);
        allow(0o755);
        r.unwrap();
        assert_eq!(rows(&d.0.join("new.db")), 5);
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

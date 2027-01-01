//! The work itself, on a worker thread and on connections of its own.

use crate::sessions::{Conn, connect::open_fresh, take};
use datrix_application::commands::prepare_target;
use datrix_application::queries::backup_target::{self, Holds, Product};
use datrix_backup::{Control, Engine, FileInfo, Server, Version, db2, duckdb, engine_of, oracle};
use datrix_core::{Connection, ConnectionConfig, Registry};
use std::path::Path;
use std::sync::TryLockError;
use std::time::Duration;

/// What the restore dialog has to know before it can offer to go on.
#[derive(Debug, Clone)]
pub(crate) struct Found {
    pub(crate) info: FileInfo,
    /// Of the target's server; None for a file.
    pub(crate) version: Option<Version>,
    pub(crate) holds: Holds,
    /// Things of other schemas that go with those in the target.
    pub(crate) others: Vec<String>,
    /// Oracle: folders on the server that this account may use.
    pub(crate) folders: Vec<String>,
}

/// What the user chose for the backup of a schema.
#[derive(Debug, Clone, Default)]
pub(crate) struct How {
    /// Oracle: the folder on the server.
    pub(crate) folder: Option<String>,
    /// Db2: nobody writes to the tables while they are copied.
    pub(crate) block: bool,
}

/// None for SQLite and DuckDB, which have no server.
pub(super) fn product(e: Engine) -> Option<Product> {
    match e {
        Engine::Postgres => Some(Product::Postgres),
        Engine::MySql => Some(Product::MySql),
        Engine::Mongo => Some(Product::Mongo),
        Engine::Sqlite | Engine::DuckDb => None,
        Engine::Oracle => Some(Product::Oracle),
        Engine::Db2 => Some(Product::Db2),
    }
}

fn engine(cfg: &ConnectionConfig) -> Result<Engine, String> {
    engine_of(cfg).map_err(|why| why.unwrap_or("this database cannot be backed up yet").to_string())
}

fn version(c: &mut dyn Connection, p: Product) -> Result<Version, String> {
    backup_target::version(c, p).map(|(major, mariadb)| Version { major, mariadb }).map_err(|e| e.to_string())
}

/// Runs `work` on the session that has the DuckDB file open, once it is free, or on a connection to no file at all, which can
/// attach that one.
fn with_duckdb<T>(reg: &Registry, mut full: ConnectionConfig, open: Option<&Conn>, ctl: &Control, work: impl FnOnce(&mut dyn Connection) -> Result<T, String>) -> Result<T, String> {
    let Some(c) = open else {
        full.options.insert("path".into(), ":memory:".into());
        return work(open_fresh(reg, full)?.0.as_mut());
    };
    while matches!(c.try_lock(), Err(TryLockError::WouldBlock)) {
        if ctl.stopped() {
            return Err(datrix_backup::STOPPED.into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    work(take(c)?.as_mut())
}

fn duckdb_holds(n: Option<u64>) -> Holds {
    n.map_or(Holds::Missing, |n| if n > 0 { Holds::Objects(n) } else { Holds::Empty })
}

fn sqlite_holds(db: &str) -> Result<Holds, String> {
    let n = datrix_sqlite::copy::objects(Path::new(db)).map_err(|e| e.to_string())?;
    Ok(if n > 0 { Holds::Objects(n) } else if Path::new(db).exists() { Holds::Empty } else { Holds::Missing })
}

/// `c` is open on the database the connection `full` names.
fn holds(reg: &Registry, full: &ConnectionConfig, c: &mut dyn Connection, p: Product, db: &str) -> Result<Holds, String> {
    let text = |e: datrix_application::AppError| e.to_string();
    if p != Product::Postgres || datrix_backup::default_database(full).as_deref() == Some(db) {
        return backup_target::holds(c, p, db).map_err(text);
    }
    if !backup_target::exists(c, p, db).map_err(text)? {
        return Ok(Holds::Missing);
    }
    // PostgreSQL shows a database's objects only from inside it.
    let mut inside = full.clone();
    inside.options.insert("database".into(), db.into());
    let (mut c, _, _hold) = open_fresh(reg, inside)?;
    backup_target::holds(c.as_mut(), p, db).map_err(text)
}

pub(super) fn look(reg: &Registry, full: &ConnectionConfig, open: Option<&Conn>, file: &Path, db: &str) -> Result<Found, String> {
    let info = datrix_backup::inspect(file)?;
    let e = engine(full)?;
    let Some(p) = product(e) else {
        info.fits(e, false)?;
        let holds = if e == Engine::DuckDb { with_duckdb(reg, full.clone(), open, &Control::default(), |c| duckdb::objects(c, Path::new(db)).map(duckdb_holds))? } else { sqlite_holds(db)? };
        return Ok(Found { info, version: None, holds, others: vec![], folders: vec![] });
    };
    let (mut c, _, _hold) = open_fresh(reg, full.clone())?;
    let v = version(c.as_mut(), p)?;
    info.fits(e, v.mariadb)?;
    let holds = holds(reg, full, c.as_mut(), p, db)?;
    if e.by_schema() && holds == Holds::Missing {
        return Err(prepare_target::missing(p, db));
    }
    let others = backup_target::outside(c.as_mut(), p, db).map_err(|e| e.to_string())?;
    let folders = if p == Product::Oracle { backup_target::folders(c.as_mut()).map_err(|e| e.to_string())? } else { vec![] };
    Ok(Found { info, version: Some(v), holds, others, folders })
}

pub(super) fn folders(reg: &Registry, full: ConnectionConfig) -> Result<Vec<String>, String> {
    let (mut c, _, _hold) = open_fresh(reg, full)?;
    backup_target::folders(c.as_mut()).map_err(|e| e.to_string())
}

const NO_FOLDER: &str = "no folder on the server was chosen";

/// Limits as the part of a result that gets a dialog: after an empty line.
fn told(limits: Vec<String>) -> String {
    limits.iter().map(|l| format!("\n\n{l}")).collect()
}

/// Counts for the status bar what SQLite reports as a total.
fn sqlite(ctl: &Control, work: impl FnOnce(datrix_sqlite::copy::Step) -> datrix_core::Result<()>) -> Result<(), String> {
    if ctl.stopped() {
        return Err(datrix_backup::STOPPED.into());
    }
    let mut before = 0;
    let mut step = |total: u64| {
        ctl.add(total.saturating_sub(before));
        before = total;
        !ctl.stopped()
    };
    work(&mut step).map_err(|e| e.to_string())
}

fn file_name(p: &Path) -> String {
    p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned()
}

/// What a MySQL backup of `db` will not hold as it is. After an empty line: that part of a result gets a dialog.
fn mysql_limits(c: &mut dyn Connection, db: &str) -> datrix_application::Result<String> {
    let names = |v: Vec<String>| format!("{}{}", v[..v.len().min(5)].join(", "), if v.len() > 5 { format!(" and {} more", v.len() - 5) } else { String::new() });
    let mut out = String::new();
    let hidden = backup_target::hidden(c, db)?;
    if !hidden.is_empty() {
        out += &format!("\n\nIt may lack {}: this account seems to have no right to see them, and the tool leaves them out without a word.", hidden.join(" and "));
    }
    let floats = backup_target::float_columns(c, db)?;
    if !floats.is_empty() {
        out += &format!("\n\nValues in FLOAT columns are rounded to six digits, as the tool writes them so: {}.", names(floats));
    }
    let odd = backup_target::not_transactional(c, db)?;
    if !odd.is_empty() {
        out += &format!("\n\nTables that are not InnoDB are not from the same moment as the rest: {}.", names(odd));
    }
    Ok(out)
}

/// `full` names the database `db`, unless that is a schema.
pub(super) fn backup(reg: &Registry, full: ConnectionConfig, open: Option<&Conn>, db: &str, how: &How, to: &Path, ctl: &Control) -> Result<String, String> {
    let mut note = String::new();
    let e = engine(&full)?;
    if let Some(p) = product(e) {
        let (mut c, cfg, _hold) = open_fresh(reg, full)?;
        let v = version(c.as_mut(), p)?;
        if p == Product::MySql {
            note = mysql_limits(c.as_mut(), db).map_err(|e| e.to_string())?;
        }
        if p == Product::Mongo {
            note = " \u{b7} what was written meanwhile may be in it only in part".into();
        }
        match p {
            Product::Oracle => note = told(oracle::backup(c.as_mut(), v.major, db, how.folder.as_deref().ok_or(NO_FOLDER)?, to, ctl)?),
            Product::Db2 => note = told(db2::backup(c.as_mut(), v.major, db, how.block, to, ctl)?),
            _ => {
                drop(c);
                datrix_backup::backup(&Server::new(&cfg)?, v, db, to, ctl)?;
            }
        }
    } else if e == Engine::DuckDb {
        with_duckdb(reg, full, open, ctl, |c| duckdb::backup(c, Path::new(db), to, ctl))?;
    } else {
        sqlite(ctl, |step| datrix_sqlite::copy::backup(Path::new(db), to, step))?;
    }
    let size = std::fs::metadata(to).map_err(|e| e.to_string())?.len();
    Ok(format!("Backed up {} to {} ({}){note}", file_name(Path::new(db)), file_name(to), super::view::size(size)))
}

/// `folder`: on an Oracle server. `shown`: what the user was told is in `db`, and agreed to replace.
#[allow(clippy::too_many_arguments)]
pub(super) fn restore(reg: &Registry, full: ConnectionConfig, open: Option<&Conn>, db: &str, folder: Option<&str>, from: &Path, shown: Holds, ctl: &Control) -> Result<String, String> {
    if full.read_only() {
        return Err(crate::widgets::READ_ONLY.into());
    }
    let same = |now: Holds| if now == shown { Ok(()) } else { Err(format!("{db} has changed since you looked. Nothing was restored: open the backup again to see what is in it now.")) };
    let e = engine(&full)?;
    let mut limits = vec![];
    if let Some(p) = product(e) {
        let (mut c, cfg, _hold) = open_fresh(reg, full.clone())?;
        let v = version(c.as_mut(), p)?;
        let mut touched = false;
        let mut others = vec![];
        let mut prepare = |c: &mut dyn Connection| {
            let mut tried = false;
            // A Db2 schema is dropped and made again with its rights, which a cancel in between would lose.
            // shortcut: so Stop waits there, for a lock too; let it end only the drop if someone needs that.
            let cancel = if p == Product::Db2 { None } else { c.canceller() };
            let work = || {
                same(holds(reg, &full, c, p, db)?)?;
                others = backup_target::outside(c, p, db).map_err(|e| e.to_string())?;
                tried = true;
                prepare_target::execute(c, p, db, shown).map_err(|e| e.to_string())
            };
            let r = if p == Product::Db2 { ctl.to_the_end(|| ctl.interruptible(cancel, work)) } else { ctl.interruptible(cancel, work) };
            // Refused or stopped, it may not have changed anything yet.
            touched = tried && (r.is_ok() || holds(reg, &full, c, p, db).ok() != Some(shown));
            r
        };
        let c = c.as_mut();
        let r = match p {
            Product::Oracle => oracle::restore(c, v.major, db, folder.ok_or(NO_FOLDER)?, from, ctl, &mut prepare),
            Product::Db2 => db2::restore(c, v.major, db, from, ctl, &mut prepare),
            _ => datrix_backup::restore(&Server::new(&cfg)?, v, db, from, ctl, &mut || prepare(c)).map(|()| vec![]),
        };
        let others = backup_target::lost(c, p, db, others);
        let r = if others.is_empty() {
            r
        } else {
            let gone = format!("These went with the replaced objects, and their owners have to make them again: {}.", oracle::some(&others, 20));
            match r {
                Ok(mut l) => {
                    l.push(gone);
                    Ok(l)
                }
                Err(e) => Err(format!("{e}\n\n{gone}")),
            }
        };
        // (PostgreSQL undoes everything.)
        limits = r.map_err(|e| if touched && p != Product::Postgres { format!("{e}\n\n{db} is incomplete now: restore it again.") } else { e })?;
    } else if e == Engine::DuckDb {
        with_duckdb(reg, full, open, ctl, |c| duckdb::restore(c, Path::new(db), from, ctl, &|n| same(duckdb_holds(n))))?;
    } else {
        same(sqlite_holds(db)?)?;
        sqlite(ctl, |step| datrix_sqlite::copy::restore(from, Path::new(db), step))?;
    }
    Ok(format!("Restored {} into {}{}", file_name(from), file_name(Path::new(db)), told(limits)))
}

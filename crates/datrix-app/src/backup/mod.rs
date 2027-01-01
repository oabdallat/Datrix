//! Backup and restore of a whole database, or of a schema for Oracle and Db2: one job at a time, beside whatever the user goes on doing.

mod job;
mod view;

use crate::app::{App, Msg};
use crate::icons::{Ico, Tone};
use crate::menu::Confirm;
use crate::sessions::{Conn, blocking, with_conn};
use datrix_application::commands::prepare_target;
use datrix_application::queries::backup_target::Holds;
use datrix_backup::{Control, Engine, default_database, engine_of};
use datrix_core::{ConnectionConfig, Environment};
use iced::Task;
pub(crate) use job::Found;
use job::How;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

/// `(String, String)`: a saved connection and a database of it (for SQLite and DuckDB, the path of its file; for Oracle and Db2, a schema).
#[derive(Debug, Clone)]
pub(crate) enum BackupMsg {
    Backup(String, String),
    /// ...to this file; None: the user picked none.
    BackupTo(String, String, Option<PathBuf>),
    Restore(String, String),
    RestoreFrom(String, String, Option<PathBuf>),
    /// The dialog before the backup of a schema: folders on the server found by [`ask_how`](App::ask_how) number so-and-so,
    /// the chosen one (also in the restore dialog), whether to block changes, and on to the file.
    Folders(u64, Result<Vec<String>, String>),
    Folder(String),
    Block(bool),
    Pick,
    /// What [`look`](App::look) number so-and-so found.
    Looked(u64, Result<Found, String>),
    /// The restore dialog: another target database, a new look at it, the typed confirmation.
    Name(String),
    LookAgain,
    Typed(String),
    Cancel,
    Go,
    Stop,
    Done(Result<String, String>),
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) job: Option<Job>,
    pub(crate) dialog: Option<Dialog>,
    pub(crate) ask: Option<Ask>,
    /// Number of the last look at a target or its folders: an answer to an earlier one is dropped.
    pub(crate) look: u64,
}

impl State {
    pub(crate) fn dialog_open(&self) -> bool {
        self.dialog.is_some() || self.ask.is_some()
    }
    pub(crate) fn close(&mut self) {
        (self.dialog, self.ask) = (None, None);
        self.look += 1;
    }
}

/// The dialog before a schema is backed up.
pub(crate) struct Ask {
    conn: String,
    schema: String,
    engine: Engine,
    /// The connection's account.
    user: String,
    /// Oracle: folders on the server; None while they are read.
    pub(crate) folders: Option<Result<Vec<String>, String>>,
    pub(crate) how: How,
}

impl Ask {
    pub(crate) fn ready(&self) -> bool {
        self.engine != Engine::Oracle || self.how.folder.is_some()
    }
}

/// What an administrator runs so that `user` has a folder.
pub(crate) fn folder_statements(user: &str) -> String {
    let user = if user.is_empty() { "your_account" } else { user };
    format!("CREATE DIRECTORY datrix_dump AS '/a/folder/on/the/server';\nGRANT READ, WRITE ON DIRECTORY datrix_dump TO {user};")
}

pub(crate) struct Job {
    /// "Backing up shop"
    pub(crate) what: String,
    pub(crate) ctl: Arc<Control>,
    since: Instant,
    /// The connection and database a restore writes.
    target: Option<(String, String)>,
}

/// The restore dialog.
pub(crate) struct Dialog {
    conn: String,
    file: PathBuf,
    pub(crate) db: String,
    typed: String,
    pub(crate) engine: Engine,
    prod: bool,
    /// The connection's account, and the chosen folder on an Oracle server.
    user: String,
    folder: Option<String>,
    looking: bool,
    pub(crate) found: Option<Result<Found, String>>,
}

/// How a database is called on screen: one that is a file by its name.
fn short(engine: Engine, db: &str) -> String {
    let file = Path::new(db).file_name().filter(|_| engine.is_file());
    file.map_or_else(|| db.to_string(), |f| f.to_string_lossy().into_owned())
}

impl Dialog {
    fn word(&self) -> String {
        short(self.engine, &self.db)
    }

    /// The user has to type the target's name first.
    fn asks(&self) -> bool {
        self.prod || matches!(&self.found, Some(Ok(Found { holds: Holds::Objects(_), .. })))
    }

    /// What was found in the target, once the user may go on.
    fn ready(&self) -> Option<Holds> {
        let Some(Ok(f)) = &self.found else { return None };
        let folder = self.engine != Engine::Oracle || self.folder.as_ref().is_some_and(|chosen| f.folders.contains(chosen));
        (folder && (!self.asks() || self.typed == self.word())).then_some(f.holds)
    }

    pub(crate) fn warnings(&self) -> Vec<String> {
        let mut out = vec![];
        if self.prod {
            out.push("This is a PRODUCTION connection.".into());
        }
        let Some(Ok(f)) = &self.found else { return out };
        if let Holds::Objects(n) = f.holds {
            let things = if n == 1 { "1 object" } else { &format!("{n} objects") };
            let undo = match self.engine {
                Engine::MySql | Engine::Mongo => " If this fails, the database is left incomplete.",
                Engine::Oracle | Engine::Db2 => " If this fails or is stopped, the schema is left incomplete.",
                Engine::Postgres | Engine::Sqlite | Engine::DuckDb => "",
            };
            out.push(format!("\"{}\" holds {things} (tables, views and so on). Everything in it will be replaced.{undo}", self.word()));
        }
        if !f.others.is_empty() {
            out.push(format!("Other schemas lose what depends on this one, and it is not restored: {}.", datrix_backup::oracle::some(&f.others, 5)));
        }
        if let (Some(made), Some(v)) = (f.info.major, f.version)
            && made > v.major
        {
            out.push(format!("The backup is from version {made} and this server is version {}: it may not accept everything.", v.major));
        }
        out
    }
}

/// `shop-2026-12-24.dump`
fn suggested_name(engine: Engine, db: &str) -> String {
    let word = short(engine, db);
    let (stem, ext) = match engine {
        Engine::Postgres => (word.as_str(), "dump"),
        Engine::MySql => (word.as_str(), "sql"),
        Engine::Mongo => (word.as_str(), "archive.gz"),
        Engine::Oracle | Engine::Db2 => (word.as_str(), "zip"),
        Engine::Sqlite | Engine::DuckDb => word.rsplit_once('.').filter(|(s, _)| !s.is_empty()).unwrap_or((&word, if engine == Engine::DuckDb { "duckdb" } else { "db" })),
    };
    let stem = stem.replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_");
    let now = time::OffsetDateTime::now_local().unwrap_or_else(|_| time::OffsetDateTime::now_utc()).date();
    format!("{stem}-{now}.{ext}")
}

/// Waits until a stopped job has let go of its [`Control`] (the app holds one too): it may have production's data to delete
/// on the server. No longer than `most`, as the server may be gone, unless it is at work that would leave a loss.
pub(crate) fn wait_cleaned(ctl: &std::sync::Weak<Control>, most: std::time::Duration) {
    let until = Instant::now() + most;
    while ctl.strong_count() > 1 && (Instant::now() < until || ctl.upgrade().is_some_and(|c| c.must_end())) {
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
}

fn account(cfg: &ConnectionConfig) -> String {
    cfg.options.get("user").cloned().unwrap_or_default()
}

/// Asks for the file to back up to.
fn pick_target(engine: Engine, conn: String, db: String) -> Task<Msg> {
    let name = suggested_name(engine, &db);
    Task::perform(async move { rfd::AsyncFileDialog::new().set_file_name(name).save_file().await }, move |f| {
        Msg::Backup(BackupMsg::BackupTo(conn.clone(), db.clone(), f.map(|f| f.path().to_path_buf())))
    })
}

/// The end of a tool's last words, as much as a dialog has room for.
fn last_words(e: &str) -> String {
    let lines: Vec<&str> = e.lines().collect();
    let text = lines[lines.len().saturating_sub(12)..].join("\n");
    let skip = text.chars().count().saturating_sub(1200);
    text.chars().skip(skip).collect()
}

impl App {
    pub(crate) fn update_backup(&mut self, msg: BackupMsg) -> Task<Msg> {
        match msg {
            BackupMsg::Backup(conn, db) => {
                let Some(engine) = self.saved_of(&conn).and_then(|c| engine_of(c).ok()) else { return Task::none() };
                if self.job_runs() {
                    return Task::none();
                }
                if engine.by_schema() { self.ask_how(conn, db, engine) } else { pick_target(engine, conn, db) }
            }
            BackupMsg::Folders(n, r) => {
                if let Some(a) = self.backup.ask.as_mut().filter(|_| n == self.backup.look) {
                    a.folders = Some(r);
                }
                Task::none()
            }
            BackupMsg::Folder(f) => {
                if let Some(a) = &mut self.backup.ask {
                    a.how.folder = Some(f);
                } else if let Some(d) = &mut self.backup.dialog {
                    d.folder = Some(f);
                }
                Task::none()
            }
            BackupMsg::Block(on) => {
                if let Some(a) = &mut self.backup.ask {
                    a.how.block = on;
                }
                Task::none()
            }
            BackupMsg::Pick => match self.backup.ask.as_ref().filter(|a| a.ready()) {
                Some(a) => pick_target(a.engine, a.conn.clone(), a.schema.clone()),
                None => Task::none(),
            },
            BackupMsg::BackupTo(conn, db, Some(to)) => self.back_up(&conn, db, to),
            BackupMsg::Restore(conn, db) => {
                if self.job_runs() {
                    return Task::none();
                }
                Task::perform(async { rfd::AsyncFileDialog::new().pick_file().await }, move |f| Msg::Backup(BackupMsg::RestoreFrom(conn.clone(), db.clone(), f.map(|f| f.path().to_path_buf()))))
            }
            BackupMsg::RestoreFrom(conn, db, Some(file)) => {
                let Some(cfg) = self.saved_of(&conn) else { return Task::none() };
                let Ok(engine) = engine_of(cfg) else { return Task::none() };
                let prod = cfg.environment() == Environment::Prod;
                let user = account(cfg);
                self.backup.dialog = Some(Dialog { conn, file, db, typed: String::new(), engine, prod, user, folder: None, looking: false, found: None });
                self.look()
            }
            BackupMsg::BackupTo(..) | BackupMsg::RestoreFrom(..) => Task::none(),
            BackupMsg::Looked(n, r) => {
                if let Some(d) = self.backup.dialog.as_mut().filter(|_| n == self.backup.look) {
                    (d.looking, d.found) = (false, Some(r));
                }
                Task::none()
            }
            BackupMsg::Name(db) => {
                self.backup.look += 1;
                if let Some(d) = &mut self.backup.dialog {
                    (d.db, d.looking, d.found) = (db, false, None);
                    d.typed.clear();
                }
                Task::none()
            }
            BackupMsg::LookAgain => self.look(),
            BackupMsg::Typed(t) => {
                if let Some(d) = &mut self.backup.dialog {
                    d.typed = t;
                }
                Task::none()
            }
            BackupMsg::Cancel => {
                self.backup.close();
                Task::none()
            }
            BackupMsg::Go => self.restore_now(),
            BackupMsg::Stop => {
                if let Some(j) = &self.backup.job {
                    j.ctl.stop();
                }
                Task::none()
            }
            BackupMsg::Done(r) => self.job_done(r),
        }
    }

    /// Opens the dialog before the backup of a schema.
    fn ask_how(&mut self, conn: String, schema: String, engine: Engine) -> Task<Msg> {
        let user = self.saved_of(&conn).map(account).unwrap_or_default();
        let full = self.with_password(&conn);
        self.backup.look += 1;
        self.backup.ask = Some(Ask { conn, schema, engine, user, folders: None, how: How::default() });
        if engine != Engine::Oracle {
            return Task::none();
        }
        let (n, reg) = (self.backup.look, self.registry.clone());
        Task::perform(blocking(move || job::folders(&reg, full?)), move |r| Msg::Backup(BackupMsg::Folders(n, r)))
    }

    /// The connection a restore dialog is about.
    pub(crate) fn restore_target(&self) -> Option<&str> {
        self.backup.dialog.as_ref().map(|d| d.conn.as_str())
    }

    /// Says so in the status bar if a job runs.
    fn job_runs(&mut self) -> bool {
        let Some(j) = &self.backup.job else { return false };
        self.status = format!("One at a time: {} still runs", j.what);
        true
    }

    fn look(&mut self) -> Task<Msg> {
        self.backup.look += 1;
        let n = self.backup.look;
        let Some(d) = &mut self.backup.dialog else { return Task::none() };
        if d.db.is_empty() {
            return Task::none();
        }
        (d.looking, d.found) = (true, None);
        let (conn, file, db) = (d.conn.clone(), d.file.clone(), d.db.clone());
        let full = self.with_password(&conn);
        let (reg, open) = (self.registry.clone(), self.open_file(&conn));
        Task::perform(blocking(move || job::look(&reg, &full?, open.as_ref(), &file, &db)), move |r| Msg::Backup(BackupMsg::Looked(n, r)))
    }

    /// The session that has the file of a DuckDB connection open: DuckDB lets nobody else in beside one that may write.
    fn open_file(&self, conn: &str) -> Option<Conn> {
        self.saved_of(conn).filter(|c| engine_of(c) == Ok(Engine::DuckDb) && !c.read_only())?;
        Some(self.session(conn)?.conn.clone())
    }

    /// The saved connection `name` with its password from the keyring.
    fn with_password(&self, name: &str) -> Result<ConnectionConfig, String> {
        self.resolved(self.saved_of(name).ok_or_else(|| format!("The connection {name} is gone"))?)
    }

    fn start_backup_job(&mut self, what: String, target: Option<(String, String)>, work: impl FnOnce(&Control) -> Result<String, String> + Send + 'static) -> Task<Msg> {
        let ctl = Arc::new(Control::default());
        self.status = "Ready".into();
        self.backup.job = Some(Job { what, ctl: ctl.clone(), since: Instant::now(), target });
        Task::perform(blocking(move || work(&ctl)), |r| Msg::Backup(BackupMsg::Done(r)))
    }

    fn back_up(&mut self, conn: &str, db: String, to: PathBuf) -> Task<Msg> {
        if self.job_runs() {
            return Task::none();
        }
        let full = self.with_password(conn);
        let Some(engine) = self.saved_of(conn).and_then(|c| engine_of(c).ok()) else { return Task::none() };
        let how = self.backup.ask.take().map(|a| a.how).unwrap_or_default();
        let (reg, open) = (self.registry.clone(), self.open_file(conn));
        self.start_backup_job(format!("Backing up {}", short(engine, &db)), None, move |ctl| {
            let mut full = full?;
            if !engine.is_file() && !engine.by_schema() {
                full.options.insert("database".into(), db.clone());
            }
            job::backup(&reg, full, open.as_ref(), &db, &how, &to, ctl)
        })
    }

    fn restore_now(&mut self) -> Task<Msg> {
        let Some(shown) = self.backup.dialog.as_ref().and_then(Dialog::ready) else { return Task::none() };
        if self.job_runs() {
            return Task::none();
        }
        let conn = self.restore_target().unwrap_or_default().to_string();
        // The restore would wait for it, and it for the user.
        if let Some(s) = self.pending_sessions(&conn).first() {
            self.status = format!("{} has uncommitted changes: commit or roll them back first", self.conn_title(s));
            return Task::none();
        }
        let Some(d) = self.backup.dialog.take() else { return Task::none() };
        let full = self.with_password(&conn);
        let (reg, open) = (self.registry.clone(), self.open_file(&conn));
        self.start_backup_job(format!("Restoring {}", d.word()), Some((conn, d.db.clone())), move |ctl| job::restore(&reg, full?, open.as_ref(), &d.db, d.folder.as_deref(), &d.file, shown, ctl))
    }

    fn job_done(&mut self, r: Result<String, String>) -> Task<Msg> {
        let Some(job) = self.backup.job.take() else { return Task::none() };
        let title = if job.target.is_some() { "The restore has limits" } else { "The backup has limits" }.to_string();
        let after = job.target.map_or_else(Task::none, |(conn, db)| self.show_restored(&conn, &db));
        let e = match r {
            Ok(done) => {
                let (done, limits) = done.split_once("\n\n").unwrap_or((&done, ""));
                self.status = done.to_string();
                if limits.is_empty() {
                    return after;
                }
                // (In place of a menu or dialog of the user's: this one must be seen.)
                let ask = self.open_confirm(Confirm { title, icon: (Ico::Alert, Tone::Warn), text: format!("{done}\n\n{limits}"), ok: "OK", danger: false, then: Msg::Noop, refocus: false });
                return Task::batch([after, ask]);
            }
            Err(e) => e,
        };
        if job.ctl.stopped() {
            let left = e.split_once("\n\n").map_or("", |(_, left)| left);
            self.status = format!("Stopped: {}", job.what);
            if !left.contains("\n\n") {
                if !left.is_empty() {
                    self.status.push_str(&format!(" \u{b7} {left}"));
                }
                return after;
            }
            // More than fits there, and said only now: whose rights are gone, for example.
            let ask = self.open_confirm(Confirm { title: self.status.clone(), icon: (Ico::Alert, Tone::Warn), text: last_words(left), ok: "OK", danger: false, then: Msg::Noop, refocus: false });
            return Task::batch([after, ask]);
        }
        self.status = format!("{} failed", job.what);
        // Not over a dialog the user has opened meanwhile.
        if self.dialog_open() {
            self.status.push_str(&format!(": {e}"));
            return after;
        }
        let ask = self.open_confirm(Confirm {
            title: self.status.clone(),
            icon: (Ico::Alert, Tone::Danger),
            text: last_words(&e),
            ok: "OK",
            danger: false,
            then: Msg::Noop,
            refocus: false,
        });
        Task::batch([after, ask])
    }

    /// Reads the open sessions of a restored database again, and the server's list of databases.
    fn show_restored(&self, conn: &str, db: &str) -> Task<Msg> {
        let Some(cfg) = self.saved_of(conn) else { return Task::none() };
        let product = engine_of(cfg).ok().and_then(job::product);
        let own = format!("{conn} / {db}");
        let inside = [(conn, default_database(cfg).as_deref() == Some(db)), (own.as_str(), true)];
        Task::batch(inside.into_iter().filter_map(|(name, inside)| {
            let c = self.session(name)?.conn.clone();
            let refresh = Msg::Sessions(crate::sessions::SessionsMsg::RefreshConn(name.to_string()));
            let db = db.to_string();
            let enter = blocking(move || match product {
                Some(p) if inside => with_conn(&c, |c| prepare_target::enter_again(c, p, &db).map_err(|e| datrix_core::Error::Query(e.to_string()))),
                _ => Ok(()),
            });
            Some(Task::perform(enter, move |_| refresh.clone()))
        }))
    }
}


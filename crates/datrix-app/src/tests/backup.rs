//! Backup and restore, on SQLite files; the dialogs also for schemas of Oracle and Db2.

use super::{Window, finish, send};
use crate::app::{App, Msg};
use crate::backup::BackupMsg::{self, *};
use crate::backup::Found;
use crate::menu::MenuMsg;
use crate::window::WindowMsg;
use datrix_application::queries::backup_target::Holds;
use datrix_backup::{Engine, FileInfo, Version};
use datrix_core::{Connection, ConnectionConfig, Driver, OPT_ENVIRONMENT, OPT_READ_ONLY};
use std::path::{Path, PathBuf};

struct Dir(PathBuf);
impl Dir {
    fn new(name: &str) -> Self {
        let d = std::env::temp_dir().join(format!("datrix-backup-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        Self(d)
    }
    /// A database file with table `t` and these rows.
    fn db(&self, name: &str, rows: &[i64]) -> PathBuf {
        let p = self.0.join(name);
        let mut c = open(&p);
        c.execute("CREATE TABLE t(a INTEGER PRIMARY KEY)", 1).unwrap();
        for r in rows {
            c.execute(&format!("INSERT INTO t VALUES ({r})"), 1).unwrap();
        }
        p
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn cfg(name: &str, path: &Path, options: &[(&str, &str)]) -> ConnectionConfig {
    let path = path.to_string_lossy();
    ConnectionConfig { name: name.into(), driver: "sqlite".into(), options: [("path", &*path)].iter().chain(options).map(|(k, v)| (k.to_string(), v.to_string())).collect() }
}

fn open(p: &Path) -> Box<dyn Connection> {
    datrix_sqlite::SqliteDriver.connect(&cfg("x", p, &[])).unwrap()
}

fn rows(p: &Path) -> Vec<String> {
    open(p).execute("SELECT a FROM t ORDER BY a", 100).unwrap().rows.iter().map(|r| r[0].to_string()).collect()
}

/// DuckDB lets nobody in beside a session that may write, so both go through it; and through none where none is open.
#[test]
fn duckdb_is_backed_up_and_restored_beside_its_open_session() {
    let d = Dir::new("duck");
    let (db, file) = (d.0.join("a.duckdb"), d.0.join("a.backup"));
    let duck = |options: &[(&str, &str)]| ConnectionConfig { driver: "duckdb".into(), ..cfg("duck", &db, options) };
    let mut c = datrix_duckdb::DuckDbDriver.connect(&duck(&[])).unwrap();
    c.execute("CREATE TABLE t AS SELECT 1 AS a", 1).unwrap();
    let mut app = super::browsing(&["CREATE TABLE t(a)"], "t");
    let mut reg = datrix_core::Registry::default();
    reg.register(Box::new(datrix_duckdb::DuckDbDriver));
    app.registry = std::sync::Arc::new(reg);
    app.saved = vec![duck(&[])];
    let path = db.to_string_lossy().into_owned();
    let conn = std::sync::Arc::new(std::sync::Mutex::new(crate::sessions::Held::new(c)));
    let other = app.sessions.remove(0);
    app.sessions.push(crate::sessions::Session { name: "duck".into(), conn: conn.clone(), ..other });
    let count = |sql: &str| conn.lock().unwrap().execute(sql, 9).unwrap().rows.len();

    msg(&mut app, BackupTo("duck".into(), path.clone(), Some(file.clone())));
    assert!(file.exists() && app.confirm.is_none(), "{} {:?}", app.status, app.confirm.as_ref().map(|c| &c.text));
    count("INSERT INTO t VALUES (2)");
    assert_eq!(count("FROM t"), 2);
    msg(&mut app, RestoreFrom("duck".into(), path.clone(), Some(file.clone())));
    let found = app.backup.dialog.as_ref().unwrap().found.clone();
    assert!(matches!(found, Some(Ok(Found { holds: Holds::Objects(1), .. }))), "{found:?}");
    msg(&mut app, Typed("a.duckdb".into()));
    msg(&mut app, Go);
    assert!(app.status.starts_with("Restored a.backup into a.duckdb"), "{}", app.status);
    assert_eq!(count("FROM t"), 1);

    app.sessions.clear();
    drop(conn);
    app.saved = vec![duck(&[(OPT_READ_ONLY, "on")])];
    let again = d.0.join("b.backup");
    msg(&mut app, BackupTo("duck".into(), path, Some(again.clone())));
    assert!(again.exists(), "{}", app.status);
}

/// Connections `from` (rows 1, 2) and `to` (row 9), and the backup file of `from`.
fn setup(d: &Dir, options: &[(&str, &str)]) -> (App, String, PathBuf, PathBuf) {
    let (from, to) = (d.db("from.db", &[1, 2]), d.db("to.db", &[9]));
    let mut app = App::with_store(Err(datrix_store::StoreError::Io("test".into())));
    app.saved = vec![cfg("from", &from, &[]), cfg("to", &to, options)];
    let file = d.0.join("from.backup");
    msg(&mut app, BackupTo("from".into(), from.to_string_lossy().into(), Some(file.clone())));
    assert!(file.exists() && app.confirm.is_none(), "{}", app.status);
    assert!(app.status.contains("from.backup") && app.status.contains("KB"), "{}", app.status);
    (app, to.to_string_lossy().into(), to, file)
}

fn msg(app: &mut App, m: BackupMsg) {
    send(app, Msg::Backup(m));
}

fn said(app: &App) -> &str {
    &app.confirm.as_ref().expect("no dialog").text
}

#[test]
fn a_backup_is_restored_after_the_name_is_typed() {
    let d = Dir::new("typed");
    let (mut app, db, to, file) = setup(&d, &[]);
    msg(&mut app, RestoreFrom("to".into(), db, Some(file)));
    let mut w = Window::open();
    w.frames(&mut app, 0.0, vec![]);
    for typed in ["", "to", "TO.DB", "to.db "] {
        msg(&mut app, Typed(typed.into()));
        msg(&mut app, Go);
        assert!(rows(&to) == ["9"] && app.backup.dialog.is_some(), "{typed:?}");
    }
    msg(&mut app, Typed("to.db".into()));
    msg(&mut app, Go);
    assert_eq!(rows(&to), ["1", "2"]);
    assert!(app.backup.dialog.is_none() && app.backup.job.is_none() && app.confirm.is_none());
    assert!(app.status.starts_with("Restored"), "{}", app.status);
}

#[test]
fn an_empty_target_needs_no_typing_unless_it_is_production() {
    let d = Dir::new("empty");
    let (mut app, _, _, file) = setup(&d, &[]);
    let new = d.0.join("new.db");
    let db = new.to_string_lossy().to_string();
    app.saved.push(cfg("new", &new, &[]));
    app.saved.push(cfg("live", &new, &[(OPT_ENVIRONMENT, "prod")]));
    msg(&mut app, RestoreFrom("live".into(), db.clone(), Some(file.clone())));
    assert!(app.backup.dialog.as_ref().unwrap().warnings().iter().any(|w| w.contains("PRODUCTION")));
    msg(&mut app, Go);
    assert!(!new.exists());
    msg(&mut app, Cancel);
    msg(&mut app, RestoreFrom("new".into(), db, Some(file)));
    msg(&mut app, Go);
    assert_eq!(rows(&new), ["1", "2"]);
}

#[test]
fn a_read_only_connection_is_backed_up_but_not_restored() {
    let d = Dir::new("ro");
    let (mut app, db, to, file) = setup(&d, &[(OPT_READ_ONLY, "on")]);
    assert!(app.locked(&Msg::Backup(Restore("to".into(), db.clone()))));
    assert!(!app.locked(&Msg::Backup(Backup("to".into(), db.clone()))));
    msg(&mut app, RestoreFrom("to".into(), db.clone(), Some(file.clone())));
    assert!(app.backup.dialog.is_none() && app.status.contains("read-only"));
    // It became read-only while the dialog was open.
    app.saved[1].options.remove(OPT_READ_ONLY);
    msg(&mut app, RestoreFrom("to".into(), db.clone(), Some(file)));
    msg(&mut app, Typed("to.db".into()));
    app.saved[1].options.insert(OPT_READ_ONLY.into(), "on".into());
    msg(&mut app, Go);
    assert_eq!(rows(&to), ["9"]);
    let copy = d.0.join("copy.db");
    msg(&mut app, BackupTo("to".into(), db, Some(copy.clone())));
    assert_eq!(rows(&copy), ["9"]);
}

#[test]
fn a_target_that_changed_since_the_dialog_is_left_alone() {
    let d = Dir::new("changed");
    let (mut app, db, to, file) = setup(&d, &[]);
    msg(&mut app, RestoreFrom("to".into(), db, Some(file)));
    msg(&mut app, Typed("to.db".into()));
    open(&to).execute("CREATE TABLE new(a INTEGER)", 1).unwrap();
    msg(&mut app, Go);
    assert!(said(&app).contains("has changed since you looked"), "{}", said(&app));
    assert_eq!(rows(&to), ["9"]);
}

#[test]
fn an_answer_about_an_earlier_name_is_dropped() {
    let d = Dir::new("late");
    let (mut app, db, _, file) = setup(&d, &[]);
    let late = app.update(Msg::Backup(RestoreFrom("to".into(), db.clone(), Some(file.clone()))));
    msg(&mut app, Name("other".into()));
    finish(&mut app, late);
    assert!(app.backup.dialog.as_ref().unwrap().found.is_none());
    msg(&mut app, Go);
    assert!(app.backup.job.is_none());
    // Nor one that comes after the dialog was closed.
    let late = app.update(Msg::Backup(RestoreFrom("to".into(), db, Some(file))));
    msg(&mut app, Cancel);
    finish(&mut app, late);
    assert!(app.backup.dialog.is_none());
}

#[test]
fn one_job_at_a_time_and_quitting_asks() {
    let d = Dir::new("one");
    let (mut app, db, _, _) = setup(&d, &[]);
    let (a, b) = (d.0.join("a"), d.0.join("b"));
    let first = app.update(Msg::Backup(BackupTo("to".into(), db.clone(), Some(a.clone()))));
    let mut w = Window::open();
    w.frames(&mut app, 0.0, vec![]); // the status bar with Stop
    msg(&mut app, BackupTo("to".into(), db, Some(b.clone())));
    assert!(!b.exists() && app.status.contains("Backing up to.db"), "{}", app.status);
    send(&mut app, Msg::Window(WindowMsg::Close));
    assert!(said(&app).contains("Backing up to.db"), "{}", said(&app));
    send(&mut app, Msg::Menu(MenuMsg::ConfirmNo));
    let _ = app.update(Msg::Window(WindowMsg::CloseNow));
    finish(&mut app, first);
    assert!(!a.exists() && app.backup.job.is_none() && app.confirm.is_none());
    assert!(app.status.starts_with("Stopped"), "a stopped job is no failure: {}", app.status);
}

#[test]
fn a_failure_says_why_in_a_dialog() {
    let d = Dir::new("fail");
    let (mut app, db, to, _) = setup(&d, &[]);
    msg(&mut app, BackupTo("to".into(), db.clone(), Some(d.0.join("none/x"))));
    assert!(said(&app).contains("cannot write"), "{}", said(&app));
    app.confirm = None;
    let text = d.0.join("notes.txt");
    std::fs::write(&text, "hello").unwrap();
    msg(&mut app, RestoreFrom("to".into(), db, Some(text)));
    assert!(matches!(&app.backup.dialog.as_ref().unwrap().found, Some(Err(e)) if e.contains("not a backup Datrix can restore")));
    msg(&mut app, Typed("to.db".into()));
    msg(&mut app, Go);
    assert_eq!(rows(&to), ["9"]);
}

#[test]
fn what_a_backup_leaves_out_is_said_in_a_dialog() {
    let d = Dir::new("limits");
    let (mut app, db, _, _) = setup(&d, &[]);
    let _running = app.update(Msg::Backup(BackupTo("to".into(), db, Some(d.0.join("a")))));
    msg(&mut app, Done(Ok("Backed up shop\n\nrounded: t.f".into())));
    assert!(said(&app).contains("rounded: t.f") && app.status == "Backed up shop", "{}", app.status);
}

/// The first letter makes what was found about the target go away: the field must stay the one that is typed in.
#[test]
fn a_name_can_be_typed_in_one_go() {
    use iced::keyboard::{Event::KeyPressed, Key, Location, Modifiers, key::Physical};
    use iced::mouse::{Button, Event::*};
    let d = Dir::new("letters");
    let (mut app, db, _, file) = setup(&d, &[]);
    msg(&mut app, RestoreFrom("to".into(), db, Some(file)));
    let dialog = app.backup.dialog.as_mut().unwrap();
    (dialog.engine, dialog.db) = (datrix_backup::Engine::Postgres, String::new()); // SQLite has no such field
    let mut w = Window::open();
    let letter = |w: &mut Window, app: &mut App, c: &str| {
        let key = Key::Character(c.into());
        w.run(app, vec![iced::Event::Keyboard(KeyPressed { key: key.clone(), modified_key: key, physical_key: Physical::Unidentified(iced::keyboard::key::NativeCode::Unidentified), location: Location::Standard, modifiers: Modifiers::empty(), text: Some(c.into()), repeat: false })], vec![]);
        app.backup.dialog.as_ref().unwrap().db.clone()
    };
    for y in (200..500).step_by(10) {
        w.mouse = iced::Point::new(630.0, y as f32);
        w.run(&mut app, [CursorMoved { position: w.mouse }, ButtonPressed(Button::Left), ButtonReleased(Button::Left)].map(iced::Event::Mouse).into(), vec![]);
        if letter(&mut w, &mut app, "a") == "a" {
            assert_eq!(letter(&mut w, &mut app, "b"), "ab");
            return;
        }
    }
    panic!("the field was not found");
}

#[test]
fn escape_closes_the_dialog() {
    let d = Dir::new("esc");
    let (mut app, db, _, file) = setup(&d, &[]);
    msg(&mut app, RestoreFrom("to".into(), db, Some(file)));
    assert!(app.dialog_open() && !app.grid_ready());
    send(&mut app, Msg::Window(WindowMsg::Escape));
    assert!(app.backup.dialog.is_none());
}

/// Connections `ora` and `db2`; nothing answers there.
fn schemas(options: &[(&str, &str)]) -> App {
    let mut app = App::with_store(Err(datrix_store::StoreError::Io("test".into())));
    for (name, driver) in [("ora", "oracle"), ("db2", "db2")] {
        let options = [("jdbc_driver", driver), ("user", "scott")].iter().chain(options).map(|(k, v)| (k.to_string(), v.to_string())).collect();
        app.saved.push(ConnectionConfig { name: name.into(), driver: "jdbc".into(), options });
    }
    app.registry = std::sync::Arc::new(datrix_core::Registry::default());
    app
}

fn drawn(app: &mut App) {
    Window::open().frames(app, 0.0, vec![]);
}

#[test]
fn oracle_asks_for_a_folder_on_the_server() {
    let mut app = schemas(&[]);
    let old = app.update(Msg::Backup(Backup("ora".into(), "SHOP".into())));
    let n = app.backup.look;
    let ready = |app: &App| app.backup.ask.as_ref().unwrap().ready();
    assert!(app.dialog_open() && !app.grid_ready() && !ready(&app));
    msg(&mut app, Folders(n, Ok(vec!["DATA_PUMP_DIR".into(), "DUMP".into()])));
    drawn(&mut app);
    assert!(!ready(&app), "none is chosen");
    msg(&mut app, Folder("DUMP".into()));
    drawn(&mut app);
    assert!(ready(&app));
    // Nothing is lost if no file is picked.
    msg(&mut app, BackupTo("ora".into(), "SHOP".into(), None));
    assert!(ready(&app));
    // An answer to a dialog that was closed.
    msg(&mut app, Cancel);
    assert!(!app.dialog_open());
    msg(&mut app, Backup("ora".into(), "SHOP".into()));
    finish(&mut app, old);
    msg(&mut app, Folders(n, Ok(vec!["DUMP".into()])));
    assert!(!matches!(app.backup.ask.as_ref().unwrap().folders, Some(Ok(_))));
    // No folder: what an administrator has to do.
    let n = app.backup.look;
    msg(&mut app, Folders(n, Ok(vec![])));
    drawn(&mut app);
    assert!(!ready(&app));
    let todo = crate::backup::folder_statements("scott");
    assert!(todo.contains("CREATE DIRECTORY datrix_dump AS") && todo.contains("GRANT READ, WRITE ON DIRECTORY datrix_dump TO scott"), "{todo}");
    send(&mut app, Msg::Window(WindowMsg::Escape));
    assert!(!app.dialog_open());
}

#[test]
fn db2_blocks_changes_only_if_asked_to() {
    let mut app = schemas(&[]);
    msg(&mut app, Backup("db2".into(), "SHOP".into()));
    let ask = app.backup.ask.as_ref().unwrap();
    assert!(ask.ready() && !ask.how.block);
    msg(&mut app, Block(true));
    drawn(&mut app);
    assert!(app.backup.ask.as_ref().unwrap().how.block);
    let d = Dir::new("db2-ask");
    let _job = app.update(Msg::Backup(BackupTo("db2".into(), "SHOP".into(), Some(d.0.join("s.zip")))));
    assert!(app.backup.ask.is_none() && app.backup.job.as_ref().unwrap().what == "Backing up SHOP");
}

fn found(engine: Engine, holds: Holds, folders: &[&str]) -> Found {
    let info = FileInfo { engine, mariadb: false, major: Some(23), database: Some("SHOP".into()), made: None };
    Found { info, version: Some(Version { major: 23, mariadb: false }), holds, others: vec![], folders: folders.iter().map(|f| f.to_string()).collect() }
}

#[test]
fn a_schema_is_replaced_after_its_name_is_typed() {
    let mut app = schemas(&[]);
    let start = |app: &mut App, conn: &str, f: Found| {
        msg(app, RestoreFrom(conn.into(), "SHOP".into(), Some("s.zip".into())));
        let n = app.backup.look;
        msg(app, Looked(n, Ok(f)));
        drawn(app);
        msg(app, Go);
        assert!(app.backup.dialog.is_some(), "nothing is typed");
    };
    start(&mut app, "ora", found(Engine::Oracle, Holds::Objects(3), &["DUMP"]));
    assert!(app.backup.dialog.as_ref().unwrap().warnings()[0].contains("the schema is left incomplete"));
    msg(&mut app, Typed("SHOP".into()));
    msg(&mut app, Go);
    assert!(app.backup.dialog.is_some(), "no folder is chosen");
    msg(&mut app, Folder("DUMP".into()));
    drawn(&mut app);
    let _job = app.update(Msg::Backup(Go));
    assert_eq!(app.backup.job.take().unwrap().what, "Restoring SHOP");
    start(&mut app, "db2", found(Engine::Db2, Holds::Objects(3), &[]));
    msg(&mut app, Typed("SHOP".into()));
    let _job = app.update(Msg::Backup(Go));
    assert!(app.backup.job.take().is_some());
    // Without folders.
    start(&mut app, "ora", found(Engine::Oracle, Holds::Empty, &[]));
}

#[test]
fn limits_of_a_restore_are_called_that() {
    let mut app = schemas(&[]);
    msg(&mut app, RestoreFrom("db2".into(), "SHOP".into(), Some("s.zip".into())));
    let n = app.backup.look;
    msg(&mut app, Looked(n, Ok(found(Engine::Db2, Holds::Empty, &[]))));
    let _job = app.update(Msg::Backup(Go));
    msg(&mut app, Done(Ok("Restored s.zip into SHOP\n\nleft out: x".into())));
    assert!(said(&app).contains("left out: x") && app.confirm.as_ref().unwrap().title == "The restore has limits");
}

#[test]
fn what_other_schemas_lose_is_said_before() {
    let mut app = schemas(&[]);
    msg(&mut app, RestoreFrom("db2".into(), "SHOP".into(), Some("s.zip".into())));
    let n = app.backup.look;
    let others = (1..=7).map(|i| format!("foreign key B.T.FK{i}")).collect();
    msg(&mut app, Looked(n, Ok(Found { others, ..found(Engine::Db2, Holds::Objects(3), &[]) })));
    drawn(&mut app);
    let w = app.backup.dialog.as_ref().unwrap().warnings().join("\n");
    assert!(w.contains("foreign key B.T.FK1, ") && w.contains("and 2 more"), "{w}");
}

/// What a stopped restore took from others is said nowhere else, so it gets a dialog.
#[test]
fn a_stopped_restore_says_what_is_gone() {
    let mut app = schemas(&[]);
    let mut stop = |e: &str| {
        msg(&mut app, RestoreFrom("db2".into(), "SHOP".into(), Some("s.zip".into())));
        let n = app.backup.look;
        msg(&mut app, Looked(n, Ok(found(Engine::Db2, Holds::Empty, &[]))));
        let _job = app.update(Msg::Backup(Go));
        msg(&mut app, Stop);
        msg(&mut app, Done(Err(e.into())));
        (app.status.clone(), app.confirm.take().map(|c| c.text))
    };
    assert_eq!(stop("stopped\n\nSHOP is incomplete now"), ("Stopped: Restoring SHOP \u{b7} SHOP is incomplete now".into(), None));
    let (status, text) = stop("stopped\n\nRights are gone: APP_RO.\n\nSHOP is incomplete now");
    assert!(status == "Stopped: Restoring SHOP" && text.as_ref().is_some_and(|t| t.contains("APP_RO") && t.contains("incomplete")), "{status} {text:?}");
}

/// Quitting between the drop of a Db2 schema and its creation would lose it.
#[test]
fn quitting_waits_for_work_that_must_not_end_half_way() {
    use datrix_backup::Control;
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    let ctl = Arc::new(Control::default());
    let (job, app) = (ctl.clone(), Arc::downgrade(&ctl));
    let (started, wait) = std::sync::mpsc::channel();
    let t = std::thread::spawn(move || {
        let _ = job.to_the_end(|| {
            started.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(600));
            Ok::<_, String>(())
        });
        std::thread::sleep(Duration::from_secs(3));
    });
    wait.recv().unwrap();
    let begun = Instant::now();
    crate::backup::wait_cleaned(&app, Duration::from_millis(100));
    assert!((500..2500).contains(&begun.elapsed().as_millis()), "until that work is done, and no longer: {:?}", begun.elapsed());
    t.join().unwrap();
}

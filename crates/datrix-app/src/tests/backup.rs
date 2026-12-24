//! Backup and restore, on SQLite files.

use super::{Window, finish, send};
use crate::app::{App, Msg};
use crate::backup::BackupMsg::{self, *};
use crate::menu::MenuMsg;
use crate::window::WindowMsg;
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

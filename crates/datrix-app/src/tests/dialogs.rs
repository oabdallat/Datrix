//! The connection dialog, the Drivers page and Settings: every page is drawn, and what it saves is read back.

use super::{Window, send};
use crate::app::{App, Msg};
use crate::connections::{ConnectionsMsg as C, FormTab, Step};
use crate::drivers::{DriversMsg, DrvFilter};
use crate::sessions::SessionsMsg;
use crate::settings::{SettingsMsg, ThemeMode};
use crate::sidebar::SidebarMsg;
use datrix_store::{OsKeyring, Store};

/// An app that saves into its own temporary folder, removed at the end. Only SQLite connections are saved in these
/// tests: they have no password, so the real keyring is never touched.
struct Saving {
    app: App,
    w: Window,
    dir: std::path::PathBuf,
}

impl Saving {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("datrix-app-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Self { app: App::with_store(Ok(Self::store(&dir))), w: Window::open(), dir }
    }

    fn store(dir: &std::path::Path) -> Store {
        Store::new(dir.join("c.json"), OsKeyring)
    }

    /// Handles the message and draws the result.
    fn send(&mut self, msg: Msg) {
        let ops = send(&mut self.app, msg);
        self.w.frames(&mut self.app, 0.0, ops);
    }

    fn form(&mut self, msg: C) {
        self.send(Msg::Connections(msg));
    }
}

impl Drop for Saving {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn a_new_connection_is_tested_saved_and_opened() {
    let mut t = Saving::new("new");
    t.form(C::NewConn);
    t.form(C::DriverSearch("sqlite".into()));
    t.form(C::ContinueDriver);
    t.form(C::ConfirmDriver);
    assert!(t.app.form.as_ref().is_some_and(|f| f.step == Step::Fields && f.driver == "sqlite"));

    t.form(C::FormField("path".into(), ":memory:".into()));
    t.form(C::FormTest);
    assert_eq!(t.app.form.as_ref().unwrap().note, Some(Ok("Connection successful".into())));
    t.form(C::FormSave);
    assert_eq!(t.app.form.as_ref().unwrap().note, Some(Err("Give the connection a name".into())));

    t.form(C::FormName("mem".into()));
    t.form(C::FormSaveConnect);
    assert!(t.app.form.is_none());
    assert!(t.app.session("mem").is_some(), "{}", t.app.status);
    assert_eq!(Saving::store(&t.dir).list().unwrap()[0].options["path"], ":memory:");
}

#[test]
fn a_renamed_connection_keeps_its_folder() {
    let mut t = Saving::new("rename");
    t.send(Msg::Sidebar(SidebarMsg::NewFolder(String::new())));
    t.send(Msg::Sidebar(SidebarMsg::FolderName("work".into())));
    t.send(Msg::Sidebar(SidebarMsg::FolderOk));
    t.form(C::NewConnIn("work".into()));
    t.form(C::PickDriver("sqlite".into()));
    t.form(C::FormName("a".into()));
    t.form(C::FormSave);
    t.send(Msg::Sessions(SessionsMsg::DisconnectNow("a".into())));

    t.form(C::EditConn("a".into()));
    t.form(C::FormName("b".into()));
    t.form(C::FormSave);
    let store = Saving::store(&t.dir);
    let names: Vec<String> = store.list().unwrap().into_iter().map(|c| c.name).collect();
    assert_eq!(names, ["b"]);
    assert_eq!(store.layout().unwrap().folder_of("b"), "work");

    t.form(C::DeleteConn("b".into()));
    assert!(store.list().unwrap().is_empty());
}

#[test]
fn every_tab_of_a_server_connection_draws() {
    let mut t = Saving::new("tabs");
    t.form(C::NewConn);
    t.form(C::PickDriver("postgres".into()));
    assert!(t.app.form.as_ref().is_some_and(|f| f.step == Step::Driver));
    t.form(C::ConfirmDriver);
    t.form(C::FormField("host".into(), "db.example".into()));
    // Another way to the same database keeps what was typed.
    t.form(C::SetVariant("jdbc:postgresql".into()));
    let f = t.app.form.as_ref().unwrap();
    assert_eq!((f.driver.as_str(), f.values["host"].as_str()), ("jdbc", "db.example"));
    t.form(C::FormSsh(true));
    for tab in [FormTab::Ssh, FormTab::Tls, FormTab::Advanced, FormTab::General] {
        t.form(C::FormTab(tab));
    }
    t.form(C::FormBack);
    assert!(t.app.form.as_ref().is_some_and(|f| f.step == Step::Driver));
    t.form(C::FormCancel);
    assert!(t.app.form.is_none());
}

#[test]
fn the_drivers_page_draws_with_every_filter() {
    let mut t = Saving::new("drivers");
    t.send(Msg::Drivers(DriversMsg::Show));
    for f in [DrvFilter::Installed, DrvFilter::Updates, DrvFilter::All] {
        t.send(Msg::Drivers(DriversMsg::Filter(f)));
    }
    t.send(Msg::Drivers(DriversMsg::Search("nothing is called this".into())));
    t.send(Msg::Drivers(DriversMsg::CatalogLoaded(Err("no network".into()))));
    t.send(Msg::Drivers(DriversMsg::Close));
    assert!(!t.app.drivers.open);
}

#[test]
fn settings_are_saved_as_they_change() {
    let mut t = Saving::new("settings");
    t.send(Msg::Settings(SettingsMsg::Show));
    t.send(Msg::Settings(SettingsMsg::SetMode(ThemeMode::Light)));
    t.send(Msg::Settings(SettingsMsg::SetScale(1.3)));
    let ui = Saving::store(&t.dir).ui_settings();
    assert_eq!((ui.dark, ui.mode.as_str(), ui.scale), (false, "light", 1.3));
    t.send(Msg::Settings(SettingsMsg::Close));
    assert!(!t.app.settings.open);
}

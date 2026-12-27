//! Small things that were wrong in the full click-through (DTX-136).

use super::dialogs::Saving;
use super::{Window, browsing, rows, send};
use crate::app::{App, Msg};
use crate::connections::{ConnectionsMsg as C, Step};
use crate::drivers::DriversMsg;
use crate::editor::EditorMsg;
use crate::er::ErMsg;
use crate::menu::{MenuMsg, Target};
use crate::results::ResultsMsg;
use crate::results::edits::EditsMsg;
use crate::results::transfer::TransferMsg;
use crate::sidebar::SidebarMsg;
use crate::tabs::TabsMsg;
use crate::window::WindowMsg;
use datrix_application::commands::import_csv;
use iced::keyboard::{self, key::Named};
use std::sync::Arc;

fn edit(app: &mut App, r: usize, c: usize, text: &str) {
    send(app, Msg::Results(ResultsMsg::SelectCell(r, c)));
    send(app, Msg::Edits(EditsMsg::StartEdit));
    send(app, Msg::Edits(EditsMsg::EditText(text.into())));
    send(app, Msg::Edits(EditsMsg::SaveEdits));
}

#[test]
fn an_edited_row_stays_where_it_is_without_a_single_key() {
    let mut app = browsing(&["CREATE TABLE t(a INT, b INT, PRIMARY KEY(a, b)) WITHOUT ROWID", "INSERT INTO t VALUES (1, 1), (2, 2), (3, 3)"], "t");
    edit(&mut app, 0, 0, "9");
    assert_eq!(rows(&app), ["9", "2", "3"]);
    assert!(app.active_tab().pending.is_empty() && app.status.contains("1 row changed"), "{}", app.status);
    // The next edit finds the row by its new key.
    edit(&mut app, 0, 1, "7");
    assert!(app.active_tab().pending.is_empty(), "{}", app.status);
    send(&mut app, Msg::Results(ResultsMsg::OpenTable("m".into(), "t".into())));
    assert_eq!(rows(&app), ["2", "3", "9"]);
}

#[test]
fn what_a_write_did_is_still_there_after_the_rows_are_read_again() {
    let mut app = browsing(&["CREATE TABLE t(id INTEGER PRIMARY KEY, a TEXT)", "INSERT INTO t VALUES (1, 'x')"], "t");
    edit(&mut app, 0, 1, "y");
    assert!(app.status.contains("1 row changed"), "{}", app.status);
    let parsed = import_csv::parse_for_table("id,a\n2,b\n3,c\n", &["id".into(), "a".into()]).unwrap();
    let id = app.active;
    send(&mut app, Msg::Transfer(TransferMsg::ImportParsed(id, Ok(Some(Arc::new(parsed))))));
    send(&mut app, Msg::Transfer(TransferMsg::DoImport));
    assert_eq!(rows(&app).len(), 3);
    assert!(app.status.contains("Imported 2 rows"), "{}", app.status);
    send(&mut app, Msg::Editor(EditorMsg::FetchMore));
    edit(&mut app, 0, 1, "z");
    assert!(!app.status.contains("Imported"), "{}", app.status);
}

#[test]
fn the_status_bar_belongs_to_the_tab_on_screen() {
    let mut app = browsing(&["CREATE TABLE t(a INT)", "INSERT INTO t VALUES (1), (2)"], "t");
    let table = app.active;
    app.add_tab("q".into(), "SELECT 1", Some("m".into()));
    let query = app.active;
    send(&mut app, Msg::Editor(EditorMsg::Run));
    assert!(app.status.starts_with("1 row"), "{}", app.status);
    send(&mut app, Msg::Tabs(TabsMsg::SelectTab(table)));
    assert!(app.status.starts_with("2 row"), "{}", app.status);
    send(&mut app, Msg::Tabs(TabsMsg::SelectTab(query)));
    assert!(app.status.starts_with("1 row"), "{}", app.status);
}

#[test]
fn escape_disarms_delete() {
    let mut app = browsing(&["CREATE TABLE t(a INTEGER PRIMARY KEY)", "INSERT INTO t VALUES (1)"], "t");
    send(&mut app, Msg::Results(ResultsMsg::SelectCell(0, 0)));
    send(&mut app, Msg::Edits(EditsMsg::DeleteRow));
    send(&mut app, Msg::Window(WindowMsg::Escape));
    send(&mut app, Msg::Edits(EditsMsg::DeleteRow));
    assert_eq!(rows(&app), ["1"]);
}

#[test]
fn the_editor_keeps_the_focus() {
    let mut app = browsing(&["CREATE TABLE t(a INT)"], "t");
    app.add_tab("q".into(), "SELECT 1", Some("m".into()));
    let mut w = Window::open();
    let ops = send(&mut app, Msg::Tabs(TabsMsg::NewTab));
    w.frames(&mut app, 0.0, ops);
    assert!(app.editor.caret.is_some());
    let key = keyboard::Key::Named(Named::Escape);
    let escape = keyboard::Event::KeyPressed {
        key: key.clone(),
        modified_key: key,
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Escape),
        location: keyboard::Location::Standard,
        modifiers: Default::default(),
        text: None,
        repeat: false,
    };
    w.run(&mut app, vec![iced::Event::Keyboard(escape)], vec![]);
    assert!(app.editor.caret.is_some(), "after Escape");
    // A press outside takes it away; letting go of a divider gives it back.
    for start in [Msg::Editor(EditorMsg::SplitStart), Msg::Sidebar(SidebarMsg::SideStart)] {
        send(&mut app, start);
        w.mouse = iced::Point::new(700.0, 600.0);
        let press = iced::mouse::Event::ButtonPressed(iced::mouse::Button::Left);
        w.run(&mut app, vec![iced::Event::Mouse(press)], vec![]);
        assert!(app.editor.caret.is_none());
        let ops = send(&mut app, Msg::Window(WindowMsg::GlobalUp));
        w.run(&mut app, vec![], ops);
        assert!(app.editor.caret.is_some(), "after dragging a divider");
    }
}

#[test]
fn the_drivers_page_does_not_close_the_diagram() {
    let mut app = browsing(&["CREATE TABLE t(a INT)"], "t");
    send(&mut app, Msg::Er(ErMsg::Show("m".into())));
    send(&mut app, Msg::Drivers(DriversMsg::Show));
    assert!(app.drivers.open);
    send(&mut app, Msg::Tabs(TabsMsg::CloseActive));
    assert!(!app.drivers.open && app.er.is_some(), "Ctrl+W closes the page on top");
    send(&mut app, Msg::Tabs(TabsMsg::CloseActive));
    assert!(app.er.is_none() && !app.home);
}

#[test]
fn the_wizard_waits_for_a_choice() {
    let mut t = Saving::new("wizard");
    let step = |t: &Saving| t.app.form.as_ref().unwrap().step;
    t.form(C::NewConn);
    t.form(C::ContinueDriver);
    assert!(step(&t) == Step::Pick, "nothing is picked");
    t.form(C::SelectDriver("postgres".into()));
    t.send(Msg::Window(WindowMsg::EnterKey));
    assert!(step(&t) == Step::Driver, "Enter continues");
    t.form(C::FormBack);
    t.form(C::PickDriver("redis".into()));
    assert!(step(&t) == Step::Fields, "there is only one way to reach Redis");
    t.form(C::FormField("port".into(), "63x79".into()));
    t.form(C::FormField("host".into(), "h0st".into()));
    let f = t.app.form.as_mut().unwrap();
    assert_eq!((f.values["port"].as_str(), f.values["host"].as_str()), ("6379", "h0st"));
    f.note = Some(Err("old".into()));
    t.form(C::FormName("n".into()));
    assert!(t.app.form.as_ref().unwrap().note.is_none(), "the old error goes");
    t.form(C::FormBack);
    assert!(step(&t) == Step::Pick);
}

#[test]
fn a_connection_is_duplicated_and_moved_from_its_menu() {
    let mut t = Saving::new("duplicate");
    t.form(C::NewConn);
    t.form(C::PickDriver("sqlite".into()));
    t.form(C::FormField("path".into(), "/tmp/x.db".into()));
    t.form(C::FormName("a".into()));
    t.form(C::FormSave);
    for name in ["a copy", "a copy 2"] {
        t.form(C::DuplicateConn("a".into()));
        assert_eq!(t.app.form.as_ref().unwrap().name, name);
        t.form(C::FormSave);
    }
    t.send(Msg::Sidebar(SidebarMsg::NewFolder(String::new())));
    t.send(Msg::Sidebar(SidebarMsg::FolderName("work".into())));
    t.send(Msg::Sidebar(SidebarMsg::FolderOk));
    t.send(Msg::Menu(MenuMsg::Open(Target::Conn("a copy".into()))));
    t.send(Msg::Sidebar(SidebarMsg::MoveConn("a copy".into(), "work".into())));
    let store = Saving::store(&t.dir);
    let saved = store.list().unwrap();
    assert_eq!(saved.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["a", "a copy", "a copy 2"]);
    assert!(saved.iter().all(|c| c.options["path"] == "/tmp/x.db"));
    assert_eq!((store.layout().unwrap().folder_of("a copy"), store.layout().unwrap().folder_of("a")), ("work", ""));
    // Folders start folded: a move into a nested one unfolds it and the folders around it.
    t.app.sidebar.layout.add("work", "prod").unwrap();
    t.app.sidebar.collapsed = ["work".to_string(), "work/prod".to_string()].into();
    t.send(Msg::Sidebar(SidebarMsg::MoveConn("a copy 2".into(), "work/prod".into())));
    assert!(t.app.sidebar.collapsed.is_empty());
}

#[test]
fn a_connection_name_is_unique_only_within_its_folder() {
    let mut t = Saving::new("same-name");
    let add = |t: &mut Saving, folder: &str, name: &str, path: &str| {
        t.form(C::NewConnIn(folder.into()));
        t.form(C::PickDriver("sqlite".into()));
        t.form(C::FormField("path".into(), path.into()));
        t.form(C::FormName(name.into()));
        t.form(C::FormSave);
    };
    let refused = |t: &mut Saving| {
        let note = t.app.form.as_ref().and_then(|f| f.note.clone());
        assert_eq!(note, Some(Err("A connection with that name already exists in this folder".into())));
        t.form(C::FormCancel);
    };
    for f in ["eu", "us"] {
        t.app.sidebar.layout.add("", f).unwrap();
    }
    add(&mut t, "", "prod", "/tmp/top.db");
    add(&mut t, "eu", "prod", "/tmp/eu.db");
    assert!(t.app.form.is_none());
    add(&mut t, "eu", "prod", "/tmp/again.db");
    refused(&mut t);

    // Both are there, each with its own settings, also after a restart.
    let app = App::with_store(Ok(Saving::store(&t.dir)));
    let got: Vec<_> = app.saved.iter().map(|c| (app.sidebar.layout.label_of(&c.name), app.conn_title(&c.name), c.options["path"].as_str())).collect();
    assert_eq!(got, [("prod", "prod".to_string(), "/tmp/top.db"), ("prod", "eu/prod".to_string(), "/tmp/eu.db")]);
    let eu = app.saved[1].name.clone();
    assert_eq!(app.conn_title(&format!("{eu} / db")), "eu/prod / db");

    // Editing shows the plain name and keeps the identity; no way of moving may make two of a name in one folder.
    t.form(C::EditConn(eu.clone()));
    assert_eq!(t.app.form.as_ref().unwrap().name, "prod");
    t.form(C::FormField("path".into(), "/tmp/eu2.db".into()));
    t.form(C::FormSave);
    assert_eq!((t.app.saved.len(), t.app.saved[1].name.as_str(), t.app.saved[1].options["path"].as_str()), (2, eu.as_str(), "/tmp/eu2.db"));
    t.form(C::EditConn(eu.clone()));
    t.form(C::FormFolder(crate::connections::FolderOpt(String::new())));
    t.form(C::FormSave);
    refused(&mut t);
    t.send(Msg::Sidebar(SidebarMsg::MoveConn(eu.clone(), String::new())));
    assert_eq!(t.app.sidebar.layout.folder_of(&eu), "eu");
    t.send(Msg::Sidebar(SidebarMsg::DeleteFolder("eu".into())));
    assert_eq!(t.app.sidebar.layout.folder_of(&eu), "eu", "its connection would land beside the other 'prod'");
    t.send(Msg::Sidebar(SidebarMsg::MoveConn(eu.clone(), "us".into())));
    assert_eq!(t.app.sidebar.layout.folder_of(&eu), "us");

    // A new name replaces the old one, and deleting one leaves the other.
    t.form(C::EditConn(eu));
    t.form(C::FormName("live".into()));
    t.form(C::FormSave);
    t.form(C::DeleteConn("prod".into()));
    let left: Vec<_> = t.app.saved.iter().map(|c| (t.app.conn_title(&c.name), t.app.sidebar.layout.folder_of(&c.name))).collect();
    assert_eq!(left, [("live".to_string(), "us")]);
    assert!(t.app.sidebar.layout.labels.is_empty());
}

#[test]
fn a_new_connection_takes_no_name_that_is_still_in_use() {
    let add = |t: &mut Saving, name: &str| {
        t.form(C::NewConn);
        t.form(C::PickDriver("sqlite".into()));
        t.form(C::FormField("path".into(), "/tmp/new.db".into()));
        t.form(C::FormName(name.into()));
        t.form(C::FormSave);
        assert!(t.app.form.is_none(), "{name}");
        t.app.saved.iter().find(|c| t.app.sidebar.layout.label_of(&c.name) == name && c.options["path"] == "/tmp/new.db").unwrap().name.clone()
    };
    let mut t = Saving::new("name-in-use");
    // Saved by another window, which this one has not read yet.
    let other = datrix_core::ConnectionConfig { name: "window".into(), driver: "sqlite".into(), options: [("path".to_string(), "/tmp/other.db".to_string())].into() };
    Saving::store(&t.dir).save(&other, &[]).unwrap();
    assert_eq!(add(&mut t, "window"), "window (2)");
    assert_eq!(t.app.saved.iter().find(|c| c.name == "window").unwrap().options["path"], "/tmp/other.db");
    // Deleted while it was being opened.
    t.app.connecting.insert("slow / db".into());
    assert_eq!(add(&mut t, "slow"), "slow (2)");
    // Deleted, with statements in the history.
    let e = datrix_store::HistoryEntry { at: 0, conn: "old".into(), sql: "SELECT 1".into(), ms: 1, rows: None, error: None };
    t.app.store.as_ref().unwrap().add_history(&e).unwrap();
    assert_eq!(add(&mut t, "old"), "old (2)");
    assert_eq!((t.app.conn_title("old (2)"), t.app.conn_title("old")), ("old".into(), "old (no longer saved)".into()));
    assert_eq!(add(&mut t, "free"), "free");
}

#[test]
fn only_a_new_name_clash_keeps_a_folder() {
    let mut t = Saving::new("folder-clash");
    let l = &mut t.app.sidebar.layout;
    for f in ["x", "y", "z"] {
        l.add("", f).unwrap();
    }
    // Two of a name in "x" already, as another window can leave them; "z" would bring a second "b" to the top.
    for (name, label, folder) in [("a", "a", "x"), ("a (2)", "a", "x"), ("b", "b", ""), ("b (2)", "b", "z"), ("c", "c", "y")] {
        l.place(name, folder);
        l.set_label(name, label);
        t.app.saved.push(datrix_core::ConnectionConfig { name: name.into(), driver: "sqlite".into(), options: Default::default() });
    }
    for f in ["x", "y", "z"] {
        t.send(Msg::Sidebar(SidebarMsg::DeleteFolder(f.into())));
    }
    assert_eq!(t.app.sidebar.layout.folders.iter().collect::<Vec<_>>(), ["z"]);
    assert!(t.app.status.contains("two connections named 'b'"), "{}", t.app.status);
}

#[test]
fn messages_show_the_name_and_not_the_key() {
    let mut app = browsing(&["CREATE TABLE t(a INT)"], "t");
    app.sidebar.layout.set_label("m", "shown");
    let options = [(datrix_core::OPT_ENVIRONMENT.to_string(), "prod".to_string())].into();
    app.saved.push(datrix_core::ConnectionConfig { name: "m".into(), driver: "sqlite".into(), options });
    app.add_tab("q".into(), "DELETE FROM t", Some("m".into()));
    send(&mut app, Msg::Editor(EditorMsg::Run));
    assert!(app.confirm.as_ref().unwrap().text.contains("'shown' is a production connection"));
    assert!(app.not_connected(Some("m")).starts_with("Not connected to shown."));
}

#[test]
fn the_sidebar_width_is_remembered() {
    let mut t = Saving::new("width");
    t.send(Msg::Sidebar(SidebarMsg::SideStart));
    t.app.sidebar.width = 333.0;
    t.send(Msg::Window(WindowMsg::GlobalUp));
    assert_eq!(App::with_store(Ok(Saving::store(&t.dir))).sidebar.width, 333.0);
}

#[test]
fn the_diagram_is_dragged_and_zoomed() {
    use iced::mouse::{Button, Event as M, ScrollDelta};
    use iced::{Event, Point, Vector};
    let mut app = browsing(&["CREATE TABLE t(a INTEGER PRIMARY KEY)"], "t");
    let table = datrix_core::TableInfo { name: "t".into(), is_view: false };
    app.sessions[0].tables = vec![table];
    send(&mut app, Msg::Er(ErMsg::Show("m".into())));
    let camera = |app: &App| app.er.as_ref().unwrap().camera;
    let mut w = Window::open();
    w.mouse = Point::new(700.0, 400.0);
    w.run(&mut app, vec![Event::Mouse(M::CursorMoved { position: w.mouse })], vec![]);
    assert_eq!(camera(&app), None, "only passing over it");
    w.run(&mut app, vec![Event::Mouse(M::WheelScrolled { delta: ScrollDelta::Lines { x: 0.0, y: 1.0 } })], vec![]);
    let near = camera(&app).unwrap();
    assert!((near.zoom - 1.2).abs() < 0.001, "one step: {}", near.zoom);
    w.run(&mut app, vec![Event::Mouse(M::ButtonPressed(Button::Left))], vec![]);
    w.mouse -= Vector::new(30.0, 0.0);
    // Two moves in one frame.
    w.run(&mut app, vec![Event::Mouse(M::CursorMoved { position: w.mouse + Vector::new(20.0, 0.0) }), Event::Mouse(M::CursorMoved { position: w.mouse })], vec![]);
    let moved = camera(&app).unwrap();
    assert!((moved.center.x - near.center.x - 30.0 / near.zoom).abs() < 0.01);
    w.run(&mut app, vec![Event::Mouse(M::ButtonReleased(Button::Left))], vec![]);
    w.mouse -= Vector::new(30.0, 0.0);
    w.run(&mut app, vec![Event::Mouse(M::CursorMoved { position: w.mouse })], vec![]);
    assert_eq!(camera(&app), Some(moved), "let go");
}

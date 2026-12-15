//! SQL suggestions, typed and picked like a user does.

use super::{Window, browsing, send};
use crate::app::{App, Msg};
use crate::editor::EditorMsg;
use crate::sessions::{RETRY, SessionsMsg, with_conn};
use crate::tabs::TabsMsg;
use iced::keyboard::key::Named;
use iced::{Point, Size, keyboard};
use std::time::Instant;

/// A query tab on a small shop database, its editor focused, with everything typed by key events.
struct Typist {
    app: App,
    w: Window,
}

impl Typist {
    fn new() -> Self {
        let mut app = browsing(
            &[
                "CREATE TABLE users(id INTEGER PRIMARY KEY, name TEXT, email TEXT)",
                "CREATE TABLE orders(id INTEGER PRIMARY KEY, user_id INTEGER REFERENCES users(id), total NUMERIC)",
                "CREATE TABLE order_items(order_id INTEGER REFERENCES orders(id), qty INTEGER)",
            ],
            "users",
        );
        let tables = with_conn(&app.sessions[0].conn.clone(), |c| c.tables()).unwrap();
        let s = &mut app.sessions[0];
        (s.tables, s.fks) = (tables, None);
        s.cols.clear();
        app.window.size = Size::new(1180.0, 720.0);
        app.wanted = Some("m".into());
        let mut t = Typist { app, w: Window::open() };
        let ops = send(&mut t.app, Msg::Tabs(TabsMsg::NewTab));
        t.w.run(&mut t.app, vec![], ops);
        t
    }
    fn key(&mut self, key: keyboard::Key, text: Option<&str>, modifiers: keyboard::Modifiers) {
        let e = iced::Event::Keyboard(keyboard::Event::KeyPressed {
            modified_key: key.clone(),
            key,
            physical_key: keyboard::key::Physical::Unidentified(keyboard::key::NativeCode::Unidentified),
            location: keyboard::Location::Standard,
            modifiers,
            text: text.map(Into::into),
            repeat: false,
        });
        self.w.run(&mut self.app, vec![e], vec![]);
    }
    fn named(&mut self, k: Named) {
        self.key(keyboard::Key::Named(k), None, Default::default());
    }
    fn types(&mut self, s: &str) {
        for c in s.chars() {
            let c = c.to_string();
            self.key(if c == " " { keyboard::Key::Named(Named::Space) } else { keyboard::Key::Character(c.as_str().into()) }, Some(&c), Default::default());
        }
    }
    fn click(&mut self, at: Point) {
        use iced::mouse::{Button::Left, Event::*};
        self.w.mouse = at;
        for e in [CursorMoved { position: at }, ButtonPressed(Left), ButtonReleased(Left)] {
            self.w.run(&mut self.app, vec![iced::Event::Mouse(e)], vec![]);
        }
    }
    fn sql(&self) -> String {
        self.app.active_tab().editor.text().trim_end().to_string()
    }
}

#[test]
fn suggestions_are_accepted_with_the_keyboard() {
    let mut t = Typist::new();
    t.types("sel");
    assert!(t.app.hints_open() && t.app.hints_layer().is_some(), "the list is drawn at the caret");
    t.named(Named::Tab);
    assert_eq!(t.sql(), "select");
    assert!(!t.app.hints_open());
    t.types(" * from us");
    t.named(Named::Enter);
    assert_eq!(t.sql(), "select * from users");
    // Enter leaves a new alias alone and starts a line; the columns were read in the background.
    t.types(" u");
    t.named(Named::Enter);
    t.types("where u.em");
    t.named(Named::Tab);
    assert_eq!(t.sql(), "select * from users u\nwhere u.email");
    assert!(t.app.sessions[0].cols.contains_key(&"users".into()));
    // Without a list Tab indents.
    t.types(" = 'us");
    assert!(!t.app.hints_open(), "nothing inside a string");
    t.types("'");
    t.named(Named::Enter);
    t.named(Named::Tab);
    assert!(t.sql().starts_with("select * from users u\nwhere u.email = 'us'"));
    assert!(t.app.active_tab().editor.text().contains("\n    "), "{:?}", t.app.active_tab().editor.text());
}

#[test]
fn suggestions_are_accepted_with_the_mouse() {
    let mut t = Typist::new();
    t.types("select * from ");
    let caret = t.app.editor.caret.expect("the editor has the focus");
    t.click(Point::new(caret.x + 60.0, caret.y + 20.0 + 6.0 + 24.0 * 2.5)); // third row
    assert_eq!(t.sql(), "select * from users");
    t.types(" wh");
    assert!(t.app.hints_open(), "the editor kept the focus");
    t.click(Point::new(700.0, 500.0));
    assert!(!t.app.hints_open(), "a click elsewhere closes the list");
}

#[test]
fn the_list_is_walked_and_closed_with_keys() {
    let mut t = Typist::new();
    t.types("select * from orders o join ");
    assert!(t.app.hints_open(), "a list of tables needs no letter");
    assert!(t.app.sessions[0].fks.is_some(), "foreign keys are read when a JOIN is typed");
    t.named(Named::ArrowDown);
    t.named(Named::ArrowDown);
    t.named(Named::ArrowUp);
    t.named(Named::Enter);
    assert_eq!(t.sql(), "select * from orders o join order_items oi on oi.order_id = o.id");
    t.types(" wh");
    t.named(Named::Escape);
    assert!(!t.app.hints_open());
    t.types("ere ");
    t.named(Named::Escape);
    // The editor still has the focus, and Ctrl+Space brings the list back.
    t.key(keyboard::Key::Named(Named::Space), None, keyboard::Modifiers::CTRL);
    assert!(t.app.hints_open() && t.app.hints_layer().is_some());
    t.named(Named::ArrowLeft);
    assert!(!t.app.hints_open(), "moving away closes it");
    // Accepting in the middle of a word replaces all of it.
    let mut t = Typist::new();
    t.types("é users");
    t.named(Named::Escape);
    t.named(Named::ArrowLeft);
    t.named(Named::ArrowLeft);
    t.key(keyboard::Key::Named(Named::Space), None, keyboard::Modifiers::CTRL);
    assert!(!t.sql().contains("usersrs"));
}

#[test]
fn suggestions_survive_failed_reads_and_schema_changes() {
    let mut t = Typist::new();
    // A failed read is tried again, but not at every letter.
    t.types("select * from orders o join ");
    let failed = |t: &Typist| t.app.sessions[0].cols_asked.get(&"users".into()).copied().flatten();
    t.app.sessions[0].cols.clear();
    let _ = t.app.update(Msg::Editor(EditorMsg::HintCols("m".into(), "users".into(), Err("aborted".into()))));
    let _ = t.app.update(Msg::Sessions(SessionsMsg::FksLoaded("m".into(), Err("aborted".into()))));
    assert!(failed(&t).is_some() && t.app.sessions[0].fks.is_none());
    t.types("users u on u.");
    assert!(failed(&t).is_some() && t.app.sessions[0].fks.is_none(), "too soon");
    let past = Instant::now().checked_sub(RETRY);
    t.app.sessions[0].cols_asked.insert("users".into(), past);
    t.app.sessions[0].fks_failed = past;
    t.types("i");
    assert!(t.app.sessions[0].cols.contains_key(&"users".into()));

    // Down to the first row is a choice that late answers leave alone.
    let mut t = Typist::new();
    t.types("select * from orders o join ");
    t.named(Named::ArrowDown);
    let _ = t.app.update(Msg::Editor(EditorMsg::HintCols("m".into(), "users".into(), Ok(vec![]))));
    t.named(Named::Enter);
    assert_ne!(t.sql(), "select * from orders o join");
    assert!(!t.app.active_tab().editor.text().trim_end().ends_with("join"));

    // A refresh forgets the foreign keys.
    assert!(t.app.sessions[0].fks.as_ref().is_some_and(|f| !f.is_empty()));
    let tables = t.app.sessions[0].tables.clone();
    let _ = t.app.update(Msg::Sessions(SessionsMsg::Refreshed("m".into(), Ok((tables, vec![], None)))));
    assert!(t.app.sessions[0].fks.as_ref().is_none_or(|f| f.is_empty()));
}

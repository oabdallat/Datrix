//! Editing the SQL text: undo, redo and the right-click menu.

use super::{Window, browsing, send};
use crate::app::{App, Msg};
use crate::editor::EditorMsg;
use crate::menu::{MenuMsg, Target};
use iced::widget::text_editor::{Action, Edit, Motion};
use iced::{Event, Point, keyboard, mouse};

fn editor(sql: &str) -> App {
    let mut app = browsing(&["CREATE TABLE t(a INT)"], "t");
    app.add_tab("q".into(), sql, Some("m".into()));
    app
}

fn act(app: &mut App, a: Action) {
    send(app, Msg::Editor(EditorMsg::Edit(a)));
}

fn type_in(app: &mut App, s: &str) {
    s.chars().for_each(|c| act(app, Action::Edit(Edit::Insert(c))));
}

fn text(app: &App) -> String {
    app.active_tab().editor.text()
}

#[test]
fn undo_goes_back_word_by_word_and_redo_forward() {
    let mut app = editor("");
    type_in(&mut app, "ab cd");
    act(&mut app, Action::Edit(Edit::Backspace));
    let mut seen = vec![];
    for m in [EditorMsg::Undo, EditorMsg::Undo, EditorMsg::Undo, EditorMsg::Undo, EditorMsg::Redo, EditorMsg::Redo] {
        send(&mut app, Msg::Editor(m));
        seen.push(text(&app));
    }
    assert_eq!(seen, ["ab cd", "ab", "", "", "ab", "ab cd"]);
    // The caret is back too, and typing drops what could be redone.
    type_in(&mut app, "e");
    send(&mut app, Msg::Editor(EditorMsg::Redo));
    assert_eq!(text(&app), "ab cde");
    // An edit that changes nothing is no step.
    act(&mut app, Action::Edit(Edit::Delete));
    send(&mut app, Msg::Editor(EditorMsg::Undo));
    assert_eq!(text(&app), "ab cd");
}

#[test]
fn cut_and_paste_can_be_undone() {
    let mut app = editor("SELECT 1");
    send(&mut app, Msg::Editor(EditorMsg::Cut));
    assert_eq!(text(&app), "SELECT 1", "nothing is selected");
    act(&mut app, Action::SelectAll);
    send(&mut app, Msg::Editor(EditorMsg::Cut));
    assert_eq!(text(&app), "");
    send(&mut app, Msg::Editor(EditorMsg::PasteText(Some("SELECT 2".into()))));
    assert_eq!(text(&app), "SELECT 2");
    send(&mut app, Msg::Editor(EditorMsg::Undo));
    send(&mut app, Msg::Editor(EditorMsg::Undo));
    assert_eq!(text(&app), "SELECT 1");
}

fn press(w: &mut Window, app: &mut App, key: keyboard::Key, code: keyboard::key::Code, modifiers: keyboard::Modifiers) {
    let e = keyboard::Event::KeyPressed { key: key.clone(), modified_key: key, physical_key: keyboard::key::Physical::Code(code), location: keyboard::Location::Standard, modifiers, text: None, repeat: false };
    w.run(app, vec![Event::Keyboard(e)], vec![]);
}

#[test]
fn ctrl_deletes_a_word() {
    use keyboard::key::{Code, Named};
    let mut app = editor("");
    let mut w = Window::open();
    let ops = send(&mut app, Msg::Tabs(crate::tabs::TabsMsg::NewTab));
    w.frames(&mut app, 0.0, ops);
    let jump = if cfg!(target_os = "macos") { keyboard::Modifiers::ALT } else { keyboard::Modifiers::CTRL };
    send(&mut app, Msg::Editor(EditorMsg::PasteText(Some("SELECT one FROM two".into()))));
    press(&mut w, &mut app, keyboard::Key::Named(Named::Backspace), Code::Backspace, jump);
    assert_eq!(text(&app), "SELECT one FROM ");
    send(&mut app, Msg::Editor(EditorMsg::Undo));
    assert_eq!((text(&app).as_str(), app.active_tab().editor.cursor().position.column), ("SELECT one FROM two", 19));
    act(&mut app, Action::Move(Motion::DocumentStart));
    press(&mut w, &mut app, keyboard::Key::Named(Named::Delete), Code::Delete, jump);
    assert!(text(&app).trim_start().starts_with("one"), "{}", text(&app));
    act(&mut app, Action::SelectAll);
    press(&mut w, &mut app, keyboard::Key::Named(Named::Backspace), Code::Backspace, jump);
    assert_eq!(text(&app), "", "a selection goes as a whole");
}

#[test]
fn the_keys_undo_and_redo() {
    let mut app = editor("");
    let mut w = Window::open();
    let ops = send(&mut app, Msg::Tabs(crate::tabs::TabsMsg::NewTab));
    w.frames(&mut app, 0.0, ops);
    type_in(&mut app, "abc");
    let mut press = |app: &mut App, c: &str, code, modifiers| {
        press(&mut w, app, keyboard::Key::Character(c.into()), code, modifiers);
        text(app)
    };
    use keyboard::{Modifiers as M, key::Code};
    assert_eq!(press(&mut app, "z", Code::KeyZ, M::COMMAND), "");
    assert_eq!(press(&mut app, "y", Code::KeyY, M::COMMAND), "abc");
    assert_eq!(press(&mut app, "\u{626}", Code::KeyZ, M::COMMAND), "", "on an Arabic layout");
    assert_eq!(press(&mut app, "z", Code::KeyZ, M::COMMAND | M::SHIFT), "abc");
}

#[test]
fn a_right_click_opens_the_editor_menu_and_keeps_the_selection() {
    let mut app = editor("SELECT 1\nSELECT 2");
    let mut w = Window::open();
    act(&mut app, Action::Move(Motion::DocumentEnd));
    w.frames(&mut app, 0.0, vec![]);
    let mut right = |app: &mut App| {
        w.mouse = Point::new(700.0, 130.0); // the pointer over the editor
        w.run(app, vec![Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)), Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Right))], vec![]);
        assert!(matches!(app.menu.as_ref().unwrap().target, Target::Editor));
        assert!(app.editor.caret.is_some(), "the editor has the focus");
    };
    right(&mut app);
    send(&mut app, Msg::Menu(MenuMsg::Pick(Box::new(Msg::Editor(EditorMsg::Edit(Action::SelectAll))))));
    right(&mut app);
    assert_eq!(app.active_tab().editor.selection().as_deref(), Some("SELECT 1\nSELECT 2"));
}

#[test]
fn undo_far_down_shows_the_place() {
    use crate::editor::view::EDITOR_LH;
    let mut app = editor(&"-- line\n".repeat(60));
    let mut w = Window::open();
    let at = Point::new(700.0, 200.0);
    w.mouse = at;
    w.run(&mut app, vec![Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)), Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))], vec![]);
    act(&mut app, Action::Move(Motion::DocumentEnd));
    type_in(&mut app, "x");
    act(&mut app, Action::Move(Motion::DocumentStart));
    w.frames(&mut app, 0.0, vec![]);
    assert_eq!(app.active_tab().top, 0.0);
    send(&mut app, Msg::Editor(EditorMsg::Undo));
    w.frames(&mut app, 0.0, vec![]);
    let end = 61.0 * EDITOR_LH - (app.editor.height - 16.0);
    assert!((app.active_tab().top - end).abs() < 1.0, "{} is not {end}", app.active_tab().top);
}

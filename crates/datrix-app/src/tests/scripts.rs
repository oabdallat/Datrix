//! Running what is in the editor: scripts, failures and questions before destructive statements.

use super::{browsing, rows, send};
use crate::app::{App, Msg};
use crate::editor::EditorMsg;
use crate::menu::MenuMsg;

/// A query tab with `sql` in its editor, on a database with one table `t` holding 1 and 2.
fn editor(sql: &str) -> App {
    let mut app = browsing(&["CREATE TABLE t(a INT)", "INSERT INTO t VALUES (1), (2)"], "t");
    app.add_tab("q".into(), sql, Some("m".into()));
    app
}

fn run_script(app: &mut App) {
    send(app, Msg::Editor(EditorMsg::RunScript));
}

#[test]
fn a_script_runs_every_statement() {
    let mut app = editor("INSERT INTO t VALUES (3); SELECT a FROM t ORDER BY a DESC");
    run_script(&mut app);
    assert_eq!(rows(&app), ["3", "2", "1"]);
    assert!(app.status.starts_with("Script finished \u{b7} 2 statements \u{b7} 3 row(s)"), "{}", app.status);
    assert!(app.active_tab().script.is_none() && !app.active_tab().running);
}

#[test]
fn a_script_stops_at_the_first_error() {
    let mut app = editor("INSERT INTO t VALUES (3); SELECT nope FROM t; INSERT INTO t VALUES (4)");
    run_script(&mut app);
    assert!(app.status.starts_with("Script stopped at statement 2 of 3:"), "{}", app.status);
    let t = app.active_tab();
    assert!(matches!(&t.result, Some(Err(e)) if e.contains("nope")));
    assert!(t.queue.is_empty() && t.script.is_none());
    let id = app.active;
    send(&mut app, Msg::Editor(EditorMsg::RunConfirmed(id, "SELECT a FROM t ORDER BY a".into())));
    assert_eq!(rows(&app), ["1", "2", "3"], "the statement after the error did not run");
}

#[test]
fn a_destructive_script_runs_only_after_yes() {
    let mut app = editor("SELECT a FROM t;\nFLUSHALL");
    run_script(&mut app);
    assert!(app.confirm.is_some());
    send(&mut app, Msg::Menu(MenuMsg::ConfirmNo));
    assert!(app.active_tab().result.is_none());
    run_script(&mut app);
    send(&mut app, Msg::Menu(MenuMsg::ConfirmYes));
    assert!(app.status.starts_with("Script stopped at statement 2 of 2:"), "{}", app.status); // SQLite has no FLUSHALL
}

#[test]
fn line_numbers_follow_the_text() {
    use super::Window;
    use crate::editor::view::EDITOR_LH;
    use iced::widget::text_editor::{Action, Motion};
    let text = (1..=60).map(|n| format!("-- line {n}")).collect::<Vec<_>>().join("\n");
    let mut app = editor(&text);
    let mut w = Window::open();
    w.mouse = iced::Point::new(700.0, 200.0); // over the editor
    w.frames(&mut app, 0.0, vec![]);
    assert_eq!(app.active_tab().top, 0.0);
    w.frames(&mut app, 2.0, vec![]); // iced turns 4 lines per step
    assert_eq!(app.active_tab().top, 8.0 * EDITOR_LH, "without the focus");
    let ops = {
        use iced::mouse::{Button, Event::*};
        w.run(&mut app, vec![iced::Event::Mouse(ButtonPressed(Button::Left)), iced::Event::Mouse(ButtonReleased(Button::Left))], vec![]);
        vec![]
    };
    w.frames(&mut app, 1.0, ops);
    assert_eq!(app.active_tab().top, 12.0 * EDITOR_LH, "with it");
    // The end: the last line ends where the text area does.
    w.frames(&mut app, 100.0, vec![]);
    let end = 60.0 * EDITOR_LH - (app.editor.height - 16.0);
    assert!((app.active_tab().top - end).abs() < 1.0, "{} is not {end}", app.active_tab().top);
    send(&mut app, Msg::Editor(EditorMsg::Edit(Action::Move(Motion::DocumentStart))));
    w.frames(&mut app, 0.0, vec![]);
    assert_eq!(app.active_tab().top, 0.0);
    send(&mut app, Msg::Editor(EditorMsg::Edit(Action::Move(Motion::DocumentEnd))));
    w.frames(&mut app, 0.0, vec![]);
    assert!((app.active_tab().top - end).abs() < 1.0);
}

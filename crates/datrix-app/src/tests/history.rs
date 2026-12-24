//! The query history: what is remembered, and getting it back.

use super::{Window, browsing, send};
use crate::app::{App, Msg};
use crate::editor::EditorMsg;
use crate::editor::stream::StreamEvent;
use crate::history::HistoryMsg;
use crate::menu::MenuMsg;
use crate::objects::ObjectsMsg;
use crate::results::{ResTab, ResultsMsg};
use crate::sessions::SessionsMsg;
use crate::settings::SettingsMsg;
use crate::tabs::TabsMsg;
use datrix_store::{HistoryEntry, OsKeyring, Store};
use iced::widget::text_editor::{Action, Edit, Motion};
use std::path::PathBuf;
use std::sync::Arc;

/// An app whose store is a folder of its own, removed at the end.
pub(super) struct Kept {
    pub(super) app: App,
    dir: PathBuf,
}

impl Drop for Kept {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Kept {
    /// A query tab with `sql` on a database with one table `t` holding 1 and 2.
    pub(super) fn new(name: &str, sql: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("datrix-app-history-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut app = browsing(&["CREATE TABLE t(a INT)", "INSERT INTO t VALUES (1), (2)"], "t");
        app.store = Some(Store::new(dir.join("connections.json"), OsKeyring));
        app.add_tab("q".into(), sql, Some("m".into()));
        Self { app, dir }
    }

    pub(super) fn history(&self) -> Vec<HistoryEntry> {
        self.app.store.as_ref().unwrap().history().unwrap()
    }

    /// Two entries, "SELECT 1" on another connection being the older one, with the panel open.
    fn two(name: &str) -> Self {
        let mut k = Self::new(name, "");
        for (conn, sql) in [("prod", "SELECT 1"), ("m", "SELECT a FROM t")] {
            k.app.store.as_ref().unwrap().add_history(&HistoryEntry { at: 0, conn: conn.into(), sql: sql.into(), ms: 1, rows: Some(1), error: None }).unwrap();
        }
        send(&mut k.app, Msg::Results(ResultsMsg::ResTab(ResTab::History)));
        k
    }

    fn text(&self) -> String {
        self.app.active_tab().editor.text().trim_end().to_string()
    }
}

fn click(app: &mut App, i: usize) {
    send(app, Msg::History(HistoryMsg::Click(i)));
}

#[test]
fn every_statement_run_is_kept_with_how_it_went() {
    let mut k = Kept::new("kept", "SELECT a FROM t; INSERT INTO t VALUES (3); SELECT nope FROM t; SELECT 4");
    send(&mut k.app, Msg::Editor(EditorMsg::RunScript));
    let all = k.history();
    let got: Vec<_> = all.iter().map(|e| (e.conn.as_str(), e.sql.trim(), e.rows, e.error.is_some())).collect();
    assert_eq!(got, [("m", "SELECT nope FROM t", None, true), ("m", "INSERT INTO t VALUES (3)", Some(1), false), ("m", "SELECT a FROM t", Some(2), false)]);
    assert!(all[0].error.as_ref().unwrap().contains("nope"));
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    assert!(now - all[0].at < 60_000, "{} at {now}", all[0].at);
}

#[test]
fn browsing_a_table_is_not_a_query_of_the_user() {
    let mut k = Kept::new("browse", "");
    send(&mut k.app, Msg::Results(ResultsMsg::OpenTable("m".into(), "t".into())));
    send(&mut k.app, Msg::Results(ResultsMsg::Refresh));
    assert_eq!(k.history(), []);
}

#[test]
fn nothing_is_kept_once_switched_off() {
    let mut k = Kept::new("off", "SELECT a FROM t");
    send(&mut k.app, Msg::Settings(SettingsMsg::KeepHistory(false)));
    send(&mut k.app, Msg::Editor(EditorMsg::Run));
    assert_eq!(k.history(), []);
    assert!(!k.app.store.as_ref().unwrap().ui_settings().history, "remembered for the next start");
}

#[test]
fn a_statement_still_running_when_its_tab_closes_is_kept() {
    let mut k = Kept::new("closed", "DELETE FROM t WHERE a = 1");
    let id = k.app.active;
    let running = k.app.update(Msg::Editor(EditorMsg::Run));
    send(&mut k.app, Msg::Tabs(TabsMsg::CloseTabNow(id)));
    super::finish(&mut k.app, running);
    let all = k.history();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].sql, "DELETE FROM t WHERE a = 1");
    assert!(all[0].error.as_ref().unwrap().contains("closed"), "{all:?}");
}

#[test]
fn the_open_panel_shows_a_new_run_first() {
    let mut k = Kept::two("live");
    let id = k.app.active;
    send(&mut k.app, Msg::Editor(EditorMsg::RunConfirmed(id, "SELECT 7".into())));
    let shown: Vec<_> = k.app.history.matching().map(|(_, e)| e.sql.as_str()).collect();
    assert_eq!(shown, ["SELECT 7", "SELECT a FROM t", "SELECT 1"]);
}

#[test]
fn run_shows_its_result_instead_of_the_history() {
    let mut k = Kept::new("outcome", "SELECT a FROM t");
    for run in [EditorMsg::Run, EditorMsg::RunScript] {
        send(&mut k.app, Msg::Results(ResultsMsg::ResTab(ResTab::History)));
        send(&mut k.app, Msg::Editor(run));
        assert!(k.app.results.tab == ResTab::Results);
    }
}

#[test]
fn filters_by_text_and_connection() {
    let mut k = Kept::two("filter");
    let shown = |app: &App| app.history.matching().map(|(_, e)| e.sql.clone()).collect::<Vec<_>>();
    send(&mut k.app, Msg::History(HistoryMsg::Find("FROM T".into())));
    assert_eq!(shown(&k.app), ["SELECT a FROM t"], "in any case");
    send(&mut k.app, Msg::History(HistoryMsg::Find(String::new())));
    send(&mut k.app, Msg::History(HistoryMsg::Conn(Some("prod".into()))));
    assert_eq!(shown(&k.app), ["SELECT 1"]);
    send(&mut k.app, Msg::History(HistoryMsg::Conn(None)));
    assert_eq!(shown(&k.app).len(), 2);
}

#[test]
fn a_click_inserts_at_the_cursor() {
    let mut k = Kept::two("insert");
    click(&mut k.app, 1);
    assert_eq!(k.text(), "SELECT 1");
    assert!(k.app.active_tab().typed);
    // Not glued to the end of a statement that is there already.
    send(&mut k.app, Msg::Editor(EditorMsg::Edit(Action::Move(Motion::DocumentEnd))));
    click(&mut k.app, 0);
    assert_eq!(k.text(), "SELECT 1;\nSELECT a FROM t");
}

#[test]
fn a_double_click_opens_a_tab_and_leaves_the_first_one_alone() {
    let mut k = Kept::two("double");
    send(&mut k.app, Msg::Editor(EditorMsg::Edit(Action::Edit(Edit::Paste(Arc::new("mine".into()))))));
    let (first, n) = (k.app.active, k.app.tabs.len());
    click(&mut k.app, 0);
    click(&mut k.app, 0);
    assert_eq!((k.app.tabs.len(), k.text()), (n + 1, "SELECT a FROM t".to_string()));
    assert_eq!(k.app.active_tab().session.as_deref(), Some("m"));
    assert_eq!(k.app.tab(first).unwrap().editor.text().trim_end(), "mine");
}

#[test]
fn on_a_table_tab_a_click_opens_one_new_tab() {
    let mut k = Kept::two("table");
    send(&mut k.app, Msg::Results(ResultsMsg::OpenTable("m".into(), "t".into())));
    let n = k.app.tabs.len();
    click(&mut k.app, 0);
    click(&mut k.app, 0);
    assert_eq!((k.app.tabs.len(), k.text()), (n + 1, "SELECT a FROM t".to_string()));
    assert!(k.app.active_tab().table.is_none());
}

#[test]
fn clearing_asks_first() {
    let mut k = Kept::two("clear");
    send(&mut k.app, Msg::History(HistoryMsg::Clear));
    send(&mut k.app, Msg::Menu(MenuMsg::ConfirmNo));
    assert_eq!(k.history().len(), 2);
    send(&mut k.app, Msg::History(HistoryMsg::Clear));
    send(&mut k.app, Msg::Menu(MenuMsg::ConfirmYes));
    assert_eq!((k.history().len(), k.app.history.matching().count()), (0, 0));
}

#[test]
fn a_row_of_the_drawn_panel_takes_the_click() {
    use iced::mouse::{Button, Event::*};
    let mut k = Kept::two("drawn");
    let mut w = Window::open();
    for y in (300..700).step_by(10) {
        w.mouse = iced::Point::new(700.0, y as f32);
        w.run(&mut k.app, vec![iced::Event::Mouse(ButtonPressed(Button::Left)), iced::Event::Mouse(ButtonReleased(Button::Left))], vec![]);
        if !k.text().is_empty() {
            assert_eq!(k.text(), "SELECT a FROM t", "the newest is on top");
            return;
        }
    }
    panic!("no row took the click");
}

#[test]
fn a_statement_belongs_to_the_connection_it_started_on() {
    let mut k = Kept::new("gone", "DELETE FROM t WHERE a = 1");
    let running = k.app.update(Msg::Editor(EditorMsg::Run));
    let id = k.app.active;
    send(&mut k.app, Msg::Sessions(SessionsMsg::DisconnectNow("m".into())));
    assert_eq!(k.app.tab(id).unwrap().session.as_deref(), Some("m"));
    k.app.tab(id).unwrap().session = Some("staging".into());
    super::finish(&mut k.app, running);
    let all = k.history();
    assert_eq!(all.iter().map(|e| e.conn.as_str()).collect::<Vec<_>>(), ["m"]);
}

#[test]
fn a_double_click_works_where_the_first_one_moves_the_list() {
    let mut k = Kept::two("moves");
    let (id, n) = (k.app.active, k.app.tabs.len());
    send(&mut k.app, Msg::Editor(EditorMsg::ToggleSql)); // hidden: the click would have to show the editor
    click(&mut k.app, 1);
    click(&mut k.app, 0); // the row now under the pointer
    assert_eq!((k.app.tabs.len(), k.text()), (n + 1, "SELECT 1".to_string()));
    assert_eq!(k.app.tab(id).unwrap().editor.text(), "");
}

#[test]
fn a_click_spares_the_selected_text() {
    let mut k = Kept::two("selected");
    for a in [Action::Edit(Edit::Paste(Arc::new("SELECT 5".into()))), Action::SelectAll] {
        send(&mut k.app, Msg::Editor(EditorMsg::Edit(a)));
    }
    click(&mut k.app, 1);
    assert_eq!(k.text(), "SELECT 5;\nSELECT 1");
}

#[test]
fn a_statement_never_moves_to_another_database_unasked() {
    let mut k = Kept::two("elsewhere");
    click(&mut k.app, 1); // ran on "prod", which is not open
    click(&mut k.app, 1);
    assert_eq!((k.text(), k.app.active_tab().session.as_deref()), ("SELECT 1".to_string(), None));
    assert!(k.app.status.contains("prod"), "{}", k.app.status);
    // A connection that only is not open gets its tab.
    k.app.saved.push(datrix_core::ConnectionConfig { name: "prod".into(), driver: "sqlite".into(), options: Default::default() });
    click(&mut k.app, 1);
    click(&mut k.app, 1);
    assert_eq!((k.text(), k.app.active_tab().session.as_deref()), ("SELECT 1".to_string(), Some("prod")));
}

#[test]
fn opening_something_in_the_sidebar_is_not_a_query_of_the_user() {
    let mut k = Kept::new("sidebar", "");
    let tool = datrix_core::DbObject::new("tool", "", "Version", "", "SELECT sqlite_version()");
    k.app.sessions[0].objects.push(tool);
    send(&mut k.app, Msg::Objects(ObjectsMsg::OpenObject("m".into(), 0)));
    assert!(matches!(&k.app.active_tab().result, Some(Ok(_))), "it ran");
    assert_eq!(k.history(), []);
}

#[test]
fn a_change_that_beat_the_stop_button_is_no_failure() {
    let mut k = Kept::new("beat", "UPDATE t SET a = 5 WHERE a = 1");
    drop(k.app.update(Msg::Editor(EditorMsg::Run)));
    send(&mut k.app, Msg::Editor(EditorMsg::CancelRun));
    let (id, run) = (k.app.active, k.app.active_tab().run);
    let end = datrix_core::StreamEnd { affected: Some(500), elapsed_ms: 1, truncated: false };
    send(&mut k.app, Msg::Editor(EditorMsg::Stream(id, run, StreamEvent::End(Ok(end), Default::default()))));
    let all = k.history();
    assert_eq!((all[0].rows, all[0].error.as_deref()), (Some(500), None));
}

/// "Fetch more" runs the query again, and with it what it changed.
#[test]
fn a_cut_select_that_changed_something_offers_no_more_rows() {
    for (affected, more) in [(None, true), (Some(500), false)] {
        let mut k = Kept::new("cut", "SELECT f(a) FROM t");
        drop(k.app.update(Msg::Editor(EditorMsg::Run)));
        let (id, run) = (k.app.active, k.app.active_tab().run);
        let end = datrix_core::StreamEnd { affected, elapsed_ms: 1, truncated: true };
        send(&mut k.app, Msg::Editor(EditorMsg::Stream(id, run, StreamEvent::End(Ok(end), Default::default()))));
        assert_eq!(k.app.active_tab().can_more, more, "{affected:?}: {}", k.app.status);
        assert_eq!(k.app.status.contains("stopped at"), !more, "{}", k.app.status);
    }
}

#[test]
fn switching_off_holds_in_every_window() {
    let mut a = Kept::new("windows", "");
    let mut b = browsing(&["CREATE TABLE t(a INT)"], "t");
    b.store = Some(Store::new(a.dir.join("connections.json"), OsKeyring));
    b.add_tab("q".into(), "SELECT 1", Some("m".into()));
    send(&mut a.app, Msg::Settings(SettingsMsg::KeepHistory(false)));
    send(&mut b, Msg::Editor(EditorMsg::Run));
    assert_eq!(a.history(), [], "the other window stops too");
    b.save_ui(); // as it does on closing
    assert!(!a.app.store.as_ref().unwrap().ui_settings().history);
}

#[test]
fn switched_off_stays_off_when_that_cannot_be_saved() {
    let mut k = Kept::new("unsaved", "SELECT a FROM t");
    k.app.save_ui();
    std::fs::create_dir(k.dir.join("ui.json.tmp")).unwrap(); // in the way of every save
    send(&mut k.app, Msg::Settings(SettingsMsg::KeepHistory(false)));
    assert!(k.app.status.contains("Could not save"), "{}", k.app.status);
    send(&mut k.app, Msg::Editor(EditorMsg::Run));
    assert_eq!(k.history(), [], "the file still says on");
    std::fs::write(k.dir.join("ui.json"), "damaged").unwrap();
    send(&mut k.app, Msg::Editor(EditorMsg::Run));
    assert_eq!(k.history(), []);
}

#[test]
fn a_statement_that_ends_between_two_clicks_does_not_split_them() {
    let mut k = Kept::two("between");
    let (first, n) = (k.app.active, k.app.tabs.len());
    let running = k.app.update(Msg::Editor(EditorMsg::RunConfirmed(first, "SELECT 7".into())));
    click(&mut k.app, 0);
    super::finish(&mut k.app, running);
    assert_eq!(k.app.history.matching().next().unwrap().1.sql, "SELECT 7", "another row is under the pointer now");
    click(&mut k.app, 0);
    assert_eq!((k.app.tabs.len(), k.text()), (n + 1, "SELECT a FROM t".to_string()));
    assert_eq!(k.app.tab(first).unwrap().editor.text(), "");
}

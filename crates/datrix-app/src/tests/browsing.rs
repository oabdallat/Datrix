//! Table tabs: loading while scrolling, and keeping rows, edits and place.

use super::{BIG, Window, browsing, finish, rows, send};
use crate::app::{App, Msg};
use crate::editor::EditorMsg;
use crate::results::edits::EditsMsg;
use crate::results::{ResultsMsg, grid};
use crate::sessions::{SessionsMsg, with_conn};
use crate::tabs::TabsMsg;
use std::collections::BTreeSet;

#[test]
fn the_wheel_loads_one_page_and_tabs_keep_their_place() {
    let mut app = browsing(&BIG, "big");
    let mut w = Window::open();
    w.frames(&mut app, 0.0, vec![]);
    assert_eq!(rows(&app).len(), 200, "opening loads one page and stops");
    w.frames(&mut app, 1.0, vec![]);
    assert!(app.active_tab().scroll_y > 0.0, "the wheel reaches the grid");
    assert_eq!(rows(&app).len(), 200);
    w.frames(&mut app, 1e6, vec![]);
    assert_eq!(rows(&app).len(), 400, "reaching the end loads one page, not all");
    w.frames(&mut app, 1e6, vec![]);
    assert_eq!(rows(&app).len(), 450);
    let (first, place) = (app.active, app.active_tab().scroll_y);

    // A second tab starts at its own top, not at the first one's offset.
    let ops = send(&mut app, Msg::Results(ResultsMsg::OpenTable("m".into(), "big".into())));
    w.frames(&mut app, 0.0, ops);
    assert_eq!((rows(&app).len(), app.active_tab().scroll_y), (200, 0.0));
    let ops = send(&mut app, Msg::Tabs(TabsMsg::SelectTab(first)));
    w.frames(&mut app, 0.0, ops);
    assert_eq!((rows(&app).len(), app.active_tab().scroll_y), (450, place));
    w.frames(&mut app, -1e6, vec![]);
    assert_eq!((rows(&app).len(), app.active_tab().scroll_y), (450, 0.0));

    // Reaching the end during a refresh is not forgotten: no further scroll event would come.
    let ops = send(&mut app, Msg::Results(ResultsMsg::TableFilter("id > 0".into())));
    w.frames(&mut app, 0.0, ops);
    let ops = send(&mut app, Msg::Results(ResultsMsg::ApplyFilter));
    w.frames(&mut app, 0.0, ops);
    let refresh = app.update(Msg::Results(ResultsMsg::Refresh));
    w.frames(&mut app, 1e6, vec![]);
    assert_eq!(rows(&app).len(), 200);
    let ops = finish(&mut app, refresh);
    w.frames(&mut app, 0.0, ops);
    assert_eq!(rows(&app).len(), 400);
    w.frames(&mut app, 1e6, vec![]);

    // Refreshing keeps rows and place.
    w.frames(&mut app, -1e6, vec![]);
    w.frames(&mut app, 100.0, vec![]);
    let place = app.active_tab().scroll_y;
    let ops = send(&mut app, Msg::Results(ResultsMsg::Refresh));
    w.frames(&mut app, 0.0, ops);
    assert_eq!((rows(&app).len(), app.active_tab().scroll_y), (450, place));
}

/// Scrolls so that the last loaded row is visible, as the wheel would.
fn scroll_down(app: &mut App) {
    let id = app.active;
    let n = rows(app).len();
    let t = app.tab(id).unwrap();
    t.scroll_y = n as f32 * grid::ROW_H - t.view_h;
    assert!(t.near_end());
    let task = app.load_more(id);
    finish(app, task);
}

#[test]
fn a_table_loads_as_it_is_scrolled() {
    let mut app = browsing(&BIG, "big");
    assert_eq!(rows(&app).len(), 200);
    assert!(!app.active_tab().near_end(), "the first page alone must not trigger the next");
    scroll_down(&mut app);
    assert_eq!(rows(&app).len(), 400);
    assert!(!app.active_tab().near_end(), "one scroll loads one page");
    scroll_down(&mut app);
    assert_eq!(rows(&app), (1..=450).map(|i| i.to_string()).collect::<Vec<_>>());
    assert!(!app.active_tab().can_more);
    scroll_down(&mut app); // the end: no further query
    assert_eq!(rows(&app).len(), 450);
}

#[test]
fn a_sort_with_ties_neither_repeats_nor_skips_rows() {
    let mut app = browsing(&BIG, "big");
    send(&mut app, Msg::Results(ResultsMsg::OrderBy("grp".into(), Some(true))));
    assert_eq!(app.active_tab().scroll_y, 0.0);
    scroll_down(&mut app);
    scroll_down(&mut app);
    let unique: BTreeSet<String> = rows(&app).into_iter().collect();
    assert_eq!((rows(&app).len(), unique.len()), (450, 450));
}

#[test]
fn a_view_without_a_key_grows_in_one_query() {
    let view = [BIG[0], BIG[1], "CREATE VIEW v AS SELECT * FROM big"];
    let mut app = browsing(&view, "v");
    assert!(!app.active_tab().browse.keyed);
    let id = app.active;
    app.tab(id).unwrap().selected = Some((199, 0));
    scroll_down(&mut app);
    assert_eq!(rows(&app).len(), 400);
    assert_eq!(app.active_tab().selected, Some((199, 0)), "the keyboard cursor survives");
    scroll_down(&mut app);
    assert_eq!((rows(&app).len(), app.active_tab().can_more), (450, false));
}

#[test]
fn an_unapplied_filter_does_not_leak_into_the_next_page() {
    let mut app = browsing(&BIG, "big");
    send(&mut app, Msg::Results(ResultsMsg::TableFilter("id > 440".into())));
    scroll_down(&mut app);
    assert_eq!(rows(&app)[200], "201");
    send(&mut app, Msg::Results(ResultsMsg::ApplyFilter));
    assert_eq!((rows(&app).len(), app.active_tab().can_more), (10, false));
}

#[test]
fn saving_an_edit_keeps_the_loaded_rows_and_the_place() {
    let mut app = browsing(&BIG, "big");
    scroll_down(&mut app);
    let id = app.active;
    app.tab(id).unwrap().scroll_y = 7000.0;
    app.tab(id).unwrap().pending.insert((300, 1), Some("99".into()));
    send(&mut app, Msg::Edits(EditsMsg::SaveEdits));
    let t = app.active_tab();
    assert_eq!((rows(&app).len(), t.scroll_y, t.pending.len(), t.can_more), (400, 7000.0, 0, true));
    assert_eq!(t.original(300, 1), "99");
    // Rows gone from the database: the place moves up to what is left.
    with_conn(&app.sessions[0].conn, |c| c.execute("DELETE FROM big WHERE id > 210", 1)).unwrap();
    send(&mut app, Msg::Results(ResultsMsg::Refresh));
    let t = app.active_tab();
    assert_eq!((rows(&app).len(), t.can_more), (210, false));
    assert!(t.scroll_y <= 210.0 * grid::ROW_H);
}

#[test]
fn edits_staged_during_a_load_survive_it() {
    let mut app = browsing(&BIG, "big");
    let id = app.active;
    app.tab(id).unwrap().selected = Some((5, 1));
    let refresh = app.update(Msg::Results(ResultsMsg::Refresh));
    send(&mut app, Msg::Edits(EditsMsg::EditKey));
    send(&mut app, Msg::Edits(EditsMsg::NullSel));
    assert!(app.active_tab().editing.is_none() && app.active_tab().pending.is_empty(), "no edits on rows about to be replaced");
    app.tab(id).unwrap().pending.insert((5, 1), Some("7".into()));
    finish(&mut app, refresh);
    assert_eq!((rows(&app).len(), app.active_tab().pending.len()), (200, 1));
    assert!(!app.active_tab().running);
    // Loading more adds rows behind the edited one.
    scroll_down(&mut app);
    assert_eq!((rows(&app).len(), app.active_tab().pending.len()), (400, 1));
}

#[test]
fn a_failed_load_keeps_the_rows_and_waits_for_the_user() {
    let mut app = browsing(&BIG, "big");
    with_conn(&app.sessions[0].conn, |c| c.execute("ALTER TABLE big RENAME TO gone", 1)).unwrap();
    scroll_down(&mut app);
    let t = app.active_tab();
    assert_eq!((rows(&app).len(), t.hold, t.can_more, t.running), (200, true, true, false));
    send(&mut app, Msg::Results(ResultsMsg::Refresh));
    assert_eq!(rows(&app).len(), 200);
    with_conn(&app.sessions[0].conn, |c| c.execute("ALTER TABLE gone RENAME TO big", 1)).unwrap();
    send(&mut app, Msg::Editor(EditorMsg::FetchMore));
    assert_eq!((rows(&app).len(), app.active_tab().hold), (400, false));
}

#[test]
fn stopping_before_the_columns_arrive_leaves_a_usable_tab() {
    let mut app = browsing(&BIG, "big");
    app.sessions[0].cols.clear();
    let open = app.update(Msg::Results(ResultsMsg::OpenTable("m".into(), "big".into())));
    assert!(app.active_tab().awaits_columns());
    send(&mut app, Msg::Editor(EditorMsg::CancelRun));
    finish(&mut app, open);
    assert!(matches!(app.active_tab().result, Some(Err(_))));
    send(&mut app, Msg::Results(ResultsMsg::Refresh));
    assert_eq!(rows(&app).len(), 200);
    assert!(app.active_tab().browse.keyed);
}

#[test]
fn stopping_keeps_the_filter_a_tab_was_opened_with() {
    let mut app = browsing(&BIG, "big");
    app.sessions[0].cols.clear();
    let open = app.open_table("m", &"big".into(), "id = 5");
    send(&mut app, Msg::Editor(EditorMsg::CancelRun));
    finish(&mut app, open);
    send(&mut app, Msg::Results(ResultsMsg::Refresh));
    assert_eq!(rows(&app), ["5"]);
}

#[test]
fn filters_with_a_comment_or_their_own_order_still_page() {
    let mut app = browsing(&BIG, "big");
    for f in ["id > 0 -- all", "id > 0 ORDER BY id DESC"] {
        send(&mut app, Msg::Results(ResultsMsg::TableFilter(f.into())));
        send(&mut app, Msg::Results(ResultsMsg::ApplyFilter));
        assert_eq!(rows(&app).len(), 200, "{f}");
        scroll_down(&mut app);
        scroll_down(&mut app);
        let unique: BTreeSet<String> = rows(&app).into_iter().collect();
        assert_eq!((rows(&app).len(), unique.len()), (450, 450), "{f}");
    }
    assert_eq!(rows(&app)[0], "450");
}

#[test]
fn a_disconnected_tab_keeps_its_rows() {
    let mut app = browsing(&BIG, "big");
    send(&mut app, Msg::Sessions(SessionsMsg::DisconnectNow("m".into())));
    send(&mut app, Msg::Results(ResultsMsg::SortCycle(0)));
    send(&mut app, Msg::Results(ResultsMsg::Refresh));
    assert_eq!((rows(&app).len(), app.active_tab().running), (200, false));
}

#[test]
fn a_renamed_key_is_read_again_after_a_schema_refresh() {
    let mut app = browsing(&BIG, "big");
    with_conn(&app.sessions[0].conn, |c| c.execute("ALTER TABLE big RENAME COLUMN id TO big_id", 1)).unwrap();
    send(&mut app, Msg::Sessions(SessionsMsg::RefreshConn("m".into())));
    send(&mut app, Msg::Results(ResultsMsg::Refresh));
    let t = app.active_tab();
    assert_eq!((rows(&app).len(), t.hold, t.browse.order[0].0.as_str()), (200, false, "big_id"));
    // A new filter given while the columns are read again wins over keeping the old rows.
    app.sessions[0].cols.clear();
    let refresh = app.update(Msg::Results(ResultsMsg::Refresh));
    send(&mut app, Msg::Results(ResultsMsg::TableFilter("big_id = 7".into())));
    send(&mut app, Msg::Results(ResultsMsg::ApplyFilter));
    finish(&mut app, refresh);
    assert_eq!(rows(&app), ["7"]);
}

#[test]
fn scrolling_does_not_open_a_transaction() {
    let mut app = browsing(&BIG, "big");
    app.sessions[0].manual = true;
    scroll_down(&mut app);
    assert!(rows(&app).len() == 400 && !app.sessions[0].pending);
    send(&mut app, Msg::Results(ResultsMsg::Refresh)); // asked for: opens one, as any statement does
    assert!(app.sessions[0].pending);
}

#[test]
fn foreign_keys_are_read_after_the_first_rows() {
    let mut app = browsing(&BIG, "big");
    app.sessions[0].fks = None;
    app.sessions[0].cols.clear();
    let open = app.update(Msg::Results(ResultsMsg::OpenTable("m".into(), "big".into())));
    assert!(app.sessions[0].fks.is_none());
    finish(&mut app, open);
    assert!(rows(&app).len() == 200 && app.sessions[0].fks.is_some());
}

#[test]
fn a_missing_table_shows_its_error() {
    let app = browsing(&[], "nope");
    let t = app.active_tab();
    assert!(matches!(t.result, Some(Err(_))) && !t.running);
}

/// What the database itself says, not the grid.
fn ask(app: &App, sql: &str) -> String {
    with_conn(&app.sessions[0].conn, |c| c.execute(sql, 1)).unwrap().rows[0][0].to_string()
}

const PAIR: [&str; 2] = ["CREATE TABLE t(id INTEGER PRIMARY KEY, n INT CHECK (n < 100))", "INSERT INTO t VALUES (1,1),(2,2),(3,3)"];

#[test]
fn manual_commit_covers_grid_writes() {
    let mut app = browsing(&PAIR, "t");
    app.sessions[0].manual = true;
    let id = app.active;
    app.tab(id).unwrap().pending.insert((0, 1), Some("50".into()));
    send(&mut app, Msg::Edits(EditsMsg::SaveEdits));
    assert!(app.sessions[0].pending, "{}", app.status);
    send(&mut app, Msg::Edits(EditsMsg::StartInsert));
    send(&mut app, Msg::Edits(EditsMsg::InsertField("id".into(), "9".into())));
    send(&mut app, Msg::Edits(EditsMsg::DoInsert));
    app.tab(id).unwrap().selected = Some((1, 0));
    send(&mut app, Msg::Edits(EditsMsg::DeleteRow));
    send(&mut app, Msg::Edits(EditsMsg::DeleteRow));
    assert_eq!(rows(&app), ["1", "3", "9"]);
    // A write that fails takes back only itself.
    app.tab(id).unwrap().pending.insert((1, 1), Some("500".into()));
    send(&mut app, Msg::Edits(EditsMsg::SaveEdits));
    assert!(app.status.contains("CHECK"), "{}", app.status);
    assert_eq!(ask(&app, "SELECT sum(n) FROM t"), "53");
    send(&mut app, Msg::Sessions(SessionsMsg::Rollback("m".into())));
    assert_eq!((ask(&app, "SELECT count(*) FROM t"), ask(&app, "SELECT sum(n) FROM t"), app.sessions[0].pending), ("3".into(), "6".into(), false));
}

#[test]
fn several_edits_are_saved_together_or_not_at_all() {
    let mut app = browsing(&PAIR, "t");
    let id = app.active;
    app.tab(id).unwrap().pending = [((0, 1), Some("10".into())), ((1, 1), Some("500".into())), ((2, 1), Some("30".into()))].into();
    send(&mut app, Msg::Edits(EditsMsg::SaveEdits));
    assert_eq!((ask(&app, "SELECT sum(n) FROM t"), app.active_tab().pending.len()), ("6".into(), 3), "{}", app.status);
    assert!(app.status.contains("nothing was changed"), "{}", app.status);
    app.tab(id).unwrap().pending.insert((1, 1), Some("20".into()));
    send(&mut app, Msg::Edits(EditsMsg::SaveEdits));
    assert_eq!((ask(&app, "SELECT sum(n) FROM t"), app.active_tab().pending.len()), ("60".into(), 0));
}

#[test]
fn edits_that_could_not_be_undone_are_no_longer_staged() {
    let mut app = browsing(&PAIR, "t");
    let id = app.active;
    // A transaction the app does not know of: BEGIN is refused, as on ClickHouse.
    with_conn(&app.sessions[0].conn, |c| c.execute("BEGIN", 1)).unwrap();
    app.tab(id).unwrap().pending = [((0, 1), Some("10".into())), ((1, 1), Some("500".into()))].into();
    send(&mut app, Msg::Edits(EditsMsg::SaveEdits));
    let t = app.active_tab();
    assert_eq!((t.pending.keys().copied().collect::<Vec<_>>(), t.original(0, 1)), (vec![(1, 1)], "10".to_string()), "{}", app.status);
    assert!(app.status.contains("1 change before it was kept"), "{}", app.status);
}

#[test]
fn a_csv_import_waits_for_commit_in_manual_mode() {
    let mut app = browsing(&PAIR, "t");
    app.sessions[0].manual = true;
    let id = app.active;
    let csv = datrix_application::commands::import_csv::parse_for_table("id,n\n7,7\n8,8\n", &["id".into(), "n".into()]).unwrap();
    app.tab(id).unwrap().import = Some(std::sync::Arc::new(csv));
    send(&mut app, Msg::Transfer(crate::results::transfer::TransferMsg::DoImport));
    assert_eq!((rows(&app).len(), app.sessions[0].pending), (5, true), "{}", app.status);
    send(&mut app, Msg::Sessions(SessionsMsg::Rollback("m".into())));
    assert_eq!(ask(&app, "SELECT count(*) FROM t"), "3");
}

#[test]
fn the_place_survives_a_visit_to_another_page() {
    use crate::drivers::DriversMsg;
    use crate::er::ErMsg;
    use crate::results::ResTab;
    let mut app = browsing(&BIG, "big");
    let mut w = Window::open();
    w.frames(&mut app, 0.0, vec![]);
    w.frames(&mut app, 20.0, vec![]);
    let place = app.active_tab().scroll_y;
    assert!(place > 0.0);
    for (away, back) in [
        (Msg::Drivers(DriversMsg::Show), Msg::Drivers(DriversMsg::Close)),
        (Msg::Er(ErMsg::Show("m".into())), Msg::Er(ErMsg::Close)),
        (Msg::Results(ResultsMsg::ResTab(ResTab::Messages)), Msg::Results(ResultsMsg::ResTab(ResTab::Results))),
    ] {
        for msg in [away, back] {
            let ops = send(&mut app, msg);
            w.frames(&mut app, 0.0, ops);
        }
        assert_eq!(app.active_tab().scroll_y, place);
        // What the grid itself believes: one more turn of the wheel goes on from there.
        w.frames(&mut app, 1.0, vec![]);
        assert!(app.active_tab().scroll_y > place, "{} after {place}", app.active_tab().scroll_y);
        w.frames(&mut app, -1.0, vec![]);
    }
}

#[test]
fn a_failed_insert_says_why_in_its_dialog() {
    let mut app = browsing(&PAIR, "t");
    send(&mut app, Msg::Edits(EditsMsg::StartInsert));
    send(&mut app, Msg::Edits(EditsMsg::InsertField("n".into(), "500".into())));
    send(&mut app, Msg::Edits(EditsMsg::DoInsert));
    let t = app.active_tab();
    assert!(t.inserting.is_some() && t.insert_error.as_ref().is_some_and(|e| e.contains("CHECK")));
    Window::open().frames(&mut app, 0.0, vec![]);
    send(&mut app, Msg::Edits(EditsMsg::InsertField("n".into(), "5".into())));
    assert!(app.active_tab().insert_error.is_none());
}

/// DTX-025: `v1.0_data` was read as table `0_data` in schema `v1`.
#[test]
fn a_table_with_a_dot_in_its_name_opens_and_is_edited() {
    let mut app = browsing(&["CREATE TABLE \"v1.0_data\"(id INTEGER PRIMARY KEY, x TEXT)", "INSERT INTO \"v1.0_data\" VALUES (1, 'a'), (2, 'b')"], ".v1.0_data");
    assert_eq!(app.active_tab().table, Some(datrix_core::TableRef::new("", "v1.0_data")));
    assert_eq!(rows(&app), ["1", "2"]);
    assert!(app.active_tab().browse.keyed, "its primary key is known");
    let stored = |app: &App| with_conn(&app.sessions[0].conn, |c| c.execute("SELECT x FROM \"v1.0_data\"", 9)).unwrap().rows.iter().map(|r| r[0].to_string()).collect::<Vec<_>>();
    send(&mut app, Msg::Results(ResultsMsg::SelectCell(0, 1)));
    for m in [EditsMsg::StartEdit, EditsMsg::EditText("z".into()), EditsMsg::SaveEdits] {
        send(&mut app, Msg::Edits(m));
    }
    assert_eq!(stored(&app), ["z", "b"]);
    send(&mut app, Msg::Results(ResultsMsg::SelectCell(1, 1)));
    for _ in 0..2 {
        send(&mut app, Msg::Edits(EditsMsg::DeleteRow)); // the second press confirms
    }
    assert_eq!(stored(&app), ["z"]);
}

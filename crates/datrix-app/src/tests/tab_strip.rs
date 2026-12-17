//! The tab strip: scrolling, following the active tab, closing with a middle click.

use super::{BIG, Window, browsing, send};
use crate::app::{App, Msg};
use crate::drivers::DriversMsg;
use crate::menu::{MenuMsg, Target};
use crate::tabs::TabsMsg;
use iced::{Point, Size};

/// Table tab "big" plus 12 query tabs and a new one: more than the strip can show.
fn many_tabs() -> (App, Window) {
    let mut app = browsing(&BIG, "big");
    app.window.size = Size::new(1180.0, 720.0);
    for _ in 0..12 {
        app.add_tab("a tab with a long title".into(), "", Some("m".into()));
    }
    let mut w = Window::open();
    let ops = send(&mut app, Msg::Tabs(TabsMsg::NewTab));
    w.frames(&mut app, 0.0, ops);
    (app, w)
}

/// Middle-clicks the strip at `x`; returns the tab that closed.
fn middle_click(app: &mut App, w: &mut Window, x: f32) -> Option<u64> {
    use iced::{mouse, Event};
    let before: Vec<u64> = app.tabs.iter().map(|t| t.id).collect();
    w.mouse = Point::new(x, 54.0);
    w.run(app, vec![Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Middle)), Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Middle))], vec![]);
    before.into_iter().find(|id| app.tabs.iter().all(|t| t.id != *id))
}

#[test]
fn the_tab_strip_scrolls_and_a_middle_click_closes() {
    use iced::{mouse, Event};
    let (mut app, mut w) = many_tabs();
    let (first, last, left) = (app.tabs[0].id, app.active, app.sidebar.width + 30.0);
    // A new tab is scrolled into view; only the "+" is right of it.
    assert_eq!(middle_click(&mut app, &mut w, 1180.0 - 60.0), Some(last));
    // A slightly sideways swipe must not swallow the vertical ones after it.
    w.mouse = Point::new(left, 54.0);
    let wheel = |x, y| Event::Mouse(mouse::Event::WheelScrolled { delta: mouse::ScrollDelta::Pixels { x, y } });
    w.run(&mut app, std::iter::once(wheel(1.0, 20.0)).chain((0..200).map(|_| wheel(0.0, 20.0))).collect(), vec![]);
    assert_eq!(middle_click(&mut app, &mut w, left), Some(first));
}

#[test]
fn the_tab_strip_follows_the_highlighted_tab() {
    let (mut app, mut w) = many_tabs();
    let left = app.sidebar.width + 30.0;
    let first = app.tabs[0].id;
    let ops = send(&mut app, Msg::Tabs(TabsMsg::SelectTab(first)));
    w.frames(&mut app, 0.0, ops);

    // A page shows its own tab at the end; closing the tab behind it does not move the strip.
    let ops = send(&mut app, Msg::Drivers(DriversMsg::Show));
    w.frames(&mut app, 0.0, ops);
    assert_ne!(middle_click(&mut app, &mut w, left), Some(first), "the strip moved to the page's tab");
    w.mouse = Point::new(left, 54.0);
    w.frames(&mut app, -1e6, vec![]);
    assert_eq!(middle_click(&mut app, &mut w, left), Some(first));
    let next = app.active;
    assert_eq!(next, app.tabs[0].id);

    // Closing the page brings the active tab back into view.
    w.mouse = Point::new(left, 54.0);
    w.frames(&mut app, 1e6, vec![]);
    let ops = send(&mut app, Msg::Drivers(DriversMsg::Close));
    w.frames(&mut app, 0.0, ops);
    assert_eq!(middle_click(&mut app, &mut w, left), Some(next));
}

#[test]
fn a_middle_click_does_not_reach_tabs_behind_a_dialog() {
    let (mut app, mut w) = many_tabs();
    let left = app.sidebar.width + 30.0;
    app.settings.open = true;
    assert_eq!(middle_click(&mut app, &mut w, left), None);
    app.settings.open = false;
    let _ = send(&mut app, Msg::Menu(MenuMsg::Open(Target::Blank)));
    assert!(app.menu.is_some());
    assert_eq!(middle_click(&mut app, &mut w, left), None);
    assert!(app.menu.is_none(), "it closes the menu instead");
    assert!(middle_click(&mut app, &mut w, left).is_some());
}

fn right_click(app: &mut App, w: &mut Window, at: Point) {
    use iced::{mouse, Event};
    w.mouse = at;
    w.run(app, vec![Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)), Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Right))], vec![]);
}

#[test]
fn a_right_click_opens_the_menu_of_that_tab() {
    let (mut app, mut w) = many_tabs();
    let at = Point::new(1180.0 - 60.0, 54.0);
    app.settings.open = true;
    right_click(&mut app, &mut w, at);
    assert!(app.menu.is_none(), "not behind a dialog");
    app.settings.open = false;
    right_click(&mut app, &mut w, at);
    let last = app.active;
    assert!(matches!(app.menu.as_ref().unwrap().target, Target::Tab(id) if id == last));
}

#[test]
fn several_tabs_close_with_one_question() {
    use crate::editor::EditorMsg;
    use iced::widget::text_editor::{Action, Edit};
    let (mut app, _) = many_tabs();
    let ids: Vec<u64> = app.tabs.iter().map(|t| t.id).collect();
    let close = |app: &mut App, ids: &[u64]| {
        send(app, Msg::Tabs(TabsMsg::CloseTabs(ids.to_vec())));
    };
    close(&mut app, &ids[..3]);
    assert_eq!(app.tabs.len(), ids.len() - 3, "nothing typed: no question");
    send(&mut app, Msg::Editor(EditorMsg::Edit(Action::Edit(Edit::Insert('x')))));
    let keep = ids[5];
    let others: Vec<u64> = ids.iter().copied().filter(|i| *i != keep).collect();
    close(&mut app, &others);
    assert!(app.confirm.is_some());
    send(&mut app, Msg::Menu(MenuMsg::ConfirmNo));
    assert_eq!(app.tabs.len(), ids.len() - 3);
    close(&mut app, &others);
    send(&mut app, Msg::Menu(MenuMsg::ConfirmYes));
    assert_eq!((app.tabs.len(), app.active), (1, keep));
    close(&mut app, &[keep]);
    assert!(app.home);
}

#[test]
fn cell_edits_are_not_lost_with_the_tab_unasked() {
    let mut app = browsing(&BIG, "big");
    let id = app.active;
    app.tab(id).unwrap().pending.insert((0, 1), Some("7".into()));
    send(&mut app, Msg::Tabs(TabsMsg::CloseTab(id)));
    assert!(app.confirm.take().is_some_and(|c| c.text.contains("cell edits")));
    send(&mut app, Msg::Tabs(TabsMsg::CloseTabs(vec![id])));
    assert!(app.confirm.is_some() && !app.home);
}

#[test]
fn a_tab_is_copied_to_another_connection() {
    let mut app = browsing(&BIG, "big");
    let id = app.add_tab("mine".into(), "SELECT 1", Some("m".into()));
    send(&mut app, Msg::Tabs(TabsMsg::CopyTab(id, "other".into())));
    let t = app.active_tab();
    assert_eq!((t.title.as_str(), t.editor.text().as_str(), t.session.as_deref()), ("mine", "SELECT 1", Some("other")));
    assert_eq!(app.tab(id).unwrap().session.as_deref(), Some("m"));
}

#[test]
fn the_tab_of_a_page_has_a_menu() {
    let (mut app, mut w) = many_tabs();
    let ops = send(&mut app, Msg::Drivers(DriversMsg::Show));
    w.frames(&mut app, 0.0, ops);
    right_click(&mut app, &mut w, Point::new(1180.0 - 80.0, 54.0));
    assert!(matches!(app.menu.as_ref().unwrap().target, Target::Page));
    let n = app.tabs.len();
    send(&mut app, Msg::Menu(MenuMsg::Pick(Box::new(Msg::Tabs(TabsMsg::CloseActive)))));
    assert!(!app.drivers.open);
    assert_eq!(app.tabs.len(), n);
}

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

//! The tab strip.

use crate::app::{App, Msg};
use crate::drivers::DriversMsg;
use crate::er::ErMsg;
use crate::icons::{Ico, Tone, icon};
use crate::menu::{MenuMsg, Target};
use crate::tabs::TabsMsg;
use crate::theme as th;
use crate::theme::txt as text;
use crate::widgets::{El, guard_chips, tip};
use iced::advanced::widget::operation::{Operation, Outcome};
use iced::advanced::widget::{Id, operation};
use iced::widget::{Space, button, container, mouse_area, row, scrollable};
use iced::{Center, Fill, Padding, Rectangle, Vector};

pub(super) const TABS_ID: &str = "datrix-tab-strip";

const TAB_ON_ID: &str = "datrix-tab-on";

/// Scrolls the tab strip just far enough to show the highlighted tab.
#[derive(Default)]
pub(crate) struct RevealTab {
    /// The strip's bounds, content width and current offset.
    pub(crate) strip: Option<(Rectangle, f32, f32)>,
    pub(crate) tab: Option<Rectangle>,
}

impl Operation for RevealTab {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn scrollable(&mut self, id: Option<&Id>, bounds: Rectangle, content: Rectangle, offset: Vector, _: &mut dyn operation::Scrollable) {
        if id == Some(&Id::new(TABS_ID)) {
            self.strip = Some((bounds, content.width, offset.x));
        }
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        if id == Some(&Id::new(TAB_ON_ID)) {
            self.tab = Some(bounds);
        }
    }

    fn finish(&self) -> Outcome<()> {
        const ROOM: f32 = 37.0; // keeps the "+" after the last tab, or a bit of the neighbour, in view
        let (Some((strip, content, x)), Some(tab)) = (self.strip, self.tab) else { return Outcome::None };
        let left = tab.x - strip.x;
        let x = x.max(left + tab.width + ROOM - strip.width).min(left - ROOM).min(content - strip.width).max(0.0);
        Outcome::Chain(Box::new(operation::scrollable::scroll_to(Id::new(TABS_ID), scrollable::AbsoluteOffset { x: Some(x), y: None })))
    }
}

impl App {
    /// One tab cell: 2px accent line on top when active, a type marker, the name, then a close button.
    fn strip_tab<'a>(&self, marker: El<'a>, title: String, on: bool, select: Option<Msg>, close: Msg, menu: Msg) -> El<'a> {
        let title: String = if title.chars().count() > 24 { format!("{}...", title.chars().take(24).collect::<String>()) } else { title };
        let label = button(row![marker, text(title).size(12.5)].spacing(7).align_y(Center)).on_press_maybe(select).padding(Padding { top: 0.0, right: 4.0, bottom: 0.0, left: 12.0 }).style(th::tab_btn(on));
        let x = button(container(icon(Ico::Close, 11.0, Tone::Faint)).center(18)).on_press(close.clone()).padding(0).style(th::ghost);
        let inner = container(row![label, x].spacing(2).align_y(Center))
            .height(32)
            .padding(Padding { top: 0.0, right: 8.0, bottom: 0.0, left: 0.0 })
            .align_y(Center)
            .style(th::tab_cell(on, false));
        // The 2px accent line is the outer container's colour showing through its top padding.
        let mut outer = container(inner).padding(Padding { top: 2.0, right: 0.0, bottom: 0.0, left: 0.0 }).style(th::accent_band(on));
        if on {
            outer = outer.id(TAB_ON_ID);
        }
        row![mouse_area(outer).on_middle_press(close).on_right_press(menu), th::vline()].into()
    }

    pub(crate) fn tab_strip(&self) -> El<'_> {
        let page = self.drivers.open || self.er.is_some();
        let mut tabs = row![].align_y(Center);
        for t in self.tabs.iter().filter(|_| !self.home) {
            let on = t.id == self.active && !page;
            let marker: El = if t.table.is_some() {
                icon(Ico::Table, 13.0, Tone::Accent).into()
            } else {
                text(self.lang(t.session.as_deref())).size(10).font(th::mono()).style(th::t_faint).into()
            };
            let marker = match t.session.as_deref().and_then(|s| self.saved_of(s)).and_then(guard_chips) {
                Some(chips) => row![marker, chips].spacing(6).align_y(Center).into(),
                None => marker,
            };
            tabs = tabs.push(self.strip_tab(marker, t.title.clone(), on, Some(Msg::Tabs(TabsMsg::SelectTab(t.id))), Msg::Tabs(TabsMsg::CloseTab(t.id)), Msg::Menu(MenuMsg::Open(Target::Tab(t.id)))));
        }
        if let Some(e) = &self.er {
            tabs = tabs.push(self.strip_tab(icon(Ico::Er, 13.0, Tone::Accent).into(), format!("ER \u{b7} {}", self.conn_title(&e.session)), true, None, Msg::Er(ErMsg::Close), Msg::Menu(MenuMsg::Open(Target::Page))));
        } else if self.drivers.open {
            tabs = tabs.push(self.strip_tab(icon(Ico::Plugins, 13.0, Tone::Accent).into(), "Drivers & plugins".into(), true, None, Msg::Drivers(DriversMsg::Close), Msg::Menu(MenuMsg::Open(Target::Page))));
        }
        if self.can_new_query() {
            tabs = tabs.push(container(tip(button(container(icon(Ico::Plus, 14.0, Tone::Dim)).center(24)).on_press(Msg::Tabs(TabsMsg::NewTab)).padding(0).style(th::ghost), "New query \u{b7} Ctrl+T")).padding([0, 6]));
        }
        let bar = scrollable::Scrollbar::new().width(3).scroller_width(3);
        let tabs = scrollable(tabs).id(TABS_ID).direction(scrollable::Direction::Horizontal(bar)).style(th::scroll).width(Fill);
        // The scrollable ignores a plain wheel turn, so a layer above it takes every wheel event; clicks pass through.
        let wheel = mouse_area(Space::new().width(Fill).height(Fill)).on_scroll(|v| Msg::Tabs(TabsMsg::TabWheel(v)));
        container(iced::widget::stack![tabs, wheel]).height(th::TAB_H).width(Fill).style(th::strip).align_y(Center).into()
    }

    /// What decides where the highlighted tab is: the page or tab shown, and the strip's width.
    pub(crate) fn strip_key(&self) -> (bool, bool, Option<u64>, f32, f32) {
        let (er, plugins) = (self.er.is_some(), self.drivers.open);
        (er, plugins, (!er && !plugins).then_some(self.active), self.window.size.width, self.sidebar.width)
    }
}

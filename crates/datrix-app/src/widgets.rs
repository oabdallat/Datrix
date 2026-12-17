//! Buttons, inputs, dialogs and the other small pieces every view is built from.

use crate::app::Msg;
use crate::icons::{Ico, Tone, icon, logo};
use crate::theme as th;
use crate::theme::txt as text;
use datrix_core::{ConnectionConfig, Environment};
use iced::widget::text::{self};
use iced::widget::{Column, Space, button, column, container, mouse_area, pick_list, row, scrollable, text_input, tooltip};
use iced::{Center, Element, Fill, Theme};

pub(crate) type El<'a> = Element<'a, Msg>;

fn tipbox<'a>(s: impl text::IntoFragment<'a>) -> El<'a> {
    container(text(s).size(11)).padding([3, 8]).style(th::tip_box).into()
}

pub(crate) fn small_btn(i: Ico, m: Msg, danger: bool) -> button::Button<'static, Msg> {
    button(container(icon(i, 14.0, if danger { Tone::Danger } else { Tone::Dim })).center(22.0)).on_press(m).padding(0).style(if danger { th::danger_ghost } else { th::ghost })
}

/// 22px icon-only button with a hover label.
pub(crate) fn small<'a>(i: Ico, tip: &'static str, m: Msg, danger: bool) -> El<'a> {
    tooltip(small_btn(i, m, danger), tipbox(tip), tooltip::Position::Bottom).gap(4).into()
}

/// 24px toolbar button with a leading icon.
pub(crate) fn sbtn<'a>(i: Ico, tone: Tone, label: impl text::IntoFragment<'a>, m: Option<Msg>, style: fn(&Theme, button::Status) -> button::Style) -> button::Button<'a, Msg> {
    let label = label.into_fragment();
    let tone = if m.is_some() { tone } else { Tone::Faint };
    let label = (!label.is_empty()).then(|| text(label).size(12.5)); // an icon alone stays in the middle
    button(row![icon(i, 14.0, tone)].push(label).spacing(6).align_y(Center)).on_press_maybe(m).padding([4, 10]).style(style)
}

/// "1 row", "2 rows".
pub(crate) fn count_of(n: impl Into<u64>, what: &str) -> String {
    let n = n.into();
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// A connection name in a toolbar: one line, cut at `max` instead of wrapping when a half-screen
/// window runs out of room.
pub(crate) fn one_line<'a>(t: iced::widget::Text<'a, Theme>, max: f32) -> El<'a> {
    container(t.wrapping(text::Wrapping::None)).max_width(max).clip(true).into()
}

/// Why a control that changes data is off.
pub(crate) const READ_ONLY: &str = "This connection is read-only";

/// A small hint bubble under a control.
pub(crate) fn tip<'a>(content: impl Into<El<'a>>, hint: &'static str) -> El<'a> {
    tooltip(content, tipbox(hint), tooltip::Position::Bottom).gap(4).into()
}

/// A name that shows in full on hover when it is too long for its `room`, in px of 12.5px text.
pub(crate) fn name_tip<'a>(content: impl Into<El<'a>>, name: &str, room: f32) -> El<'a> {
    if name.chars().count() as f32 * 6.8 <= room {
        return content.into();
    }
    tooltip(content, tipbox(name.to_string()), tooltip::Position::Bottom).gap(2).into()
}

/// 28px button with a leading icon (dialogs).
pub(crate) fn ibtn<'a>(i: Ico, tone: Tone, label: impl text::IntoFragment<'a>, m: Option<Msg>, style: fn(&Theme, button::Status) -> button::Style) -> button::Button<'a, Msg> {
    button(row![icon(i, 14.0, tone), text(label).size(12.5)].spacing(6).align_y(Center)).on_press_maybe(m).padding([6, 12]).style(style)
}

/// 24px text button (toolbars).
pub(crate) fn btn<'a>(label: impl text::IntoFragment<'a>, m: Option<Msg>, style: fn(&Theme, button::Status) -> button::Style) -> button::Button<'a, Msg> {
    button(text(label).size(12.5)).on_press_maybe(m).padding([4, 10]).style(style)
}

/// 28px text button (dialogs).
pub(crate) fn dbtn<'a>(label: impl text::IntoFragment<'a>, m: Option<Msg>, style: fn(&Theme, button::Status) -> button::Style) -> button::Button<'a, Msg> {
    button(text(label).size(12.5)).on_press_maybe(m).padding([6, 14]).style(style)
}

/// Section label: small caps look, 11px / 600 / text-3.
pub(crate) fn section<'a>(s: &str) -> text::Text<'a> {
    text(s.to_uppercase()).size(11).font(th::semibold()).style(th::t_faint)
}

/// Page heading, 15px / 600.
pub(crate) fn heading<'a>(s: impl text::IntoFragment<'a>) -> text::Text<'a> {
    text(s).size(15).font(th::semibold())
}

pub(crate) fn notice<'a>(m: impl text::IntoFragment<'a>, good: bool) -> El<'a> {
    container(row![icon(if good { Ico::Check } else { Ico::Alert }, 14.0, if good { Tone::Ok } else { Tone::Danger }), text(m).size(12.5).width(Fill)].spacing(8).align_y(Center))
        .padding([6, 10])
        .width(Fill)
        .style(th::banner(good))
        .into()
}

pub(crate) fn input<'a>(placeholder: &str, value: &str) -> text_input::TextInput<'a, Msg> {
    text_input(placeholder, value).padding([4, 8]).size(12).font(th::ui()).style(th::input)
}

/// 28px input (dialogs).
pub(crate) fn dinput<'a>(placeholder: &str, value: &str) -> text_input::TextInput<'a, Msg> {
    text_input(placeholder, value).padding([6, 10]).size(12.5).font(th::ui()).style(th::input)
}

pub(crate) fn pick<'a, T: ToString + PartialEq + Clone + 'a>(opts: Vec<T>, sel: T, m: impl Fn(T) -> Msg + 'a) -> El<'a> {
    pick_list(opts, Some(sel), m).padding([6, 10]).text_size(12.5).font(th::ui()).style(th::pick).menu_style(th::pick_menu).width(Fill).into()
}

/// The card of an open dialog. Tab stays inside it (see [`crate::window::FocusIn`]).
pub(crate) const DIALOG_ID: &str = "datrix-dialog";

/// A modal over a dimmed window: header (40px), optional tab row, scrolling body, pinned footer on the chrome tone.
/// `foot_h` is the footer's height so the body gets the rest of the window.
pub(crate) fn dialog<'a>(head: impl Into<El<'a>>, sub: Option<El<'a>>, body: impl Into<El<'a>>, footer: impl Into<El<'a>>, width: f32, win_h: f32, foot_h: f32) -> El<'a> {
    let head = container(head).height(40).width(Fill).padding([0, 16]).align_y(Center);
    let sub_h = if sub.is_some() { 35.0 } else { 0.0 };
    let scroll = container(scrollable(container(body).padding(20).width(Fill)).style(th::scroll)).max_height((win_h - 48.0 - 41.0 - sub_h - foot_h).max(200.0));
    let foot = container(footer).padding([10, 16]).width(Fill).style(th::dialog_foot);
    let mut card = Column::new().push(head).push(th::hline());
    if let Some(s) = sub {
        card = card.push(container(s).padding([0, 16]).width(Fill).height(34)).push(th::hline());
    }
    let card = container(card.push(scroll).push(th::hline()).push(foot)).id(DIALOG_ID).width(Fill).max_width(width).style(th::dialog);
    scrim(container(card).center(Fill).padding(24)).on_press(Msg::Noop).on_middle_press(Msg::Noop).on_right_press(Msg::Noop).into()
}

/// Dims the window behind a dialog. Having a pointer of its own keeps the mouse, and so every hint, from what is below.
pub(crate) fn scrim<'a>(dialog: iced::widget::Container<'a, Msg>) -> iced::widget::MouseArea<'a, Msg> {
    mouse_area(dialog.style(th::scrim)).interaction(iced::mouse::Interaction::Idle)
}

/// Dialog title: "New connection" 13/600 plus a muted step note.
pub(crate) fn dlg_title<'a>(title: impl text::IntoFragment<'a>, sub: impl text::IntoFragment<'a>, close: Msg) -> El<'a> {
    row![
        text(title).size(13).font(th::semibold()),
        text(sub).size(11.5).style(th::t_faint),
        Space::new().width(Fill),
        small(Ico::Close, "Close \u{b7} Esc", close, false),
    ]
    .spacing(10)
    .align_y(Center)
    .into()
}

pub(crate) fn empty<'a>(title: &'a str, hint: &'a str) -> El<'a> {
    container(column![icon(Ico::Database, 28.0, Tone::Faint), Space::new().height(4), text(title).size(13).font(th::semibold()), text(hint).size(12).style(th::t_dim)].spacing(4).align_x(Center))
        .center(Fill)
        .into()
}

pub(crate) fn meta<'a>(s: impl text::IntoFragment<'a>) -> El<'a> {
    text(s).size(11.5).style(th::t_faint).wrapping(text::Wrapping::None).into()
}

/// What to know about a connection before touching it: its environment, and a lock when it is read-only.
pub(crate) fn guard_chips<'a>(c: &ConnectionConfig) -> Option<El<'a>> {
    let (label, color): (_, fn(&th::Tok) -> iced::Color) = match c.environment() {
        Environment::None => ("", th::dim),
        Environment::Dev => ("DEV", th::ok),
        Environment::Test => ("TEST", th::warn),
        Environment::Prod => ("PROD", th::red),
    };
    let mut r = row![].spacing(4).align_y(Center);
    if !label.is_empty() {
        r = r.push(container(text(label).size(9.5).font(th::semibold())).padding([1, 4]).style(th::chip(color)));
    }
    if c.read_only() {
        r = r.push(icon(Ico::Lock, 11.0, Tone::Dim));
    }
    (!label.is_empty() || c.read_only()).then(|| r.into())
}

/// Driver monogram tile (18x16) with a green dot when the connection is live.
pub(crate) fn monogram<'a>(driver: &str, live: bool) -> El<'a> {
    let letters = letters(driver);
    let tile: El = match logo(driver, 14.0) {
        Some(l) => container(l).center_x(18).center_y(16).into(),
        None => container(text(letters).size(8.5).font(th::mono_bold())).center_x(18).center_y(16).style(th::mono_tile).into(),
    };
    if live {
        iced::widget::stack![tile, container(container(Space::new()).width(7).height(7).style(th::badge)).width(Fill).height(Fill).align_right(Fill).align_bottom(Fill)]
            .width(18)
            .height(16)
            .into()
    } else {
        tile
    }
}

pub(crate) fn mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_048_576.0)
}

/// Two-letter monogram of a driver id ("Pg", "My"; `jdbc:oracle` gives "Or").
pub(crate) fn letters(driver: &str) -> String {
    match driver {
        "postgres" => "Pg".to_string(),
        "mysql" => "My".to_string(),
        "sqlite" => "Sq".to_string(),
        "jdbc" => "Jd".to_string(),
        "odbc" => "Od".to_string(),
        "java" => "Jv".to_string(),
        other => {
            let mut c = other.rsplit(':').next().unwrap_or(other).chars();
            c.next().map(|f| f.to_uppercase().chain(c.take(1)).collect()).unwrap_or_default()
        }
    }
}

/// Segmented control: a bordered row of segments, the active one filled with the border tone.
pub(crate) fn segmented<'a, T: Copy + PartialEq + 'a>(items: &[(T, &'static str)], cur: T, m: impl Fn(T) -> Msg) -> El<'a> {
    let mut r = row![].spacing(1);
    for (v, name) in items {
        r = r.push(button(text(*name).size(12)).on_press(m(*v)).padding([3, 10]).style(th::segment(*v == cur)));
    }
    container(r).padding(1).style(th::segmented).into()
}

/// 24x14 switch with a 10px knob.
pub(crate) fn switch<'a>(on: bool, m: Msg) -> El<'a> {
    let knob = container(Space::new()).width(10).height(10).style(th::switch_knob);
    let track = container(knob)
        .width(24)
        .height(14)
        .padding(2)
        .align_x(if on { iced::alignment::Horizontal::Right } else { iced::alignment::Horizontal::Left })
        .align_y(Center)
        .style(th::switch_track(on));
    mouse_area(track).on_press(m).interaction(iced::mouse::Interaction::Pointer).into()
}

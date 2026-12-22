//! Settings: theme, accent colour, size and the query history.

use crate::app::{App, Msg};
use crate::drivers::DriversMsg;
use crate::icons::{Ico, Tone, icon};
use crate::theme as th;
use crate::theme::Accent;
use crate::theme::txt as text;
use crate::theme;
use crate::widgets::{El, dbtn, heading, section, scrim, segmented, small, switch, tip};
use iced::widget::{Space, button, column, container, mouse_area, row, scrollable};
use iced::{Center, Fill, Task};

#[derive(Debug, Clone)]
pub(crate) enum SettingsMsg {
    ToggleTheme,
    SetAccent(theme::Accent),
    SetScale(f32),
    SetMode(ThemeMode),
    SystemTheme(iced::theme::Mode),
    KeepHistory(bool),
    CheckUpdates(bool),
    Show,
    Close,
}

/// The Size setting as a usable iced scale factor.
pub(crate) fn ui_scale(s: f32) -> f32 {
    if s.is_finite() { s.clamp(0.75, 2.0) } else { 1.15 }
}

/// Light, dark, or follow the operating system.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub(crate) enum ThemeMode {
    #[default]
    System,
    Dark,
    Light,
}

impl ThemeMode {
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }

    pub(crate) fn from_key(k: &str) -> Self {
        match k {
            "dark" => Self::Dark,
            "light" => Self::Light,
            _ => Self::System,
        }
    }
}

/// Settings, saved as soon as they change, and whether their dialog is open.
pub(crate) struct State {
    pub(crate) open: bool,
    /// The theme in effect; follows the OS while `mode` is System.
    pub(crate) dark: bool,
    pub(crate) mode: ThemeMode,
    pub(crate) accent: Accent,
    /// UI zoom (iced scale factor) from the Size setting.
    pub(crate) scale: f32,
    /// Keep the statements that are run.
    pub(crate) history: bool,
    /// Look for a new version at startup.
    pub(crate) updates: bool,
}

impl App {
    pub(crate) fn update_settings(&mut self, msg: SettingsMsg) -> Task<Msg> {
        match msg {
            SettingsMsg::ToggleTheme => self.update(Msg::Settings(SettingsMsg::SetMode(if self.settings.dark { ThemeMode::Light } else { ThemeMode::Dark }))),
            SettingsMsg::SetMode(m) => self.set_theme_mode(m),
            SettingsMsg::SystemTheme(m) => {
                if self.settings.mode == ThemeMode::System && m != iced::theme::Mode::None {
                    self.apply_dark(m == iced::theme::Mode::Dark);
                    self.save_ui();
                }
                Task::none()
            }
            SettingsMsg::SetScale(z) => {
                // No Resized event follows a scale change: the same window now holds fewer (or more) UI units.
                self.window.size = self.window.size * (self.settings.scale / z);
                self.settings.scale = z;
                self.save_ui();
                Task::none()
            }
            SettingsMsg::SetAccent(l) => {
                self.settings.accent = l;
                self.save_ui();
                Task::none()
            }
            SettingsMsg::KeepHistory(on) => {
                self.sync_history(); // this saves the other switch too
                self.settings.history = on;
                self.write_ui();
                Task::none()
            }
            SettingsMsg::CheckUpdates(on) => {
                self.sync_history();
                self.settings.updates = on;
                self.write_ui();
                Task::none()
            }
            SettingsMsg::Show => {
                self.form = None;
                self.sync_history();
                self.settings.open = true;
                Task::none()
            }
            SettingsMsg::Close => {
                self.settings.open = false;
                Task::none()
            }
        }
    }

    fn set_theme_mode(&mut self, m: ThemeMode) -> Task<Msg> {
        self.settings.mode = m;
        let t = match m {
            ThemeMode::System => iced::system::theme().map(|v| Msg::Settings(SettingsMsg::SystemTheme(v))),
            ThemeMode::Dark => {
                self.apply_dark(true);
                Task::none()
            }
            ThemeMode::Light => {
                self.apply_dark(false);
                Task::none()
            }
        };
        self.save_ui();
        t
    }

    /// Settings as a modal: nav on the left, content on the right.
    pub(crate) fn settings_view<'a>(&'a self) -> El<'a> {
        let nav_item = |ico: Ico, name: &'static str, on: bool, m: Msg| -> El<'a> {
            let b = row![icon(ico, 14.0, if on { Tone::Ink } else { Tone::Dim }), text(name).size(12.5)].spacing(8).align_y(Center);
            let r = container(container(b).height(26).padding([0, 10]).align_y(Center).width(Fill).style(th::row_bg(on, false, false))).padding([0, 8]);
            mouse_area(r).on_press(m).interaction(iced::mouse::Interaction::Pointer).into()
        };
        let nav = container(
            column![
                Space::new().height(8),
                nav_item(Ico::Palette, "Appearance", true, Msg::Noop),
                nav_item(Ico::Plugins, "Drivers & plugins", false, Msg::Drivers(DriversMsg::Show)),
            ]
            .spacing(2),
        )
        .width(200)
        .height(Fill)
        .style(th::chrome);
        let frow = |name: &'static str, field: El<'a>| -> El<'a> { row![container(text(name).size(12.5).style(th::t_dim)).width(170), field].spacing(16).align_y(Center).into() };
        let swatches = row(th::Accent::ALL.map(|a| {
            let on = a == self.settings.accent;
            let sw = container(container(Space::new()).width(20).height(20).style(th::swatch(a, self.settings.dark, on))).padding(3).style(th::swatch_ring(a, self.settings.dark, on));
            let b = button(sw).on_press(Msg::Settings(SettingsMsg::SetAccent(a))).padding(0).style(th::row_btn);
            tip(b, a.label())
        }))
        .spacing(6)
        .align_y(Center);
        let content = column![
            heading("Appearance"),
            Space::new().height(6),
            frow("Theme", segmented(&[(ThemeMode::System, "System"), (ThemeMode::Dark, "Dark"), (ThemeMode::Light, "Light")], self.settings.mode, |v| Msg::Settings(SettingsMsg::SetMode(v)))),
            frow("Accent", swatches.into()),
            frow("Size", segmented(&[(1.0, "Small"), (1.15, "Medium"), (1.3, "Large")], self.settings.scale, |v| Msg::Settings(SettingsMsg::SetScale(v)))),
            Space::new().height(10),
            section("Queries"),
            frow(
                "Query history",
                column![
                    switch(self.settings.history, Msg::Settings(SettingsMsg::KeepHistory(!self.settings.history))),
                    text("Keeps the statements you run in a file on this computer, as typed: with any passwords or data in them. The History tab lists and clears them.").size(11.5).style(th::t_faint),
                ]
                .spacing(6)
                .into(),
            ),
            Space::new().height(10),
            section("About"),
            frow("Version", text(env!("CARGO_PKG_VERSION")).size(12).font(th::mono()).style(th::t_dim).into()),
            frow("Updates", self.update_settings_view()),
        ]
        .spacing(16)
        .padding(24)
        .width(Fill);
        let head = container(row![text("Settings").size(13).font(th::semibold()), Space::new().width(Fill), small(Ico::Close, "Close \u{b7} Esc", Msg::Settings(SettingsMsg::Close), false)].align_y(Center))
            .height(40)
            .padding([0, 16])
            .align_y(Center);
        let foot = container(row![text("Changes apply immediately.").size(11.5).style(th::t_faint), Space::new().width(Fill), dbtn("Done", Some(Msg::Settings(SettingsMsg::Close)), th::primary)].align_y(Center))
            .padding([10, 16])
            .width(Fill)
            .style(th::dialog_foot);
        let card = container(column![head, th::hline(), row![nav, th::vline(), scrollable(content).style(th::scroll).height(Fill).width(Fill)].height(Fill), th::hline(), foot])
            .width(Fill)
            .height(Fill)
            .max_width(840)
            .max_height(580)
            .style(th::dialog);
        scrim(container(card).center(Fill).padding(16)).on_press(Msg::Noop).on_middle_press(Msg::Noop).on_right_press(Msg::Noop).into()
    }

    /// Another window may have switched the history or the update check off: that holds here too, and is not to be
    /// overwritten. Never the other way round: a file that is damaged or could not be saved says "on".
    pub(crate) fn sync_history(&mut self) {
        if let Some(s) = &self.store {
            let saved = s.ui_settings();
            self.settings.history &= saved.history;
            self.settings.updates &= saved.updates;
        }
    }

    pub(crate) fn save_ui(&mut self) {
        self.sync_history();
        self.write_ui();
    }

    fn write_ui(&mut self) {
        let s = datrix_store::UiSettings { dark: self.settings.dark, mode: self.settings.mode.key().into(), look: self.settings.accent.key().into(), scale: self.settings.scale, window: self.window.placement, sidebar: Some(self.sidebar.width), history: self.settings.history, updates: self.settings.updates };
        if let Some(Err(e)) = self.store.as_ref().map(|st| st.save_ui_settings(&s)) {
            self.status = format!("Could not save the settings: {e}");
        }
    }

    fn apply_dark(&mut self, dark: bool) {
        self.settings.dark = dark;
        theme::set_fonts(dark);
    }
}

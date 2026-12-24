// Release builds on Windows are GUI programs: without this, Windows opens a console window beside the app.
#![cfg_attr(all(not(debug_assertions), target_os = "windows"), windows_subsystem = "windows")]

mod app;
mod backup;
mod connections;
mod drivers;
mod editor;
mod er;
mod history;
mod icons;
mod menu;
mod objects;
mod platform;
mod results;
mod sessions;
mod settings;
mod shell;
mod sidebar;
mod tabs;
#[cfg(test)]
mod tests;
mod theme;
mod updates;
mod widgets;
mod window;
mod workspace;

use crate::app::App;
use crate::connections::providers;
use crate::settings::ui_scale;
use datrix_store::Store;
use iced::{Point, Size};

pub(crate) fn main() -> iced::Result {
    // An update is started with this once before it replaces the installed version (datrix_plugins::update).
    if std::env::args_os().nth(1).is_some_and(|a| a == "--version") {
        println!("Datrix {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    // iced asks wgpu for the high-performance GPU, which wakes a laptop's discrete GPU (battery) and makes
    // the NVIDIA overlay treat Datrix as a game. A database client draws fine on the integrated one;
    // `WGPU_POWER_PREF=high` still picks the discrete GPU.
    if std::env::var_os("WGPU_POWER_PREF").is_none() {
        // SAFETY: first thing in main, before any other thread exists.
        unsafe { std::env::set_var("WGPU_POWER_PREF", "low") };
    }
    // Inherited by the new version when this one updates itself.
    if datrix_plugins::update::runs_unpacked() {
        // SAFETY: as above.
        unsafe { std::env::set_var("APPIMAGE_EXTRACT_AND_RUN", "1") };
    }
    // Logs go to stderr; `DATRIX_LOG=debug` (or `datrix_application=debug`) turns them up.
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_env("DATRIX_LOG").unwrap_or_else(|_| "warn".into()))
        .with_writer(std::io::stderr)
        .init();
    datrix_plugins::update::mark_running();
    // The installed ODBC drivers decide which variants the connection form shows: read them off the UI thread.
    std::thread::spawn(providers::odbc_drivers);
    // Reopen where the window was last closed, like any desktop app (Windows leaves this to the app).
    let ui = Store::open_default().map(|s| s.ui_settings()).unwrap_or_default();
    let scale = ui_scale(ui.scale);
    // A hand-edited or damaged ui.json: drop non-finite values, keep the size above the minimum.
    let finite = |w: &datrix_store::WindowState| [w.width, w.height, w.x.unwrap_or(0.0), w.y.unwrap_or(0.0)].iter().all(|v| v.is_finite());
    let (size, position, maximized) = match ui.window.filter(finite) {
        Some(w) => {
            let size = Size::new((w.width / scale).max(MIN_W), (w.height / scale).max(MIN_H));
            let position = match (w.x, w.y) {
                (Some(x), Some(y)) => iced::window::Position::Specific(Point::new(x, y)),
                _ => iced::window::Position::Centered,
            };
            (size, position, w.maximized)
        }
        // The OS default spot can push the status bar under the taskbar.
        None => (Size::new(1180.0, 720.0), iced::window::Position::Centered, false),
    };
    let mut app = iced::application(App::start, App::update, App::view)
        .title(App::title)
        .theme(|a: &App| theme::theme(a.settings.accent, a.settings.dark))
        .subscription(App::subscription)
        .scale_factor(|a: &App| a.settings.scale)
        .antialiasing(true)
        .default_font(theme::ui())
        .window(iced::window::Settings {
            // iced multiplies these by the scale factor (the Size setting), so they stay in UI units.
            size,
            maximized,
            min_size: Some(Size::new(MIN_W, MIN_H)),
            position,
            // The OS title bar: resize borders, Snap Layouts, Win+arrows. Close goes through `Msg::WinClose`.
            exit_on_close_request: false,
            icon: iced::window::icon::from_rgba(include_bytes!("../assets/brand/icon-64.rgba").to_vec(), 64, 64).ok(),
            // Wayland has no window icons: the desktop finds the icon through the .desktop file whose basename
            // is this id (packaging/linux installs `datrix.desktop`). Without it the taskbar shows a generic icon.
            // Flatpak names the .desktop file after the app id and sets FLATPAK_ID to it inside the sandbox.
            #[cfg(target_os = "linux")]
            platform_specific: iced::window::settings::PlatformSpecific {
                application_id: std::env::var("FLATPAK_ID").unwrap_or_else(|_| "datrix".into()),
                ..Default::default()
            },
            ..Default::default()
        });
    for f in theme::FONT_FILES {
        app = app.font(f);
    }
    app.run()
}

/// Smallest window, in UI units: still snaps to half of a 1366/1536-wide laptop screen at Large.
const MIN_W: f32 = 560.0;

const MIN_H: f32 = 400.0;

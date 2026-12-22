//! Lucide icons (ISC, see assets/icons/LICENSE) embedded as SVG and tinted from the theme.

use crate::theme as th;
use iced::widget::canvas::{self, Canvas, Path, Stroke, path::Arc};
use iced::widget::{svg, Svg};
use iced::{Color, Event, Radians, Rectangle, Renderer, Theme, mouse, window};
use std::time::{Duration, Instant};

macro_rules! icons {
    ($($v:ident = $f:literal),* $(,)?) => {
        #[derive(Clone, Copy)]
        pub enum Ico { $($v),* }
        impl Ico {
            fn bytes(self) -> &'static [u8] {
                match self { $(Ico::$v => include_bytes!(concat!("../assets/icons/", $f, ".svg"))),* }
            }
        }
    };
}

icons! {
    Database = "database", Folder = "folder", FolderOpen = "folder-open", FolderPlus = "folder-plus",
    Plus = "plus", Close = "x", Play = "play", Stop = "square", Right = "chevron-right", Down = "chevron-down",
    Sun = "sun", Moon = "moon", Palette = "palette", Plugins = "blocks", Edit = "pencil", Trash = "trash-2", Er = "network",
    Unplug = "unplug", Table = "table-2", Eye = "eye", Download = "download", Upload = "file-up",
    Export = "file-down", Copy = "copy", Refresh = "refresh-cw", Script = "square-terminal", Plug = "plug", Key = "key-round", AddRow = "list-plus", Check = "check", Alert = "circle-alert",
    More = "ellipsis", Left = "chevron-left", Sliders = "sliders",
    Layers = "layers", Hash = "hash", Func = "function", Users = "users", Zap = "zap", Index = "list-tree", Shield = "shield",
    Drive = "hard-drive", Activity = "activity", Lock = "lock", Clock = "clock", Info = "info", Undo = "undo-2",
    Redo = "redo-2", Cut = "scissors", Paste = "clipboard",
}

/// Which theme colour tints the icon.
#[derive(Clone, Copy)]
pub enum Tone {
    Dim,
    Faint,
    Warn,
    Ink,
    Accent,
    Danger,
    Ok,
    OnAccent,
}

fn color(t: &Theme, tone: Tone) -> Color {
    let k = th::tok(t);
    match tone {
        Tone::Dim => k.dim,
        Tone::Faint => k.faint,
        Tone::Warn => k.warn,
        Tone::Ink => k.ink,
        Tone::Accent => k.accent,
        Tone::Danger => k.danger,
        Tone::Ok => k.ok,
        Tone::OnAccent => k.on_accent,
    }
}

pub fn icon(i: Ico, size: f32, tone: Tone) -> Svg<'static, Theme> {
    svg(svg::Handle::from_memory(i.bytes()))
        .width(size)
        .height(size)
        .style(move |t: &Theme, _| svg::Style { color: Some(color(t, tone)) })
}

/// A spinning arc. It asks for the next frame itself: turned by messages, every step would rebuild the whole view.
pub struct Spinner;

pub fn spinner<M>(size: f32) -> Canvas<Spinner, M> {
    canvas::Canvas::new(Spinner).width(size).height(size)
}

impl<M> canvas::Program<M> for Spinner {
    /// When it was first drawn.
    type State = Option<Instant>;

    fn update(&self, start: &mut Self::State, event: &Event, _: Rectangle, _: mouse::Cursor) -> Option<canvas::Action<M>> {
        let Event::Window(window::Event::RedrawRequested(now)) = event else { return None };
        start.get_or_insert(*now);
        // Not simply the next frame: where nothing waits for the screen that would take a whole CPU core.
        Some(canvas::Action::request_redraw_at(*now + Duration::from_millis(16)))
    }

    fn draw(&self, start: &Self::State, renderer: &Renderer, theme: &Theme, bounds: Rectangle, _: mouse::Cursor) -> Vec<canvas::Geometry> {
        let turns = start.map_or(0.0, |s| s.elapsed().as_secs_f32() / 0.8).fract();
        let from = turns * std::f32::consts::TAU;
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let arc = Arc { center: frame.center(), radius: bounds.width / 2.0 - 1.0, start_angle: Radians(from), end_angle: Radians(from + 1.5 * std::f32::consts::PI) };
        let stroke = Stroke::default().with_width(1.5).with_color(color(theme, Tone::Accent)).with_line_cap(canvas::LineCap::Round);
        frame.stroke(&Path::new(|p| p.arc(arc)), stroke);
        vec![frame.into_geometry()]
    }
}

/// Brand logo of a driver (`jdbc:oracle` counts as `oracle`), tinted in its brand colour, when we ship one.
pub fn logo(driver: &str, size: f32) -> Option<Svg<'static, Theme>> {
    macro_rules! l {
        ($f:literal, $r:literal, $g:literal, $b:literal) => {
            (include_bytes!(concat!("../assets/logos/", $f, ".svg")) as &'static [u8], Color::from_rgb8($r, $g, $b))
        };
    }
    let (bytes, c) = match driver.strip_prefix("jdbc:").unwrap_or(driver) {
        "postgres" | "postgresql" => l!("postgresql", 0x4f, 0x8f, 0xc9),
        "mysql" => l!("mysql", 0x00, 0x8b, 0xb3),
        "mariadb" => l!("mariadb", 0x4f, 0xa3, 0xb8),
        "sqlite" => l!("sqlite", 0x2f, 0x9f, 0xe0),
        "oracle" => l!("oracle", 0xe8, 0x45, 0x3c),
        "sqlserver" => l!("sqlserver", 0xd9, 0x43, 0x3f),
        "clickhouse" => l!("clickhouse", 0xf5, 0xc8, 0x00),
        "duckdb" => l!("duckdb", 0xf5, 0xd9, 0x0a),
        "db2" => l!("ibm", 0x45, 0x89, 0xff),
        "redis" => l!("redis", 0xff, 0x44, 0x38),
        "elastic" => l!("elasticsearch", 0x00, 0xbf, 0xb3),
        "mongodb" => l!("mongodb", 0x47, 0xa2, 0x48),
        _ => return None,
    };
    Some(svg(svg::Handle::from_memory(bytes)).width(size).height(size).style(move |_: &Theme, _| svg::Style { color: Some(c) }))
}

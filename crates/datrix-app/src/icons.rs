//! Lucide icons (ISC, see assets/icons/LICENSE) embedded as SVG and tinted from the theme.

use crate::theme as th;
use iced::widget::{svg, Svg};
use iced::{Color, Theme};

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
    Minus = "minus", More = "ellipsis", Left = "chevron-left", Sliders = "sliders", Maximize = "square-outline",
    Layers = "layers", Hash = "hash", Func = "function", Users = "users", Zap = "zap", Index = "list-tree", Shield = "shield", Loader = "loader",
    Drive = "hard-drive", Activity = "activity", Lock = "lock", Clock = "clock", Info = "info", Undo = "undo-2",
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

const MARK_TABLES: &[u8] = include_bytes!("../assets/brand/mark-tables.svg");
const MARK_CELL: &[u8] = include_bytes!("../assets/brand/mark-cell.svg");

/// The Datrix mark (small cut, see docs/BRAND.md): two tables in the theme's ink and the joined cell
/// in its accent, so a chosen accent colours the logo too.
pub fn brand_mark<'a, M: 'a>(size: f32) -> iced::Element<'a, M> {
    let layer = |bytes: &'static [u8], tone: Tone| {
        svg(svg::Handle::from_memory(bytes)).width(size).height(size).style(move |t: &Theme, _| svg::Style { color: Some(color(t, tone)) })
    };
    iced::widget::stack![layer(MARK_TABLES, Tone::Ink), layer(MARK_CELL, Tone::Accent)].width(size).height(size).into()
}

/// A spinning arc; `angle` (radians) comes from the app's tick.
pub fn spinner(size: f32, angle: f32) -> Svg<'static, Theme> {
    icon(Ico::Loader, size, Tone::Accent).rotation(iced::Rotation::Floating(iced::Radians(angle)))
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
        _ => return None,
    };
    Some(svg(svg::Handle::from_memory(bytes)).width(size).height(size).style(move |_: &Theme, _| svg::Style { color: Some(c) }))
}

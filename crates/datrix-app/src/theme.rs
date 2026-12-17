//! Design tokens and widget styles for the two palettes of the desktop redesign: **Graphite**
//! (dark, Geist + JetBrains Mono) and **Paper** (light, IBM Plex). One layout, two palettes.
//! Flat surfaces with 1px hairlines; the accent marks the primary action, focus, the active tab
//! and the selection bar, and nothing else.

use iced::border::Radius;
use iced::widget::overlay::menu;
use iced::widget::{button, container, pick_list, scrollable, text, text_editor, text_input};
use iced::{Background, Border, Color, Font, Length, Rectangle, Renderer, Shadow, Theme, mouse};
use std::sync::atomic::{AtomicBool, Ordering};

pub const R: f32 = 4.0; // controls
pub const R_TILE: f32 = 6.0; // driver tiles, table frames
pub const R_DLG: f32 = 8.0; // dialogs and the window

// Chrome metrics (px).
pub const STATUS_H: f32 = 24.0;
pub const TAB_H: f32 = 34.0;
pub const ROW: f32 = 24.0;

const fn hex(c: u32) -> Color {
    Color::from_rgb(((c >> 16) & 255) as f32 / 255.0, ((c >> 8) & 255) as f32 / 255.0, (c & 255) as f32 / 255.0)
}

/// Every colour the UI uses, for one palette and accent. The syntax colours document the design tokens;
/// the editor takes its colours from the highlighter theme.
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub struct Tok {
    pub chrome: Color,    // title bar, toolbars, status bar, dialog footers
    pub side: Color,      // sidebar, tab strip, grid header
    pub panel: Color,     // editor and grid canvas
    pub input: Color,     // text inputs
    pub dialog: Color,    // modal surface
    pub line: Color,      // control borders
    pub divider: Color,   // pane dividers
    pub grid_line: Color, // grid row / cell lines
    pub hover: Color,     // translucent hover fill
    pub ink: Color,       // text-1
    pub dim: Color,       // text-2
    pub faint: Color,     // text-3
    pub accent: Color,
    pub on_accent: Color,
    pub selection: Color,
    pub ok: Color,
    pub ok_bg: Color,
    pub warn: Color,
    pub warn_bg: Color,
    pub danger: Color,
    pub danger_bg: Color,
    pub syn_keyword: Color,
    pub syn_string: Color,
    pub syn_number: Color,
    pub syn_function: Color,
    pub scrim: Color,
    pub shadow: Color,
}

/// The accent identities. `Default` is cyan on Graphite and indigo on Paper.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Accent {
    #[default]
    Default,
    Amber,
    Blue,
    Coral,
    Green,
}

impl Accent {
    pub const ALL: [Accent; 5] = [Accent::Default, Accent::Amber, Accent::Blue, Accent::Coral, Accent::Green];

    pub fn label(self) -> &'static str {
        match self {
            Accent::Default => "Default",
            Accent::Amber => "Amber",
            Accent::Blue => "Blue",
            Accent::Coral => "Coral",
            Accent::Green => "Green",
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Accent::Default => "default",
            Accent::Amber => "gold",
            Accent::Blue => "blue",
            Accent::Coral => "coral",
            Accent::Green => "green",
        }
    }
    /// Unknown names fall back to the default accent. The old looks "amber" (the former default) and
    /// "cobalt" map to the new default; "coral" keeps its name.
    pub fn from_key(k: &str) -> Accent {
        Accent::ALL.into_iter().find(|a| a.key() == k).unwrap_or_default()
    }
    pub fn color(self, dark: bool) -> Color {
        hex(match (self, dark) {
            (Accent::Default, true) => 0x4cb3d4,
            (Accent::Default, false) => 0x4f5bd5,
            (Accent::Amber, true) => 0xe0a23e,
            (Accent::Amber, false) => 0xb87400,
            (Accent::Blue, true) => 0x6f86f0,
            (Accent::Blue, false) => 0x3b55d9,
            (Accent::Coral, true) => 0xe27560,
            (Accent::Coral, false) => 0xc84a33,
            (Accent::Green, true) => 0x7fbf6a,
            (Accent::Green, false) => 0x2f8a4c,
        })
    }
}

fn luma(c: Color) -> f32 {
    0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b
}

fn alpha(c: Color, a: f32) -> Color {
    Color { a, ..c }
}

pub fn mix(a: Color, b: Color, t: f32) -> Color {
    Color::from_rgb(a.r + (b.r - a.r) * t, a.g + (b.g - a.g) * t, a.b + (b.b - a.b) * t)
}

const CHROME_DARK: Color = hex(0x161719);

fn graphite(accent: Color, default_accent: bool) -> Tok {
    let side = hex(0x1b1c1f);
    Tok {
        chrome: CHROME_DARK,
        side,
        panel: hex(0x131416),
        input: hex(0x18191c),
        dialog: hex(0x1b1c1f),
        line: hex(0x2a2c30),
        divider: hex(0x232428),
        grid_line: hex(0x1d1e21),
        hover: alpha(hex(0x2a2c30), 0.4),
        ink: hex(0xe6e7e9),
        dim: hex(0xa3a6ad),
        faint: hex(0x6e727a),
        accent,
        on_accent: if default_accent { hex(0x0b1a20) } else if luma(accent) > 0.45 { hex(0x14110a) } else { Color::WHITE },
        selection: if default_accent { hex(0x1d2a30) } else { mix(side, accent, 0.09) },
        ok: hex(0x5fbf7f),
        ok_bg: hex(0x18261d),
        warn: hex(0xd9a54c),
        warn_bg: hex(0x2a2618),
        danger: hex(0xec6f68),
        danger_bg: hex(0x2c1b1d),
        syn_keyword: hex(0x82aaff),
        syn_string: hex(0xa5d17a),
        syn_number: hex(0xe3b36b),
        syn_function: hex(0xc3a6ff),
        scrim: Color::from_rgba(0.0, 0.0, 0.0, 0.5),
        shadow: Color::from_rgba(0.0, 0.0, 0.0, 0.55),
    }
}

fn paper(accent: Color, default_accent: bool) -> Tok {
    Tok {
        chrome: hex(0xf3f3f1),
        side: hex(0xebeae7),
        panel: hex(0xffffff),
        input: hex(0xffffff),
        dialog: hex(0xfbfbfa),
        line: hex(0xd6d4cf),
        divider: hex(0xe0ded9),
        grid_line: hex(0xefeeeb),
        hover: Color::from_rgba(0.0, 0.0, 0.0, 0.04),
        ink: hex(0x1c1d21),
        dim: hex(0x56585e),
        faint: hex(0x8b8d93),
        accent,
        on_accent: Color::WHITE,
        selection: if default_accent { hex(0xe4e6fb) } else { mix(Color::WHITE, accent, 0.15) },
        ok: hex(0x2f8a4c),
        ok_bg: hex(0xe3f3e7),
        warn: hex(0xb06f00),
        warn_bg: hex(0xfbf1dc),
        danger: hex(0xc7372e),
        danger_bg: hex(0xfbe6e4),
        syn_keyword: hex(0x3546c2),
        syn_string: hex(0x2e7d32),
        syn_number: hex(0xa35a00),
        syn_function: hex(0x7a3fc4),
        scrim: Color::from_rgba(30.0 / 255.0, 30.0 / 255.0, 40.0 / 255.0, 0.22),
        shadow: Color::from_rgba(0.0, 0.0, 0.0, 0.18),
    }
}

pub fn toks(accent: Accent, dark: bool) -> Tok {
    let c = accent.color(dark);
    let d = accent == Accent::Default;
    if dark { graphite(c, d) } else { paper(c, d) }
}

/// Tokens of a theme built by [`theme`]: the background says which palette, the primary is the accent.
pub fn tok(t: &Theme) -> Tok {
    let p = t.palette();
    let dark = p.background == CHROME_DARK;
    let a = Accent::ALL.into_iter().find(|a| a.color(dark) == p.primary);
    let mut k = match a {
        Some(a) => toks(a, dark),
        None => (if dark { graphite } else { paper })(p.primary, false),
    };
    if SOFTWARE.load(Ordering::Relaxed) {
        k.shadow = Color::TRANSPARENT;
    }
    k
}

/// iced draws without a GPU. That renderer paints a whole shadow again for every bit of the window that changes, so
/// the area around a dialog, and the dialog, would turn black.
static SOFTWARE: AtomicBool = AtomicBool::new(false);

/// Draws nothing: learns which renderer is in use. It has to come before anything with a shadow.
pub struct Probe;

impl<M> iced::widget::canvas::Program<M> for Probe {
    type State = ();

    fn draw(&self, (): &(), renderer: &Renderer, _: &Theme, _: Rectangle, _: mouse::Cursor) -> Vec<iced::widget::canvas::Geometry> {
        SOFTWARE.store(matches!(renderer, Renderer::Secondary(_)), Ordering::Relaxed);
        vec![]
    }
}

pub fn theme(accent: Accent, dark: bool) -> Theme {
    let k = toks(accent, dark);
    Theme::custom(
        format!("Datrix {} {}", if dark { "Graphite" } else { "Paper" }, accent.label()),
        iced::theme::Palette { background: k.chrome, text: k.ink, primary: k.accent, success: k.ok, warning: k.warn, danger: k.danger },
    )
}

// ---- fonts --------------------------------------------------------------------------------------

/// Which palette the fonts follow (Graphite = Geist / JetBrains Mono, Paper = IBM Plex).
static DARK_FONTS: AtomicBool = AtomicBool::new(true);

pub fn set_fonts(dark: bool) {
    DARK_FONTS.store(dark, Ordering::Relaxed);
}

pub const FONT_FILES: [&[u8]; 11] = [
    include_bytes!("../assets/fonts/Geist-Regular.ttf"),
    include_bytes!("../assets/fonts/Geist-Medium.ttf"),
    include_bytes!("../assets/fonts/Geist-SemiBold.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Bold.ttf"),
    include_bytes!("../assets/fonts/IBMPlexSans-Regular.ttf"),
    include_bytes!("../assets/fonts/IBMPlexSans-Medium.ttf"),
    include_bytes!("../assets/fonts/IBMPlexSans-SemiBold.ttf"),
    include_bytes!("../assets/fonts/IBMPlexMono-Regular.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Italic.ttf"),
    include_bytes!("../assets/fonts/IBMPlexMono-Italic.ttf"),
];

fn weighted(name: &'static str, weight: iced::font::Weight) -> Font {
    Font { family: iced::font::Family::Name(name), weight, ..Font::DEFAULT }
}

/// UI font at weight 400.
pub fn ui() -> Font {
    weighted(if DARK_FONTS.load(Ordering::Relaxed) { "Geist" } else { "IBM Plex Sans" }, iced::font::Weight::Normal)
}
pub fn medium() -> Font {
    weighted(if DARK_FONTS.load(Ordering::Relaxed) { "Geist" } else { "IBM Plex Sans" }, iced::font::Weight::Medium)
}
pub fn semibold() -> Font {
    weighted(if DARK_FONTS.load(Ordering::Relaxed) { "Geist" } else { "IBM Plex Sans" }, iced::font::Weight::Semibold)
}
pub fn mono() -> Font {
    weighted(if DARK_FONTS.load(Ordering::Relaxed) { "JetBrains Mono" } else { "IBM Plex Mono" }, iced::font::Weight::Normal)
}
/// Italic mono (NULL cells, comments).
pub fn mono_italic() -> Font {
    Font { style: iced::font::Style::Italic, ..mono() }
}
pub fn mono_bold() -> Font {
    weighted(if DARK_FONTS.load(Ordering::Relaxed) { "JetBrains Mono" } else { "IBM Plex Mono" }, iced::font::Weight::Bold)
}

/// `text()` in the UI font of the current palette. Import as `use crate::theme::txt as text;`.
pub fn txt<'a>(s: impl text::IntoFragment<'a>) -> text::Text<'a> {
    text(s).font(ui())
}

// ---- buttons ------------------------------------------------------------------------------------

fn rounded(r: f32) -> Border {
    Border { radius: Radius::from(r), ..Border::default() }
}

fn bordered(color: Color, r: f32) -> Border {
    Border { color, width: 1.0, radius: Radius::from(r) }
}

fn flat(bg: Option<Color>, fg: Color, border: Border) -> button::Style {
    button::Style { background: bg.map(Background::Color), text_color: fg, border, shadow: Shadow::default(), snap: true }
}

fn hot(st: button::Status) -> bool {
    matches!(st, button::Status::Hovered | button::Status::Pressed)
}

/// The one filled button on a screen.
pub fn primary(t: &Theme, st: button::Status) -> button::Style {
    let k = tok(t);
    if matches!(st, button::Status::Disabled) {
        return flat(Some(k.hover), k.faint, rounded(R));
    }
    let bg = if hot(st) { mix(k.accent, if luma(k.panel) < 0.5 { Color::WHITE } else { Color::BLACK }, 0.12) } else { k.accent };
    flat(Some(bg), k.on_accent, rounded(R))
}

/// Secondary action: outlined, transparent fill.
pub fn subtle(t: &Theme, st: button::Status) -> button::Style {
    let k = tok(t);
    match st {
        button::Status::Disabled => flat(None, k.faint, bordered(k.divider, R)),
        _ => flat(if hot(st) { Some(k.hover) } else { None }, k.ink, bordered(k.line, R)),
    }
}

/// Text-only button that gains a tone on hover.
pub fn ghost(t: &Theme, st: button::Status) -> button::Style {
    let k = tok(t);
    match st {
        button::Status::Hovered | button::Status::Pressed => flat(Some(k.hover), k.ink, rounded(R)),
        button::Status::Disabled => flat(None, k.faint, rounded(R)),
        _ => flat(None, k.dim, rounded(R)),
    }
}

pub fn danger_ghost(t: &Theme, st: button::Status) -> button::Style {
    let k = tok(t);
    if hot(st) { flat(Some(k.danger_bg), k.danger, rounded(R)) } else { flat(None, k.dim, rounded(R)) }
}

pub fn danger(t: &Theme, st: button::Status) -> button::Style {
    let k = tok(t);
    if matches!(st, button::Status::Disabled) {
        return flat(Some(k.hover), k.faint, rounded(R));
    }
    let bg = if hot(st) { mix(k.danger, Color::WHITE, 0.1) } else { k.danger };
    flat(Some(bg), Color::WHITE, rounded(R))
}

/// Editor-tab button: transparent, the strip cell around it carries the background.
pub fn tab_btn(active: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |t, st| {
        let k = tok(t);
        flat(None, if active || hot(st) { k.ink } else { k.dim }, rounded(0.0))
    }
}

/// A tab cell in the strip: the active one joins the editor surface, the others recede.
pub fn tab_cell(active: bool, over: bool) -> impl Fn(&Theme) -> container::Style {
    move |t| {
        let k = tok(t);
        let bg = if active { Some(k.panel) } else if over { Some(k.hover) } else { None };
        container::Style { background: bg.map(Background::Color), ..Default::default() }
    }
}

/// Segmented-control segment.
pub fn segment(active: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |t, st| {
        let k = tok(t);
        let (bg, fg) = if active { (Some(k.line), k.ink) } else if hot(st) { (Some(k.hover), k.ink) } else { (None, k.dim) };
        flat(bg, fg, rounded(R - 1.0))
    }
}

/// Frame around a segmented control.
pub fn segmented(t: &Theme) -> container::Style {
    let k = tok(t);
    container::Style { border: bordered(k.line, R), ..Default::default() }
}

/// Underline tab (results strip, dialog tabs): the active one gets a 2px accent underline via [`underline`].
pub fn utab(active: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |t, st| {
        let k = tok(t);
        flat(None, if active || hot(st) { k.ink } else { k.dim }, rounded(0.0))
    }
}

/// 2px selection bar on a tree row's left edge: accent when active, invisible otherwise.
pub fn bar(on: bool) -> impl Fn(&Theme) -> container::Style {
    move |t| container::Style { background: if on { Some(tok(t).accent.into()) } else { None }, border: rounded(1.0), ..Default::default() }
}

/// Outer wrapper of an active tab: accent fill that shows through the wrapper's padding band.
pub fn accent_band(on: bool) -> impl Fn(&Theme) -> container::Style {
    move |t| container::Style { background: if on { Some(tok(t).accent.into()) } else { None }, ..Default::default() }
}

/// The dialog surface without its border and shadow (inside tab rows).
pub fn dialog_surface(t: &Theme) -> container::Style {
    container::Style { background: Some(tok(t).dialog.into()), ..Default::default() }
}

/// A grid cell: transparent, a faint wash on hover, an inset accent outline when selected.
pub fn cell(selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |t, st| {
        let k = tok(t);
        let border = if selected { Border { color: k.accent, width: 1.5, radius: Radius::from(0.0) } } else { Border::default() };
        flat(if hot(st) && !selected { Some(alpha(k.accent, 0.08)) } else { None }, k.ink, border)
    }
}

/// Driver tile (step 1) and settings swatches: bordered, accent border + selection fill when chosen.
pub fn choice(on: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |t, st| {
        let k = tok(t);
        if on {
            flat(Some(k.selection), k.ink, Border { color: k.accent, width: 1.5, radius: Radius::from(R_TILE) })
        } else {
            flat(Some(if hot(st) { mix(k.chrome, k.ink, 0.04) } else { k.chrome }), k.ink, bordered(k.line, R_TILE))
        }
    }
}

/// Tree / nav item row: transparent button, the container around it paints hover and selection.
pub fn row_btn(_: &Theme, _: button::Status) -> button::Style {
    flat(None, Color::TRANSPARENT, rounded(R))
}

pub fn menu_item(danger: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |t, st| {
        let k = tok(t);
        if matches!(st, button::Status::Disabled) {
            return flat(None, k.faint, rounded(R));
        }
        match (hot(st), danger) {
            (true, true) => flat(Some(k.danger_bg), k.danger, rounded(R)),
            (true, false) => flat(Some(k.selection), k.ink, rounded(R)),
            (false, true) => flat(None, k.danger, rounded(R)),
            (false, false) => flat(None, k.ink, rounded(R)),
        }
    }
}

// ---- containers ---------------------------------------------------------------------------------

/// Title bar, toolbars, status bar, dialog footers.
pub fn chrome(t: &Theme) -> container::Style {
    let k = tok(t);
    container::Style { background: Some(k.chrome.into()), text_color: Some(k.ink), ..Default::default() }
}

pub fn sidebar(t: &Theme) -> container::Style {
    let k = tok(t);
    container::Style { background: Some(k.side.into()), text_color: Some(k.ink), ..Default::default() }
}

/// Editor and grid canvas.
pub fn canvas(t: &Theme) -> container::Style {
    let k = tok(t);
    container::Style { background: Some(k.panel.into()), text_color: Some(k.ink), ..Default::default() }
}

/// Tab strip and grid header: sidebar tone.
pub fn strip(t: &Theme) -> container::Style {
    let k = tok(t);
    container::Style { background: Some(k.side.into()), ..Default::default() }
}

/// Grid header (same tone as the strip).
pub fn head(t: &Theme) -> container::Style {
    strip(t)
}

/// Flat, bordered surface (cards, banners, table frames). No shadow, small radius.
pub fn panel(t: &Theme) -> container::Style {
    let k = tok(t);
    container::Style { background: Some(k.panel.into()), border: bordered(k.divider, R_TILE), ..Default::default() }
}

/// Tooltip bubble.
pub fn tip_box(t: &Theme) -> container::Style {
    let k = tok(t);
    container::Style { background: Some(k.dialog.into()), text_color: Some(k.ink), border: bordered(k.line, R), ..Default::default() }
}

/// 1px divider line (use with a fixed width or height of 1).
pub fn divider(t: &Theme) -> container::Style {
    container::Style { background: Some(tok(t).divider.into()), ..Default::default() }
}

pub fn separator(t: &Theme) -> container::Style {
    container::Style { background: Some(tok(t).line.into()), ..Default::default() }
}

/// Current-line highlight in the editor: a faint translucent wash drawn over the line.
pub fn cur_line(t: &Theme) -> container::Style {
    container::Style { background: Some(alpha(tok(t).ink, 0.045).into()), ..Default::default() }
}

/// Grid hairline (cell and row lines).
pub fn divider_grid(t: &Theme) -> container::Style {
    container::Style { background: Some(tok(t).grid_line.into()), ..Default::default() }
}

/// Row-number gutter of the grid.
pub fn gutter(t: &Theme) -> container::Style {
    container::Style { background: Some(tok(t).chrome.into()), ..Default::default() }
}

/// A horizontal 1px divider.
pub fn hline<'a, M: 'a>() -> iced::Element<'a, M> {
    container(iced::widget::Space::new()).width(Length::Fill).height(1).style(divider).into()
}

/// A vertical 1px divider.
pub fn vline<'a, M: 'a>() -> iced::Element<'a, M> {
    container(iced::widget::Space::new()).width(1).height(Length::Fill).style(divider).into()
}

/// Picks a colour from the tokens.
pub type Pick = fn(&Tok) -> Color;

/// Small status tag ("installed", "on"): tinted fill, no big pill.
pub fn chip(color: Pick) -> impl Fn(&Theme) -> container::Style {
    move |t| {
        let c = color(&tok(t));
        container::Style { background: Some(alpha(c, 0.14).into()), text_color: Some(c), border: rounded(3.0), ..Default::default() }
    }
}

pub fn ok(k: &Tok) -> Color {
    k.ok
}
pub fn dim(k: &Tok) -> Color {
    k.dim
}
pub fn accent(k: &Tok) -> Color {
    k.accent
}
pub fn red(k: &Tok) -> Color {
    k.danger
}
pub fn warn(k: &Tok) -> Color {
    k.warn
}
/// Notice banner: green for success, red for errors.
pub fn banner(good: bool) -> impl Fn(&Theme) -> container::Style {
    move |t| {
        let k = tok(t);
        let (bg, fg) = if good { (k.ok_bg, k.ok) } else { (k.danger_bg, k.danger) };
        container::Style { background: Some(bg.into()), text_color: Some(fg), border: rounded(R), ..Default::default() }
    }
}

/// Small round status dot (a container with a fixed size and a full radius).
pub fn dot(on: bool) -> impl Fn(&Theme) -> container::Style {
    move |t| {
        let k = tok(t);
        container::Style { background: Some(if on { k.ok } else { k.faint }.into()), border: rounded(8.0), ..Default::default() }
    }
}

/// Dot in an arbitrary token colour.
pub fn dot_of(color: Pick) -> impl Fn(&Theme) -> container::Style {
    move |t| container::Style { background: Some(color(&tok(t)).into()), border: rounded(8.0), ..Default::default() }
}

/// Hollow dot (not installed).
pub fn dot_hollow(t: &Theme) -> container::Style {
    let k = tok(t);
    container::Style { border: Border { color: k.faint, width: 1.0, radius: Radius::from(8.0) }, ..Default::default() }
}

/// Driver monogram tile.
pub fn mono_tile(t: &Theme) -> container::Style {
    let k = tok(t);
    container::Style { background: Some(k.line.into()), text_color: Some(k.ink), border: rounded(R), ..Default::default() }
}

/// A sidebar / nav row: selection fill when active, a faint selection wash on hover, accent outline as drop target.
pub fn row_bg(active: bool, over: bool, drop: bool) -> impl Fn(&Theme) -> container::Style {
    move |t| {
        let k = tok(t);
        let bg = if drop {
            Some(alpha(k.accent, 0.20))
        } else if active {
            Some(k.selection)
        } else if over {
            Some(alpha(k.selection, 0.5))
        } else {
            None
        };
        let border = if drop { Border { color: k.accent, width: 1.5, radius: Radius::from(R) } } else { rounded(R) };
        container::Style { background: bg.map(Background::Color), text_color: Some(k.ink), border, ..Default::default() }
    }
}

/// Fill of a table-size bar in the sidebar.
pub fn size_bar(t: &Theme) -> container::Style {
    let k = tok(t);
    container::Style { background: Some(iced::Color { a: 0.55, ..k.accent }.into()), border: Border { radius: Radius::from(2.0), ..Default::default() }, ..Default::default() }
}

/// The small "connected" badge on a connection's icon; its ring matches the sidebar so it cuts out.
pub fn badge(t: &Theme) -> container::Style {
    let k = tok(t);
    container::Style { background: Some(k.ok.into()), border: Border { color: k.side, width: 2.0, radius: Radius::from(8.0) }, ..Default::default() }
}

/// Dims the app behind a dialog.
pub fn scrim(t: &Theme) -> container::Style {
    container::Style { background: Some(tok(t).scrim.into()), ..Default::default() }
}

fn float_shadow(k: &Tok) -> Shadow {
    Shadow { color: k.shadow, offset: iced::Vector::new(0.0, 24.0), blur_radius: 70.0 }
}

/// Modal dialog surface: the only place a drop shadow is allowed.
pub fn dialog(t: &Theme) -> container::Style {
    let k = tok(t);
    container::Style {
        background: Some(k.dialog.into()),
        text_color: Some(k.ink),
        border: bordered(k.line, R_DLG),
        shadow: float_shadow(&k),
        ..Default::default()
    }
}

/// Dialog footer: chrome tone with the dialog's bottom corners.
pub fn dialog_foot(t: &Theme) -> container::Style {
    let k = tok(t);
    container::Style {
        background: Some(k.chrome.into()),
        border: Border { radius: Radius { top_left: 0.0, top_right: 0.0, bottom_right: R_DLG, bottom_left: R_DLG }, ..Border::default() },
        ..Default::default()
    }
}

/// Sidebar footer / nav button: selection fill when it is the open page.
pub fn nav_btn(on: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |t, st| {
        let k = tok(t);
        if on { flat(Some(k.selection), k.ink, rounded(R)) } else if hot(st) { flat(Some(k.hover), k.ink, rounded(R)) } else { flat(None, k.dim, rounded(R)) }
    }
}

/// Context menu surface (small shadow, popups only).
pub fn menu_box(t: &Theme) -> container::Style {
    let k = tok(t);
    container::Style {
        background: Some(k.dialog.into()),
        text_color: Some(k.ink),
        border: bordered(k.line, R_TILE),
        shadow: Shadow { color: k.shadow, offset: iced::Vector::new(0.0, 8.0), blur_radius: 24.0 },
        ..Default::default()
    }
}

/// The pill that follows the cursor while dragging.
pub fn ghost_pill(t: &Theme) -> container::Style {
    let k = tok(t);
    container::Style {
        background: Some(k.dialog.into()),
        text_color: Some(k.ink),
        border: bordered(k.accent, R),
        shadow: Shadow { color: k.shadow, offset: iced::Vector::new(0.0, 8.0), blur_radius: 24.0 },
        ..Default::default()
    }
}

// ---- inputs -------------------------------------------------------------------------------------

pub fn input(t: &Theme, st: text_input::Status) -> text_input::Style {
    let k = tok(t);
    let border = match st {
        text_input::Status::Focused { .. } => k.accent,
        text_input::Status::Hovered => mix(k.line, k.ink, 0.2),
        _ => k.line,
    };
    text_input::Style {
        background: k.input.into(),
        border: bordered(border, R),
        icon: k.dim,
        placeholder: k.faint,
        value: k.ink,
        selection: alpha(k.accent, 0.35),
    }
}

pub fn editor(t: &Theme, st: text_editor::Status) -> text_editor::Style {
    let k = tok(t);
    let _ = st;
    text_editor::Style {
        background: Color::TRANSPARENT.into(),
        border: Border::default(),
        placeholder: k.faint,
        value: k.ink,
        selection: alpha(k.accent, 0.30),
    }
}

pub fn pick(t: &Theme, st: pick_list::Status) -> pick_list::Style {
    let k = tok(t);
    let border = match st {
        pick_list::Status::Opened { .. } => k.accent,
        pick_list::Status::Hovered => mix(k.line, k.ink, 0.2),
        _ => k.line,
    };
    pick_list::Style {
        text_color: k.ink,
        placeholder_color: k.faint,
        handle_color: k.dim,
        background: k.input.into(),
        border: bordered(border, R),
    }
}

pub fn pick_menu(t: &Theme) -> menu::Style {
    let k = tok(t);
    menu::Style {
        background: k.dialog.into(),
        border: bordered(k.line, R),
        text_color: k.ink,
        selected_text_color: k.ink,
        selected_background: k.selection.into(),
        shadow: Shadow { color: k.shadow, offset: iced::Vector::new(0.0, 6.0), blur_radius: 16.0 },
    }
}

/// Thin scrollbars that only show as a soft tone.
pub fn scroll(t: &Theme, st: scrollable::Status) -> scrollable::Style {
    let k = tok(t);
    let over = matches!(st, scrollable::Status::Hovered { .. } | scrollable::Status::Dragged { .. });
    let rail = scrollable::Rail {
        background: None,
        border: Border::default(),
        scroller: scrollable::Scroller { background: alpha(k.ink, if over { 0.30 } else { 0.16 }).into(), border: rounded(4.0) },
    };
    scrollable::Style {
        container: container::Style::default(),
        vertical_rail: rail,
        horizontal_rail: rail,
        gap: None,
        auto_scroll: scrollable::AutoScroll { background: k.dialog.into(), border: rounded(R), shadow: Shadow::default(), icon: k.ink },
    }
}

// ---- text ---------------------------------------------------------------------------------------

pub fn t_ink(t: &Theme) -> text::Style {
    text::Style { color: Some(tok(t).ink) }
}
pub fn t_dim(t: &Theme) -> text::Style {
    text::Style { color: Some(tok(t).dim) }
}
pub fn t_faint(t: &Theme) -> text::Style {
    text::Style { color: Some(tok(t).faint) }
}
pub fn t_accent(t: &Theme) -> text::Style {
    text::Style { color: Some(tok(t).accent) }
}
pub fn t_danger(t: &Theme) -> text::Style {
    text::Style { color: Some(tok(t).danger) }
}
pub fn t_ok(t: &Theme) -> text::Style {
    text::Style { color: Some(tok(t).ok) }
}
pub fn t_warn(t: &Theme) -> text::Style {
    text::Style { color: Some(tok(t).warn) }
}
/// Numeric cell values use the syntax-number colour.
pub fn t_num(t: &Theme) -> text::Style {
    text::Style { color: Some(tok(t).syn_number) }
}
/// Large swatch of an accent, for the settings picker.
pub fn swatch(accent: Accent, dark: bool, on: bool) -> impl Fn(&Theme) -> container::Style {
    move |t| {
        let k = tok(t);
        let c = accent.color(dark);
        // Selected: the swatch sits inside a 2px gap ring; the ring is drawn by the wrapper.
        let _ = (on, k);
        container::Style { background: Some(c.into()), border: rounded(10.0), ..Default::default() }
    }
}

/// Ring around the chosen swatch: 1.5px accent ring.
pub fn swatch_ring(accent: Accent, dark: bool, on: bool) -> impl Fn(&Theme) -> container::Style {
    move |_| {
        if on {
            container::Style { border: Border { color: accent.color(dark), width: 2.0, radius: Radius::from(13.0) }, ..Default::default() }
        } else {
            container::Style::default()
        }
    }
}

/// Switch track (24x14) and knob.
pub fn switch_track(on: bool) -> impl Fn(&Theme) -> container::Style {
    move |t| {
        let k = tok(t);
        container::Style { background: Some(if on { k.accent } else { k.line }.into()), border: rounded(7.0), ..Default::default() }
    }
}
pub fn switch_knob(t: &Theme) -> container::Style {
    let k = tok(t);
    container::Style { background: Some(if luma(k.panel) < 0.5 { k.ink } else { Color::WHITE }.into()), border: rounded(5.0), ..Default::default() }
}

// ---- cell backgrounds ----------------------------------------------------------------------------

/// Grid cell wash by state.
pub fn cell_bg(state: CellState) -> impl Fn(&Theme) -> container::Style {
    move |t| {
        let k = tok(t);
        let bg = match state {
            CellState::Plain => None,
            CellState::Row => Some(k.selection),
        };
        container::Style { background: bg.map(Background::Color), ..Default::default() }
    }
}

/// A cell with a staged (unsaved) edit: warm wash, like DBeaver's orange.
pub fn cell_pending(t: &Theme) -> container::Style {
    let k = tok(t);
    container::Style { background: Some(Background::Color(alpha(k.warn, 0.28))), ..Default::default() }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CellState {
    Plain,
    Row,
}

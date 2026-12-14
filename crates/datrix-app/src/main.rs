// Release builds on Windows are GUI programs: without this, Windows opens a console window beside the app.
#![cfg_attr(all(not(debug_assertions), target_os = "windows"), windows_subsystem = "windows")]

mod update;
mod providers;
mod view;
mod er;
mod grid;
mod hints;
mod sqlsplit;
mod tree;
mod icons;
mod menu;
mod theme;

use datrix_application::commands::{delete_keys, delete_row, edit_cell::{self, EditCell}, import_csv, insert_row};
use datrix_application::queries::{admin_sql, autocomplete, key_commands::{self, KeyAction}, browse_table, data_tools::{self, CopyFmt, Op}, export_result, fetch_more, generate_sql, schema_snapshot};
use datrix_core::{Batch, Canceller, ColumnInfo, Connection, ConnectionConfig, Dialect, FieldKind, ForeignKey, Registry, ResultSet, StreamEnd, TableInfo, Value, DbObject};
use datrix_tunnel as tunnel;
use datrix_plugins as plugins;
use datrix_store::{Layout, Store};
use iced::keyboard::{self, key::Named};
use iced::widget::{
    button, container, mouse_area, pick_list, row, scrollable, text, text_editor, text_input, Column, Space,
};
use iced::{Element, Fill, Point, Size, Subscription, Task, Theme};
use std::time::{Duration, Instant};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub(crate) const SIDEBAR_W: f32 = 260.0;
pub(crate) const SIDEBAR_MIN: f32 = 220.0;
pub(crate) const SIDEBAR_MAX: f32 = 420.0;
pub(crate) const CONN_NAME: &str = "conn-name";
pub(crate) const FOLDER_INPUT: &str = "folder-name";

/// Rows one query run reads before it offers "Fetch more".
const ROW_LIMIT: usize = 100_000;
/// "Fetch more" and scrolling through a table stop here so they cannot exhaust memory.
const MAX_ROWS: usize = 1_000_000;

type Conn = Arc<Mutex<Box<dyn Connection>>>;

#[derive(Clone)]
struct ConnBox(Conn, Option<Canceller>);
impl std::fmt::Debug for ConnBox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Conn")
    }
}

#[derive(Clone)]
struct ErBox(Arc<er::Er>);
impl std::fmt::Debug for ErBox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Er")
    }
}

struct ErState {
    session: String,
    data: Option<Result<ErBox, String>>,
    cache: iced::widget::canvas::Cache,
}

/// Keeps an SSH tunnel alive for as long as its session; dropping the last clone closes it.
#[derive(Clone, Default)]
#[allow(dead_code)] // held only for its Drop
struct Hold(Option<Arc<tunnel::Tunnel>>);
impl std::fmt::Debug for Hold {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Tunnel")
    }
}

fn main() -> iced::Result {
    // iced asks wgpu for the high-performance GPU, which wakes a laptop's discrete GPU (battery) and makes
    // the NVIDIA overlay treat Datrix as a game. A database client draws fine on the integrated one;
    // `WGPU_POWER_PREF=high` still picks the discrete GPU.
    if std::env::var_os("WGPU_POWER_PREF").is_none() {
        // SAFETY: first thing in main, before any other thread exists.
        unsafe { std::env::set_var("WGPU_POWER_PREF", "low") };
    }
    // Logs go to stderr; `DATRIX_LOG=debug` (or `datrix_application=debug`) turns them up.
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_env("DATRIX_LOG").unwrap_or_else(|_| "warn".into()))
        .with_writer(std::io::stderr)
        .init();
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
    let mut app = iced::application(|| (App::new(), iced::system::theme().map(Msg::SystemTheme)), App::update, App::view)
        .title(App::title)
        .theme(|a: &App| theme::theme(a.accent, a.dark))
        .subscription(App::subscription)
        .scale_factor(|a: &App| a.scale)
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

/// winit gives the window only a small icon (title bar). The taskbar and Alt-Tab ask for the big one,
/// find none and show Windows' generic app icon, so hand them the exe's embedded icon (build.rs, id 1).
/// The taskbar reads the icon once when its button appears and ignores WM_SETICON afterwards; setting
/// the (unchanged) title makes it redraw the button.
fn set_big_icon(_w: &dyn iced::window::Window) {
    #[cfg(windows)]
    {
        use iced::window::raw_window_handle::RawWindowHandle;
        #[link(name = "user32")]
        unsafe extern "system" {
            fn LoadImageW(inst: isize, name: *const u16, kind: u32, cx: i32, cy: i32, flags: u32) -> isize;
            fn SendMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize;
            fn GetWindowTextW(hwnd: isize, buf: *mut u16, len: i32) -> i32;
            fn SetWindowTextW(hwnd: isize, text: *const u16) -> i32;
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetModuleHandleW(name: *const u16) -> isize;
        }
        const IMAGE_ICON: u32 = 1;
        const LR_DEFAULTSIZE: u32 = 0x40;
        const WM_SETICON: u32 = 0x80;
        const ICON_BIG: usize = 1;
        let Ok(h) = _w.window_handle() else { return };
        let RawWindowHandle::Win32(h) = h.as_raw() else { return };
        // SAFETY: plain Win32 calls on our own window; resource id 1 is passed as MAKEINTRESOURCE(1).
        unsafe {
            let icon = LoadImageW(GetModuleHandleW(std::ptr::null()), std::ptr::without_provenance(1), IMAGE_ICON, 0, 0, LR_DEFAULTSIZE);
            if icon != 0 {
                let hwnd = h.hwnd.get();
                SendMessageW(hwnd, WM_SETICON, ICON_BIG, icon);
                let mut title = [0u16; 512];
                if GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32) > 0 {
                    SetWindowTextW(hwnd, title.as_ptr());
                }
            }
        }
    }
}

/// Is any part of the window on a monitor? (A saved position can point at one that was unplugged.)
fn on_screen(_w: &dyn iced::window::Window) -> bool {
    #[cfg(windows)]
    {
        use iced::window::raw_window_handle::RawWindowHandle;
        #[link(name = "user32")]
        unsafe extern "system" {
            fn MonitorFromWindow(hwnd: isize, flags: u32) -> isize;
        }
        const MONITOR_DEFAULTTONULL: u32 = 0;
        if let Ok(h) = _w.window_handle()
            && let RawWindowHandle::Win32(h) = h.as_raw()
        {
            // SAFETY: a read-only query on our own window.
            return unsafe { MonitorFromWindow(h.hwnd.get(), MONITOR_DEFAULTTONULL) } != 0;
        }
    }
    // ponytail: other platforms trust the saved spot; their window managers mostly pull windows on-screen.
    true
}

/// Smallest window, in UI units: still snaps to half of a 1366/1536-wide laptop screen at Large.
const MIN_W: f32 = 560.0;
const MIN_H: f32 = 400.0;

/// The Size setting as a usable iced scale factor.
fn ui_scale(s: f32) -> f32 {
    if s.is_finite() { s.clamp(0.75, 2.0) } else { 1.15 }
}

/// A drag (splitter, sidebar edge, column, sidebar row) is in progress and needs every mouse move.
static DRAGGING: AtomicBool = AtomicBool::new(false);
static CURSOR_BITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) fn set_dragging(on: bool) {
    DRAGGING.store(on, Ordering::Relaxed);
}

fn store_cursor(p: Point) {
    CURSOR_BITS.store(((p.x.to_bits() as u64) << 32) | p.y.to_bits() as u64, Ordering::Relaxed);
}

/// The last position the mouse was seen at, even though idle moves send no message.
pub(crate) fn cursor_now() -> Point {
    let b = CURSOR_BITS.load(Ordering::Relaxed);
    Point::new(f32::from_bits((b >> 32) as u32), f32::from_bits(b as u32))
}

/// Publisher key that must have signed any driver catalog. Release builds set `DATRIX_PUBLISHER_KEY`
/// (the public half of the production key, see docs/RELEASING.md); the fallback is the DEV key.
const DEV_PUBLISHER_KEY: &str = "6d42be61df0f1b8b829790ff5669be6b0d0a09f490073f99fbcbaf2a93f0edbe";
const PUBLISHER_KEY: &str = match option_env!("DATRIX_PUBLISHER_KEY") {
    Some(k) => k,
    None if cfg!(debug_assertions) => DEV_PUBLISHER_KEY,
    None => panic!("release builds need DATRIX_PUBLISHER_KEY (production public key); see docs/RELEASING.md"),
};
const _: () = assert!(cfg!(debug_assertions) || !str_eq(PUBLISHER_KEY, DEV_PUBLISHER_KEY), "release build must not trust the dev signing key");
// An unset CI variable expands to "" (set but empty), which would compile and then reject every download.
const _: () = assert!(is_hex64(PUBLISHER_KEY), "DATRIX_PUBLISHER_KEY must be a 64-character hex public key (is the repo variable set?)");
const _: () = assert!(cfg!(debug_assertions) || option_env!("DATRIX_CATALOG_URL").is_some(), "release builds need DATRIX_CATALOG_URL");
const _: () = assert!(
    match option_env!("DATRIX_CATALOG_URL") {
        Some(u) => starts_with(u, "https://"),
        None => true,
    },
    "DATRIX_CATALOG_URL must be an https:// URL (is the value empty?)"
);

const fn is_hex64(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if !b[i].is_ascii_hexdigit() {
            return false;
        }
        i += 1;
    }
    b.len() == 64
}

const fn starts_with(s: &str, prefix: &str) -> bool {
    let (s, p) = (s.as_bytes(), prefix.as_bytes());
    if s.len() < p.len() {
        return false;
    }
    let mut i = 0;
    while i < p.len() {
        if s[i] != p[i] {
            return false;
        }
        i += 1;
    }
    true
}

const fn str_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// Where release builds fetch the signed catalog from (`DATRIX_CATALOG_URL` at build time).
const DEFAULT_CATALOG: Option<&str> = option_env!("DATRIX_CATALOG_URL");

/// SQLite is built in; every other driver is an installed plugin.
fn build_registry() -> (Registry, Vec<String>) {
    let mut r = Registry::default();
    r.register(Box::new(datrix_sqlite::SqliteDriver));
    let warnings = plugins::plugins_dir().map(|d| plugins::register_installed(&mut r, &d)).unwrap_or_default();
    (r, warnings)
}

/// A runtime `DATRIX_CATALOG` (path or https URL) wins over the compiled-in default.
fn catalog_source() -> Option<String> {
    std::env::var("DATRIX_CATALOG").ok().filter(|s| !s.is_empty()).or_else(|| DEFAULT_CATALOG.map(String::from))
}

#[derive(Default)]
struct PluginsView {
    open: bool,
    catalog: Option<Result<plugins::Catalog, String>>,
    catalog_loading: bool,
    installed: Vec<plugins::Manifest>,
    /// Catalog JDBC drivers whose jars are installed.
    jdbc: Vec<plugins::JdbcDef>,
    busy: Option<String>,
    /// Live download state while something installs (shown as a bar with Cancel).
    progress: Option<Arc<plugins::Progress>>,
    /// The Java runtime Datrix downloaded, if any.
    java: Option<plugins::JavaDef>,
    /// Java the OS already has (JAVA_HOME / PATH).
    system_java: bool,
    note: Option<Result<String, String>>,
}

/// The catalog JDBC driver a connection uses, if any (`jdbc_driver` option of the generic JDBC plugin).
fn jdbc_preset<'a>(driver: &str, options: &'a BTreeMap<String, String>) -> Option<&'a str> {
    if driver == "jdbc" { options.get("jdbc_driver").map(String::as_str).filter(|s| !s.is_empty()) } else { None }
}

/// Runs blocking driver code on a worker thread; panics inside drivers become errors.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(f).await.unwrap_or_else(|e| Err(format!("driver crashed: {e}")))
}

/// Tables, other objects, and the reason the objects could not be listed (best effort).
type Listing = (Vec<TableInfo>, Vec<DbObject>, Option<String>);

/// What a finished connect hands to the UI thread.
type Connected = (ConnBox, Vec<TableInfo>, (Vec<DbObject>, Option<String>), Hold, Option<Dialect>);

/// Tree objects (schemas, sequences, ...) are best effort: tables still load when they fail, but the
/// reason is returned so the user is told instead of seeing a silently flat tree.
fn objects_or_note(c: &mut dyn Connection) -> (Vec<DbObject>, Option<String>) {
    match c.objects() {
        Ok(o) => (o, None),
        Err(e) => (vec![], Some(format!("Could not list schemas and other objects: {e}"))),
    }
}

/// Asks a generic (ODBC / custom JDBC) server what it is, so quoting matches the real database:
/// a MySQL behind ODBC needs backslash escaping, SQL Server needs `N''`. None = unknown (ANSI).
/// Best guess of the database behind an ODBC connection string from the driver or DSN it names.
fn odbc_guess(cs: &str) -> Option<&'static str> {
    // Only what names the driver or the data source: `Database=postgres_copy` must not make a MySQL look like PostgreSQL.
    let l = cs
        .split(';')
        .filter_map(|p| p.split_once('='))
        .filter(|(k, _)| matches!(k.trim().to_ascii_lowercase().as_str(), "driver" | "dsn"))
        .map(|(_, v)| v.trim().to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join(" ");
    [("sql server", "sqlserver"), ("sqlserver", "sqlserver"), ("mssql", "sqlserver"), ("postgres", "postgresql"), ("mariadb", "mariadb"), ("maria", "mariadb"), ("mysql", "mysql"), ("oracle", "oracle"), ("db2", "db2"), ("clickhouse", "clickhouse"), ("sqlite", "sqlite")]
        .into_iter()
        .find(|(k, _)| l.contains(k))
        .map(|(_, id)| id)
}

fn probe_dialect(c: &mut dyn Connection) -> Option<Dialect> {
    // A stock MySQL answers VERSION() with just "8.0.36", so the last probe asks for the server's comment
    // ("MySQL Community Server - GPL", "mariadb.org binary distribution"), which names the product.
    for q in ["SELECT VERSION()", "SELECT @@VERSION", "SELECT @@version_comment"] {
        if let Ok(rs) = c.execute(q, 1)
            && let Some(Value::Text(t)) = rs.rows.first().and_then(|r| r.first())
            && let Some(d) = Dialect::from_server(t)
        {
            return Some(d);
        }
    }
    None
}

/// Statement that opens a transaction, or None when the database starts one implicitly (Oracle, Db2).
fn begin_sql(d: Dialect) -> Option<&'static str> {
    match d {
        Dialect::SqlServer => Some("BEGIN TRANSACTION"),
        Dialect::Fetch => None,
        _ => Some("BEGIN"),
    }
}

/// Objects whose stored text is a query or command: opening one runs it straight away.
fn runs_on_open(kind: &str) -> bool {
    matches!(kind, "tool" | "job" | "key" | "keypage" | "docindex" | "sys" | "datatype" | "eventtrigger" | "publication" | "subscription" | "tablespace")
}

fn with_conn<T>(c: &Conn, f: impl FnOnce(&mut dyn Connection) -> datrix_core::Result<T>) -> Result<T, String> {
    // A driver panic poisons the mutex; the connection is still usable (or errors normally), so recover.
    let mut g = c.lock().unwrap_or_else(|e| e.into_inner());
    f(g.as_mut()).map_err(|e| e.to_string())
}

/// How long a failed read of columns or foreign keys is left alone.
const RETRY: Duration = Duration::from_secs(5);

struct Session {
    name: String,
    conn: Conn,
    /// Dialect found by asking the server, for generic ODBC / custom JDBC connections.
    dialect: Option<Dialect>,
    _tunnel: Hold,
    tables: Vec<TableInfo>,
    /// Schemas, sequences, functions, roles... for the browser tree.
    objects: Vec<DbObject>,
    /// Unfolded tree groups (see `tree::rows`).
    nodes: BTreeSet<String>,
    open: BTreeSet<String>,
    cols: BTreeMap<String, Vec<ColumnInfo>>,
    /// Tables whose columns autocomplete asked for, and when that failed, so one that cannot be read is not asked
    /// for at every letter.
    cols_asked: BTreeMap<String, Option<Instant>>,
    /// Foreign keys of the whole database, loaded the first time a table opens (for "go to referenced row") or a JOIN is typed.
    fks: Option<Vec<ForeignKey>>,
    /// When reading them last failed.
    fks_failed: Option<Instant>,
    /// Interrupts the running statement from another thread, when the driver supports it.
    cancel: Option<Canceller>,
    /// Manual commit mode (toolbar): statements run inside a transaction until Commit or Rollback.
    manual: bool,
    /// A transaction is open (manual mode, something ran since the last Commit / Rollback).
    pending: bool,
}

/// Where the rows of a run go.
#[derive(Default)]
enum Load {
    /// A new result.
    #[default]
    Fresh,
    /// Behind the rows already there (their count when the run started).
    Append(usize),
    /// Collected here and swapped in at the end, so the grid keeps its rows and its place meanwhile.
    Replace { rows: ResultSet, keep_selection: bool },
}

/// What a table tab's rows were read with. Later pages must use the same, not a filter typed since.
#[derive(Default)]
struct Browse {
    filter: String,
    order: Vec<(String, bool)>,
    /// `order` ends in a unique key, so a separately read page fits behind the rows already there.
    keyed: bool,
}

struct Tab {
    id: u64,
    title: String,
    session: Option<String>,
    editor: text_editor::Content,
    result: Option<Result<Arc<ResultSet>, String>>,
    widths: Vec<f32>,
    scroll_y: f32,
    view_h: f32,
    running: bool,
    /// Set for tabs opened from the schema tree; enables cell editing when the primary key is known.
    table: Option<String>,
    /// Data / Structure switch and the WHERE condition of a table tab.
    view: TableView,
    filter: String,
    /// Column and direction (true = DESC) of the table preview.
    order: Option<(String, bool)>,
    sql: String,
    selected: Option<(usize, usize)>,
    edit: String,
    /// New-row form (column -> text); empty fields are left to the column default.
    inserting: Option<BTreeMap<String, String>>,
    confirm_delete: bool,
    /// A parsed CSV waiting for the user to confirm the import.
    import: Option<Arc<import_csv::Parsed>>,
    /// Which run the incoming batches belong to; late batches of an older run are dropped.
    run: u64,
    /// Set by Cancel; the worker checks it between batches.
    stop: Option<Arc<AtomicBool>>,
    /// More rows can be fetched with [`Msg::FetchMore`].
    can_more: bool,
    /// What the run in flight does with its rows, and how many its SQL asks for.
    load: Load,
    asked: usize,
    /// The last load of more rows failed or was stopped: scrolling does not try again, the button does.
    hold: bool,
    /// The SQL editor is visible. Tabs opened from the schema tree start with it hidden.
    show_sql: bool,
    /// The cell being edited in place.
    editing: Option<(usize, usize)>,
    /// Staged cell edits (row, col) -> new value (`None` = NULL), written together by Save.
    pending: BTreeMap<(usize, usize), Option<String>>,
    /// Last cell click, to recognise a double click.
    last_click: Option<(usize, usize, std::time::Instant)>,
    /// The other corner of a multi-cell selection; `selected` is the corner the cursor is in.
    anchor: Option<(usize, usize)>,
    /// Side panel with the selected cell's whole value (F7).
    panel: bool,
    /// One row shown as a vertical form instead of the grid.
    record: bool,
    /// Exact number of rows the table (with its filter) holds, once asked for.
    total: Option<u64>,
    browse: Browse,
    /// Bumped whenever the rows a count would describe change, so a count still in flight is dropped.
    count_gen: u32,
    /// What the last write did, for the status line ("3 rows deleted"); the generic message is used when empty.
    changed: Option<String>,
    /// Find-in-results text; Enter jumps to the next cell containing it.
    find: String,
    /// Statements of a running script still to go, and (done, total).
    queue: std::collections::VecDeque<String>,
    script: Option<(usize, usize)>,
}

impl Tab {
    /// A table tab that still waits for the column list before its first rows are read.
    fn awaits_columns(&self) -> bool {
        self.table.is_some() && self.running && self.stop.is_none()
    }

    /// The rows on screen are about to be replaced by fresh ones, so an edit started now would be on old values.
    fn refreshing(&self) -> bool {
        self.awaits_columns() || (self.running && matches!(self.load, Load::Replace { keep_selection: false, .. }))
    }

    /// Less than one screen of loaded rows is left below the visible ones.
    fn near_end(&self) -> bool {
        matches!(&self.result, Some(Ok(rs)) if rs.rows.len() as f32 * grid::ROW_H - (self.scroll_y + self.view_h) < self.view_h)
    }

    /// The selected block as (first row, first col, last row, last col).
    fn span(&self) -> Option<(usize, usize, usize, usize)> {
        let (r, c) = self.selected?;
        let (ar, ac) = self.anchor.unwrap_or((r, c));
        Some((r.min(ar), c.min(ac), r.max(ar), c.max(ac)))
    }

    /// Puts newly read rows in place of the ones shown, keeping the scroll position as far as they reach.
    fn swap_rows(&mut self, rows: ResultSet, keep_selection: bool) {
        if !matches!(&self.result, Some(Ok(old)) if old.columns == rows.columns) {
            self.widths = grid::widths(&rows);
        }
        if !keep_selection || self.span().is_some_and(|(_, _, r, _)| r >= rows.rows.len()) {
            self.selected = None;
            self.anchor = None;
        }
        self.confirm_delete = false; // the armed "click again" was about the old rows
        self.scroll_y = self.scroll_y.min((rows.rows.len() as f32 * grid::ROW_H - self.view_h).max(0.0));
        self.result = Some(Ok(Arc::new(rows)));
    }

    /// Text of a cell as loaded (NULL shows as empty).
    fn original(&self, r: usize, c: usize) -> String {
        match &self.result {
            Some(Ok(rs)) => match rs.rows.get(r).and_then(|row| row.get(c)) {
                Some(Value::Null) | None => String::new(),
                Some(v) => v.to_string(),
            },
            _ => String::new(),
        }
    }

    fn original_is_null(&self, r: usize, c: usize) -> bool {
        matches!(&self.result, Some(Ok(rs)) if matches!(rs.rows.get(r).and_then(|row| row.get(c)), Some(Value::Null)))
    }

    /// Text a cell should open with: its staged value if it has one.
    fn current(&self, r: usize, c: usize) -> String {
        match self.pending.get(&(r, c)) {
            Some(v) => v.clone().unwrap_or_default(),
            None => self.original(r, c),
        }
    }

    /// Moves the text box content into the staged edits (or drops the stage when it equals the loaded value)
    /// and closes the text box.
    fn stage(&mut self) {
        if let Some((r, c)) = self.editing.take() {
            // Untouched text box (even over a staged NULL): nothing to do.
            if self.edit != self.current(r, c) {
                if self.edit == self.original(r, c) {
                    self.pending.remove(&(r, c));
                } else {
                    self.pending.insert((r, c), Some(self.edit.clone()));
                }
            }
        }
    }
}

struct Form {
    original: Option<String>,
    name: String,
    driver: String,
    values: BTreeMap<String, String>,
    note: Option<Result<String, String>>,
    busy: bool,
    folder: String,
    step: Step,
    /// The chosen driver is not installed: show the install prompt instead of failing.
    need_install: bool,
    /// What to do as soon as that install finishes.
    after: Option<After>,
    /// Connect through an SSH tunnel; off means the ssh_* values are ignored and dropped on save.
    ssh_on: bool,
    ui: FormUi,
    /// Why the saved password could not be read on Edit (blank password then means "keep").
    pw_note: Option<String>,
    /// The user asked to delete the stored password on Save.
    clear_pw: bool,
}

/// View-only state of the new-connection dialog.
#[derive(Default)]
struct FormUi {
    tab: FormTab,
    /// Step 1: the highlighted driver tile.
    sel: Option<String>,
    search: String,
    kind: DriverKind,
    /// Last tile click, to recognise a double click.
    last: Option<(String, std::time::Instant)>,
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum FormTab {
    #[default]
    General,
    Ssh,
    Tls,
    Advanced,
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum DriverKind {
    #[default]
    All,
    Relational,
    Analytics,
    Generic,
}

/// Light, dark, or follow the operating system.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum ThemeMode {
    #[default]
    System,
    Dark,
    Light,
}

impl ThemeMode {
    fn key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }

    fn from_key(k: &str) -> Self {
        match k {
            "dark" => Self::Dark,
            "light" => Self::Light,
            _ => Self::System,
        }
    }
}

/// What a table tab shows.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum TableView {
    #[default]
    Data,
    Structure,
}

/// Tabs under the query results.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum ResTab {
    #[default]
    Results,
    Messages,
}

/// Filter of the Drivers page.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum DrvFilter {
    #[default]
    All,
    Installed,
    Updates,
}

/// New-connection wizard: first pick the database, then fill in its fields.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Pick,
    /// Native, JDBC or ODBC for the chosen database (skipped when there is only one way).
    Driver,
    Fields,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum After {
    Connect,
    Test,
    Save,
}

/// What a right-click landed on.
#[derive(Debug, Clone)]
enum Target {
    Conn(String),
    Folder(String),
    Table(String, String),
    /// A column under an unfolded table of the sidebar: (session, table, column).
    TreeColumn(String, String, String),
    /// A schema node: (session, schema).
    Schema(String, String),
    /// A heading of the tree (Tables, Views, Roles...): (session, what it holds, its schema or empty).
    Group(String, tree::Kind, String),
    /// Any other object of the tree, databases included.
    Object(String, DbObject),
    /// A Redis / Valkey key: (session, key name). By name, so a sidebar refresh under an open menu cannot point it
    /// at another key.
    Key(String, String),
    /// A key folder: (session, prefix, keys listed in it). The prefix is empty for the Keys heading.
    KeyGroup(String, String, usize),
    /// A grid column header of the active tab.
    Column(String),
    /// A cell (row, column) of the active tab's grid.
    Cell(usize, usize),
    /// More export formats for the active result.
    Export,
    Blank,
}

struct Menu {
    target: Target,
    at: Point,
    /// Index of the submenu item currently open.
    sub: Option<usize>,
    /// Sidebar row it was opened on, kept lit while the menu is up.
    row: Option<String>,
}

/// A sidebar drag in progress. `key` is the row ("c:name" / "f:path"); it only becomes `live`
/// once the cursor has moved a few pixels, so plain clicks stay clicks.
struct Drag {
    key: String,
    start: Point,
    live: bool,
}

/// A dialog asking before something destructive; `then` runs on "yes".
struct Confirm {
    text: String,
    ok: &'static str,
    then: Msg,
}

/// Inline name box under the CONNECTIONS header: create `parent/name`, or rename `target`.
struct FolderEdit {
    target: Option<String>,
    parent: String,
    name: String,
}

/// Pick-list entry for a folder path ("" = top level).
#[derive(Debug, Clone, PartialEq, Eq)]
struct FolderOpt(String);
impl std::fmt::Display for FolderOpt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_empty() { "(top level)" } else { &self.0 })
    }
}

struct App {
    filter: String,
    /// Height of the SQL editor in px, and the drag in progress (start y, start height).
    editor_h: f32,
    split: Option<(f32, f32)>,
    /// Connections being opened (saved name, or `name / database`), shown with a spinner in the tree.
    connecting: BTreeSet<String>,
    /// The tab that asked for each in-flight connection; it is the one bound when the connect lands.
    connect_tab: BTreeMap<String, u64>,
    /// Spinner angle, advanced by `Tick`.
    spin: f32,
    /// Sidebar width and the (cursor x, width) it was grabbed at.
    side_w: f32,
    side_drag: Option<(f32, f32)>,
    /// Grid column being resized: (column, cursor x, width) at grab time.
    col_drag: Option<(usize, f32, f32)>,
    res_tab: ResTab,
    drv_filter: DrvFilter,
    drv_search: String,
    /// The theme in effect; follows the OS while `mode` is System.
    dark: bool,
    mode: ThemeMode,
    accent: theme::Accent,
    /// UI zoom (iced scale factor) from the Size setting.
    scale: f32,
    /// The first window size arrived and was checked against the screen.
    fitted: bool,
    /// The window's normal rectangle (screen points) and maximized flag, saved on close.
    placement: Option<datrix_store::WindowState>,
    /// A connection picked while the active tab showed another one's table: the next new tab uses it.
    wanted: Option<String>,
    settings: bool,
    /// Sidebar row under the mouse ("c:name" / "f:path"); its actions are only shown then.
    hover: Option<String>,
    cursor: Point,
    win: Size,
    menu: Option<Menu>,
    drag: Option<Drag>,
    confirm: Option<Confirm>,
    /// The next Run script skips the destructive-command question (the user just answered it).
    script_confirmed: bool,
    /// Sidebar row last clicked ("c:name", "f:path" or "t:conn/table").
    picked: Option<String>,
    layout: Layout,
    collapsed: BTreeSet<String>,
    folder_edit: Option<FolderEdit>,
    /// Connected connections whose table list is folded away.
    shut_conns: BTreeSet<String>,
    /// What an ODBC connection turned out to be (`postgresql`, `sqlserver`...), remembered across runs so its
    /// logo shows before it is connected. A DSN name says nothing about the database behind it.
    products: BTreeMap<String, String>,
    /// Sidebar shows the server's own schemas, databases and tables (pg_catalog, sys, sqlite_*...).
    show_system: bool,
    mods: keyboard::Modifiers,
    registry: Arc<Registry>,
    store: Option<Store>,
    saved: Vec<ConnectionConfig>,
    sessions: Vec<Session>,
    tabs: Vec<Tab>,
    active: u64,
    next_id: u64,
    form: Option<Form>,
    plugins: PluginsView,
    /// Every tab was closed: show the empty state (a hidden placeholder tab keeps the rest simple).
    home: bool,
    er: Option<ErState>,
    status: String,
    /// The SQL editor's open suggestion list, and where its caret was last drawn (None without focus).
    hints: Option<hints::Hints>,
    caret: Option<Point>,
}

#[derive(Debug, Clone)]
enum Msg {
    TableView(TableView),
    TableFilter(String),
    ApplyFilter,
    Refresh,
    Filter(String),
    WinClose,
    SplitStart,
    ResTab(ResTab),
    FormTab(FormTab),
    DriverSearch(String),
    DriverKind(DriverKind),
    SelectDriver(String),
    ContinueDriver,
    DrvFilter(DrvFilter),
    DrvSearch(String),
    FormSaveConnect,
    ToggleTheme,
    SetAccent(theme::Accent),
    SetScale(f32),
    Monitor(Option<Size>),
    SetMode(ThemeMode),
    SystemTheme(iced::theme::Mode),
    ShowSettings,
    CloseSettings,
    Hover(String),
    HoverOff(String),
    Noop,
    Cursor(Point),
    Resized(Size),
    GlobalUp,
    Escape,
    RowDown(String),
    MenuOpen(Target),
    MenuPick(Box<Msg>),
    MenuSub(Option<usize>),
    Ask(String, &'static str, Box<Msg>),
    ConfirmYes,
    ConfirmNo,
    ClickTable(String, String),
    GenSql(String, String, generate_sql::Kind),
    ToggleSystem,
    /// Opens the stored definition of a table or view in a new tab: (session, name, is a view).
    ShowDdl(String, String, bool),
    DdlReady(String, String, Result<String, String>),
    SqlReady(String, String, generate_sql::Kind, Result<Vec<ColumnInfo>, String>),
    NewScript(String),
    RefreshConn(String),
    /// Opens a statement or command in a new tab for review, without running it: (session, tab title, text).
    Script(String, String, String),
    /// Runs a key command now, then reloads the key list: (session, command).
    KeyRun(String, String),
    KeyDone(String, Result<String, String>),
    /// Finds every key under a prefix, then asks before deleting them: (session, prefix).
    CountKeys(String, String),
    KeysCounted(String, String, Result<Vec<String>, String>),
    DeleteKeys(String, Vec<String>),
    /// Runs a statement the user confirmed (FLUSHALL...): (tab, statement).
    RunConfirmed(u64, String),
    CopyText(String),
    ShowPlugins,
    ClosePlugins,
    CatalogLoaded(Result<plugins::Catalog, String>),
    InstallPlugin(plugins::CatalogEntry),
    PluginInstalled(Result<plugins::Manifest, String>),
    /// Install a catalog JDBC driver's jars (and the generic JDBC plugin first, when it is missing).
    InstallJdbc(Box<plugins::JdbcDef>, Option<plugins::CatalogEntry>, Option<Box<plugins::JavaDef>>),
    InstallJava(Box<plugins::JavaDef>),
    RemoveJava,
    CancelInstall,
    Tick,
    SideStart,
    ColStart(usize),
    ColMenu(usize),
    OrderBy(String, Option<bool>),
    JdbcInstalled(Result<String, String>),
    RemoveJdbc(String),
    RemovePlugin(String),
    Edit(text_editor::Action),
    Run,
    RunScript,
    RunScriptConfirmed,
    Explain,
    ToggleSql,
    StartEdit,
    /// Write every staged cell edit.
    SaveEdits,
    /// Open the UPDATE statements the staged edits would run, in a new tab (nothing is executed).
    PreviewEdits,
    /// Drop every staged cell edit.
    DiscardEdits,
    CloseActive,
    Stream(u64, u64, StreamEvent),
    CancelRun,
    FetchMore,
    NewTab,
    /// Toolbar: manual (true) or automatic commit for a connection.
    TxMode(String, bool),
    Commit(String),
    /// Disconnect without asking (the caller already did, or there is nothing pending).
    DisconnectNow(String),
    /// Quit without asking.
    WinCloseNow,
    /// The window moved: its new spot is the one to reopen at (unless it moved because it was maximized).
    WinMoved,
    /// Window position for a size taken at that moment (`true`: then save and close).
    Placed(Option<Point>, Size, bool),
    /// ...and whether it is maximized.
    Track(Option<Point>, Size, bool, bool),
    Rollback(String),
    TxDone(String, &'static str, Result<(), String>),
    CloseTab(u64),
    SelectTab(u64),
    /// The wheel turned over the tab strip.
    TabWheel(iced::mouse::ScrollDelta),
    Scrolled(scrollable::Viewport),
    Connect(String),
    Connected(String, Result<Connected, String>),
    Disconnect(String),
    Refreshed(String, Result<Listing, String>),
    ToggleNode(String, String),
    OpenObject(String, usize),
    ToggleTable(String, String),
    ColumnsLoaded(String, String, Result<Vec<ColumnInfo>, String>),
    OpenTable(String, String),
    /// A table tab on its Structure page.
    OpenStructure(String, String),
    NewConn,
    NewConnIn(String),
    NewFolder(String),
    RenameFolder(String),
    DeleteFolder(String),
    ToggleFolder(String),
    FolderName(String),
    FolderOk,
    FolderCancel,
    FormFolder(FolderOpt),
    RetryCatalog,
    EditConn(String),
    DeleteConn(String),
    FormName(String),
    PickDriver(String),
    /// Switch the open form to another way of reaching the same database (native, JDBC, ODBC).
    SetVariant(String),
    /// Driver step done: on to the connection fields.
    ConfirmDriver,
    FormBack,
    FormSsh(bool),
    FormToggle(String, bool),
    FormField(String, String),
    FormSave,
    FormClearPw,
    FormTest,
    TestDone(Result<(), String>),
    FormCancel,
    Browse(String),
    ShowEr(String),
    ErLoaded(String, Result<ErBox, String>),
    CloseEr,
    StartImport,
    /// Sidebar: opens the table, then asks for the file.
    ImportTable(String, String),
    ImportParsed(u64, Result<Option<Arc<import_csv::Parsed>>, String>),
    DoImport,
    CancelImport,
    ImportDone(u64, Result<(usize, bool), String>),
    Accept(usize),
    /// Ctrl+Space: suggest here.
    Suggest,
    HintKey(hints::HintKey),
    /// Columns read for autocomplete: (session, table, result).
    HintCols(String, String, Result<Vec<ColumnInfo>, String>),
    Caret(Option<Point>),
    SelectCell(usize, usize),
    EditText(String),
    Apply(bool),
    Applied(u64, bool, Result<(), String>),
    StartInsert,
    CancelInsert,
    InsertField(String, String),
    DoInsert,
    DeleteRow,
    FormCancelBrowse,
    Export(Fmt),
    /// Export every row the table's filter selects, not just the page on screen.
    ExportAll(Fmt),
    /// Sidebar: export every row of a table without opening it.
    ExportTable(String, String, Fmt),
    /// Shift / Ctrl state, for clicks that extend a selection.
    Mods(keyboard::Modifiers),
    /// Click on a row number: select the whole row (Shift extends).
    SelectRow(usize),
    SelectAll,
    /// Arrow / Page / Home / End keys: (rows, columns, extend). Big steps are +-1000.
    MoveSel(i32, i32, bool),
    /// Copy the selection (format, with column names).
    CopySel(CopyFmt, bool),
    /// Right click on a cell.
    CellMenu(usize, usize),
    /// Filter the table by a cell (row, column, comparison).
    FilterBy(usize, usize, Op),
    /// Delete key: stage NULL in every selected cell.
    NullSel,
    /// Ctrl+V: read the clipboard, then [`Msg::PasteText`].
    Paste,
    PasteText(Option<String>),
    /// New-row form pre-filled with the selected row (keys left empty).
    DuplicateRow,
    TogglePanel,
    ToggleRecord,
    CountRows,
    /// Previous (-1) / next (+1) page of the table preview.
    Counted(u64, u32, Result<u64, String>),
    /// Enter / F2 in the grid: edit the selected cell unless a dialog or page is on top.
    EditKey,
    /// Enter outside text boxes: continues the wizard's driver step, else edits the selected cell.
    EnterKey,
    /// Tab / Shift+Tab outside the SQL editor: next / previous text box (dialogs, wizard, filters).
    FocusNext(bool),
    /// Header click: none -> ascending -> descending -> none.
    SortCycle(usize),
    FindText(String),
    FindNext,
    /// Open the row a foreign key cell points at (row, column).
    FollowFk(usize, usize),
    /// Open a child table filtered to the rows that reference this one (row, fk index into the session list).
    FollowRef(usize, usize),
    FksLoaded(String, Result<Vec<ForeignKey>, String>),
    Exported(Result<Option<String>, String>),
}

/// What the query worker thread sends back while a result streams in.
#[derive(Debug, Clone)]
enum StreamEvent {
    Batch(Batch),
    End(Result<StreamEnd, String>),
}

#[derive(Debug, Clone, Copy)]
enum Fmt {
    Csv,
    Json,
    Tsv,
    Sql,
    Markdown,
}

impl App {
    fn new() -> Self {
        Self::with_store(Store::open_default())
    }

    fn with_store(store: Result<Store, datrix_store::StoreError>) -> Self {
        let (store, saved, mut status) = match store {
            Ok(s) => match s.migrate_embedded().and_then(|_| s.list()) {
                Ok(l) => (Some(s), l, "Ready".to_string()),
                Err(e) => (Some(s), vec![], format!("Could not read saved connections: {e}")),
            },
            Err(e) => (None, vec![], format!("Saved connections unavailable: {e}")),
        };
        let layout = match store.as_ref().map(|s| s.layout()) {
            Some(Ok(l)) => l,
            Some(Err(e)) => {
                status = format!("Could not read connection folders: {e}");
                Layout::default()
            }
            None => Layout::default(),
        };
        let ui = store.as_ref().map(|s| s.ui_settings()).unwrap_or_default();
        theme::set_fonts(ui.dark);
        let (reg, warnings) = build_registry();
        let status = warnings.first().cloned().unwrap_or(status);
        let mut app = Self {
            filter: String::new(),
            editor_h: 236.0,
            split: None,
            connecting: BTreeSet::new(),
            connect_tab: BTreeMap::new(),
            spin: 0.0,
            side_w: SIDEBAR_W,
            side_drag: None,
            col_drag: None,
            res_tab: ResTab::default(),
            drv_filter: DrvFilter::default(),
            drv_search: String::new(),
            dark: ui.dark,
            mode: ThemeMode::from_key(&ui.mode),
            accent: theme::Accent::from_key(&ui.look),
            scale: ui_scale(ui.scale),
            fitted: false,
            wanted: None,
            placement: ui.window,
            settings: false,
            hover: None,
            cursor: Point::ORIGIN,
            win: Size::new(1180.0, 720.0),
            menu: None,
            drag: None,
            confirm: None,
            script_confirmed: false,
            picked: None,
            layout,
            collapsed: BTreeSet::new(),
            folder_edit: None,
            shut_conns: BTreeSet::new(),
            products: store.as_ref().map(|s| s.products()).unwrap_or_default(),
            show_system: false,
            mods: keyboard::Modifiers::default(),
            registry: Arc::new(reg),
            plugins: PluginsView { jdbc: plugins::jdbc::jdbc_dir().map(|d| plugins::jdbc::installed_jdbc(&d)).unwrap_or_default(), system_java: plugins::java::system_java().is_some(), java: plugins::java::java_dir().and_then(|d| plugins::java::installed_java(&d)).map(|(d, _)| d), ..Default::default() },
            home: false,
            er: None,
            hints: None,
            caret: None,
            store,
            saved,
            sessions: vec![],
            tabs: vec![],
            active: 0,
            next_id: 1,
            form: None,
            status,
        };
        // Start on the empty state: a query needs a connection, which the user picks first.
        app.add_tab("Query 1".into(), "", None);
        app.home = true;
        app
    }

    /// "New query" needs a connection: the active tab's (or the kept placeholder's) session.
    fn can_new_query(&self) -> bool {
        self.active_tab().session.is_some()
    }

    fn add_tab(&mut self, title: String, sql: &str, session: Option<String>) -> u64 {
        // A new tab is meant to be seen: leave the pages drawn in its place.
        self.er = None;
        self.plugins.open = false;
        if self.home {
            // Leaving the empty state: drop the hidden placeholder tab.
            self.tabs.clear();
            self.home = false;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.tabs.push(Tab {
            id,
            title,
            session,
            editor: text_editor::Content::with_text(sql),
            result: None,
            widths: vec![],
            scroll_y: 0.0,
            view_h: 600.0,
            running: false,
            table: None,
            view: TableView::default(),
            filter: String::new(),
            order: None,
            sql: sql.to_string(),
            selected: None,
            edit: String::new(),
            inserting: None,
            confirm_delete: false,
            import: None,
            run: 0,
            stop: None,
            can_more: false,
            load: Load::Fresh,
            asked: 0,
            hold: false,
            show_sql: true,
            editing: None,
            pending: BTreeMap::new(),
            last_click: None,
            anchor: None,
            panel: false,
            record: false,
            total: None,
            find: String::new(),
            browse: Browse::default(),
            count_gen: 0,
            changed: None,
            queue: Default::default(),
            script: None,
        });
        self.active = id;
        id
    }

    /// Points a tab at a session. A tab showing a table keeps its session (its rows, keys and
    /// refresh SQL belong to it); any other tab drops its stale result when the session changes.
    fn bind_session(&mut self, tab: u64, name: &str) {
        self.wanted = None;
        let Some(t) = self.tab(tab) else { return };
        if t.session.as_deref() == Some(name) {
            return;
        }
        if t.table.is_some() {
            self.status = format!("This tab shows a table of {}; a new tab (Ctrl+T) uses {name}", t.session.as_deref().unwrap_or("another connection"));
            self.wanted = Some(name.to_string());
            return;
        }
        t.session = Some(name.to_string());
        t.result = None;
        t.selected = None;
        t.editing = None;
        t.pending.clear();
    }

    /// Sessions of a connection (itself and its `name / database` ones) holding uncommitted changes.
    fn pending_sessions(&self, name: &str) -> Vec<String> {
        let nested = format!("{name} / ");
        self.sessions.iter().filter(|s| s.pending && (s.name == name || s.name.starts_with(&nested))).map(|s| s.name.clone()).collect()
    }

    fn tab(&mut self, id: u64) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }
    fn active_tab(&self) -> &Tab {
        self.tabs.iter().find(|t| t.id == self.active).unwrap_or(&self.tabs[0])
    }
    fn session(&self, name: &str) -> Option<&Session> {
        self.sessions.iter().find(|s| s.name == name)
    }
    /// The driver's own fields once installed; the built-in table before that, so the form can be
    /// filled in (and the password stored) before any download.
    fn fields_of(&self, driver: &str) -> Vec<datrix_core::FieldSpec> {
        self.registry.get(driver).map(|d| d.fields()).unwrap_or_else(|| datrix_core::known_fields(driver))
    }

    /// Like [`Self::fields_of`], but a catalog JDBC connection (`jdbc_driver` set) has its own list.
    fn fields_for(&self, driver: &str, options: &BTreeMap<String, String>) -> Vec<datrix_core::FieldSpec> {
        match jdbc_preset(driver, options) {
            Some(p) => {
                let mut v = datrix_core::known_fields("jdbc-preset");
                v.retain(|s| s.key != "tls" || plugins::jdbc::tls_off_suffix(p).is_some());
                v
            }
            None => self.fields_of(driver),
        }
    }

    /// The plugin itself, or (for a catalog JDBC driver) its jars, are not installed.
    fn driver_missing(&self, driver: &str, options: &BTreeMap<String, String>) -> bool {
        self.registry.get(driver).is_none() || jdbc_preset(driver, options).is_some_and(|id| !self.plugins.jdbc.iter().any(|d| d.id == id))
    }

    /// A pick id (`postgres`, `jdbc:oracle`) whose driver or jars are not installed.
    fn pick_missing(&self, pick: &str) -> bool {
        let (d, p) = providers::split_pick(pick);
        let o: BTreeMap<String, String> = p.map(|(k, v)| (k.to_string(), v)).into_iter().collect();
        self.driver_missing(&d, &o)
    }

    /// Driver id and starting field values of a pick id.
    fn pick_defaults(&self, pick: &str) -> (String, BTreeMap<String, String>) {
        let (driver, preset) = providers::split_pick(pick);
        let mut defaults: BTreeMap<String, String> = BTreeMap::new();
        if let Some((k, v)) = &preset {
            defaults.insert(k.to_string(), v.clone());
        }
        for f in self.fields_for(&driver, &defaults) {
            defaults.insert(f.key.to_string(), f.default.to_string());
        }
        // A provider's ODBC variant starts from a connection string naming its installed driver.
        if let Some(("odbc_provider", p)) = preset.as_ref().map(|(k, v)| (*k, v.as_str()))
            && let Some(d) = providers::odbc_driver(p)
        {
            let (port, db) = providers::odbc_defaults(p);
            defaults.insert("connection_string".into(), providers::odbc_conn_string(p, d, "localhost", port, db));
        }
        // The catalog's port when it is loaded, else the built-in table, so the field is never blank.
        if let Some(p) = preset.as_ref().filter(|(k, _)| *k == "jdbc_driver").map(|(_, v)| v.as_str()) {
            let port = self.jdbc_def(p).map(|d| d.default_port.clone()).filter(|s| !s.is_empty()).or_else(|| providers::jdbc_default_port(p).map(String::from));
            if let Some(port) = port {
                defaults.insert("port".into(), port);
            }
        }
        (driver, defaults)
    }

    /// A catalog JDBC definition: the newest one from the catalog, else the installed copy.
    fn jdbc_def(&self, id: &str) -> Option<&plugins::JdbcDef> {
        let cat = self.plugins.catalog.as_ref().and_then(|c| c.as_ref().ok());
        cat.and_then(|c| c.jdbc.iter().find(|d| d.id == id)).or_else(|| self.plugins.jdbc.iter().find(|d| d.id == id))
    }

    fn subscription(&self) -> Subscription<Msg> {
        use iced::{event, mouse, window, Event};
        let tick = if self.plugins.progress.is_some() || self.plugins.catalog_loading || !self.connecting.is_empty() { iced::time::every(std::time::Duration::from_millis(150)).map(|_| Msg::Tick) } else { Subscription::none() };
        let events = event::listen_with(|e, status, _| match e {
            // Every move is recorded, but only a drag turns it into a message: each message rebuilds the whole
            // view (grid, tree, toolbar), which must not happen whenever the mouse merely passes over the window.
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                store_cursor(position);
                DRAGGING.load(Ordering::Relaxed).then_some(Msg::Cursor(position))
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => Some(Msg::GlobalUp),
            // No row or cell took the right click: it only closes an open menu.
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) if status == event::Status::Ignored => Some(Msg::MenuPick(Box::new(Msg::Noop))),
            Event::Window(window::Event::Resized(s)) | Event::Window(window::Event::Opened { size: s, .. }) => Some(Msg::Resized(s)),
            Event::Window(window::Event::Moved(_)) => Some(Msg::WinMoved),
            Event::Keyboard(keyboard::Event::KeyPressed { key: keyboard::Key::Named(Named::Escape), .. }) => Some(Msg::Escape),
            Event::Keyboard(keyboard::Event::KeyPressed { key: keyboard::Key::Named(Named::F2), .. }) => Some(Msg::EditKey),
            Event::Keyboard(keyboard::Event::KeyPressed { key: keyboard::Key::Character(c), modifiers, .. }) if modifiers.command() && c.as_str() == "w" => Some(Msg::CloseActive),
            Event::Keyboard(keyboard::Event::KeyPressed { key: keyboard::Key::Character(c), modifiers, .. }) if modifiers.command() && c.as_str() == "t" => Some(Msg::NewTab),
            Event::Keyboard(keyboard::Event::ModifiersChanged(m)) => Some(Msg::Mods(m)),
            Event::Keyboard(keyboard::Event::KeyPressed { key: keyboard::Key::Named(Named::F7), .. }) => Some(Msg::TogglePanel),
            // The grid keys only act when no text box took the key.
            Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) if status == event::Status::Ignored => match key {
                keyboard::Key::Named(n) => {
                    let ext = modifiers.shift();
                    match n {
                        Named::ArrowUp => Some(Msg::MoveSel(-1, 0, ext)),
                        Named::ArrowDown => Some(Msg::MoveSel(1, 0, ext)),
                        Named::ArrowLeft => Some(Msg::MoveSel(0, -1, ext)),
                        Named::ArrowRight => Some(Msg::MoveSel(0, 1, ext)),
                        Named::PageUp => Some(Msg::MoveSel(-20, 0, ext)),
                        Named::PageDown => Some(Msg::MoveSel(20, 0, ext)),
                        Named::Home if modifiers.command() => Some(Msg::MoveSel(-1_000_000, -1_000_000, ext)),
                        Named::End if modifiers.command() => Some(Msg::MoveSel(1_000_000, 1_000_000, ext)),
                        Named::Home => Some(Msg::MoveSel(0, -1_000_000, ext)),
                        Named::End => Some(Msg::MoveSel(0, 1_000_000, ext)),
                        Named::Delete => Some(Msg::NullSel), // stages NULL (Save writes it, Cancel drops it); deleting rows is the toolbar button or the cell menu
                        Named::Enter => Some(Msg::EnterKey),
                        Named::Tab => Some(Msg::FocusNext(modifiers.shift())),
                        Named::F2 => Some(Msg::EditKey),
                        _ => None,
                    }
                }
                keyboard::Key::Character(c) if modifiers.command() && c.as_str() == "c" => Some(Msg::CopySel(CopyFmt::Tsv, modifiers.shift())),
                keyboard::Key::Character(c) if modifiers.command() && c.as_str() == "a" => Some(Msg::SelectAll),
                keyboard::Key::Character(c) if modifiers.command() && c.as_str() == "v" => Some(Msg::Paste),
                _ => None,
            },
            _ => None,
        });
        Subscription::batch([events, tick, iced::system::theme_changes().map(Msg::SystemTheme), iced::window::close_requests().map(|_| Msg::WinClose)])
    }

    /// Saves the active result to a file. With `all`, a table tab runs its filter again without the page limit.
    fn export(&mut self, fmt: Fmt, all: bool) -> Task<Msg> {
        let t = self.active_tab();
        let Some(Ok(shown)) = t.result.clone() else { return Task::none() };
        let d = t.session.as_deref().map(|s| self.dialect(s)).unwrap_or_default();
        // The whole table, in the sort the user chose: asked of the database again, in the background.
        let source = match (all, &t.table, t.session.as_deref().and_then(|s| self.session(s))) {
            (true, Some(tb), Some(s)) => Err((s.conn.clone(), browse_table::sql_all(tb, d, &t.browse.filter, t.order.as_slice()))),
            _ => Ok(shown),
        };
        let table = t.table.clone().unwrap_or_else(|| "results".to_string());
        self.save_rows(fmt, table, "results".into(), d, source)
    }

    /// Asks where, then writes rows to a file: a loaded result, or what a query returns (run only after the file
    /// is chosen). `table` names the target of INSERT statements, `stem` the suggested file.
    fn save_rows(&mut self, fmt: Fmt, table: String, stem: String, d: Dialect, source: Result<Arc<ResultSet>, (Conn, String)>) -> Task<Msg> {
        let ext = match fmt {
            Fmt::Csv => "csv",
            Fmt::Json => "json",
            Fmt::Tsv => "tsv",
            Fmt::Sql => "sql",
            Fmt::Markdown => "md",
        };
        let name = format!("{}.{ext}", stem.replace(['/', '\\', ':'], "_"));
        self.status = if source.is_err() { "Exporting every row...".into() } else { "Exporting...".into() };
        Task::perform(
            async move {
                let Some(f) = rfd::AsyncFileDialog::new().set_file_name(name).add_filter(ext, &[ext]).save_file().await else {
                    return Ok(None);
                };
                let path = f.path().to_path_buf();
                blocking(move || {
                    let (rs, capped) = match source {
                        Err((conn, sql)) => {
                            let rs = with_conn(&conn, |c| c.execute(&sql, MAX_ROWS))?;
                            let capped = rs.truncated;
                            (rs, capped)
                        }
                        Ok(shown) => ((*shown).clone(), false),
                    };
                    let text = |f: CopyFmt| {
                        let (rows, cols): (Vec<usize>, Vec<usize>) = ((0..rs.rows.len()).collect(), (0..rs.columns.len()).collect());
                        data_tools::copy_text(&rs, &rows, &cols, f, true, Some((&table, d)))
                    };
                    let data = match fmt {
                        Fmt::Csv => export_result::csv(&rs),
                        Fmt::Json => export_result::json(&rs),
                        Fmt::Tsv => text(CopyFmt::Tsv),
                        Fmt::Sql => text(CopyFmt::Insert) + "\n",
                        Fmt::Markdown => text(CopyFmt::Markdown) + "\n",
                    };
                    std::fs::write(&path, data).map_err(|e| format!("{}: {e}", path.display()))?;
                    let note = if capped { format!(" (stopped at the {MAX_ROWS} row limit)") } else { String::new() };
                    Ok(Some(format!("Exported {} row(s) to {}{note}", rs.rows.len(), path.display())))
                })
                .await
            },
            Msg::Exported,
        )
    }

    /// True when keys and clipboard shortcuts belong to the data grid: no dialog, menu or other page on top.
    fn grid_ready(&self) -> bool {
        self.form.is_none() && self.er.is_none() && !self.plugins.open && !self.home && !self.settings && self.menu.is_none() && self.confirm.is_none()
    }

    /// Opens a table in a new tab, optionally already narrowed by a `WHERE` condition, and makes sure its
    /// columns (editing, types) and the database's foreign keys (go to referenced row) are loading.
    fn open_table(&mut self, sess: &str, table: &str, filter: &str) -> Task<Msg> {
        if self.session(sess).is_none() {
            return Task::none();
        }
        let sql = browse_table::sql_page(table, self.dialect(sess), filter, &[], 0, browse_table::PAGE_ROWS);
        let id = self.add_tab(table.to_string(), &sql, Some(sess.to_string()));
        if let Some(t) = self.tab(id) {
            t.table = Some(table.to_string());
            t.filter = filter.to_string();
            t.show_sql = false; // browsing a table: the grid gets the space, SQL is one click away
        }
        self.load_table(id, false)
    }

    /// Reads the database's foreign keys (go to referenced row) once, behind a table's first rows: that can take
    /// long on a big schema, and the connection does one thing at a time.
    fn load_fks(&mut self, id: u64) -> Task<Msg> {
        let Some(t) = self.tabs.iter().find(|t| t.id == id && t.table.is_some() && !t.running) else { return Task::none() };
        let Some(sess) = t.session.clone() else { return Task::none() };
        self.ask_fks(&sess)
    }

    fn ask_fks(&mut self, sess: &str) -> Task<Msg> {
        let Some(s) = self.sessions.iter_mut().find(|s| s.name == sess && s.fks.is_none() && s.fks_failed.is_none_or(|t| t.elapsed() >= RETRY)) else { return Task::none() };
        let sess = sess.to_string();
        s.fks = Some(vec![]); // set now so a second tab does not ask again while this one is loading
        let conn = s.conn.clone();
        Task::perform(blocking(move || with_conn(&conn, |c| c.foreign_keys())), move |r| Msg::FksLoaded(sess.clone(), r))
    }

    /// (Re)loads a table tab, after its column list if that is not known (or no longer, after a schema change).
    /// See [`Self::read_table`] for `keep`.
    fn load_table(&mut self, id: u64, keep: bool) -> Task<Msg> {
        let Some(t) = self.tabs.iter().find(|t| t.id == id) else { return Task::none() };
        let Some(table) = t.table.clone() else { return Task::none() };
        let Some((sess, s)) = t.session.clone().and_then(|n| self.session(&n).map(|s| (n, s))) else {
            self.status = "Not connected. Click a connection in the sidebar first.".into();
            return Task::none();
        };
        if s.cols.contains_key(&table) {
            return self.read_table(id, keep);
        }
        let conn = s.conn.clone();
        if let Some(t) = self.tab(id) {
            if let Some(f) = t.stop.take() {
                f.store(true, Ordering::Relaxed); // whatever was still loading is replaced
            }
            t.run += 1;
            t.running = true;
            if !keep {
                t.result = None;
            }
        }
        self.status = "Running...".into();
        let t2 = table.clone();
        Task::perform(blocking(move || with_conn(&conn, |c| c.columns(&t2))), move |r| Msg::ColumnsLoaded(sess.clone(), table.clone(), r))
    }

    /// Reads a table tab's rows from the start. With `keep` it reads as many as are shown, with the filter they
    /// were read with, and swaps them in without losing the place; otherwise the first page with the typed filter.
    fn read_table(&mut self, id: u64, keep: bool) -> Task<Msg> {
        let Some(t) = self.tabs.iter().find(|t| t.id == id) else { return Task::none() };
        let Some(table) = t.table.clone() else { return Task::none() };
        let d = t.session.as_deref().map(|s| self.dialect(s)).unwrap_or_default();
        let have = match &t.result {
            Some(Ok(rs)) if keep && !rs.columns.is_empty() => Some(rs.rows.len()),
            _ => None,
        };
        // With no rows to match, the filter box is what the user expects to see applied.
        let filter = if have.is_some() { t.browse.filter.clone() } else { t.filter.clone() };
        let cols = t.session.as_deref().and_then(|s| self.session(s)).and_then(|s| s.cols.get(&table));
        // A filter that brings its own ORDER BY cannot take another one.
        let key = cols.and_then(|c| browse_table::unique_key(c, d)).filter(|_| !sqlsplit::has_order_by(&filter));
        let browse = Browse { filter, order: browse_table::stable_order(t.order.as_ref(), key.as_deref()), keyed: key.is_some() };
        let page = browse_table::PAGE_ROWS;
        let n = (have.unwrap_or(0).div_ceil(page).max(1) * page).min(MAX_ROWS);
        let shown = browse_table::sql_page(&table, d, &browse.filter, &browse.order, 0, page);
        let sql = browse_table::sql_page(&table, d, &browse.filter, &browse.order, 0, n);
        let top = have.is_none() && id == self.active;
        if let Some(t) = self.tab(id) {
            t.browse = browse;
            t.confirm_delete = false;
            if keep {
                t.pending.clear();
                t.editing = None;
            } else {
                t.editor = text_editor::Content::with_text(&shown);
            }
            if have.is_none() {
                t.anchor = None;
                t.scroll_y = 0.0;
            }
        }
        let load = if have.is_some() { Load::Replace { rows: ResultSet::default(), keep_selection: false } } else { Load::Fresh };
        let run = self.start_stream(id, shown, sql, load, n);
        if top { Task::batch([run, iced::widget::operation::scroll_to(grid::BODY_ID, scrollable::AbsoluteOffset { x: None, y: Some(0.0) })]) } else { run }
    }

    /// Reads the next rows of a table tab. Without a unique key separate pages could repeat or skip rows, so
    /// there one larger query replaces the rows shown; doubling keeps the rows read in total linear.
    fn load_more(&mut self, id: u64) -> Task<Msg> {
        let Some(t) = self.tabs.iter().find(|t| t.id == id) else { return Task::none() };
        let (Some(table), Some(sess), Some(Ok(rs))) = (&t.table, &t.session, &t.result) else { return Task::none() };
        if t.running || !t.can_more {
            return Task::none();
        }
        let (have, b, d, shown) = (rs.rows.len(), &t.browse, self.dialect(sess), t.sql.clone());
        if !b.keyed && (!t.pending.is_empty() || t.editing.is_some()) {
            self.status = "Save or cancel the unsaved changes to load more rows".into();
            return Task::none();
        }
        let (offset, n, load) = if b.keyed {
            (have, browse_table::PAGE_ROWS.min(MAX_ROWS - have), Load::Append(have))
        } else {
            (0, (have * 2).clamp(browse_table::PAGE_ROWS, MAX_ROWS), Load::Replace { rows: ResultSet::default(), keep_selection: true })
        };
        let sql = browse_table::sql_page(table, d, &b.filter, &b.order, offset, n);
        self.start_stream(id, shown, sql, load, n)
    }

    /// Re-runs the tab's last SQL to show fresh data, but only when it is a read: a DML statement is
    /// never replayed (it would repeat its effect).
    fn rerun(&mut self, tab_id: u64) -> Task<Msg> {
        let Some(t) = self.tab(tab_id) else { return Task::none() };
        // The rows may have changed: an exact count taken before is stale.
        t.total = None;
        t.count_gen += 1;
        if t.awaits_columns() {
            return Task::none(); // its rows are about to be read anyway
        }
        if t.table.is_some() {
            return self.load_table(tab_id, true);
        }
        let sql = t.sql.clone();
        if sqlsplit::replayable(&sql) {
            self.run_in_tab(tab_id, sql)
        } else {
            self.status = "Not re-run: the last statement changes data. Run a SELECT to see the current rows.".into();
            Task::none()
        }
    }

    fn run_in_tab(&mut self, tab_id: u64, sql: String) -> Task<Msg> {
        self.start_stream(tab_id, sql.clone(), sql, Load::Fresh, ROW_LIMIT)
    }

    /// Streams `run_sql`, which asks for up to `asked` rows, into the tab. `shown_sql` is what the user ran
    /// (kept for paging); `load` says where the rows go.
    fn start_stream(&mut self, tab_id: u64, shown_sql: String, run_sql: String, load: Load, asked: usize) -> Task<Msg> {
        let sql = run_sql;
        let Some(sess) = self.tab(tab_id).and_then(|t| t.session.clone()) else {
            if let Some(t) = self.tab(tab_id) {
                t.running = false;
                t.result = Some(Err("Not connected. Click a connection in the sidebar first.".into()));
            }
            return Task::none();
        };
        let Some(conn) = self.session(&sess).map(|s| s.conn.clone()) else { return Task::none() };
        // Manual commit: open the transaction before the first statement after a Commit / Rollback.
        // Not for rows read because the user scrolled: that must not leave a transaction open behind their back.
        let scrolled = self.tab(tab_id).is_some_and(|t| t.table.is_some()) && matches!(load, Load::Append(_) | Load::Replace { keep_selection: true, .. });
        let begin = match self.session(&sess) {
            _ if scrolled => None,
            Some(s) if s.manual && !s.pending => begin_sql(self.dialect(&sess)),
            _ => None,
        };
        if let Some(s) = self.sessions.iter_mut().find(|s| s.name == sess && !scrolled) {
            s.pending = s.manual;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let mut run = 0;
        self.status = if matches!(load, Load::Fresh) { "Running..." } else { "Loading rows..." }.into();
        if let Some(t) = self.tab(tab_id) {
            t.run += 1;
            run = t.run;
            t.running = true;
            if matches!(load, Load::Fresh) {
                t.can_more = false;
                t.result = None;
                t.selected = None;
                t.pending.clear();
            }
            t.load = load;
            t.asked = asked;
            t.hold = false;
            t.sql = shown_sql;
            t.stop = Some(stop.clone());
        }
        // Rows travel worker -> UI in batches over a small bounded channel: a slow UI slows the
        // driver down instead of buffering the whole result.
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        std::thread::spawn(move || {
            let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut g = conn.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(b) = begin {
                    g.execute(b, 1).map_err(|e| e.to_string())?;
                }
                g.stream(&sql, asked, &mut |b| {
                    if stop.load(Ordering::Relaxed) || tx.blocking_send(StreamEvent::Batch(b)).is_err() {
                        std::ops::ControlFlow::Break(())
                    } else {
                        std::ops::ControlFlow::Continue(())
                    }
                })
                .map_err(|e| e.to_string())
            }))
            .unwrap_or_else(|_| Err("driver crashed".to_string()));
            let _ = tx.blocking_send(StreamEvent::End(out));
        });
        let events = iced::futures::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|e| (e, rx)) });
        Task::run(events, move |ev| Msg::Stream(tab_id, run, ev))
    }

    /// The saved connection behind a session. A database opened from a connection's list is a
    /// session named `connection / database`.
    fn saved_of(&self, sess: &str) -> Option<&ConnectionConfig> {
        self.saved.iter().find(|c| c.name == sess).or_else(|| sess.split_once(" / ").and_then(|(b, _)| self.saved.iter().find(|c| c.name == b)))
    }

    /// Pick id used for a connection's logo and family: JDBC catalog drivers are `jdbc:<id>`, and an ODBC
    /// connection is whatever database it was last seen to be, or what its connection string names.
    fn pick(&self, c: &ConnectionConfig) -> String {
        if c.driver == "odbc" {
            let guess = c.options.get("connection_string").map(|s| odbc_guess(s));
            if let Some(p) = self.products.get(&c.name).map(String::as_str).or(guess.flatten()) {
                return format!("jdbc:{p}"); // the same ids as the catalog JDBC drivers, so logos and providers line up
            }
        }
        // A custom JDBC URL shows the logo of its `jdbc:<product>:` prefix.
        let url_product = c.options.get("url").filter(|_| c.driver == "jdbc" && jdbc_preset("jdbc", &c.options).is_none()).and_then(|u| u.strip_prefix("jdbc:")?.split(':').next());
        match url_product {
            Some(p) => format!("jdbc:{p}"),
            None => providers::pick_of(&c.driver, &c.options),
        }
    }

    /// Database family of a session (`postgres`, `sqlserver`...), whichever way it is reached.
    fn flavor(&self, sess: &str) -> &'static str {
        let Some(c) = self.saved_of(sess) else { return "other" };
        match providers::provider_of(&self.pick(c)).map(|p| p.id) {
            Some("sqlite") => "sqlite",
            Some("postgres") => "postgres",
            Some("mysql") => "mysql",
            Some("sqlserver") => "sqlserver",
            Some("oracle") => "oracle",
            Some("clickhouse") => "clickhouse",
            Some("db2") => "db2",
            Some("redis") => "redis",
            Some("elastic") => "elastic",
            _ => "other",
        }
    }

    /// What the session's driver can do (transactions...); unknown drivers get the SQL defaults.
    fn caps(&self, sess: &str) -> datrix_core::Capabilities {
        let id = self.saved_of(sess).map(|c| c.driver.as_str()).unwrap_or_default();
        self.registry.get(id).map_or_else(|| datrix_core::Capabilities::for_driver(id), |d| d.capabilities())
    }

    /// Label of what the session's editor holds: SQL, commands for a Redis / Valkey console, or requests (and SQL)
    /// for an Elasticsearch / OpenSearch console.
    fn lang(&self, sess: Option<&str>) -> &'static str {
        match sess.map(|s| self.flavor(s)) {
            Some("redis") => "CMD",
            Some("elastic") => "REST",
            _ => "SQL",
        }
    }

    /// Statement prefix that asks the session's database for a query plan, when Datrix supports one there.
    fn explain_prefix(&self, sess: Option<&str>) -> Option<&'static str> {
        match sess.and_then(|s| self.saved_of(s)).map(|c| c.driver.as_str()) {
            Some("sqlite") => Some("EXPLAIN QUERY PLAN "),
            Some("postgres" | "mysql") => Some("EXPLAIN "),
            _ => None,
        }
    }

    fn dialect(&self, sess: &str) -> Dialect {
        if let Some(d) = self.session(sess).and_then(|s| s.dialect) {
            return d;
        }
        let saved = self.saved_of(sess);
        let id = saved.map(|x| x.driver.as_str()).unwrap_or_default();
        if let Some(p) = saved.and_then(|x| jdbc_preset(&x.driver, &x.options)) {
            return Dialect::for_jdbc(p); // a catalog JDBC driver: its database's SQL, not the generic plugin's
        }
        self.registry.get(id).map_or_else(|| Dialect::for_driver(id), |d| d.dialect())
    }

    /// Runs a single-row write use case on a worker thread.
    fn exec_one(
        &mut self,
        tab: u64,
        conn: Conn,
        clear: bool,
        f: impl FnOnce(&mut dyn Connection) -> datrix_application::Result<()> + Send + 'static,
    ) -> Task<Msg> {
        Task::perform(
            blocking(move || {
                let mut g = conn.lock().unwrap_or_else(|e| e.into_inner());
                f(g.as_mut()).map_err(|e| e.to_string())
            }),
            move |r| Msg::Applied(tab, clear, r),
        )
    }

    fn refresh(&self, name: &str) -> Task<Msg> {
        let Some(conn) = self.session(name).map(|s| s.conn.clone()) else { return Task::none() };
        let n = name.to_string();
        Task::perform(blocking(move || with_conn(&conn, |c| Ok({ let t = c.tables()?; let (o, n) = objects_or_note(c); (t, o, n) }))), move |r| Msg::Refreshed(n.clone(), r))
    }

    /// Loads the signed catalog once (and again after a failure when asked to retry).
    fn load_catalog(&mut self) -> Task<Msg> {
        let Some(src) = catalog_source() else {
            // No signed catalog: offer what ships with this build (plugins beside the app, pinned JDBC/Java).
            self.plugins.catalog = None;
            self.plugins.catalog_loading = true;
            return Task::perform(
                blocking(|| {
                    let dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())).ok_or("cannot locate the app folder")?;
                    Ok(plugins::bundled_catalog(&dir))
                }),
                Msg::CatalogLoaded,
            );
        };
        self.plugins.catalog = None;
        self.plugins.catalog_loading = true;
        Task::perform(
            blocking(move || {
                let key = plugins::parse_pubkey(PUBLISHER_KEY)?;
                plugins::load_catalog(&src, &key)
            }),
            Msg::CatalogLoaded,
        )
    }

    fn ensure_catalog(&mut self) -> Task<Msg> {
        if self.plugins.catalog.is_none() && !self.plugins.catalog_loading { self.load_catalog() } else { Task::none() }
    }

    /// After an install: fills the open form for that driver (defaults, saved password) and, when
    /// the form was opened by Connect, closes it and returns the connection to connect.
    fn driver_ready(&mut self, id: &str) -> Option<Msg> {
        let opts = self.form.as_ref().map(|f| f.values.clone()).unwrap_or_default();
        let fields = self.fields_for(id, &opts);
        let f = self.form.as_mut().filter(|f| f.driver == id)?;
        for spec in &fields {
            f.values.entry(spec.key.to_string()).or_insert_with(|| spec.default.to_string());
        }
        let saved = f.original.as_ref().and_then(|o| self.saved.iter().find(|c| c.name == *o));
        if let (Some(cfg), Some(store)) = (saved, &self.store)
            && let Ok(full) = store.resolve(cfg, &fields)
        {
            for (k, v) in full.options {
                f.values.entry(k).or_insert(v);
            }
        }
        f.need_install = false;
        match f.after.take()? {
            After::Test => Some(Msg::FormTest),
            After::Save => Some(Msg::FormSave),
            After::Connect => {
                let name = f.original.clone()?;
                self.form = None;
                Some(Msg::Connect(name))
            }
        }
    }

    /// Test or Save needs a driver that is not installed: ask to install it, then carry on.
    fn need_driver(&mut self, after: After) -> Task<Msg> {
        if let Some(f) = &mut self.form {
            f.need_install = true;
            f.after = Some(after);
            f.note = None;
        }
        self.plugins.note = None;
        self.ensure_catalog()
    }

    /// Finishes a sidebar drag: `key` is the dragged row, `over` the row under the cursor.
    fn drop_row(&mut self, key: &str, over: Option<&str>) {
        // Empty space in the list (no row under the cursor) is the top level; a connection means
        // "next to it"; a table is not a place to put things.
        let dest = match over {
            None if self.over_list() => String::new(),
            Some(o) => match o.split_once(':') {
                Some(("f", p)) => p.to_string(),
                Some(("c", n)) => self.layout.folder_of(n).to_string(),
                _ => return,
            },
            None => return,
        };
        let label = if dest.is_empty() { "the top level".to_string() } else { format!("'{dest}'") };
        match key.split_once(':') {
            Some(("c", name)) => {
                if self.layout.folder_of(name) == dest {
                    return;
                }
                self.layout.place(name, &dest);
                self.status = format!("Moved {name} to {label}");
            }
            Some(("f", path)) => match self.layout.move_folder(path, &dest) {
                Ok(new) => {
                    if new != path {
                        let re = |p: &String| match p.strip_prefix(path) {
                            Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("{new}{rest}"),
                            _ => p.clone(),
                        };
                        self.collapsed = self.collapsed.iter().map(re).collect();
                    }
                    self.status = format!("Moved folder to {label}");
                }
                Err(e) => {
                    self.status = e;
                    return;
                }
            },
            _ => return,
        }
        self.collapsed.remove(&dest);
        self.save_layout();
    }

    /// Whether the cursor is inside the sidebar's scrolling connection list (not the header/footer).
    pub(crate) fn over_list(&self) -> bool {
        // Below the toolbar (36), the CONNECTIONS header and the filter box; above the footer (33) and status bar (24).
        self.cursor.x < self.side_w && self.cursor.y > 66.0 && self.cursor.y < self.win.height - 24.0 - 33.0
    }

    fn save_layout(&mut self) {
        if let Some(Err(e)) = self.store.as_ref().map(|s| s.save_layout(&self.layout)) {
            self.status = format!("Could not save folders: {e}");
        }
    }

    fn form_config(&self) -> Option<ConnectionConfig> {
        let f = self.form.as_ref()?;
        let mut options = f.values.clone();
        if !f.ssh_on {
            options.retain(|k, _| !k.starts_with("ssh_"));
        }
        Some(ConnectionConfig { name: f.name.trim().to_string(), driver: f.driver.clone(), options })
    }

    /// Marks `key` busy and returns the progress handle the worker thread reports into.
    fn start_job(&mut self, key: String) -> Arc<plugins::Progress> {
        let p = plugins::Progress::new();
        self.plugins.busy = Some(key);
        self.plugins.progress = Some(p.clone());
        self.plugins.note = None;
        p
    }

    fn refresh_java(&mut self) {
        self.plugins.system_java = plugins::java::system_java().is_some();
        self.plugins.java = plugins::java::java_dir().and_then(|d| plugins::java::installed_java(&d)).map(|(d, _)| d);
    }

    /// The runtime to download alongside a JDBC driver: only when neither the OS nor Datrix has Java.
    fn java_needed(&self) -> Option<plugins::JavaDef> {
        let cat = self.plugins.catalog.as_ref().and_then(|c| c.as_ref().ok())?;
        if self.plugins.system_java || self.plugins.java.is_some() { None } else { cat.java.first().cloned() }
    }

    fn reload_registry(&mut self) {
        let (reg, warnings) = build_registry();
        self.registry = Arc::new(reg);
        self.plugins.installed = plugins::plugins_dir().map(|d| plugins::installed(&d).0).unwrap_or_default();
        self.plugins.jdbc = plugins::jdbc::jdbc_dir().map(|d| plugins::jdbc::installed_jdbc(&d)).unwrap_or_default();
        self.refresh_java();
        if let Some(w) = warnings.first() {
            self.status = w.clone();
        }
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_jdbc_connections_are_recognised() {
        let with = |k: &str, v: &str| BTreeMap::from([(k.to_string(), v.to_string())]);
        assert_eq!(jdbc_preset("jdbc", &with("jdbc_driver", "oracle")), Some("oracle"));
        assert_eq!(jdbc_preset("jdbc", &with("jdbc_driver", "")), None); // custom JDBC
        assert_eq!(jdbc_preset("jdbc", &BTreeMap::new()), None);
        assert_eq!(jdbc_preset("postgres", &with("jdbc_driver", "oracle")), None);
    }

    /// An app with one open table tab over an in-memory SQLite database set up by `sql`. No store: nothing of the user's is touched.
    fn browsing(sql: &[&str], table: &str) -> App {
        let cfg = datrix_core::ConnectionConfig { name: "m".into(), driver: "sqlite".into(), options: [("path".to_string(), ":memory:".to_string())].into() };
        let mut conn = datrix_core::Driver::connect(&datrix_sqlite::SqliteDriver, &cfg).unwrap();
        for q in sql {
            conn.execute(q, 1).unwrap();
        }
        let mut app = App::with_store(Err(datrix_store::StoreError::Io("test".into())));
        app.sessions.push(Session {
            name: "m".into(),
            conn: Arc::new(Mutex::new(conn)),
            dialect: Some(Dialect::Ansi),
            _tunnel: Default::default(),
            tables: vec![],
            objects: vec![],
            nodes: Default::default(),
            open: Default::default(),
            cols: Default::default(),
            cols_asked: Default::default(),
            fks: Some(vec![]),
            fks_failed: None,
            cancel: None,
            manual: false,
            pending: false,
        });
        send(&mut app, Msg::OpenTable("m".into(), table.into()));
        app
    }

    type Ops = Vec<Box<dyn iced_runtime::core::widget::Operation>>;

    /// Handles `msg` and everything that follows from it, as the runtime would; returns the widget operations asked for.
    fn send(app: &mut App, msg: Msg) -> Ops {
        let task = app.update(msg);
        finish(app, task)
    }

    fn finish(app: &mut App, task: Task<Msg>) -> Ops {
        use iced::futures::StreamExt;
        let Some(stream) = iced_runtime::task::into_stream(task) else { return vec![] };
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let mut ops = vec![];
        for a in rt.block_on(stream.collect::<Vec<_>>()) {
            match a {
                iced_runtime::Action::Output(m) => ops.extend(send(app, m)),
                iced_runtime::Action::Widget(op) => ops.push(op),
                _ => {}
            }
        }
        ops
    }

    /// The real view in a window that is never shown.
    struct Window {
        cache: iced_runtime::user_interface::Cache,
        renderer: iced::Renderer,
        mouse: Point,
    }

    impl Window {
        fn open() -> Self {
            use iced_runtime::core::renderer::Headless;
            let renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(Default::default(), 14.0.into(), Some("tiny-skia"))).unwrap();
            Self { cache: Default::default(), renderer, mouse: Point::new(700.0, 400.0) } // over the grid
        }

        /// Draws frames until nothing happens any more, the first one with the wheel turned by `lines`.
        fn frames(&mut self, app: &mut App, lines: f32, ops: Ops) {
            use iced::{mouse, Event};
            self.run(app, vec![Event::Mouse(mouse::Event::WheelScrolled { delta: mouse::ScrollDelta::Lines { x: 0.0, y: -lines } })], ops);
        }

        /// Like [`Self::frames`], with these events in the first one. Escape also reaches the app, as its subscription does.
        fn run(&mut self, app: &mut App, mut events: Vec<iced::Event>, mut ops: Ops) {
            use iced::Event;
            let escape = events.iter().any(|e| matches!(e, Event::Keyboard(keyboard::Event::KeyPressed { key: keyboard::Key::Named(Named::Escape), .. })));
            if escape {
                // The widgets see the key first.
                self.run_frames(app, &mut events, &mut ops);
                ops.extend(send(app, Msg::Escape));
            }
            self.run_frames(app, &mut events, &mut ops);
        }

        fn run_frames(&mut self, app: &mut App, events: &mut Vec<iced::Event>, ops: &mut Ops) {
            use iced::{mouse, window, Event};
            for _ in 0..50 {
                events.push(Event::Window(window::Event::RedrawRequested(std::time::Instant::now())));
                let mut msgs = vec![];
                let mut ui = iced_runtime::UserInterface::build(app.view(), Size::new(1180.0, 720.0), std::mem::take(&mut self.cache), &mut self.renderer);
                for mut op in ops.drain(..) {
                    // An operation may ask for a second one, as the runtime allows.
                    loop {
                        ui.operate(&self.renderer, op.as_mut());
                        let iced::advanced::widget::operation::Outcome::Chain(next) = op.finish() else { break };
                        op = next;
                    }
                }
                let at = mouse::Cursor::Available(self.mouse);
                let _ = ui.update(events, at, &mut self.renderer, &mut iced_runtime::core::clipboard::Null, &mut msgs);
                self.cache = ui.into_cache();
                events.clear();
                if msgs.is_empty() {
                    return;
                }
                for m in msgs {
                    ops.extend(send(app, m));
                }
            }
            panic!("the view never came to rest: {} rows", rows(app).len());
        }
    }

    /// Table tab "big" plus 12 query tabs and a new one: more than the strip can show.
    fn many_tabs() -> (App, Window) {
        let mut app = browsing(&BIG, "big");
        app.win = Size::new(1180.0, 720.0);
        for _ in 0..12 {
            app.add_tab("a tab with a long title".into(), "", Some("m".into()));
        }
        let mut w = Window::open();
        let ops = send(&mut app, Msg::NewTab);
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
        let (first, last, left) = (app.tabs[0].id, app.active, app.side_w + 30.0);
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
        let left = app.side_w + 30.0;
        let first = app.tabs[0].id;
        let ops = send(&mut app, Msg::SelectTab(first));
        w.frames(&mut app, 0.0, ops);

        // A page shows its own tab at the end; closing the tab behind it does not move the strip.
        let ops = send(&mut app, Msg::ShowPlugins);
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
        let ops = send(&mut app, Msg::ClosePlugins);
        w.frames(&mut app, 0.0, ops);
        assert_eq!(middle_click(&mut app, &mut w, left), Some(next));
    }

    #[test]
    fn a_middle_click_does_not_reach_tabs_behind_a_dialog() {
        let (mut app, mut w) = many_tabs();
        let left = app.side_w + 30.0;
        app.settings = true;
        assert_eq!(middle_click(&mut app, &mut w, left), None);
        app.settings = false;
        let _ = send(&mut app, Msg::MenuOpen(Target::Blank));
        assert!(app.menu.is_some());
        assert_eq!(middle_click(&mut app, &mut w, left), None);
        assert!(app.menu.is_none(), "it closes the menu instead");
        assert!(middle_click(&mut app, &mut w, left).is_some());
    }

    /// A query tab on a small shop database, its editor focused, with everything typed by key events.
    struct Typist {
        app: App,
        w: Window,
    }

    impl Typist {
        fn new() -> Self {
            let mut app = browsing(
                &[
                    "CREATE TABLE users(id INTEGER PRIMARY KEY, name TEXT, email TEXT)",
                    "CREATE TABLE orders(id INTEGER PRIMARY KEY, user_id INTEGER REFERENCES users(id), total NUMERIC)",
                    "CREATE TABLE order_items(order_id INTEGER REFERENCES orders(id), qty INTEGER)",
                ],
                "users",
            );
            let tables = with_conn(&app.sessions[0].conn.clone(), |c| c.tables()).unwrap();
            let s = &mut app.sessions[0];
            (s.tables, s.fks) = (tables, None);
            s.cols.clear();
            app.win = Size::new(1180.0, 720.0);
            app.wanted = Some("m".into());
            let mut t = Typist { app, w: Window::open() };
            let ops = send(&mut t.app, Msg::NewTab);
            t.w.run(&mut t.app, vec![], ops);
            t
        }
        fn key(&mut self, key: keyboard::Key, text: Option<&str>, modifiers: keyboard::Modifiers) {
            let e = iced::Event::Keyboard(keyboard::Event::KeyPressed {
                modified_key: key.clone(),
                key,
                physical_key: keyboard::key::Physical::Unidentified(keyboard::key::NativeCode::Unidentified),
                location: keyboard::Location::Standard,
                modifiers,
                text: text.map(Into::into),
                repeat: false,
            });
            self.w.run(&mut self.app, vec![e], vec![]);
        }
        fn named(&mut self, k: Named) {
            self.key(keyboard::Key::Named(k), None, Default::default());
        }
        fn types(&mut self, s: &str) {
            for c in s.chars() {
                let c = c.to_string();
                self.key(if c == " " { keyboard::Key::Named(Named::Space) } else { keyboard::Key::Character(c.as_str().into()) }, Some(&c), Default::default());
            }
        }
        fn click(&mut self, at: Point) {
            use iced::mouse::{Button::Left, Event::*};
            self.w.mouse = at;
            for e in [CursorMoved { position: at }, ButtonPressed(Left), ButtonReleased(Left)] {
                self.w.run(&mut self.app, vec![iced::Event::Mouse(e)], vec![]);
            }
        }
        fn sql(&self) -> String {
            self.app.active_tab().editor.text().trim_end().to_string()
        }
    }

    #[test]
    fn suggestions_are_accepted_with_the_keyboard() {
        let mut t = Typist::new();
        t.types("sel");
        assert!(t.app.hints_open() && t.app.hints_layer().is_some(), "the list is drawn at the caret");
        t.named(Named::Tab);
        assert_eq!(t.sql(), "select");
        assert!(!t.app.hints_open());
        t.types(" * from us");
        t.named(Named::Enter);
        assert_eq!(t.sql(), "select * from users");
        // Enter leaves a new alias alone and starts a line; the columns were read in the background.
        t.types(" u");
        t.named(Named::Enter);
        t.types("where u.em");
        t.named(Named::Tab);
        assert_eq!(t.sql(), "select * from users u\nwhere u.email");
        assert!(t.app.sessions[0].cols.contains_key("users"));
        // Without a list Tab indents.
        t.types(" = 'us");
        assert!(!t.app.hints_open(), "nothing inside a string");
        t.types("'");
        t.named(Named::Enter);
        t.named(Named::Tab);
        assert!(t.sql().starts_with("select * from users u\nwhere u.email = 'us'"));
        assert!(t.app.active_tab().editor.text().contains("\n    "), "{:?}", t.app.active_tab().editor.text());
    }

    #[test]
    fn suggestions_are_accepted_with_the_mouse() {
        let mut t = Typist::new();
        t.types("select * from ");
        let caret = t.app.caret.expect("the editor has the focus");
        t.click(Point::new(caret.x + 60.0, caret.y + 20.0 + 6.0 + 24.0 * 2.5)); // third row
        assert_eq!(t.sql(), "select * from users");
        t.types(" wh");
        assert!(t.app.hints_open(), "the editor kept the focus");
        t.click(Point::new(700.0, 500.0));
        assert!(!t.app.hints_open(), "a click elsewhere closes the list");
    }

    #[test]
    fn the_list_is_walked_and_closed_with_keys() {
        let mut t = Typist::new();
        t.types("select * from orders o join ");
        assert!(t.app.hints_open(), "a list of tables needs no letter");
        assert!(t.app.sessions[0].fks.is_some(), "foreign keys are read when a JOIN is typed");
        t.named(Named::ArrowDown);
        t.named(Named::ArrowDown);
        t.named(Named::ArrowUp);
        t.named(Named::Enter);
        assert_eq!(t.sql(), "select * from orders o join order_items oi on oi.order_id = o.id");
        t.types(" wh");
        t.named(Named::Escape);
        assert!(!t.app.hints_open());
        t.types("ere ");
        t.named(Named::Escape);
        // The editor still has the focus, and Ctrl+Space brings the list back.
        t.key(keyboard::Key::Named(Named::Space), None, keyboard::Modifiers::CTRL);
        assert!(t.app.hints_open() && t.app.hints_layer().is_some());
        t.named(Named::ArrowLeft);
        assert!(!t.app.hints_open(), "moving away closes it");
        // Accepting in the middle of a word replaces all of it.
        let mut t = Typist::new();
        t.types("é users");
        t.named(Named::Escape);
        t.named(Named::ArrowLeft);
        t.named(Named::ArrowLeft);
        t.key(keyboard::Key::Named(Named::Space), None, keyboard::Modifiers::CTRL);
        assert!(!t.sql().contains("usersrs"));
    }

    #[test]
    fn suggestions_survive_failed_reads_and_schema_changes() {
        let mut t = Typist::new();
        // A failed read is tried again, but not at every letter.
        t.types("select * from orders o join ");
        let failed = |t: &Typist| t.app.sessions[0].cols_asked.get("users").copied().flatten();
        t.app.sessions[0].cols.clear();
        let _ = t.app.update(Msg::HintCols("m".into(), "users".into(), Err("aborted".into())));
        let _ = t.app.update(Msg::FksLoaded("m".into(), Err("aborted".into())));
        assert!(failed(&t).is_some() && t.app.sessions[0].fks.is_none());
        t.types("users u on u.");
        assert!(failed(&t).is_some() && t.app.sessions[0].fks.is_none(), "too soon");
        let past = Instant::now().checked_sub(RETRY);
        t.app.sessions[0].cols_asked.insert("users".into(), past);
        t.app.sessions[0].fks_failed = past;
        t.types("i");
        assert!(t.app.sessions[0].cols.contains_key("users"));

        // Down to the first row is a choice that late answers leave alone.
        let mut t = Typist::new();
        t.types("select * from orders o join ");
        t.named(Named::ArrowDown);
        let _ = t.app.update(Msg::HintCols("m".into(), "users".into(), Ok(vec![])));
        t.named(Named::Enter);
        assert_ne!(t.sql(), "select * from orders o join");
        assert!(!t.app.active_tab().editor.text().trim_end().ends_with("join"));

        // A refresh forgets the foreign keys.
        assert!(t.app.sessions[0].fks.as_ref().is_some_and(|f| !f.is_empty()));
        let tables = t.app.sessions[0].tables.clone();
        let _ = t.app.update(Msg::Refreshed("m".into(), Ok((tables, vec![], None))));
        assert!(t.app.sessions[0].fks.as_ref().is_none_or(|f| f.is_empty()));
    }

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
        let ops = send(&mut app, Msg::OpenTable("m".into(), "big".into()));
        w.frames(&mut app, 0.0, ops);
        assert_eq!((rows(&app).len(), app.active_tab().scroll_y), (200, 0.0));
        let ops = send(&mut app, Msg::SelectTab(first));
        w.frames(&mut app, 0.0, ops);
        assert_eq!((rows(&app).len(), app.active_tab().scroll_y), (450, place));
        w.frames(&mut app, -1e6, vec![]);
        assert_eq!((rows(&app).len(), app.active_tab().scroll_y), (450, 0.0));

        // Reaching the end during a refresh is not forgotten: no further scroll event would come.
        let ops = send(&mut app, Msg::TableFilter("id > 0".into()));
        w.frames(&mut app, 0.0, ops);
        let ops = send(&mut app, Msg::ApplyFilter);
        w.frames(&mut app, 0.0, ops);
        let refresh = app.update(Msg::Refresh);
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
        let ops = send(&mut app, Msg::Refresh);
        w.frames(&mut app, 0.0, ops);
        assert_eq!((rows(&app).len(), app.active_tab().scroll_y), (450, place));
    }

    fn rows(app: &App) -> Vec<String> {
        match &app.active_tab().result {
            Some(Ok(rs)) => rs.rows.iter().map(|r| r[0].to_string()).collect(),
            other => panic!("no rows: {other:?} ({})", app.status),
        }
    }

    const BIG: [&str; 2] = [
        "CREATE TABLE big(id INTEGER PRIMARY KEY, grp INT)",
        "INSERT INTO big WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 450) SELECT i, i % 3 FROM n",
    ];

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
        send(&mut app, Msg::OrderBy("grp".into(), Some(true)));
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
        send(&mut app, Msg::TableFilter("id > 440".into()));
        scroll_down(&mut app);
        assert_eq!(rows(&app)[200], "201");
        send(&mut app, Msg::ApplyFilter);
        assert_eq!((rows(&app).len(), app.active_tab().can_more), (10, false));
    }

    #[test]
    fn saving_an_edit_keeps_the_loaded_rows_and_the_place() {
        let mut app = browsing(&BIG, "big");
        scroll_down(&mut app);
        let id = app.active;
        app.tab(id).unwrap().scroll_y = 7000.0;
        app.tab(id).unwrap().pending.insert((300, 1), Some("99".into()));
        send(&mut app, Msg::SaveEdits);
        let t = app.active_tab();
        assert_eq!((rows(&app).len(), t.scroll_y, t.pending.len(), t.can_more), (400, 7000.0, 0, true));
        assert_eq!(t.original(300, 1), "99");
        // Rows gone from the database: the place moves up to what is left.
        with_conn(&app.sessions[0].conn, |c| c.execute("DELETE FROM big WHERE id > 210", 1)).unwrap();
        send(&mut app, Msg::Refresh);
        let t = app.active_tab();
        assert_eq!((rows(&app).len(), t.can_more), (210, false));
        assert!(t.scroll_y <= 210.0 * grid::ROW_H);
    }

    #[test]
    fn edits_staged_during_a_load_survive_it() {
        let mut app = browsing(&BIG, "big");
        let id = app.active;
        app.tab(id).unwrap().selected = Some((5, 1));
        let refresh = app.update(Msg::Refresh);
        send(&mut app, Msg::EditKey);
        send(&mut app, Msg::NullSel);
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
        send(&mut app, Msg::Refresh);
        assert_eq!(rows(&app).len(), 200);
        with_conn(&app.sessions[0].conn, |c| c.execute("ALTER TABLE gone RENAME TO big", 1)).unwrap();
        send(&mut app, Msg::FetchMore);
        assert_eq!((rows(&app).len(), app.active_tab().hold), (400, false));
    }

    #[test]
    fn stopping_before_the_columns_arrive_leaves_a_usable_tab() {
        let mut app = browsing(&BIG, "big");
        app.sessions[0].cols.clear();
        let open = app.update(Msg::OpenTable("m".into(), "big".into()));
        assert!(app.active_tab().awaits_columns());
        send(&mut app, Msg::CancelRun);
        finish(&mut app, open);
        assert!(matches!(app.active_tab().result, Some(Err(_))));
        send(&mut app, Msg::Refresh);
        assert_eq!(rows(&app).len(), 200);
        assert!(app.active_tab().browse.keyed);
    }

    #[test]
    fn stopping_keeps_the_filter_a_tab_was_opened_with() {
        let mut app = browsing(&BIG, "big");
        app.sessions[0].cols.clear();
        let open = app.open_table("m", "big", "id = 5");
        send(&mut app, Msg::CancelRun);
        finish(&mut app, open);
        send(&mut app, Msg::Refresh);
        assert_eq!(rows(&app), ["5"]);
    }

    #[test]
    fn filters_with_a_comment_or_their_own_order_still_page() {
        let mut app = browsing(&BIG, "big");
        for f in ["id > 0 -- all", "id > 0 ORDER BY id DESC"] {
            send(&mut app, Msg::TableFilter(f.into()));
            send(&mut app, Msg::ApplyFilter);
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
        send(&mut app, Msg::DisconnectNow("m".into()));
        send(&mut app, Msg::SortCycle(0));
        send(&mut app, Msg::Refresh);
        assert_eq!((rows(&app).len(), app.active_tab().running), (200, false));
    }

    #[test]
    fn a_renamed_key_is_read_again_after_a_schema_refresh() {
        let mut app = browsing(&BIG, "big");
        with_conn(&app.sessions[0].conn, |c| c.execute("ALTER TABLE big RENAME COLUMN id TO big_id", 1)).unwrap();
        send(&mut app, Msg::RefreshConn("m".into()));
        send(&mut app, Msg::Refresh);
        let t = app.active_tab();
        assert_eq!((rows(&app).len(), t.hold, t.browse.order[0].0.as_str()), (200, false, "big_id"));
        // A new filter given while the columns are read again wins over keeping the old rows.
        app.sessions[0].cols.clear();
        let refresh = app.update(Msg::Refresh);
        send(&mut app, Msg::TableFilter("big_id = 7".into()));
        send(&mut app, Msg::ApplyFilter);
        finish(&mut app, refresh);
        assert_eq!(rows(&app), ["7"]);
    }

    #[test]
    fn scrolling_does_not_open_a_transaction() {
        let mut app = browsing(&BIG, "big");
        app.sessions[0].manual = true;
        scroll_down(&mut app);
        assert!(rows(&app).len() == 400 && !app.sessions[0].pending);
        send(&mut app, Msg::Refresh); // asked for: opens one, as any statement does
        assert!(app.sessions[0].pending);
    }

    #[test]
    fn foreign_keys_are_read_after_the_first_rows() {
        let mut app = browsing(&BIG, "big");
        app.sessions[0].fks = None;
        app.sessions[0].cols.clear();
        let open = app.update(Msg::OpenTable("m".into(), "big".into()));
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
}

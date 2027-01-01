//! Layers over the app: the right-click menu and the confirm dialog.

mod items;
mod objects;

use crate::app::{App, Msg};
use crate::connections::ConnectionsMsg;
use crate::editor::view::EDITOR_ID;
use crate::icons::{Ico, Tone, icon};
use crate::platform::cursor_now;
use crate::results::transfer::Fmt;
use crate::sidebar::tree;
use crate::theme as th;
use crate::theme::txt as text;
use crate::widgets::{El, READ_ONLY, scrim, tip};
use datrix_core::{DbObject, Dialect, TableRef};
use iced::widget::{Space, button, column, container, mouse_area, row};
use iced::{Center, Element, Fill, Padding, Point, Task};

#[derive(Debug, Clone)]
pub(crate) enum MenuMsg {
    Open(Target),
    Pick(Box<Msg>),
    Sub(Option<usize>),
    Ask(String, &'static str, Box<Msg>),
    ConfirmYes,
    ConfirmNo,
}

/// What a right-click landed on.
#[derive(Debug, Clone)]
pub(crate) enum Target {
    Conn(String),
    Folder(String),
    Table(String, TableRef),
    /// A column under an unfolded table of the sidebar: (session, table, column).
    TreeColumn(String, TableRef, String),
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
    /// A tab of the strip.
    Tab(u64),
    /// The tab of the page drawn over the others (ER diagram, Drivers).
    Page,
    /// The SQL editor of the active tab.
    Editor,
    /// More export formats for the active result.
    Export,
    Blank,
}

pub(crate) struct Menu {
    pub(crate) target: Target,
    pub(crate) at: Point,
    /// Index of the submenu item currently open.
    pub(crate) sub: Option<usize>,
    /// Sidebar row it was opened on, kept lit while the menu is up.
    pub(crate) row: Option<String>,
}

/// A dialog with a question; `then` runs on "yes".
pub(crate) struct Confirm {
    pub(crate) title: String,
    pub(crate) icon: (Ico, Tone),
    pub(crate) text: String,
    pub(crate) ok: &'static str,
    /// "Yes" loses something: its button is red, and Enter does not press it.
    pub(crate) danger: bool,
    pub(crate) then: Msg,
    /// The SQL editor had the focus when it opened.
    pub(crate) refocus: bool,
}

const MENU_W: f32 = 236.0;

const SUB_W: f32 = 200.0;

/// Height of one item row including the column spacing, and of a separator.
const ROW_H: f32 = 26.0;

const SEP_H: f32 = 12.0;

enum Mi {
    Item(Ico, String, Msg, bool),
    /// A row that opens a submenu to its right.
    Sub(Ico, &'static str, Vec<Mi>),
    /// An entry that is off, and why.
    Off(Ico, &'static str, &'static str),
    Sep,
    /// A line of read-only text.
    Info(String),
}

fn item(i: Ico, label: impl Into<String>, m: Msg) -> Mi {
    Mi::Item(i, label.into(), m, false)
}

fn danger(i: Ico, label: impl Into<String>, m: Msg) -> Mi {
    Mi::Item(i, label.into(), m, true)
}

/// Joins the non-empty groups with separators, so a group that does not apply leaves no stray line.
fn groups(v: Vec<Vec<Mi>>) -> Vec<Mi> {
    let mut out = vec![];
    for g in v.into_iter().filter(|g| !g.is_empty()) {
        if !out.is_empty() {
            out.push(Mi::Sep);
        }
        out.extend(g);
    }
    out
}

fn sub(i: Ico, label: &'static str, v: Vec<Mi>) -> Option<Mi> {
    (!v.is_empty()).then_some(Mi::Sub(i, label, v))
}

fn exports(f: impl Fn(Fmt) -> Msg) -> Vec<Mi> {
    [("CSV (.csv)", Fmt::Csv), ("JSON (.json)", Fmt::Json), ("Tab separated (.tsv)", Fmt::Tsv), ("SQL INSERT (.sql)", Fmt::Sql), ("Markdown (.md)", Fmt::Markdown)]
        .into_iter()
        .map(|(l, fmt)| item(Ico::Export, l, f(fmt)))
        .collect()
}

/// Name a table-like object is opened by: the table list leaves `public` off, but on DuckDB that is not the schema of bare names.
fn table_name(o: &DbObject, d: Dialect) -> TableRef {
    if d == Dialect::DuckDb {
        return TableRef { schema: Some(o.schema.clone()), name: o.name.clone() };
    }
    TableRef::new(&o.schema, o.name.as_str())
}

/// `s` cut to `room` px at `per_char` px a character.
fn fit(s: &str, room: f32, per_char: f32) -> String {
    let n = (room / per_char) as usize;
    if s.chars().count() <= n { s.to_string() } else { s.chars().take(n.saturating_sub(1)).chain(['\u{2026}']).collect() }
}

impl App {
    pub(crate) fn update_menu(&mut self, msg: MenuMsg) -> Task<Msg> {
        match msg {
            MenuMsg::Open(t) => {
                self.sidebar.drag = None;
                self.window.cursor = cursor_now();
                self.menu = Some(Menu { target: t, at: self.window.cursor, sub: None, row: self.sidebar.hover.clone() });
                Task::none()
            }
            MenuMsg::Pick(m) => {
                self.menu = None;
                self.update(*m)
            }
            MenuMsg::Sub(i) => {
                if let Some(m) = &mut self.menu {
                    m.sub = i;
                }
                Task::none()
            }
            MenuMsg::Ask(text, ok, then) => self.ask(text, ok, *then),
            MenuMsg::ConfirmYes => {
                let Some(c) = self.confirm.take() else { return Task::none() };
                let focus = self.refocus(&c);
                focus.chain(self.update(c.then))
            }
            MenuMsg::ConfirmNo => self.close_confirm(),
        }
    }

    fn ask(&mut self, mut text: String, ok: &'static str, then: Msg) -> Task<Msg> {
        if let Msg::Connections(ConnectionsMsg::DeleteConn(n)) = &then {
            if let Some(running) = self.queries_on(n) {
                text.push_str(&format!(" Still running on it, and stopped when you delete it: {running}."));
            }
            if !self.pending_sessions(n).is_empty() {
                text.push_str(" It has uncommitted changes, which will be rolled back.");
            }
        }
        self.open_confirm(Confirm { title: "Are you sure?".into(), icon: (Ico::Alert, Tone::Danger), text, ok, danger: true, then, refocus: false })
    }

    /// Shows the question. The text box in front of it loses the focus, or it would go on taking what is typed.
    pub(crate) fn open_confirm(&mut self, c: Confirm) -> Task<Msg> {
        self.menu = None;
        self.confirm = Some(Confirm { refocus: self.editor.caret.is_some(), ..c });
        iced_runtime::task::effect(iced_runtime::Action::widget(iced::advanced::widget::operation::focusable::unfocus()))
    }

    /// Closes the question unanswered.
    pub(crate) fn close_confirm(&mut self) -> Task<Msg> {
        self.confirm.take().map_or_else(Task::none, |c| self.refocus(&c))
    }

    /// The SQL editor gets the focus back that `c` took from it.
    fn refocus(&self, c: &Confirm) -> Task<Msg> {
        if c.refocus { iced::widget::operation::focus(EDITOR_ID) } else { Task::none() }
    }

    /// One menu panel. With `main`, hovering a row opens (or closes) the submenu beside it.
    fn menu_panel<'a>(&self, items: Vec<Mi>, main: bool, open: Option<usize>, w: f32) -> El<'a> {
        let mut col = column![].spacing(1);
        for (idx, mi) in items.into_iter().enumerate() {
            match mi {
                Mi::Item(i, label, msg, bad) => {
                    let off = self.locked(&msg);
                    let b = button(row![icon(i, 14.0, if off { Tone::Faint } else if bad { Tone::Danger } else { Tone::Dim }), container(text(label).size(12.5).wrapping(iced::widget::text::Wrapping::None)).width(Fill).clip(true)].spacing(10).align_y(Center))
                        .on_press_maybe((!off).then(|| Msg::Menu(MenuMsg::Pick(Box::new(msg)))))
                        .padding([4, 10])
                        .width(Fill)
                        .style(th::menu_item(bad));
                    let b: El = if off { tip(b, READ_ONLY) } else { b.into() };
                    col = col.push(if main { Element::from(mouse_area(b).on_enter(Msg::Menu(MenuMsg::Sub(None)))) } else { b });
                }
                Mi::Sub(i, label, _) => {
                    let b = button(row![icon(i, 14.0, Tone::Dim), text(label).size(12.5), Space::new().width(Fill), icon(Ico::Right, 13.0, Tone::Dim)].spacing(10).align_y(Center))
                        .on_press(Msg::Menu(MenuMsg::Sub(Some(idx))))
                        .padding([4, 10])
                        .width(Fill)
                        .style(th::menu_item(false));
                    // Keep the parent row lit while the pointer is in its submenu.
                    let b: El = if open == Some(idx) { container(b).style(th::row_bg(false, true, false)).into() } else { b.into() };
                    col = col.push(mouse_area(b).on_enter(Msg::Menu(MenuMsg::Sub(Some(idx)))));
                }
                Mi::Off(i, label, why) => {
                    let b = button(row![icon(i, 14.0, Tone::Faint), text(label).size(12.5)].spacing(10).align_y(Center)).padding([4, 10]).width(Fill).style(th::menu_item(false));
                    col = col.push(tip(b, why));
                }
                Mi::Sep => {
                    col = col.push(container(container(Space::new()).width(Fill).height(1).style(th::separator)).padding([5, 4]));
                }
                Mi::Info(t) => {
                    col = col.push(container(text(fit(&t, w - 32.0, 7.2)).size(12).font(th::mono()).style(th::t_dim).wrapping(iced::widget::text::Wrapping::None)).height(ROW_H - 1.0).padding([0, 10]).align_y(Center));
                }
            }
        }
        mouse_area(container(col).padding(6).width(w).style(th::menu_box)).on_press(Msg::Noop).on_right_press(Msg::Noop).into()
    }

    pub(crate) fn menu_layer<'a>(&'a self, m: &'a Menu) -> El<'a> {
        let items = self.menu_items(&m.target);
        // Total height and the y offset of the open submenu's parent row, for placement.
        let (mut h, mut open_y) = (12.0, 0.0);
        for (idx, mi) in items.iter().enumerate() {
            if matches!(mi, Mi::Sep) {
                h += SEP_H;
            } else {
                if m.sub == Some(idx) {
                    open_y = h;
                }
                h += ROW_H;
            }
        }
        let sub_items = m.sub.and_then(|i| match self.menu_items(&m.target).into_iter().nth(i) {
            Some(Mi::Sub(_, _, inner)) => Some(inner),
            _ => None,
        });
        let x = m.at.x.min(self.window.size.width - MENU_W - 8.0).max(8.0);
        let y = m.at.y.min(self.window.size.height - h - 8.0).max(8.0);
        let main = self.menu_panel(items, true, m.sub, MENU_W);
        let mut layers: Vec<El<'a>> = vec![container(main).padding(Padding { top: y, right: 0.0, bottom: 0.0, left: x }).width(Fill).height(Fill).into()];
        if let Some(inner) = sub_items {
            let sub_h = inner.iter().map(|mi| if matches!(mi, Mi::Sep) { SEP_H } else { ROW_H }).sum::<f32>() + 12.0;
            // Overlaps its parent by a few pixels so the pointer never crosses a dead gap.
            let sx = if x + MENU_W + SUB_W > self.window.size.width - 8.0 { (x - SUB_W + 4.0).max(8.0) } else { x + MENU_W - 4.0 };
            let sy = (y + open_y).min(self.window.size.height - sub_h - 8.0).max(8.0);
            let panel = self.menu_panel(inner, false, None, SUB_W);
            layers.push(container(panel).padding(Padding { top: sy, right: 0.0, bottom: 0.0, left: sx }).width(Fill).height(Fill).into());
        }
        // A click anywhere outside closes the menu. A right click passes through, so the row under it opens its own
        // menu at once; where nothing takes it, the subscription closes this one.
        mouse_area(iced::widget::Stack::with_children(layers)).on_press(Msg::Menu(MenuMsg::Pick(Box::new(Msg::Noop)))).on_middle_press(Msg::Menu(MenuMsg::Pick(Box::new(Msg::Noop)))).into()
    }

    pub(crate) fn confirm_layer<'a>(&'a self, c: &'a Confirm) -> El<'a> {
        let dialog = container(
            column![
                row![icon(c.icon.0, 18.0, c.icon.1), text(c.title.as_str()).size(16).font(th::semibold())].spacing(10).align_y(Center),
                text(c.text.as_str()).size(12.5).style(th::t_dim).wrapping(iced::widget::text::Wrapping::WordOrGlyph),
                Space::new().height(6),
                row![
                    Space::new().width(Fill),
                    button(text("Cancel").size(13)).on_press(Msg::Menu(MenuMsg::ConfirmNo)).padding([7, 14]).style(th::ghost),
                    button(text(c.ok).size(13)).on_press(Msg::Menu(MenuMsg::ConfirmYes)).padding([7, 14]).style(if c.danger { th::danger } else { th::primary }),
                ]
                .spacing(8),
            ]
            .spacing(8),
        )
        .padding(22)
        .width(400)
        .style(th::menu_box);
        scrim(container(dialog).center(Fill)).on_press(Msg::Menu(MenuMsg::ConfirmNo)).on_middle_press(Msg::Noop).on_right_press(Msg::Noop).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::keys::{LONG, keys_app};

    fn labels(app: &App, t: Target) -> Vec<String> {
        app.menu_items(&t)
            .into_iter()
            .filter_map(|m| match m {
                Mi::Item(_, l, ..) | Mi::Info(l) => Some(l),
                Mi::Sub(_, l, _) => Some(l.to_string()),
                Mi::Off(_, l, why) => Some(format!("{l} ({why})")),
                Mi::Sep => None,
            })
            .collect()
    }

    #[test]
    fn a_key_menu_says_when_the_key_expires() {
        let (app, _) = keys_app();
        let l = labels(&app, Target::Key("r".into(), LONG.into()));
        assert_eq!(l[..2], ["Type  string", "TTL  -1 (never expires)"]);
        assert!(!l.contains(&"Remove expiry".to_string()), "{l:?}");
        let l = labels(&app, Target::Key("r".into(), "app:a".into()));
        assert_eq!(l[1], "TTL  46m");
        assert!(l.contains(&"Remove expiry".to_string()), "{l:?}");
    }

    #[test]
    fn a_database_and_its_keys_can_be_flushed() {
        let (app, _) = keys_app();
        let flush = "Flush database...".to_string();
        let db = app.session("r").unwrap().objects[0].clone();
        assert!(labels(&app, Target::Object("r".into(), db)).contains(&flush));
        assert!(labels(&app, Target::KeyGroup("r".into(), String::new(), 3)).contains(&flush));
        let folder = labels(&app, Target::KeyGroup("r".into(), "app:configuration:".into(), 2));
        assert!(!folder.contains(&flush) && folder.contains(&"2 listed keys".to_string()), "{folder:?}");
    }

    #[test]
    fn backup_is_offered_where_it_works() {
        let (mut app, _) = keys_app();
        let mut add = |name: &str, driver: &str, options: &[(&str, &str)]| {
            app.saved.push(datrix_core::ConnectionConfig { name: name.into(), driver: driver.into(), options: options.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() });
        };
        add("pg", "postgres", &[("database", "shop")]);
        add("my", "mysql", &[]);
        add("odbc", "odbc", &[("odbc_provider", "postgres")]);
        let backup = |l: Vec<String>| l.into_iter().filter(|l| l.starts_with("Back up") || l.starts_with("Restore")).collect::<Vec<_>>();
        let both = ["Back up database...", "Restore database..."];
        assert_eq!(backup(labels(&app, Target::Conn("pg".into()))), both);
        assert_eq!(backup(labels(&app, Target::Conn("odbc".into()))), both.map(|l| format!("{l} (needs a native or JDBC connection)")));
        assert!(backup(labels(&app, Target::Conn("my".into()))).is_empty(), "it is in no database");
        assert!(backup(labels(&app, Target::Conn("r".into()))).is_empty());
        let shop = DbObject::new("database", "", "shop", "", "");
        let menu = |app: &App, s: &str| backup(app.database_menu(s, &shop, 0).into_iter().filter_map(|m| if let Mi::Item(_, l, ..) = m { Some(l) } else { None }).collect());
        assert_eq!(menu(&app, "my"), both);
        assert!(menu(&app, "r").is_empty());
    }

    #[test]
    fn schemas_of_oracle_and_db2_can_be_backed_up() {
        let (mut app, _) = keys_app();
        for (name, driver, options) in [("ora", "jdbc", [("jdbc_driver", "oracle")]), ("db2", "jdbc", [("jdbc_driver", "db2")]), ("odbc", "odbc", [("odbc_provider", "oracle")]), ("pg", "postgres", [("database", "shop")])] {
            app.saved.push(datrix_core::ConnectionConfig { name: name.into(), driver: driver.into(), options: options.map(|(k, v)| (k.to_string(), v.to_string())).into() });
        }
        let backup = |l: Vec<String>| l.into_iter().filter(|l| l.starts_with("Back up") || l.starts_with("Restore")).collect::<Vec<_>>();
        let schema = |s: &str, name: &str| backup(labels(&app, Target::Schema(s.into(), name.into())));
        let both = ["Back up schema...", "Restore schema..."];
        for s in ["ora", "db2"] {
            assert_eq!(schema(s, "SHOP"), both);
            assert!(backup(labels(&app, Target::Conn(s.into()))).is_empty(), "{s}: only a schema");
            assert!(backup(app.database_menu(s, &DbObject::new("database", "", "D", "", ""), 0).into_iter().filter_map(|m| if let Mi::Item(_, l, ..) = m { Some(l) } else { None }).collect()).is_empty());
        }
        assert_eq!(schema("odbc", "SHOP"), both.map(|l| format!("{l} (needs a JDBC connection)")));
        assert!(backup(labels(&app, Target::Conn("odbc".into()))).is_empty());
        assert!(schema("pg", "public").is_empty());
        assert!(schema("ora", "SYS").is_empty() && schema("db2", "SYSCAT").is_empty(), "the server's own");
    }

    #[test]
    fn a_long_line_is_cut_to_the_menu() {
        assert_eq!(fit("short", 100.0, 7.0), "short");
        assert_eq!(fit("0123456789", 50.0, 10.0), "0123\u{2026}");
    }

    #[test]
    fn a_duckdb_table_keeps_the_schema_public() {
        let o = DbObject::new("table", "public", "t", "", "");
        let named = |d: Dialect| d.quote_table(&table_name(&o, d));
        assert_eq!((named(Dialect::DuckDb), named(Dialect::Postgres)), ("\"public\".\"t\"".to_string(), "\"t\"".to_string()));
    }
}

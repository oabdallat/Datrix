//! Floating layers drawn over the app: the right-click menu, the confirm dialog and the drag pill.

use crate::icons::{icon, Ico, Tone};
use crate::theme as th;
use crate::*;
use datrix_application::queries::admin_sql::{self, Admin};
use datrix_application::queries::generate_sql::Kind;
use crate::theme::txt as text;
use iced::widget::column;
use iced::{Center, Padding};

type El<'a> = Element<'a, Msg>;

const MENU_W: f32 = 236.0;
const SUB_W: f32 = 200.0;
/// Height of one item row including the column spacing, and of a separator.
const ROW_H: f32 = 26.0;
const SEP_H: f32 = 12.0;

enum Mi {
    Item(Ico, &'static str, Msg, bool),
    /// A row that opens a submenu to its right.
    Sub(Ico, &'static str, Vec<Mi>),
    Sep,
    /// An item whose label is built at run time (table names).
    Dyn(Ico, String, Msg),
    /// A line of read-only text.
    Info(String),
}

fn item(i: Ico, label: &'static str, m: Msg) -> Mi {
    Mi::Item(i, label, m, false)
}

fn danger(i: Ico, label: &'static str, m: Msg) -> Mi {
    Mi::Item(i, label, m, true)
}

/// "New > Connection | Folder", shared by the folder and blank-area menus.
fn new_menu(folder: &str) -> Mi {
    Mi::Sub(
        Ico::Plus,
        "New",
        vec![
            item(Ico::Database, "Connection", Msg::NewConnIn(folder.to_string())),
            item(Ico::FolderPlus, "Folder", Msg::NewFolder(folder.to_string())),
        ],
    )
}

impl App {
    fn menu_items(&self, t: &Target) -> Vec<Mi> {
        match t {
            Target::Blank => vec![new_menu("")],
            Target::Folder(p) => vec![
                new_menu(p),
                Mi::Sep,
                item(Ico::Edit, "Rename", Msg::RenameFolder(p.clone())),
                Mi::Sep,
                danger(
                    Ico::Trash,
                    "Delete folder",
                    Msg::Ask(format!("Delete the folder '{p}'? Its connections and subfolders move up one level."), "Delete folder", Box::new(Msg::DeleteFolder(p.clone()))),
                ),
            ],
            Target::Conn(n) => {
                let mut v = Vec::new();
                if self.session(n).is_some() {
                    let fl = self.flavor(n);
                    // Consoles (Redis, Elasticsearch) have no tables to diagram or SQL DDL to generate.
                    if matches!(fl, "redis" | "elastic") {
                        v.push(item(Ico::Script, "New console", Msg::NewScript(n.clone())));
                    } else {
                        v.push(item(Ico::Script, "New SQL script", Msg::NewScript(n.clone())));
                        v.push(item(Ico::Er, "ER diagram", Msg::ShowEr(n.clone())));
                        v.push(Mi::Sub(Ico::Plus, "Create", admin_sql::create_on_connection(fl).into_iter().map(|a| item(Ico::Script, a.label(), Msg::AdminSql(n.clone(), String::new(), a))).collect()));
                    }
                    if matches!(fl, "redis" | "elastic") {
                        v.push(item(Ico::Refresh, "Refresh", Msg::RefreshConn(n.clone())));
                    } else {
                        v.push(item(Ico::Refresh, "Refresh tables", Msg::RefreshConn(n.clone())));
                        v.push(item(Ico::Eye, if self.show_system { "Hide system objects" } else { "Show system objects" }, Msg::ToggleSystem));
                    }
                    v.push(Mi::Sep);
                    v.push(item(Ico::Unplug, "Disconnect", Msg::Disconnect(n.clone())));
                } else {
                    v.push(item(Ico::Plug, "Connect", Msg::Connect(n.clone())));
                }
                v.push(Mi::Sep);
                v.push(item(Ico::Edit, "Edit connection", Msg::EditConn(n.clone())));
                v.push(Mi::Sep);
                v.push(danger(
                    Ico::Trash,
                    "Delete connection",
                    Msg::Ask(format!("Delete the connection '{n}'? Its saved password is removed too."), "Delete connection", Box::new(Msg::DeleteConn(n.clone()))),
                ));
                v
            }
            Target::Export => {
                let mut v = vec![
                    item(Ico::Export, "CSV (.csv)", Msg::Export(Fmt::Csv)),
                    item(Ico::Export, "JSON (.json)", Msg::Export(Fmt::Json)),
                    item(Ico::Export, "Tab separated (.tsv)", Msg::Export(Fmt::Tsv)),
                    item(Ico::Export, "SQL INSERT statements (.sql)", Msg::Export(Fmt::Sql)),
                    item(Ico::Export, "Markdown table (.md)", Msg::Export(Fmt::Markdown)),
                ];
                if self.active_tab().table.is_some() {
                    v.push(Mi::Sep);
                    v.push(Mi::Sub(
                        Ico::Database,
                        "Every row of the table",
                        vec![
                            item(Ico::Export, "CSV (.csv)", Msg::ExportAll(Fmt::Csv)),
                            item(Ico::Export, "JSON (.json)", Msg::ExportAll(Fmt::Json)),
                            item(Ico::Export, "Tab separated (.tsv)", Msg::ExportAll(Fmt::Tsv)),
                            item(Ico::Export, "SQL INSERT (.sql)", Msg::ExportAll(Fmt::Sql)),
                            item(Ico::Export, "Markdown (.md)", Msg::ExportAll(Fmt::Markdown)),
                        ],
                    ));
                }
                v
            }
            Target::Cell(r, c) => self.cell_menu(*r, *c),
            Target::Column(c) => {
                let t = self.active_tab();
                let info = t.table.as_ref().zip(t.session.as_deref().and_then(|s| self.session(s))).and_then(|(tb, s)| s.cols.get(tb)).and_then(|v| v.iter().find(|x| &x.name == c));
                let mut v = vec![Mi::Info(format!("Column  {c}"))];
                if let Some(i) = info {
                    v.push(Mi::Info(format!("Type  {}", i.data_type)));
                    v.push(Mi::Info(format!("Key  {}", if i.primary_key { "PK" } else { "-" })));
                    v.push(Mi::Info(format!("Nullable  {}", if i.nullable { "yes" } else { "no" })));
                }
                v.push(Mi::Sep);
                v.push(item(Ico::Copy, "Copy name", Msg::CopyText(c.clone())));
                if t.table.is_some() {
                    let cur = t.order.as_ref().filter(|(o, _)| o == c).map(|(_, d)| *d);
                    v.push(Mi::Sep);
                    v.push(item(Ico::Down, if cur == Some(false) { "Sort ascending (on)" } else { "Sort ascending" }, Msg::OrderBy(c.clone(), Some(false))));
                    v.push(item(Ico::Down, if cur == Some(true) { "Sort descending (on)" } else { "Sort descending" }, Msg::OrderBy(c.clone(), Some(true))));
                    if t.order.is_some() {
                        v.push(item(Ico::Close, "Clear sort", Msg::OrderBy(c.clone(), None)));
                    }
                }
                v
            }
            Target::Key(s, key) => {
                let Some((idx, o)) = self.session(s).and_then(|x| x.objects.iter().enumerate().find(|(_, o)| o.kind == "key" && &o.name == key)) else { return vec![] };
                let (name, kind) = (o.name.clone(), key_commands::kind_of(&o.detail));
                let k = key_commands::key_arg(&o.ddl).map_or_else(|| datrix_core::redis_quote(name.as_bytes()), str::to_string);
                let cmd = |a: KeyAction| key_commands::command(a, &k, kind);
                let open = |a: KeyAction| Msg::KeyCmd(s.clone(), format!("{} {name}", a.label(kind)), cmd(a));
                let mut v = vec![
                    item(Ico::Eye, "Show value", Msg::OpenObject(s.clone(), idx)),
                    item(Ico::Edit, KeyAction::Add.label(kind), open(KeyAction::Add)),
                    Mi::Sep,
                    item(Ico::Clock, KeyAction::SetTtl.label(kind), open(KeyAction::SetTtl)),
                ];
                // The driver adds "· <ttl>" only to keys that expire.
                if o.detail.contains('\u{b7}') {
                    v.push(item(Ico::Clock, KeyAction::RemoveTtl.label(kind), Msg::KeyRun(s.clone(), cmd(KeyAction::RemoveTtl))));
                }
                v.extend([
                    item(Ico::Edit, KeyAction::Rename.label(kind), open(KeyAction::Rename)),
                    Mi::Sep,
                    item(Ico::Copy, "Copy name", Msg::CopyText(name.clone())),
                    Mi::Sep,
                    danger(
                        Ico::Trash,
                        KeyAction::Delete.label(kind),
                        Msg::Ask(format!("Delete the key '{name}'? This cannot be undone."), "Delete key", Box::new(Msg::KeyRun(s.clone(), cmd(KeyAction::Delete)))),
                    ),
                ]);
                v
            }
            Target::KeyGroup(s, prefix, n) => {
                let mut v = vec![item(Ico::Plus, "New key here", Msg::KeyCmd(s.clone(), "New key".into(), key_commands::new_key(prefix)))];
                v.push(item(Ico::Refresh, "Refresh keys", Msg::RefreshConn(s.clone())));
                if !prefix.is_empty() {
                    v.push(Mi::Sep);
                    v.push(Mi::Info(format!("{n} listed keys start with {prefix}")));
                    v.push(danger(Ico::Trash, "Delete all keys in this folder...", Msg::CountKeys(s.clone(), prefix.clone())));
                }
                v
            }
            Target::Table(s, tb) => {
                let g = |k| Msg::GenSql(s.clone(), tb.clone(), k);
                let fl = self.flavor(s);
                vec![
                    item(Ico::Table, "View Data", Msg::OpenTable(s.clone(), tb.clone())),
                    Mi::Sub(
                        Ico::Script,
                        "Generate SQL",
                        vec![
                            item(Ico::Script, "SELECT rows", g(Kind::Select)),
                            item(Ico::Script, "SELECT columns", g(Kind::SelectColumns)),
                            item(Ico::Script, "SELECT COUNT(*)", g(Kind::Count)),
                            item(Ico::Script, "INSERT", g(Kind::Insert)),
                            item(Ico::Script, "UPDATE", g(Kind::Update)),
                            item(Ico::Script, "DELETE", g(Kind::Delete)),
                            item(Ico::Script, "UPSERT", g(Kind::Upsert)),
                            item(Ico::Script, "DDL", g(Kind::Ddl)),
                        ],
                    ),
                    Mi::Sub(Ico::Plus, "Create", admin_sql::create_on_table(fl).into_iter().map(|a| item(Ico::Script, a.label(), Msg::AdminSql(s.clone(), tb.clone(), a))).collect()),
                    Mi::Sub(Ico::Sliders, "Tools", admin_sql::tools_on_table(fl).into_iter().map(|a| if matches!(a, Admin::Drop | Admin::Truncate) { danger(Ico::Script, a.label(), Msg::AdminSql(s.clone(), tb.clone(), a)) } else { item(Ico::Script, a.label(), Msg::AdminSql(s.clone(), tb.clone(), a)) }).collect()),
                    Mi::Sep,
                    item(Ico::Copy, "Copy name", Msg::CopyText(tb.clone())),
                ]
            }
        }
    }

    /// One menu panel. With `main`, hovering a row opens (or closes) the submenu beside it.
    fn menu_panel<'a>(&self, items: Vec<Mi>, main: bool, open: Option<usize>, w: f32) -> El<'a> {
        let mut col = column![].spacing(1);
        for (idx, mi) in items.into_iter().enumerate() {
            match mi {
                Mi::Item(i, label, msg, bad) => {
                    let b = button(row![icon(i, 14.0, if bad { Tone::Danger } else { Tone::Dim }), text(label).size(12.5)].spacing(10).align_y(Center))
                        .on_press(Msg::MenuPick(Box::new(msg)))
                        .padding([4, 10])
                        .width(Fill)
                        .style(th::menu_item(bad));
                    col = col.push(if main { Element::from(mouse_area(b).on_enter(Msg::MenuSub(None))) } else { Element::from(b) });
                }
                Mi::Dyn(i, label, msg) => {
                    let b = button(row![icon(i, 14.0, Tone::Dim), text(label).size(12.5).wrapping(iced::widget::text::Wrapping::None)].spacing(10).align_y(Center))
                        .on_press(Msg::MenuPick(Box::new(msg)))
                        .padding([4, 10])
                        .width(Fill)
                        .style(th::menu_item(false));
                    col = col.push(if main { Element::from(mouse_area(b).on_enter(Msg::MenuSub(None))) } else { Element::from(b) });
                }
                Mi::Sub(i, label, _) => {
                    let b = button(row![icon(i, 14.0, Tone::Dim), text(label).size(12.5), Space::new().width(Fill), icon(Ico::Right, 13.0, Tone::Dim)].spacing(10).align_y(Center))
                        .on_press(Msg::MenuSub(Some(idx)))
                        .padding([4, 10])
                        .width(Fill)
                        .style(th::menu_item(false));
                    // Keep the parent row lit while the pointer is in its submenu.
                    let b: El = if open == Some(idx) { container(b).style(th::row_bg(false, true, false)).into() } else { b.into() };
                    col = col.push(mouse_area(b).on_enter(Msg::MenuSub(Some(idx))));
                }
                Mi::Sep => {
                    col = col.push(container(container(Space::new()).width(Fill).height(1).style(th::separator)).padding([5, 4]));
                }
                Mi::Info(t) => {
                    col = col.push(container(text(t).size(12).font(th::mono()).style(th::t_dim).wrapping(iced::widget::text::Wrapping::None)).height(ROW_H - 1.0).padding([0, 10]).align_y(Center));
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
        let x = m.at.x.min(self.win.width - MENU_W - 8.0).max(8.0);
        let y = m.at.y.min(self.win.height - h - 8.0).max(8.0);
        let main = self.menu_panel(items, true, m.sub, MENU_W);
        let mut layers: Vec<El<'a>> = vec![container(main).padding(Padding { top: y, right: 0.0, bottom: 0.0, left: x }).width(Fill).height(Fill).into()];
        if let Some(inner) = sub_items {
            let sub_h = inner.iter().map(|mi| if matches!(mi, Mi::Sep) { SEP_H } else { ROW_H }).sum::<f32>() + 12.0;
            // Overlaps its parent by a few pixels so the pointer never crosses a dead gap.
            let sx = if x + MENU_W + SUB_W > self.win.width - 8.0 { (x - SUB_W + 4.0).max(8.0) } else { x + MENU_W - 4.0 };
            let sy = (y + open_y).min(self.win.height - sub_h - 8.0).max(8.0);
            let panel = self.menu_panel(inner, false, None, SUB_W);
            layers.push(container(panel).padding(Padding { top: sy, right: 0.0, bottom: 0.0, left: sx }).width(Fill).height(Fill).into());
        }
        // Anywhere outside the menu closes it.
        mouse_area(iced::widget::Stack::with_children(layers)).on_press(Msg::MenuPick(Box::new(Msg::Noop))).on_right_press(Msg::MenuPick(Box::new(Msg::Noop))).into()
    }

    pub(crate) fn confirm_layer<'a>(&'a self, c: &'a Confirm) -> El<'a> {
        let dialog = container(
            column![
                row![icon(Ico::Alert, 18.0, Tone::Danger), text("Are you sure?").size(16).font(th::semibold())].spacing(10).align_y(Center),
                text(c.text.as_str()).size(12.5).style(th::t_dim),
                Space::new().height(6),
                row![
                    Space::new().width(Fill),
                    button(text("Cancel").size(13)).on_press(Msg::ConfirmNo).padding([7, 14]).style(th::ghost),
                    button(text(c.ok).size(13)).on_press(Msg::ConfirmYes).padding([7, 14]).style(th::danger),
                ]
                .spacing(8),
            ]
            .spacing(8),
        )
        .padding(22)
        .width(400)
        .style(th::menu_box);
        mouse_area(container(dialog).center(Fill).style(th::scrim)).on_press(Msg::ConfirmNo).into()
    }

    /// The pill that follows the cursor while a sidebar row is being dragged.
    pub(crate) fn ghost_layer<'a>(&'a self, d: &Drag) -> El<'a> {
        let (ico, name) = match d.key.split_once(':') {
            Some(("f", p)) => (Ico::Folder, p.rsplit('/').next().unwrap_or(p).to_string()),
            Some((_, n)) => (Ico::Database, n.to_string()),
            None => (Ico::Database, d.key.clone()),
        };
        let pill = container(row![icon(ico, 14.0, Tone::Accent), text(name).size(12)].spacing(6).align_y(Center)).padding([4, 10]).style(th::ghost_pill);
        container(pill).padding(Padding { top: self.cursor.y + 12.0, right: 0.0, bottom: 0.0, left: self.cursor.x + 14.0 }).width(Fill).height(Fill).into()
    }
}

impl App {
    /// Right-click menu of a grid cell: copy in many shapes, filter by the value, follow foreign keys, edit.
    fn cell_menu(&self, r: usize, c: usize) -> Vec<Mi> {
        let t = self.active_tab();
        let Some(Ok(rs)) = &t.result else { return vec![] };
        let val = rs.rows.get(r).and_then(|row| row.get(c)).cloned().unwrap_or(Value::Null);
        let multi = t.span().is_some_and(|(r0, c0, r1, c1)| (r0, c0) != (r1, c1));
        let mut v = vec![
            item(Ico::Copy, if multi { "Copy selection" } else { "Copy value" }, Msg::CopySel(CopyFmt::Tsv, false)),
            Mi::Sub(Ico::Copy, "Copy as", CopyFmt::ALL.into_iter().map(|f| item(Ico::Copy, f.label(), Msg::CopySel(f, true))).collect()),
        ];
        if let (Some(table), Some(sess)) = (&t.table, &t.session) {
            v.push(Mi::Sep);
            v.push(Mi::Sub(Ico::Sliders, "Filter by this value", Op::for_value(&val).into_iter().map(|op| item(Ico::Script, op.label(), Msg::FilterBy(r, c, op))).collect()));
            v.push(item(Ico::Edit, "Edit cell", Msg::StartEdit));
            v.push(item(Ico::Trash, "Set NULL", Msg::NullSel));
            let col = rs.columns.get(c).cloned().unwrap_or_default();
            if let Some(fks) = self.session(sess).and_then(|s| s.fks.as_ref()) {
                if let Some(fk) = fks.iter().find(|k| &k.table == table && k.columns.contains(&col)) {
                    v.push(Mi::Dyn(Ico::Right, format!("Go to {}", fk.ref_table), Msg::FollowFk(r, c)));
                }
                let incoming: Vec<Mi> = fks
                    .iter()
                    .enumerate()
                    .filter(|(_, k)| &k.ref_table == table)
                    .take(12)
                    .map(|(i, k)| Mi::Dyn(Ico::Table, format!("{} ({})", k.table, k.columns.join(", ")), Msg::FollowRef(r, i)))
                    .collect();
                if !incoming.is_empty() {
                    v.push(Mi::Sub(Ico::Table, "Rows referencing this row", incoming));
                }
            }
        }
        v.push(Mi::Sep);
        v.push(item(Ico::Eye, "Value panel  F7", Msg::TogglePanel));
        v.push(item(Ico::Layers, "Record view", Msg::ToggleRecord));
        v.push(item(Ico::Hash, "Select all  Ctrl+A", Msg::SelectAll));
        if t.table.is_some() && !multi {
            v.push(Mi::Sep);
            v.push(item(Ico::AddRow, "Duplicate row", Msg::DuplicateRow));
            v.push(danger(Ico::Trash, "Delete row", Msg::DeleteRow));
        } else if t.table.is_some() {
            v.push(Mi::Sep);
            v.push(danger(Ico::Trash, "Delete selected rows", Msg::DeleteRow));
        }
        v
    }
}

//! Floating layers drawn over the app: the right-click menu, the confirm dialog and the drag pill.

use crate::icons::{icon, Ico, Tone};
use crate::theme as th;
use crate::*;
use datrix_application::queries::admin_sql::{self, Admin, ColumnOp};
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
    Item(Ico, String, Msg, bool),
    /// A row that opens a submenu to its right.
    Sub(Ico, &'static str, Vec<Mi>),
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

/// Name a table-like object is opened by: the table list leaves `public` off.
fn table_name(o: &DbObject) -> String {
    if matches!(o.schema.as_str(), "" | "public") { o.name.clone() } else { format!("{}.{}", o.schema, o.name) }
}

impl App {
    fn menu_items(&self, t: &Target) -> Vec<Mi> {
        match t {
            Target::Blank => vec![
                item(Ico::Plus, "New connection", Msg::NewConn),
                item(Ico::FolderPlus, "New folder", Msg::NewFolder(String::new())),
                Mi::Sep,
                self.system_item(),
            ],
            Target::Folder(p) => vec![
                item(Ico::Plus, "New connection here", Msg::NewConnIn(p.clone())),
                item(Ico::FolderPlus, "New subfolder", Msg::NewFolder(p.clone())),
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
                    v.extend(self.work_items(n));
                    if !self.console(n) {
                        v.extend(self.create_menu(n, "", admin_sql::create_on_connection(self.flavor(n))));
                    }
                    v.push(Mi::Sep);
                    v.push(self.refresh_item(n));
                    if !self.console(n) {
                        v.push(self.system_item());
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
                let mut v = exports(Msg::Export);
                if self.active_tab().table.is_some() {
                    v.push(Mi::Sep);
                    v.push(Mi::Sub(Ico::Database, "Every row of the table", exports(Msg::ExportAll)));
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
                let open = |a: KeyAction| Msg::Script(s.clone(), format!("{} {name}", a.label(kind)), cmd(a));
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
                let mut v = vec![item(Ico::Plus, "New key here", Msg::Script(s.clone(), "New key".into(), key_commands::new_key(prefix)))];
                v.push(item(Ico::Refresh, "Refresh keys", Msg::RefreshConn(s.clone())));
                if !prefix.is_empty() {
                    v.push(Mi::Sep);
                    v.push(Mi::Info(format!("{n} listed keys start with {prefix}")));
                    v.push(danger(Ico::Trash, "Delete all keys in this folder...", Msg::CountKeys(s.clone(), prefix.clone())));
                }
                v
            }
            Target::Table(s, tb) => self.table_menu(s, tb),
            Target::TreeColumn(s, tb, c) => self.tree_column_menu(s, tb, c),
            Target::Schema(s, name) => {
                let o = DbObject::new("schema", "", name, "", "");
                groups(vec![
                    self.work_items(s).into_iter().take(1).chain(self.create_menu(s, name, admin_sql::create_in_schema(self.flavor(s)))).collect(),
                    vec![item(Ico::Copy, "Copy name", Msg::CopyText(name.clone())), self.refresh_item(s)],
                    self.change_items(s, &o),
                ])
            }
            Target::Group(s, kind, schema) => {
                let make = match kind {
                    tree::Kind::Table => Some(Admin::Table),
                    tree::Kind::View => Some(Admin::View),
                    tree::Kind::Sequence => Some(Admin::Sequence),
                    tree::Kind::Schema => Some(Admin::Schema),
                    tree::Kind::Database => Some(Admin::Database),
                    tree::Kind::Role | tree::Kind::User | tree::Kind::Login => Some(Admin::User),
                    tree::Kind::Extension => Some(Admin::Extension),
                    _ => None,
                }
                .filter(|a| !self.console(s) && admin_sql::create_on_connection(self.flavor(s)).contains(a));
                let mut last = vec![self.refresh_item(s)];
                if matches!(kind, tree::Kind::Schema | tree::Kind::Database) && !self.console(s) {
                    last.push(self.system_item());
                }
                groups(vec![make.map(|a| self.create_item(s, schema, a, format!("Create {}...", a.label().to_lowercase()))).into_iter().collect(), last])
            }
            // Looked up again by value: a sidebar refresh under an open menu may have moved or dropped it.
            Target::Object(s, o) => match self.session(s).and_then(|x| x.objects.iter().position(|y| y == o)) {
                Some(idx) if o.kind == "database" => self.database_menu(s, o, idx),
                Some(idx) => self.object_menu(s, o, idx),
                None => vec![self.refresh_item(s)],
            },
        }
    }

    /// Redis and Elasticsearch: commands instead of SQL, no tables to create or diagram.
    fn console(&self, s: &str) -> bool {
        matches!(self.flavor(s), "redis" | "elastic")
    }

    fn system_item(&self) -> Mi {
        item(Ico::Eye, if self.show_system { "Hide system objects" } else { "Show system objects" }, Msg::ToggleSystem)
    }

    fn refresh_item(&self, s: &str) -> Mi {
        item(Ico::Refresh, "Refresh", Msg::RefreshConn(s.to_string()))
    }

    /// What a connection or an open database starts with: an editor and its diagram.
    fn work_items(&self, s: &str) -> Vec<Mi> {
        if self.console(s) {
            return vec![item(Ico::Script, "New console", Msg::NewScript(s.to_string()))];
        }
        vec![item(Ico::Script, "New SQL script", Msg::NewScript(s.to_string())), item(Ico::Er, "ER diagram", Msg::ShowEr(s.to_string()))]
    }

    fn create_item(&self, s: &str, schema: &str, a: Admin, label: String) -> Mi {
        let sql = admin_sql::sql(a, self.flavor(s), self.dialect(s), schema, "");
        item(Ico::Plus, label, Msg::Script(s.to_string(), format!("Create {}", a.label().to_lowercase()), sql))
    }

    fn create_menu(&self, s: &str, schema: &str, kinds: Vec<Admin>) -> Option<Mi> {
        sub(Ico::Plus, "Create", kinds.into_iter().map(|a| self.create_item(s, schema, a, a.label().into())).collect())
    }

    /// Rename and Drop, for the kinds of object this database can do it to. Both open a script to review.
    fn change_items(&self, s: &str, o: &DbObject) -> Vec<Mi> {
        let (fl, d) = (self.flavor(s), self.dialect(s));
        let script = |what: &str, sql: String| Msg::Script(s.to_string(), format!("{what} {}", o.name), sql);
        let mut v = vec![];
        if let Some(sql) = admin_sql::rename_sql(fl, d, o) {
            v.push(item(Ico::Edit, "Rename...", script("Rename", sql)));
        }
        if o.kind == "table" {
            v.push(danger(Ico::Trash, "Truncate...", script("Truncate", admin_sql::sql(Admin::Truncate, fl, d, "", &table_name(o)))));
        }
        if let Some((what, sql)) = admin_sql::drop_sql(fl, d, o) {
            v.push(danger(Ico::Trash, format!("Drop {}...", what.to_lowercase()), script("Drop", sql)));
        }
        v
    }

    fn table_menu(&self, s: &str, tb: &str) -> Vec<Mi> {
        let (fl, d) = (self.flavor(s), self.dialect(s));
        let view = self.session(s).is_some_and(|x| x.tables.iter().any(|t| t.name == tb && t.is_view));
        let (sess, table) = (s.to_string(), tb.to_string());
        let o = admin_sql::relation(tb, view);
        let gen_item = |label: &str, k| item(Ico::Script, label, Msg::GenSql(sess.clone(), table.clone(), k));
        let mut sql = vec![gen_item("SELECT rows", Kind::Select), gen_item("SELECT columns", Kind::SelectColumns), gen_item("SELECT COUNT(*)", Kind::Count)];
        if !view {
            sql.extend([gen_item("INSERT", Kind::Insert), gen_item("UPDATE", Kind::Update), gen_item("DELETE", Kind::Delete), gen_item("UPSERT", Kind::Upsert)]);
        }
        let mut code = vec![Mi::Sub(Ico::Script, "Generate SQL", sql)];
        // A view whose text the database does not give out has nothing to show; a table is rebuilt from its columns.
        if !view || admin_sql::source_query(fl, d, &o).is_some() {
            code.push(item(Ico::Info, "Show DDL", Msg::ShowDdl(sess.clone(), table.clone(), view)));
        }
        let mut data = vec![];
        if !view {
            let admin = |a: Admin| item(Ico::Script, a.label(), Msg::Script(sess.clone(), format!("{} {table}", a.label()), admin_sql::sql(a, fl, d, &o.schema, tb)));
            data.extend(sub(Ico::Plus, "Create", admin_sql::create_on_table(fl).into_iter().map(admin).collect()));
            data.extend(sub(Ico::Sliders, "Maintenance", admin_sql::tools_on_table(fl).into_iter().map(admin).collect()));
        }
        data.push(Mi::Sub(Ico::Export, "Export data", exports(|f| Msg::ExportTable(sess.clone(), table.clone(), f))));
        if !view {
            data.push(item(Ico::Upload, "Import CSV...", Msg::ImportTable(sess.clone(), table.clone())));
        }
        groups(vec![
            vec![
                item(Ico::Table, "Open data", Msg::OpenTable(sess.clone(), table.clone())),
                item(Ico::Index, "Open structure", Msg::OpenStructure(sess.clone(), table.clone())),
            ],
            code,
            data,
            vec![
                item(Ico::Copy, "Copy name", Msg::CopyText(o.name.clone())),
                item(Ico::Copy, "Copy quoted name", Msg::CopyText(admin_sql::quoted(d, &o))),
                self.refresh_item(s),
            ],
            self.change_items(s, &o),
        ])
    }

    /// A column listed under an unfolded table.
    fn tree_column_menu(&self, s: &str, tb: &str, c: &str) -> Vec<Mi> {
        let Some(x) = self.session(s) else { return vec![] };
        let view = x.tables.iter().any(|t| t.name == tb && t.is_view);
        let op = |what: &str, op| Msg::Script(s.to_string(), format!("{what} {c}"), admin_sql::column_sql(op, self.flavor(s), self.dialect(s), tb, c));
        let mut v = vec![vec![item(Ico::Copy, "Copy name", Msg::CopyText(c.to_string()))]];
        if !view {
            v.push(vec![
                item(Ico::Index, "Create index...", op("Index on", ColumnOp::Index)),
                item(Ico::Edit, "Rename...", op("Rename", ColumnOp::Rename)),
                danger(Ico::Trash, "Drop column...", op("Drop", ColumnOp::Drop)),
            ]);
        }
        groups(v)
    }

    fn database_menu(&self, s: &str, o: &DbObject, idx: usize) -> Vec<Mi> {
        // The database a connection is in belongs to its session; any other one gets a session of its own.
        let current = o.detail.contains("current");
        let own = if current { s.to_string() } else { format!("{s} / {}", o.name) };
        let open = self.session(&own).is_some();
        let mut first = vec![];
        if open {
            first = self.work_items(&own);
            if !self.console(s) {
                // Databases and users belong to the server: their Create sits on the connection.
                let kinds = admin_sql::create_on_connection(self.flavor(s)).into_iter().filter(|a| !matches!(a, Admin::Database | Admin::User)).collect();
                first.extend(self.create_menu(&own, "", kinds));
            }
        } else {
            first.push(item(Ico::Plug, "Connect", Msg::OpenObject(s.to_string(), idx)));
        }
        let mut mid = vec![item(Ico::Copy, "Copy name", Msg::CopyText(o.name.clone())), self.refresh_item(if open { &own } else { s })];
        if open && !current {
            mid.push(item(Ico::Unplug, "Disconnect", Msg::Disconnect(own)));
        }
        groups(vec![first, mid, self.change_items(s, o)])
    }

    /// Sequences, routines, indexes, roles, tools... : everything in the tree that is not a table or a database.
    fn object_menu(&self, s: &str, o: &DbObject, idx: usize) -> Vec<Mi> {
        let mut first = vec![];
        if matches!(o.kind.as_str(), "matview" | "foreigntable" | "externaltable" | "dictionary") {
            first.push(item(Ico::Table, "Open data", Msg::OpenTable(s.to_string(), table_name(o))));
        }
        if !o.ddl.is_empty() {
            let label = if runs_on_open(&o.kind) { "Open" } else { "Show definition" };
            first.push(item(Ico::Eye, label, Msg::OpenObject(s.to_string(), idx)));
        }
        if let Some((label, sql)) = admin_sql::rebuild_sql(self.flavor(s), self.dialect(s), o) {
            first.push(item(Ico::Zap, format!("{label}..."), Msg::Script(s.to_string(), format!("{label} {}", o.name), sql)));
        }
        let mut mid = vec![self.refresh_item(s)];
        if !matches!(o.kind.as_str(), "tool" | "keypage") {
            mid.insert(0, item(Ico::Copy, "Copy name", Msg::CopyText(o.name.clone())));
        }
        groups(vec![first, mid, self.change_items(s, o)])
    }

    /// One menu panel. With `main`, hovering a row opens (or closes) the submenu beside it.
    fn menu_panel<'a>(&self, items: Vec<Mi>, main: bool, open: Option<usize>, w: f32) -> El<'a> {
        let mut col = column![].spacing(1);
        for (idx, mi) in items.into_iter().enumerate() {
            match mi {
                Mi::Item(i, label, msg, bad) => {
                    let b = button(row![icon(i, 14.0, if bad { Tone::Danger } else { Tone::Dim }), text(label).size(12.5).wrapping(iced::widget::text::Wrapping::None)].spacing(10).align_y(Center))
                        .on_press(Msg::MenuPick(Box::new(msg)))
                        .padding([4, 10])
                        .width(Fill)
                        .style(th::menu_item(bad));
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
        // A click anywhere outside closes the menu. A right click passes through, so the row under it opens its own
        // menu at once; where nothing takes it, the subscription closes this one.
        mouse_area(iced::widget::Stack::with_children(layers)).on_press(Msg::MenuPick(Box::new(Msg::Noop))).on_middle_press(Msg::MenuPick(Box::new(Msg::Noop))).into()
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
        mouse_area(container(dialog).center(Fill).style(th::scrim)).on_press(Msg::ConfirmNo).on_middle_press(Msg::Noop).into()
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
                    v.push(item(Ico::Right, format!("Go to {}", fk.ref_table), Msg::FollowFk(r, c)));
                }
                let incoming: Vec<Mi> = fks
                    .iter()
                    .enumerate()
                    .filter(|(_, k)| &k.ref_table == table)
                    .take(12)
                    .map(|(i, k)| item(Ico::Table, format!("{} ({})", k.table, k.columns.join(", ")), Msg::FollowRef(r, i)))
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

//! What each right-click menu offers.

use crate::app::{App, Msg};
use crate::backup::BackupMsg;
use crate::connections::{ConnectionsMsg, FolderOpt};
use crate::editor::EditorMsg;
use crate::er::ErMsg;
use crate::icons::Ico;
use crate::menu::{MenuMsg, Mi, Target, danger, exports, groups, item, sub, table_name};
use crate::objects::ObjectsMsg;
use crate::results::ResultsMsg;
use crate::results::edits::EditsMsg;
use crate::results::transfer::TransferMsg;
use crate::sessions::SessionsMsg;
use crate::sidebar::{SidebarMsg, tree};
use crate::tabs::TabsMsg;
use datrix_application::queries::admin_sql::Admin;
use datrix_application::queries::data_tools::{CopyFmt, Op};
use datrix_application::queries::key_commands::KeyAction;
use datrix_application::queries::{admin_sql, key_commands};
use datrix_core::{DbObject, Value};
use iced::widget::text_editor::{Action, Edit};

impl App {
    fn tab_menu(&self, id: u64) -> Vec<Mi> {
        let ids: Vec<u64> = self.tabs.iter().map(|t| t.id).collect();
        let Some(pos) = ids.iter().position(|i| *i == id) else { return vec![] };
        let close = |i, label: &str, ids: Vec<u64>| (!ids.is_empty()).then(|| item(i, label, Msg::Tabs(TabsMsg::CloseTabs(ids))));
        let others = ids.iter().copied().filter(|i| *i != id).collect();
        let query = self.tabs[pos].table.is_none() && !self.tabs[pos].editor.text().trim().is_empty();
        let open = self.sessions.iter().filter(|_| query).map(|s| item(Ico::Database, s.name.clone(), Msg::Tabs(TabsMsg::CopyTab(id, s.name.clone())))).collect();
        groups(vec![
            sub(Ico::Copy, "Copy to a new tab on", open).into_iter().collect(),
            vec![item(Ico::Close, "Close", Msg::Tabs(TabsMsg::CloseTab(id)))],
            [close(Ico::Close, "Close others", others), close(Ico::Left, "Close all to the left", ids[..pos].to_vec()), close(Ico::Right, "Close all to the right", ids[pos + 1..].to_vec())].into_iter().flatten().collect(),
            vec![item(Ico::Close, "Close all", Msg::Tabs(TabsMsg::CloseTabs(ids)))],
        ])
    }

    fn page_menu(&self) -> Vec<Mi> {
        let left: Vec<u64> = self.tabs.iter().filter(|_| !self.home).map(|t| t.id).collect();
        groups(vec![
            vec![item(Ico::Close, "Close", Msg::Tabs(TabsMsg::CloseActive))], // the page goes first
            if left.is_empty() { vec![] } else { vec![item(Ico::Left, "Close all to the left", Msg::Tabs(TabsMsg::CloseTabs(left)))] },
        ])
    }

    fn editor_menu(&self) -> Vec<Mi> {
        let t = self.active_tab();
        let mut history = vec![];
        if t.undo.can(false) {
            history.push(item(Ico::Undo, "Undo", Msg::Editor(EditorMsg::Undo)));
        }
        if t.undo.can(true) {
            history.push(item(Ico::Redo, "Redo", Msg::Editor(EditorMsg::Redo)));
        }
        let paste = item(Ico::Paste, "Paste", Msg::Editor(EditorMsg::Paste));
        let clipboard = match t.editor.selection() {
            Some(s) => vec![
                item(Ico::Cut, "Cut", Msg::Editor(EditorMsg::Cut)),
                item(Ico::Copy, "Copy", Msg::CopyText(s)),
                paste,
                item(Ico::Trash, "Delete", Msg::Editor(EditorMsg::Edit(Action::Edit(Edit::Delete)))),
            ],
            None => vec![paste],
        };
        let all = if t.editor.is_empty() { vec![] } else { vec![item(Ico::Check, "Select all", Msg::Editor(EditorMsg::Edit(Action::SelectAll)))] };
        groups(vec![history, clipboard, all])
    }

    pub(super) fn menu_items(&self, t: &Target) -> Vec<Mi> {
        match t {
            Target::Blank => vec![
                item(Ico::Plus, "New connection", Msg::Connections(ConnectionsMsg::NewConn)),
                item(Ico::FolderPlus, "New folder", Msg::Sidebar(SidebarMsg::NewFolder(String::new()))),
                Mi::Sep,
                self.system_item(),
            ],
            Target::Folder(p) => vec![
                item(Ico::Plus, "New connection here", Msg::Connections(ConnectionsMsg::NewConnIn(p.clone()))),
                item(Ico::FolderPlus, "New subfolder", Msg::Sidebar(SidebarMsg::NewFolder(p.clone()))),
                Mi::Sep,
                item(Ico::Edit, "Rename", Msg::Sidebar(SidebarMsg::RenameFolder(p.clone()))),
                Mi::Sep,
                danger(
                    Ico::Trash,
                    "Delete folder",
                    Msg::Menu(MenuMsg::Ask(format!("Delete the folder '{p}'? Its connections and subfolders move up one level."), "Delete folder", Box::new(Msg::Sidebar(SidebarMsg::DeleteFolder(p.clone()))))),
                ),
            ],
            Target::Conn(n) => self.connection_menu(n),
            Target::Tab(id) => self.tab_menu(*id),
            Target::Page => self.page_menu(),
            Target::Editor => self.editor_menu(),
            Target::Export => {
                let mut v = exports(|v| Msg::Transfer(TransferMsg::Export(v)));
                if let Some(t) = Some(self.active_tab()).filter(|t| t.table.is_some()) {
                    v.push(Mi::Sep);
                    let all = if t.browse.filter.trim().is_empty() { "Every row of the table" } else { "Every row the filter finds" };
                    v.push(Mi::Sub(Ico::Database, all, exports(|v| Msg::Transfer(TransferMsg::ExportAll(v)))));
                }
                v
            }
            Target::Cell(r, c) => self.cell_menu(*r, *c),
            Target::Column(c) => self.column_header_menu(c),
            Target::Key(s, key) => self.key_menu(s, key),
            Target::KeyGroup(s, prefix, n) => {
                let mut v = vec![item(Ico::Plus, "New key here", Msg::Objects(ObjectsMsg::Script(s.clone(), "New key".into(), key_commands::new_key(prefix))))];
                v.push(item(Ico::Refresh, "Refresh keys", Msg::Sessions(SessionsMsg::RefreshConn(s.clone()))));
                if prefix.is_empty() {
                    v.extend(self.flush_item(s).into_iter().flat_map(|i| [Mi::Sep, i]));
                } else {
                    v.push(Mi::Sep);
                    v.push(Mi::Info(format!("{n} listed keys")));
                    v.push(danger(Ico::Trash, "Delete all keys in this folder...", Msg::Objects(ObjectsMsg::CountKeys(s.clone(), prefix.clone()))));
                }
                v
            }
            Target::Table(s, tb) => self.table_menu(s, tb),
            Target::TreeColumn(s, tb, c) => self.tree_column_menu(s, tb, c),
            Target::Schema(s, name) => {
                let o = DbObject::new("schema", "", name, "", "");
                groups(vec![
                    self.work_items(s).into_iter().take(1).chain(self.create_menu(s, name, admin_sql::create_in_schema(self.flavor(s)))).collect(),
                    vec![item(Ico::Copy, "Copy name", Msg::CopyText(name.clone())), self.refresh_item(s)].into_iter().chain(self.schema_backup_items(s, name)).collect(),
                    self.change_items(s, &o),
                ])
            }
            Target::Group(s, kind, schema) => self.group_menu(s, *kind, schema),
            // Looked up again by value: a sidebar refresh under an open menu may have moved or dropped it.
            Target::Object(s, o) => match self.session(s).and_then(|x| x.objects.iter().position(|y| y == o)) {
                Some(idx) if o.kind == "database" => self.database_menu(s, o, idx),
                Some(idx) => self.object_menu(s, o, idx),
                None => vec![self.refresh_item(s)],
            },
        }
    }

    fn connection_menu(&self, n: &str) -> Vec<Mi> {
        let mut v = Vec::new();
        if self.session(n).is_some() {
            v.extend(self.work_items(n));
            if !self.console(n) {
                v.extend(self.create_menu(n, "", admin_sql::create_on_connection(self.flavor(n))));
            }
            v.push(Mi::Sep);
            v.push(self.refresh_item(n));
            v.extend(self.backup_items(n, None));
            if !self.console(n) {
                v.push(self.system_item());
            }
            v.push(Mi::Sep);
            v.push(item(Ico::Unplug, "Disconnect", Msg::Sessions(SessionsMsg::Disconnect(n.to_string()))));
        } else {
            v.push(item(Ico::Plug, "Connect", Msg::Sessions(SessionsMsg::Connect(n.to_string()))));
            v.extend(self.backup_items(n, None));
        }
        if !self.saved.iter().any(|c| c.name == n) {
            return v; // a database of a connection
        }
        v.push(Mi::Sep);
        v.push(item(Ico::Edit, "Edit connection", Msg::Connections(ConnectionsMsg::EditConn(n.to_string()))));
        v.push(item(Ico::Copy, "Duplicate", Msg::Connections(ConnectionsMsg::DuplicateConn(n.to_string()))));
        let here = self.sidebar.layout.folder_of(n);
        let folders = std::iter::once("").chain(self.sidebar.layout.folders.iter().map(String::as_str)).filter(|f| *f != here);
        v.extend(sub(Ico::Folder, "Move to folder", folders.map(|f| item(Ico::Folder, FolderOpt(f.to_string()).to_string(), Msg::Sidebar(SidebarMsg::MoveConn(n.to_string(), f.to_string())))).collect()));
        v.push(Mi::Sep);
        v.push(danger(
            Ico::Trash,
            "Delete connection",
            Msg::Menu(MenuMsg::Ask(format!("Delete the connection '{}'? Its saved password is removed too.", self.conn_title(n)), "Delete connection", Box::new(Msg::Connections(ConnectionsMsg::DeleteConn(n.to_string()))))),
        ));
        v
    }

    /// A column header of the grid.
    fn column_header_menu(&self, c: &str) -> Vec<Mi> {
        let t = self.active_tab();
        let info = t.table.as_ref().zip(t.session.as_deref().and_then(|s| self.session(s))).and_then(|(tb, s)| s.cols.get(tb)).and_then(|v| v.iter().find(|x| x.name == c));
        let mut v = vec![Mi::Info(format!("Column  {c}"))];
        if let Some(i) = info {
            v.push(Mi::Info(format!("Type  {}", i.data_type)));
            v.push(Mi::Info(format!("Key  {}", if i.primary_key { "PK" } else { "-" })));
            v.push(Mi::Info(format!("Nullable  {}", if i.nullable { "yes" } else { "no" })));
        }
        v.push(Mi::Sep);
        v.push(item(Ico::Copy, "Copy name", Msg::CopyText(c.to_string())));
        if t.table.is_some() {
            let cur = t.order.as_ref().filter(|(o, _)| o == c).map(|(_, d)| *d);
            v.push(Mi::Sep);
            v.push(item(Ico::Down, if cur == Some(false) { "Sort ascending (on)" } else { "Sort ascending" }, Msg::Results(ResultsMsg::OrderBy(c.to_string(), Some(false)))));
            v.push(item(Ico::Down, if cur == Some(true) { "Sort descending (on)" } else { "Sort descending" }, Msg::Results(ResultsMsg::OrderBy(c.to_string(), Some(true)))));
            if t.order.is_some() {
                v.push(item(Ico::Close, "Clear sort", Msg::Results(ResultsMsg::OrderBy(c.to_string(), None))));
            }
        }
        v
    }

    /// A Redis / Valkey key.
    fn key_menu(&self, s: &str, key: &str) -> Vec<Mi> {
        let Some((idx, o)) = self.session(s).and_then(|x| x.objects.iter().enumerate().find(|(_, o)| o.kind == "key" && o.name == key)) else { return vec![] };
        let (name, kind) = (o.name.clone(), key_commands::kind_of(&o.detail));
        let k = key_commands::key_arg(&o.ddl).map_or_else(|| datrix_core::redis_quote(name.as_bytes()), str::to_string);
        let cmd = |a: KeyAction| key_commands::command(a, &k, kind);
        let open = |a: KeyAction| Msg::Objects(ObjectsMsg::Script(s.to_string(), format!("{} {}", a.label(kind), key_commands::short_name(&name)), cmd(a)));
        let ttl = key_commands::ttl_of(&o.detail);
        let expires = ttl != key_commands::NO_EXPIRY;
        let mut v = vec![
            Mi::Info(format!("Type  {kind}")),
            Mi::Info(format!("TTL  {ttl}{}", if expires { "" } else { " (never expires)" })),
            Mi::Sep,
            item(Ico::Eye, "Show value", Msg::Objects(ObjectsMsg::OpenObject(s.to_string(), idx))),
            item(Ico::Edit, KeyAction::Add.label(kind), open(KeyAction::Add)),
            Mi::Sep,
            item(Ico::Clock, KeyAction::SetTtl.label(kind), open(KeyAction::SetTtl)),
        ];
        if expires {
            v.push(item(Ico::Clock, KeyAction::RemoveTtl.label(kind), Msg::Objects(ObjectsMsg::KeyRun(s.to_string(), cmd(KeyAction::RemoveTtl)))));
        }
        v.extend([
            item(Ico::Edit, KeyAction::Rename.label(kind), open(KeyAction::Rename)),
            Mi::Sep,
            item(Ico::Copy, "Copy name", Msg::CopyText(name.clone())),
            Mi::Sep,
            danger(
                Ico::Trash,
                KeyAction::Delete.label(kind),
                Msg::Menu(MenuMsg::Ask(format!("Delete the key '{name}'? This cannot be undone."), "Delete key", Box::new(Msg::Objects(ObjectsMsg::KeyRun(s.to_string(), cmd(KeyAction::Delete)))))),
            ),
        ]);
        v
    }

    /// Asks before deleting every key of the database a Redis / Valkey session is in.
    pub(crate) fn flush_msg(&self, s: &str) -> Option<Msg> {
        let db = self.session(s).filter(|_| self.caps(s).keys)?.objects.iter().find(|o| o.kind == "database" && o.detail.contains("current"))?;
        let keys = db.detail.rsplit(" \u{b7} ").next().unwrap_or_default();
        let text = format!("Delete every key in {} of '{}' ({keys} when last listed)? This cannot be undone.", db.name, self.conn_title(&self.saved_of(s)?.name));
        Some(Msg::Menu(MenuMsg::Ask(text, "Flush database", Box::new(Msg::Objects(ObjectsMsg::KeyRun(s.to_string(), key_commands::FLUSH.into()))))))
    }

    pub(super) fn flush_item(&self, s: &str) -> Option<Mi> {
        Some(danger(Ico::Trash, "Flush database...", self.flush_msg(s)?))
    }

    /// A heading of the tree (Tables, Views, Roles...).
    fn group_menu(&self, s: &str, kind: tree::Kind, schema: &str) -> Vec<Mi> {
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

    /// Redis, Elasticsearch, MongoDB: commands instead of SQL, no tables to create, drop or diagram.
    pub(crate) fn console(&self, s: &str) -> bool {
        !self.caps(s).tables
    }

    fn system_item(&self) -> Mi {
        item(Ico::Eye, if self.sidebar.show_system { "Hide system objects" } else { "Show system objects" }, Msg::Sidebar(SidebarMsg::ToggleSystem))
    }

    pub(super) fn refresh_item(&self, s: &str) -> Mi {
        item(Ico::Refresh, "Refresh", Msg::Sessions(SessionsMsg::RefreshConn(s.to_string())))
    }

    /// What a connection or an open database starts with: an editor and its diagram.
    /// Backup and restore of `db`, or of the database session `s` is in.
    pub(super) fn backup_items(&self, s: &str, db: Option<&str>) -> Vec<Mi> {
        const LABELS: [(Ico, &str); 2] = [(Ico::Export, "Back up database..."), (Ico::Upload, "Restore database...")];
        let Some(cfg) = self.saved_of(s).filter(|c| !datrix_backup::by_schema(c)) else { return vec![] };
        if let Err(why) = datrix_backup::engine_of(cfg) {
            return why.map_or(vec![], |why| LABELS.map(|(i, l)| Mi::Off(i, l, why)).into());
        }
        let own = s.strip_prefix(&format!("{} / ", cfg.name));
        let Some(db) = db.or(own).map(String::from).or_else(|| datrix_backup::default_database(cfg)) else { return vec![] };
        let [(i, back_up), (j, restore)] = LABELS;
        vec![item(i, back_up, Msg::Backup(BackupMsg::Backup(cfg.name.clone(), db.clone()))), item(j, restore, Msg::Backup(BackupMsg::Restore(cfg.name.clone(), db)))]
    }

    /// Backup and restore of a schema, for products where that is what an application owns.
    fn schema_backup_items(&self, s: &str, schema: &str) -> Vec<Mi> {
        const LABELS: [(Ico, &str); 2] = [(Ico::Export, "Back up schema..."), (Ico::Upload, "Restore schema...")];
        let system = self.session(s).is_some_and(|x| tree::flagged(&x.objects).contains(&schema.to_ascii_lowercase())) || tree::is_system_schema(schema);
        let Some(cfg) = self.saved_of(s).filter(|c| datrix_backup::by_schema(c) && !system) else { return vec![] };
        if let Err(why) = datrix_backup::engine_of(cfg) {
            return why.map_or(vec![], |why| LABELS.map(|(i, l)| Mi::Off(i, l, why)).into());
        }
        let [(i, back_up), (j, restore)] = LABELS;
        vec![item(i, back_up, Msg::Backup(BackupMsg::Backup(cfg.name.clone(), schema.into()))), item(j, restore, Msg::Backup(BackupMsg::Restore(cfg.name.clone(), schema.into())))]
    }

    pub(super) fn work_items(&self, s: &str) -> Vec<Mi> {
        if self.console(s) {
            return vec![item(Ico::Script, "New console", Msg::Objects(ObjectsMsg::NewScript(s.to_string())))];
        }
        vec![item(Ico::Script, "New SQL script", Msg::Objects(ObjectsMsg::NewScript(s.to_string()))), item(Ico::Er, "ER diagram", Msg::Er(ErMsg::Show(s.to_string())))]
    }

    fn create_item(&self, s: &str, schema: &str, a: Admin, label: String) -> Mi {
        let sql = admin_sql::sql(a, self.flavor(s), self.dialect(s), schema, None);
        item(Ico::Plus, label, Msg::Objects(ObjectsMsg::Script(s.to_string(), format!("Create {}", a.label().to_lowercase()), sql)))
    }

    pub(super) fn create_menu(&self, s: &str, schema: &str, kinds: Vec<Admin>) -> Option<Mi> {
        sub(Ico::Plus, "Create", kinds.into_iter().map(|a| self.create_item(s, schema, a, a.label().into())).collect())
    }

    /// Rename and Drop, for the kinds of object this database can do it to. Both open a script to review.
    /// How many Rename / Truncate / Drop items `o` gets.
    #[cfg(test)]
    pub(crate) fn change_count(&self, s: &str, o: &DbObject) -> usize {
        self.change_items(s, o).len()
    }

    pub(super) fn change_items(&self, s: &str, o: &DbObject) -> Vec<Mi> {
        // Rename, truncate and drop are SQL.
        if self.console(s) {
            return vec![];
        }
        let (fl, d) = (self.flavor(s), self.dialect(s));
        let script = |what: &str, sql: String| Msg::Objects(ObjectsMsg::Script(s.to_string(), format!("{what} {}", o.name), sql));
        let mut v = vec![];
        if let Some(sql) = admin_sql::rename_sql(fl, d, o) {
            v.push(item(Ico::Edit, "Rename...", script("Rename", sql)));
        }
        if o.kind == "table" {
            v.push(danger(Ico::Trash, "Truncate...", script("Truncate", admin_sql::sql(Admin::Truncate, fl, d, "", Some(&table_name(o, d))))));
        }
        if let Some((what, sql)) = admin_sql::drop_sql(fl, d, o) {
            v.push(danger(Ico::Trash, format!("Drop {}...", what.to_lowercase()), script("Drop", sql)));
        }
        v
    }

    /// Right-click menu of a grid cell: copy in many shapes, filter by the value, follow foreign keys, edit.
    fn cell_menu(&self, r: usize, c: usize) -> Vec<Mi> {
        let t = self.active_tab();
        let Some(Ok(rs)) = &t.result else { return vec![] };
        let val = rs.rows.get(r).and_then(|row| row.get(c)).cloned().unwrap_or(Value::Null);
        let multi = t.span().is_some_and(|(r0, c0, r1, c1)| (r0, c0) != (r1, c1));
        let mut v = vec![
            item(Ico::Copy, if multi { "Copy selection" } else { "Copy value" }, Msg::Results(ResultsMsg::CopySel(CopyFmt::Tsv, false))),
            Mi::Sub(Ico::Copy, "Copy as", CopyFmt::ALL.into_iter().map(|f| item(Ico::Copy, f.label(), Msg::Results(ResultsMsg::CopySel(f, true)))).collect()),
        ];
        if let (Some(table), Some(sess)) = (&t.table, &t.session) {
            v.push(Mi::Sep);
            v.push(Mi::Sub(Ico::Sliders, "Filter by this value", Op::for_value(&val).into_iter().map(|op| item(Ico::Script, op.label(), Msg::Results(ResultsMsg::FilterBy(r, c, op)))).collect()));
            v.push(item(Ico::Edit, "Edit cell", Msg::Edits(EditsMsg::StartEdit)));
            v.push(item(Ico::Trash, "Set NULL", Msg::Edits(EditsMsg::NullSel)));
            let col = rs.columns.get(c).cloned().unwrap_or_default();
            if let Some(fks) = self.session(sess).and_then(|s| s.fks.as_ref()) {
                if let Some(fk) = fks.iter().find(|k| &k.table == table && k.columns.contains(&col)) {
                    v.push(item(Ico::Right, format!("Go to {}", fk.ref_table), Msg::Results(ResultsMsg::FollowFk(r, c))));
                }
                let incoming: Vec<Mi> = fks
                    .iter()
                    .enumerate()
                    .filter(|(_, k)| &k.ref_table == table)
                    .take(12)
                    .map(|(i, k)| item(Ico::Table, format!("{} ({})", k.table, k.columns.join(", ")), Msg::Results(ResultsMsg::FollowRef(r, i))))
                    .collect();
                if !incoming.is_empty() {
                    v.push(Mi::Sub(Ico::Table, "Rows referencing this row", incoming));
                }
            }
        }
        v.push(Mi::Sep);
        v.push(item(Ico::Eye, "Value panel  F7", Msg::Results(ResultsMsg::TogglePanel)));
        v.push(item(Ico::Layers, "Record view", Msg::Results(ResultsMsg::ToggleRecord)));
        v.push(item(Ico::Hash, "Select all  Ctrl+A", Msg::Results(ResultsMsg::SelectAll)));
        if t.table.is_some() && !multi {
            v.push(Mi::Sep);
            v.push(item(Ico::AddRow, "Duplicate row", Msg::Edits(EditsMsg::DuplicateRow)));
            v.push(danger(Ico::Trash, "Delete row", Msg::Edits(EditsMsg::DeleteRow)));
        } else if t.table.is_some() {
            v.push(Mi::Sep);
            v.push(danger(Ico::Trash, "Delete selected rows", Msg::Edits(EditsMsg::DeleteRow)));
        } else if let Some((_, Some(_))) = self.doc_source(t) {
            v.push(Mi::Sep);
            if !multi {
                v.push(item(Ico::Edit, "Edit document  Enter", Msg::Edits(EditsMsg::EditDocument)));
            }
            v.push(item(Ico::AddRow, "New document", Msg::Edits(EditsMsg::NewDocument)));
            v.push(danger(Ico::Trash, if multi { "Delete selected documents" } else { "Delete document" }, Msg::Edits(EditsMsg::DeleteRow)));
        }
        v
    }
}

//! Right-click menus of tables, columns, databases and other schema objects.

use crate::app::{App, Msg};
use crate::icons::Ico;
use crate::menu::{Mi, danger, exports, groups, item, sub, table_name};
use crate::objects::{ObjectsMsg, runs_on_open};
use crate::results::ResultsMsg;
use crate::results::transfer::TransferMsg;
use crate::sessions::SessionsMsg;
use datrix_application::queries::admin_sql::{Admin, ColumnOp};
use datrix_application::queries::admin_sql;
use datrix_application::queries::generate_sql::Kind;
use datrix_core::{DbObject, TableRef};

impl App {
    pub(super) fn table_menu(&self, s: &str, tb: &TableRef) -> Vec<Mi> {
        let (fl, d) = (self.flavor(s), self.dialect(s));
        let view = self.session(s).is_some_and(|x| x.tables.iter().any(|t| t.name == *tb && t.is_view));
        let (sess, table) = (s.to_string(), tb.clone());
        let o = admin_sql::relation(tb, view);
        let gen_item = |label: &str, k| item(Ico::Script, label, Msg::Objects(ObjectsMsg::GenSql(sess.clone(), table.clone(), k)));
        let mut sql = vec![gen_item("SELECT rows", Kind::Select), gen_item("SELECT columns", Kind::SelectColumns), gen_item("SELECT COUNT(*)", Kind::Count)];
        if !view {
            sql.extend([gen_item("INSERT", Kind::Insert), gen_item("UPDATE", Kind::Update), gen_item("DELETE", Kind::Delete), gen_item("UPSERT", Kind::Upsert)]);
        }
        let mut code = vec![Mi::Sub(Ico::Script, "Generate SQL", sql)];
        // A view whose text the database does not give out has nothing to show; a table is rebuilt from its columns.
        if !view || admin_sql::source_query(fl, d, &o).is_some() {
            code.push(item(Ico::Info, "Show DDL", Msg::Objects(ObjectsMsg::ShowDdl(sess.clone(), table.clone(), view))));
        }
        let mut data = vec![];
        if !view {
            let admin = |a: Admin| item(Ico::Script, a.label(), Msg::Objects(ObjectsMsg::Script(sess.clone(), format!("{} {table}", a.label()), admin_sql::sql(a, fl, d, &o.schema, Some(tb)))));
            data.extend(sub(Ico::Plus, "Create", admin_sql::create_on_table(fl).into_iter().map(admin).collect()));
            data.extend(sub(Ico::Sliders, "Maintenance", admin_sql::tools_on_table(fl).into_iter().map(admin).collect()));
        }
        data.push(Mi::Sub(Ico::Export, "Export data", exports(|f| Msg::Transfer(TransferMsg::ExportTable(sess.clone(), table.clone(), f)))));
        if !view {
            data.push(item(Ico::Upload, "Import CSV...", Msg::Transfer(TransferMsg::ImportTable(sess.clone(), table.clone()))));
        }
        groups(vec![
            vec![
                item(Ico::Table, "Open data", Msg::Results(ResultsMsg::OpenTable(sess.clone(), table.clone()))),
                item(Ico::Index, "Open structure", Msg::Results(ResultsMsg::OpenStructure(sess.clone(), table.clone()))),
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
    pub(super) fn tree_column_menu(&self, s: &str, tb: &TableRef, c: &str) -> Vec<Mi> {
        let Some(x) = self.session(s) else { return vec![] };
        let view = x.tables.iter().any(|t| t.name == *tb && t.is_view);
        let op = |what: &str, op| Msg::Objects(ObjectsMsg::Script(s.to_string(), format!("{what} {c}"), admin_sql::column_sql(op, self.flavor(s), self.dialect(s), tb, c)));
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

    pub(super) fn database_menu(&self, s: &str, o: &DbObject, idx: usize) -> Vec<Mi> {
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
            first.push(item(Ico::Plug, "Connect", Msg::Objects(ObjectsMsg::OpenObject(s.to_string(), idx))));
        }
        let mut mid = vec![item(Ico::Copy, "Copy name", Msg::CopyText(o.name.clone())), self.refresh_item(if open { &own } else { s })];
        mid.extend(self.backup_items(s, Some(&o.name)));
        if open && !current {
            mid.push(item(Ico::Unplug, "Disconnect", Msg::Sessions(SessionsMsg::Disconnect(own.clone()))));
        }
        let flush = self.flush_item(&own).into_iter().collect();
        groups(vec![first, mid, flush, self.change_items(s, o)])
    }

    /// Sequences, routines, indexes, roles, tools... : everything in the tree that is not a table or a database.
    pub(super) fn object_menu(&self, s: &str, o: &DbObject, idx: usize) -> Vec<Mi> {
        let mut first = vec![];
        if matches!(o.kind.as_str(), "matview" | "foreigntable" | "externaltable" | "dictionary") {
            first.push(item(Ico::Table, "Open data", Msg::Results(ResultsMsg::OpenTable(s.to_string(), table_name(o, self.dialect(s))))));
        }
        if !o.ddl.is_empty() {
            let label = if runs_on_open(&o.kind) { "Open" } else { "Show definition" };
            first.push(item(Ico::Eye, label, Msg::Objects(ObjectsMsg::OpenObject(s.to_string(), idx))));
        }
        if let Some((label, sql)) = admin_sql::rebuild_sql(self.flavor(s), self.dialect(s), o) {
            first.push(item(Ico::Zap, format!("{label}..."), Msg::Objects(ObjectsMsg::Script(s.to_string(), format!("{label} {}", o.name), sql))));
        }
        let mut mid = vec![self.refresh_item(s)];
        if !matches!(o.kind.as_str(), "tool" | "keypage") {
            mid.insert(0, item(Ico::Copy, "Copy name", Msg::CopyText(o.name.clone())));
        }
        groups(vec![first, mid, self.change_items(s, o)])
    }
}

//! The schema browser: turns a connection's tables and other objects into the rows the sidebar
//! shows (Databases, Schemas > tables / views / sequences / functions..., Administer). Pure data
//! in, rows out, so the layout is testable without a window.

use datrix_application::queries::key_commands::without_id;
use datrix_core::{Capabilities, DbObject, QueryLanguage, TableInfo, TableRef};
use std::collections::BTreeSet;

/// What a group holds; picks its label and icon.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Database,
    Schema,
    Table,
    View,
    Matview,
    Sequence,
    Synonym,
    DataType,
    ForeignTable,
    ExternalTable,
    Aggregate,
    Package,
    Dictionary,
    DbTrigger,
    Login,
    Security,
    Function,
    Procedure,
    Index,
    Trigger,
    Event,
    Role,
    User,
    Extension,
    EventTrigger,
    Publication,
    Subscription,
    Storage,
    Job,
    /// Redis / Valkey keys.
    Key,
    /// Elasticsearch / OpenSearch indices and data streams.
    DocIndex,
    /// MongoDB collections and views.
    Collection,
    /// Connection-level "Administer" heading (sessions, locks, jobs).
    Admin,
    /// Connection-level "System Info" heading, and the groups inside it.
    SysInfo,
    Sys,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Database => "Databases",
            Kind::Schema => "Schemas",
            Kind::Table => "Tables",
            Kind::View => "Views",
            Kind::Matview => "Materialized views",
            Kind::Sequence => "Sequences",
            Kind::Synonym => "Synonyms",
            Kind::DataType => "Data types",
            Kind::ForeignTable => "Foreign Tables",
            Kind::ExternalTable => "External Tables",
            Kind::Aggregate => "Aggregate functions",
            Kind::Package => "Packages",
            Kind::Dictionary => "Dictionaries",
            Kind::DbTrigger => "Database triggers",
            Kind::Login => "Logins",
            Kind::Security => "Security",
            Kind::Function => "Functions",
            Kind::Procedure => "Procedures",
            Kind::Index => "Indexes",
            Kind::Trigger => "Triggers",
            Kind::Event => "Events",
            Kind::Role => "Roles",
            Kind::User => "Users",
            Kind::Extension => "Extensions",
            Kind::EventTrigger => "Event Triggers",
            Kind::Publication => "Publications",
            Kind::Subscription => "Subscriptions",
            Kind::Storage => "Storage",
            Kind::Job => "Jobs",
            Kind::Key => "Keys",
            Kind::DocIndex => "Indices",
            Kind::Collection => "Collections",
            Kind::Admin => "Administer",
            Kind::SysInfo => "System Info",
            Kind::Sys => "",
        }
    }

    fn of_object(o: &DbObject) -> Option<Kind> {
        Some(match o.kind.as_str() {
            "database" => Kind::Database,
            "schema" => Kind::Schema,
            "matview" => Kind::Matview,
            "sequence" => Kind::Sequence,
            "synonym" => Kind::Synonym,
            "datatype" => Kind::DataType,
            "foreigntable" => Kind::ForeignTable,
            "externaltable" => Kind::ExternalTable,
            "aggregate" => Kind::Aggregate,
            "package" => Kind::Package,
            "dictionary" => Kind::Dictionary,
            "dbtrigger" => Kind::DbTrigger,
            "login" => Kind::Login,
            "function" => Kind::Function,
            "procedure" => Kind::Procedure,
            "index" => Kind::Index,
            "trigger" => Kind::Trigger,
            "event" => Kind::Event,
            "role" => Kind::Role,
            "user" => Kind::User,
            "extension" => Kind::Extension,
            "eventtrigger" => Kind::EventTrigger,
            "publication" => Kind::Publication,
            "subscription" => Kind::Subscription,
            "tablespace" => Kind::Storage,
            "job" => Kind::Job,
            "key" => Kind::Key,
            "docindex" => Kind::DocIndex,
            "collection" => Kind::Collection,
            "sys" => Kind::Sys,
            _ => return None,
        })
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Row {
    /// A foldable heading. `key` identifies it in the session's open set.
    Group { key: String, kind: Kind, label: String, count: usize, depth: u8, open: bool },
    /// Index into the session's tables.
    Table { idx: usize, depth: u8 },
    /// Index into the session's objects.
    Item { idx: usize, depth: u8 },
    /// A Redis / Valkey key (index into the objects), shown by its name inside its `:` folder.
    Key { idx: usize, depth: u8, label: String },
}

/// Key folder prefix (`user:session:`) of a group key made by [`key_rows`]; `Some("")` for the Keys heading.
pub fn key_prefix(group_key: &str) -> Option<&str> {
    if group_key == "k:Key" {
        return Some("");
    }
    group_key.strip_prefix("kp:")
}

/// Schema a group key made by [`rows`] sits in (`s:audit/table` -> `audit`); empty outside schemas.
pub fn group_schema(group_key: &str) -> &str {
    group_key.strip_prefix("s:").and_then(|k| k.rsplit_once('/')).map_or("", |(s, _)| s)
}

/// Keys as folders split on `:`, like other Redis tools: keys sharing `prefix:` sit in a folder named by that
/// segment, recursively; a segment holding a single key stays a plain key. Folders first, then keys.
fn key_rows(out: &mut Vec<Row>, objects: &[DbObject], idxs: Vec<usize>, prefix: &str, depth: u8, group: GroupFn) {
    let mut folders: std::collections::BTreeMap<&str, Vec<usize>> = Default::default();
    let mut leaves = vec![];
    for i in idxs {
        let rest = &objects[i].name[prefix.len()..];
        match rest.find(':') {
            Some(p) => folders.entry(&rest[..=p]).or_default().push(i),
            None => leaves.push(i),
        }
    }
    for (seg, v) in folders {
        if v.len() == 1 {
            leaves.push(v[0]);
            continue;
        }
        let p = format!("{prefix}{seg}");
        let open = group(out, format!("kp:{p}"), Kind::Key, v.len(), depth);
        if let Some(Row::Group { label, .. }) = out.last_mut() {
            let name = seg.trim_end_matches(':');
            *label = if name.is_empty() { seg.to_string() } else { name.to_string() };
        }
        if open {
            key_rows(out, objects, v, &p, depth + 1, group);
        }
    }
    let plain: BTreeSet<&str> = leaves.iter().map(|&i| &objects[i].name[prefix.len()..]).collect();
    leaves.sort_by(|a, b| objects[*a].name.cmp(&objects[*b].name));
    out.extend(leaves.into_iter().map(|idx| {
        // A key named exactly like its folder (`user:` beside `user:1`) keeps its whole name instead of an empty one.
        let rest = &objects[idx].name[prefix.len()..];
        // An id behind the name tells nothing apart here: keys that differ only in it have a folder. One may be named like the rest.
        let short = without_id(rest);
        let label = if short == rest || plain.contains(short) { rest } else { short };
        Row::Key { idx, depth, label: if rest.is_empty() { objects[idx].name.clone() } else { label.to_string() } }
    }));
}

/// Schema a table name belongs to (`public` when unprefixed).
fn schema_of(t: &TableRef) -> &str {
    t.schema.as_deref().unwrap_or("public")
}

/// Kinds listed inside a schema, in display order.
const IN_SCHEMA: [Kind; 13] = [Kind::ForeignTable, Kind::ExternalTable, Kind::Dictionary, Kind::Matview, Kind::Sequence, Kind::Synonym, Kind::DataType, Kind::Package, Kind::Aggregate, Kind::Function, Kind::Procedure, Kind::Index, Kind::Trigger];
/// Kinds listed at the top of a schema-less database, after tables and views.
const PLAIN: [Kind; 16] = [Kind::Key, Kind::DocIndex, Kind::Collection, Kind::ForeignTable, Kind::ExternalTable, Kind::Dictionary, Kind::Matview, Kind::Sequence, Kind::Synonym, Kind::DataType, Kind::Package, Kind::Aggregate, Kind::Function, Kind::Procedure, Kind::Index, Kind::Trigger];
/// Groups of a database that sit beside its schemas, in display order.
const DB_LEVEL: [Kind; 9] = [Kind::DbTrigger, Kind::Event, Kind::EventTrigger, Kind::Publication, Kind::Subscription, Kind::Extension, Kind::Storage, Kind::Role, Kind::User];

pub fn has_tree(objects: &[DbObject]) -> bool {
    objects.iter().any(|o| !matches!(o.kind.as_str(), "tablesize" | "product"))
}

/// Schemas that belong to the server rather than the user (SQL Server, PostgreSQL, MySQL, Oracle, Db2, ClickHouse).
pub fn is_system_schema(s: &str) -> bool {
    // Exact names only: a prefix rule would hide the user's own `db_app` or `system_logs`.
    const SYSTEM: [&str; 48] = [
        "information_schema", "mysql", "performance_schema", "guest", "nullid", "sqlj", "xdb", "ctxsys", "mdsys", "ordsys", "ordplugins", "olapsys", "wmsys", "exfsys",
        "appqossys", "audsys", "outln", "dbsnmp", "lbacsys", "dvsys", "ojvmsys", "gsmadmin_internal", "anonymous", "oracle_ocm",
        // SQL Server, Oracle, Db2
        "sys", "system", "sysman", "sysbackup", "sysdg", "syskm", "sysrac", "sysibm", "syscat", "sysstat", "systools", "sysfun", "sysproc", "sysibmadm", "sysibminternal", "sysibmts",
        // SQL Server's fixed database roles
        "db_owner", "db_accessadmin", "db_securityadmin", "db_ddladmin", "db_backupoperator", "db_datareader", "db_datawriter", "db_denydatareader",
    ];
    let l = s.to_ascii_lowercase();
    SYSTEM.contains(&l.as_str()) || l == "db_denydatawriter" || l == "syspublic" || l.starts_with("pg_")
}

/// Databases the server keeps for itself (SQL Server master/model/msdb/tempdb, MySQL mysql/sys...).
fn is_system_db(name: &str) -> bool {
    matches!(name.to_ascii_lowercase().as_str(), "master" | "model" | "msdb" | "tempdb" | "resource" | "system") || is_system_schema(name)
}

/// Schemas a driver flagged as the server's own (`detail == "system"`, e.g. Oracle's maintained users).
pub type Flagged = std::collections::HashSet<String>;

pub fn flagged(objects: &[DbObject]) -> Flagged {
    objects.iter().filter(|o| o.kind == "schema" && o.detail == "system").map(|o| o.name.to_ascii_lowercase()).collect()
}

fn sys_schema(s: &str, f: &Flagged) -> bool {
    is_system_schema(s) || f.contains(&s.to_ascii_lowercase())
}

/// A table or view that belongs to the server: in a system schema, or SQLite's `sqlite_*` bookkeeping tables.
fn is_system_table(t: &TableRef, f: &Flagged) -> bool {
    match &t.schema {
        Some(s) => sys_schema(s, f),
        None => t.name.starts_with("sqlite_"),
    }
}

/// How many tables the sidebar shows with the "system objects" switch in this position.
pub fn visible_tables(tables: &[TableInfo], objects: &[DbObject], system: bool) -> usize {
    let f = flagged(objects);
    tables.iter().filter(|t| system || !is_system_table(&t.name, &f)).count()
}

/// A Redis / Valkey database: it has keys, or says that it has none (`current · 0 keys`).
fn key_store(objects: &[DbObject]) -> bool {
    let counts_keys = |d: &str| d.contains("current") && (d.ends_with(" keys") || d.ends_with(" key"));
    objects.iter().any(|o| matches!(o.kind.as_str(), "key" | "keypage") || (o.kind == "database" && counts_keys(&o.detail)))
}

/// What a connection holds, for its sidebar count and the "Connected" line: its tables, or for a key-value store
/// (keys, no tables) the keys of the current database (the driver's `current · N keys`, else the listed keys).
/// `caps` names what an empty console holds.
pub fn summary(tables: &[TableInfo], objects: &[DbObject], system: bool, caps: Capabilities) -> (usize, &'static str) {
    if tables.is_empty() && key_store(objects) {
        let n = objects
            .iter()
            .find(|o| o.kind == "database" && o.detail.contains("current"))
            .and_then(|o| o.detail.split(" key").next()?.rsplit(' ').next()?.parse().ok())
            .unwrap_or_else(|| objects.iter().filter(|o| o.kind == "key").count());
        return (n, "keys");
    }
    if tables.is_empty() && objects.iter().any(|o| o.kind == "docindex") {
        return (objects.iter().filter(|o| o.kind == "docindex").count(), "indices");
    }
    if tables.is_empty() && objects.iter().any(|o| o.kind == "collection") {
        return (objects.iter().filter(|o| o.kind == "collection").count(), "collections");
    }
    if !caps.tables {
        return (0, match caps.query_language {
            QueryLanguage::Rest => "indices",
            QueryLanguage::MongoJson => "collections",
            _ => "keys",
        });
    }
    (visible_tables(tables, objects, system), "tables")
}

/// The user's own tables and views: what autocomplete, the ER diagram and sidebar search work on.
/// The drivers list system tables too (for the sidebar's switch); those are left out here.
pub fn user_tables<'a>(tables: &'a [TableInfo], objects: &[DbObject]) -> impl Iterator<Item = &'a TableInfo> {
    let f = flagged(objects);
    tables.iter().filter(move |t| !is_system_table(&t.name, &f))
}

fn hidden(o: &DbObject, f: &Flagged) -> bool {
    match o.kind.as_str() {
        "database" => is_system_db(&o.name) && !o.detail.contains("current"),
        "schema" => sys_schema(&o.name, f),
        _ => !o.schema.is_empty() && sys_schema(&o.schema, f),
    }
}

/// Groups that start unfolded: the table lists, so a fresh connection shows its tables at once.
pub fn default_open(tables: &[TableInfo], objects: &[DbObject]) -> BTreeSet<String> {
    let mut open = BTreeSet::new();
    open.insert("table".to_string());
    // Databases (and each database inside it), Administer and System Info all start folded.
    // Schemas start folded, but a schema you open shows its tables right away.
    for s in schemas(tables, objects, true) {
        open.insert(format!("s:{s}/table"));
    }
    // A key-value store holds nothing but keys.
    if key_store(objects) {
        open.extend(["database".into(), "k:Key".into()]);
        open.extend(objects.iter().filter(|o| o.kind == "database" && o.detail.contains("current")).map(|o| format!("d:{}", o.name)));
    }
    open
}

fn schemas(tables: &[TableInfo], objects: &[DbObject], system: bool) -> Vec<String> {
    let f = flagged(objects);
    let mut v: Vec<String> = objects.iter().filter(|o| o.kind == "schema" && (system || !hidden(o, &f))).map(|o| o.name.clone()).collect();
    if !v.is_empty() {
        for t in tables {
            let s = schema_of(&t.name);
            if (system || !sys_schema(s, &f)) && !v.iter().any(|x| x == s) {
                v.push(s.to_string());
            }
        }
    }
    v
}

/// Server-wide sections that sit beside Databases, like DBeaver: Administer (tools and jobs)
/// and System Info (catalogs such as encodings and collations).
/// Pushes a folder header row; false when it is collapsed.
type GroupFn<'a> = &'a dyn Fn(&mut Vec<Row>, String, Kind, usize, u8) -> bool;

fn conn_level(out: &mut Vec<Row>, objects: &[DbObject], group: GroupFn) {
    let idx = |kind: &str| -> Vec<usize> { objects.iter().enumerate().filter(|(_, o)| o.kind == kind).map(|(i, _)| i).collect() };
    let (tools, jobs) = (idx("tool"), idx("job"));
    if !tools.is_empty() || !jobs.is_empty() {
        let n = tools.len() + usize::from(!jobs.is_empty());
        if group(out, "admin".into(), Kind::Admin, n, 0) {
            if !jobs.is_empty() && group(out, "a:Jobs".into(), Kind::Job, jobs.len(), 1) {
                out.extend(jobs.into_iter().map(|idx| Row::Item { idx, depth: 2 }));
            }
            out.extend(tools.into_iter().map(|idx| Row::Item { idx, depth: 1 }));
        }
    }
    let logins = idx("login");
    if !logins.is_empty() && group(out, "security".into(), Kind::Security, 1, 0) && group(out, "sec:Logins".into(), Kind::Login, logins.len(), 1) {
        out.extend(logins.into_iter().map(|idx| Row::Item { idx, depth: 2 }));
    }
    let sys = idx("sys");
    if !sys.is_empty() {
        // One sub-group per catalog, in the order the driver listed them (the driver's `schema` field names it).
        let mut labels: Vec<&str> = vec![];
        for &i in &sys {
            if !labels.contains(&objects[i].schema.as_str()) {
                labels.push(objects[i].schema.as_str());
            }
        }
        if group(out, "sysinfo".into(), Kind::SysInfo, labels.len(), 0) {
            for l in labels {
                let v: Vec<usize> = sys.iter().copied().filter(|&i| objects[i].schema == l).collect();
                let open = group(out, format!("x:{l}"), Kind::Sys, v.len(), 1);
                if let Some(Row::Group { label, .. }) = out.last_mut() {
                    *label = l.to_string();
                }
                if open {
                    out.extend(v.into_iter().map(|idx| Row::Item { idx, depth: 2 }));
                }
            }
        }
    }
}

fn matches(name: &str, needle: &str) -> bool {
    needle.is_empty() || name.to_lowercase().contains(needle)
}

/// Kinds the sidebar filter does not search: places, not things in them.
fn is_place(k: Kind) -> bool {
    matches!(k, Kind::Database | Kind::Schema)
}

/// How many tables and other objects of the tree the sidebar filter finds. `needle` is in lower case.
pub fn hits(tables: &[TableInfo], objects: &[DbObject], system: bool, needle: &str) -> usize {
    let f = flagged(objects);
    let listed = |k: Kind| PLAIN.contains(&k) || DB_LEVEL.contains(&k);
    tables.iter().filter(|t| (system || !is_system_table(&t.name, &f)) && matches(&t.name.to_string(), needle)).count()
        + objects.iter().filter(|o| Kind::of_object(o).is_some_and(listed) && (system || !hidden(o, &f)) && matches(&o.name, needle)).count()
}

/// With a `needle` (lower case; empty: no filter) only what matches it is listed, unfolded, without the server-wide sections.
///
/// `with_dbs` includes the Databases list; a database opened from it shows the rest of its tree
/// under its own row, so that tree is built without the list. `has_tables`: the driver has tables at all.
pub fn rows(tables: &[TableInfo], objects: &[DbObject], open: &BTreeSet<String>, with_dbs: bool, system: bool, needle: &str, has_tables: bool) -> Vec<Row> {
    let mut out = vec![];
    let f = flagged(objects);
    let vis = |i: usize| (system || !is_system_table(&tables[i].name, &f)) && matches(&tables[i].name.to_string(), needle);
    if !has_tree(objects) {
        out.extend((0..tables.len()).filter(|&i| vis(i)).map(|idx| Row::Table { idx, depth: 0 }));
        return out;
    }
    let group = |out: &mut Vec<Row>, key: String, kind: Kind, count: usize, depth: u8| -> bool {
        if count == 0 && !needle.is_empty() {
            return false;
        }
        let is_open = !needle.is_empty() || open.contains(&key);
        out.push(Row::Group { key, kind, label: kind.label().to_string(), count, depth, open: is_open });
        is_open
    };
    let of_kind = |k: Kind, schema: Option<&str>| -> Vec<usize> {
        objects.iter().enumerate().filter(|(_, o)| Kind::of_object(o) == Some(k) && schema.is_none_or(|s| o.schema == s) && (system || !hidden(o, &f)) && (is_place(k) || matches(&o.name, needle))).map(|(i, _)| i).collect()
    };
    let items = |out: &mut Vec<Row>, v: Vec<usize>, depth: u8| out.extend(v.into_iter().map(|idx| Row::Item { idx, depth }));

    let dbs = of_kind(Kind::Database, None);
    if with_dbs && !dbs.is_empty() && group(&mut out, "database".into(), Kind::Database, dbs.len(), 0) {
        items(&mut out, dbs.clone(), 1);
    }

    // The rest of the tree lives under the database you are in (see `session_rows`).
    if with_dbs && dbs.iter().any(|&i| objects[i].detail.contains("current")) {
        if needle.is_empty() {
            conn_level(&mut out, objects, &group);
        }
        return out;
    }

    let mut schema_list = schemas(tables, objects, system);
    let plain = schema_list.is_empty();
    if !needle.is_empty() {
        let other = |o: &DbObject, s: &str| o.schema == s && Kind::of_object(o).is_some_and(|k| IN_SCHEMA.contains(&k)) && matches(&o.name, needle);
        schema_list.retain(|s| tables.iter().any(|t| schema_of(&t.name) == s && matches(&t.name.to_string(), needle)) || objects.iter().any(|o| other(o, s)));
    }
    if plain {
        // No schemas (MySQL, SQLite): tables and views, then the rest, straight under the connection.
        let tabs: Vec<usize> = (0..tables.len()).filter(|&i| !tables[i].is_view && vis(i)).collect();
        // A key-value store, search server or document database (keys, indices or collections, no tables) gets no
        // empty Tables folder, even while it holds nothing.
        let kv = tabs.is_empty() && (!has_tables || key_store(objects) || objects.iter().any(|o| matches!(o.kind.as_str(), "docindex" | "collection")));
        if !kv && group(&mut out, "table".into(), Kind::Table, tabs.len(), 0) {
            out.extend(tabs.into_iter().map(|idx| Row::Table { idx, depth: 1 }));
        }
        let views: Vec<usize> = (0..tables.len()).filter(|&i| tables[i].is_view && vis(i)).collect();
        if !views.is_empty() && group(&mut out, "view".into(), Kind::View, views.len(), 0) {
            out.extend(views.into_iter().map(|idx| Row::Table { idx, depth: 1 }));
        }
        for k in PLAIN {
            let v = of_kind(k, None);
            // An empty key store keeps its heading: new keys are made from its menu.
            let listed = !v.is_empty() || (k == Kind::Key && key_store(objects));
            if listed && group(&mut out, format!("k:{k:?}"), k, v.len(), 0) {
                if k == Kind::Key {
                    key_rows(&mut out, objects, v, "", 1, &group);
                    // "More keys...": the SCAN goes on where the list stopped.
                    items(&mut out, objects.iter().enumerate().filter(|(_, o)| o.kind == "keypage").map(|(i, _)| i).collect(), 1);
                } else {
                    items(&mut out, v, 1);
                }
            }
        }
    } else if group(&mut out, "schema".into(), Kind::Schema, schema_list.len(), 0) {
        for s in &schema_list {
            let key = format!("s:{s}");
            let is_open = !needle.is_empty() || open.contains(&key);
            out.push(Row::Group { key: key.clone(), kind: Kind::Schema, label: s.clone(), count: 0, depth: 1, open: is_open });
            if !is_open {
                continue;
            }
            let mine = |view: bool| -> Vec<usize> { (0..tables.len()).filter(|&i| tables[i].is_view == view && schema_of(&tables[i].name) == s && matches(&tables[i].name.to_string(), needle)).collect() };
            let tabs = mine(false);
            if group(&mut out, format!("{key}/table"), Kind::Table, tabs.len(), 2) {
                out.extend(tabs.into_iter().map(|idx| Row::Table { idx, depth: 3 }));
            }
            let views = mine(true);
            if !views.is_empty() && group(&mut out, format!("{key}/view"), Kind::View, views.len(), 2) {
                out.extend(views.into_iter().map(|idx| Row::Table { idx, depth: 3 }));
            }
            for k in IN_SCHEMA {
                let v = of_kind(k, Some(s));
                if !v.is_empty() && group(&mut out, format!("{key}/{k:?}"), k, v.len(), 2) {
                    items(&mut out, v, 3);
                }
            }
        }
    }

    for k in DB_LEVEL {
        let v = of_kind(k, None);
        if !v.is_empty() && group(&mut out, format!("k:{k:?}"), k, v.len(), 0) {
            items(&mut out, v, 1);
        }
    }
    if with_dbs && needle.is_empty() {
        conn_level(&mut out, objects, &group);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(n: &str, v: bool) -> TableInfo {
        TableInfo { name: n.into(), is_view: v }
    }
    fn o(kind: &str, schema: &str, name: &str) -> DbObject {
        DbObject::new(kind, schema, name, "", "")
    }
    fn labels(r: &[Row]) -> Vec<String> {
        r.iter()
            .map(|r| match r {
                Row::Group { label, depth, .. } => format!("{}{label}", "  ".repeat(*depth as usize)),
                Row::Table { idx, depth } => format!("{}t{idx}", "  ".repeat(*depth as usize)),
                Row::Item { idx, depth } => format!("{}o{idx}", "  ".repeat(*depth as usize)),
                Row::Key { label, depth, .. } => format!("{}{label}", "  ".repeat(*depth as usize)),
            })
            .collect()
    }

    #[test]
    fn no_objects_keeps_the_flat_table_list() {
        let r = rows(&[t("a", false), t("b", true)], &[], &BTreeSet::new(), true, false, "", true);
        assert_eq!(labels(&r), ["t0", "t1"]);
    }

    #[test]
    fn schema_drivers_nest_tables_and_objects_under_each_schema() {
        let tables = [t("users", false), t("audit.log", false), t("v1", true)];
        let objs = [o("database", "", "app"), o("schema", "", "public"), o("schema", "", "audit"), o("sequence", "public", "users_id_seq"), o("role", "", "bob")];
        let mut open = default_open(&tables, &objs);
        assert_eq!(labels(&rows(&tables, &objs, &open, true, false, "", true)), ["Databases", "Schemas", "Roles"], "a fresh connection is folded, Databases included");
        assert_eq!(labels(&rows(&tables, &objs, &open, false, false, "", true)), ["Schemas", "Roles"], "no database list inside an opened database");
        let mut cur = objs.clone();
        cur[0].detail = "current".into();
        assert_eq!(labels(&rows(&tables, &cur, &open, true, false, "", true)), ["Databases"], "the rest sits under the current database");
        open.insert("database".into());
        assert_eq!(labels(&rows(&tables, &cur, &open, true, false, "", true)), ["Databases", "  o0"]);
        open.extend(["schema".to_string(), "s:public".to_string(), "s:audit".to_string()]);
        let r = rows(&tables, &objs, &open, true, false, "", true);
        let l = labels(&r);
        assert_eq!(l[0], "Databases"); // folded by default: just the heading
        assert!(l.contains(&"Schemas".to_string()) && l.contains(&"  public".to_string()) && l.contains(&"  audit".to_string()));
        // public holds users + v1 in its own Tables/Views; audit holds audit.log
        let pos = |s: &str| l.iter().position(|x| x == s).unwrap();
        assert!(pos("  public") < pos("    Tables") && pos("    Tables") < pos("      t0"));
        assert!(l.contains(&"      t1".to_string()));
        assert!(l.contains(&"Roles".to_string()));
    }

    #[test]
    fn a_dot_in_a_table_name_makes_no_schema() {
        let tables = [TableInfo { name: TableRef::new("", "v1.0_data"), is_view: false }, TableInfo { name: TableRef::new("", "sys.log"), is_view: false }];
        let objs = [o("schema", "", "public")];
        let open = ["schema", "s:public", "s:public/table"].map(String::from).into();
        assert_eq!(labels(&rows(&tables, &objs, &open, false, false, "", true)), ["Schemas", "  public", "    Tables", "      t0", "      t1"]);
    }

    #[test]
    fn schemaless_drivers_list_tables_then_kinds_and_hide_empty_groups() {
        let tables = [t("a", false)];
        let objs = [o("index", "", "ix"), o("user", "", "root")];
        let mut open = default_open(&tables, &objs);
        open.insert("k:Index".into());
        let l = labels(&rows(&tables, &objs, &open, true, false, "", true));
        assert_eq!(l, ["Tables", "  t0", "Indexes", "  o0", "Users"]);
    }

    #[test]
    fn search_servers_list_indices_without_an_empty_tables_folder() {
        let objs = [o("docindex", "", "logs"), o("docindex", "", "users")];
        let open: BTreeSet<String> = ["k:DocIndex".to_string()].into();
        assert_eq!(labels(&rows(&[], &objs, &open, true, false, "", true)), ["Indices", "  o0", "  o1"]);
    }

    #[test]
    fn key_value_stores_list_keys_without_an_empty_tables_folder() {
        let objs = [o("key", "", "user:2"), o("key", "", "user:1:name"), o("key", "", "plain"), o("key", "", "user:1:age"), o("key", "", "solo:x"), o("keypage", "", "More keys...")];
        let mut open: BTreeSet<String> = ["k:Key".to_string()].into();
        assert_eq!(labels(&rows(&[], &objs, &open, true, false, "", true)), ["Keys", "  user", "  plain", "  solo:x", "  o5"], "a one-key segment is no folder");
        open.extend(["kp:user:".to_string(), "kp:user:1:".to_string()]);
        assert_eq!(labels(&rows(&[], &objs, &open, true, false, "", true)), ["Keys", "  user", "    1", "      age", "      name", "    2", "  plain", "  solo:x", "  o5"]);
        let objs = [o("key", "", "user:"), o("key", "", "user:1")];
        assert_eq!(labels(&rows(&[], &objs, &["k:Key".to_string(), "kp:user:".to_string()].into(), true, false, "", true)), ["Keys", "  user", "    user:", "    1"]);
        assert_eq!((key_prefix("kp:user:1:"), key_prefix("k:Key"), key_prefix("k:Index")), (Some("user:1:"), Some(""), None));
        assert_eq!((group_schema("s:a/b/table"), group_schema("s:audit"), group_schema("k:Role")), ("a/b", "", ""));
    }

    #[test]
    fn an_id_after_the_name_of_a_lone_key_is_left_out() {
        let id = "00000000-0000-0000-0000-000000000000";
        let names = [format!("app:Mail:{id}"), format!("app:Geo:{id}"), "app:Geo".into(), format!("app:user:{id}"), format!("app:user:{}", id.replace('0', "a")), format!("lone:{id}"), "solo:1".into(), id.into()];
        let objs: Vec<DbObject> = names.iter().map(|n| o("key", "", n)).collect();
        let open: BTreeSet<String> = ["k:Key", "kp:app:", "kp:app:user:"].map(String::from).into();
        let l = labels(&rows(&[], &objs, &open, true, false, "", true));
        let (zero, a) = (format!("      {id}"), format!("      {}", id.replace('0', "a")));
        // The id stays where it tells keys apart.
        let geo = format!("    Geo:{id}");
        assert_eq!(l, ["Keys", "  app", "    user", &zero, &a, "    Geo", &geo, "    Mail", &format!("  {id}"), "  lone", "  solo:1"]);
    }

    #[test]
    fn a_key_store_opens_on_its_keys() {
        let mut db = o("database", "", "db3");
        db.detail = "current \u{b7} 1 key".into();
        let open = default_open(&[], &[o("database", "", "db0"), db, o("key", "", "a")]);
        assert!(["database", "d:db3", "k:Key"].iter().all(|k| open.contains(*k)) && !open.contains("d:db0"), "{open:?}");
    }

    fn sql() -> Capabilities {
        Capabilities::for_driver("postgres")
    }

    #[test]
    fn an_empty_document_database_has_no_tables_folder() {
        let objs = [o("database", "", "admin"), o("tool", "", "Server Status")];
        assert_eq!(labels(&rows(&[], &objs, &BTreeSet::new(), false, false, "", false)), Vec::<String>::new());
        assert_eq!(summary(&[], &objs, false, Capabilities::for_driver("mongodb")), (0, "collections"));
        assert_eq!(summary(&[], &objs, false, Capabilities::for_driver("elastic")), (0, "indices"));
        assert_eq!(summary(&[], &objs, false, sql()), (0, "tables"));
    }

    #[test]
    fn an_empty_key_store_still_has_keys_and_no_tables() {
        let mut db = o("database", "", "db3");
        db.detail = "current \u{b7} 0 keys".into();
        let objs = [db, o("tool", "", "Server Info")];
        let open = default_open(&[], &objs);
        assert_eq!(labels(&rows(&[], &objs, &open, false, false, "", true)), ["Keys"]);
        assert!(open.contains("k:Key"));
        assert_eq!(summary(&[], &objs, false, sql()), (0, "keys"));
        let mut pg = o("database", "", "keys");
        pg.detail = "current \u{b7} 7735 kB".into();
        assert_eq!(labels(&rows(&[], &[pg], &BTreeSet::new(), false, false, "", true)), ["Tables"]);
    }

    #[test]
    fn administer_and_system_info_sit_beside_databases_not_inside_them() {
        let tables = [t("users", false)];
        let mut db = o("database", "", "app");
        db.detail = "current".into();
        let objs = [db, o("schema", "", "public"), o("tool", "", "Session Manager"), o("job", "", "nightly"), o("sys", "Encodings", "UTF8"), o("sys", "Languages", "sql"), o("tablespace", "", "pg_default")];
        let mut open: BTreeSet<String> = ["database", "admin", "a:Jobs", "sysinfo", "x:Encodings"].map(String::from).into();
        let l = labels(&rows(&tables, &objs, &open, true, false, "", true));
        assert_eq!(l, ["Databases", "  o0", "Administer", "  Jobs", "    o3", "  o2", "System Info", "  Encodings", "    o4", "  Languages"]);
        // inside the database: its own groups only
        open.insert("k:Storage".into());
        assert_eq!(labels(&rows(&tables, &objs, &open, false, false, "", true)), ["Schemas", "Storage", "  o6"]);
    }

    #[test]
    fn new_kinds_get_their_own_folders_and_logins_sit_under_security() {
        let tables = [t("dbo.a", false)];
        let mut db = o("database", "", "app");
        db.detail = "current".into();
        let objs = [db, o("schema", "", "dbo"), o("synonym", "dbo", "syn"), o("foreigntable", "dbo", "ft"), o("dbtrigger", "", "dt"), o("login", "", "sa")];
        let open: BTreeSet<String> = ["database", "security", "sec:Logins", "k:DbTrigger"].map(String::from).into();
        let l = labels(&rows(&tables, &objs, &open, true, false, "", true));
        assert!(l.contains(&"Security".to_string()) && l.contains(&"  Logins".to_string()) && l.contains(&"    o5".to_string()), "{l:?}");
        let inner = labels(&rows(&tables, &objs, &open, false, false, "", true));
        assert!(inner.contains(&"Database triggers".to_string()) && inner.contains(&"  o4".to_string()), "{inner:?}");
        let mut open = default_open(&tables, &objs);
        open.extend(["schema".to_string(), "s:dbo".to_string(), "s:dbo/Synonym".to_string(), "s:dbo/ForeignTable".to_string()]);
        let inner = labels(&rows(&tables, &objs, &open, false, false, "", true));
        assert!(inner.contains(&"    Synonyms".to_string()) && inner.contains(&"    Foreign Tables".to_string()), "{inner:?}");
    }

    #[test]
    fn system_objects_are_hidden_until_asked_for() {
        let tables = [t("users", false), t("sqlite_sequence", false), t("sys.objects", true), t("dbo.a", false)];
        assert_eq!(visible_tables(&tables, &[], false), 2);
        assert_eq!(summary(&tables, &[], false, sql()), (2, "tables"));
        let mut db = o("database", "", "db0");
        db.detail = "current · 1509 keys".into();
        assert_eq!(summary(&[], &[db, o("key", "", "a")], false, sql()), (1509, "keys"));
        assert_eq!(summary(&[], &[o("key", "", "a"), o("key", "", "b")], false, sql()), (2, "keys"));
        assert_eq!(summary(&[], &[o("docindex", "", "logs"), o("tool", "", "Nodes")], false, sql()), (1, "indices"));
        assert_eq!(visible_tables(&tables, &[], true), 4);
        let objs = [o("database", "", "master"), o("database", "", "app"), o("schema", "", "sys"), o("schema", "", "dbo"), o("tablesize", "", "dbo.a")];
        assert!(has_tree(&objs) && !has_tree(&[o("tablesize", "", "x")]));
        let open: BTreeSet<String> = ["database", "schema"].map(String::from).into();
        let shown = labels(&rows(&tables, &objs, &open, true, false, "", true));
        assert!(shown.contains(&"  o1".to_string()) && !shown.contains(&"  o0".to_string()), "{shown:?}");
        assert!(shown.contains(&"  dbo".to_string()) && !shown.contains(&"  sys".to_string()), "{shown:?}");
        let all = labels(&rows(&tables, &objs, &open, true, true, "", true));
        assert!(all.contains(&"  o0".to_string()) && all.contains(&"  sys".to_string()), "{all:?}");
    }

    #[test]
    fn folded_groups_hide_their_children() {
        let tables = [t("a", false)];
        let objs = [o("index", "", "ix")];
        let l = labels(&rows(&tables, &objs, &BTreeSet::new(), true, false, "", true));
        assert_eq!(l, ["Tables", "Indexes"]);
    }

    #[test]
    fn a_filter_unfolds_what_matches_and_leaves_out_the_rest() {
        let tables = [t("public.orders", false), t("public.users", false), t("audit.order_log", true)];
        let objs = [o("schema", "", "public"), o("schema", "", "audit"), o("schema", "", "empty"), o("function", "public", "next_order"), o("role", "", "bob")];
        let r = rows(&tables, &objs, &BTreeSet::new(), true, false, "order", true);
        assert_eq!(labels(&r), ["Schemas", "  public", "    Tables", "      t0", "    Functions", "      o3", "  audit", "    Views", "      t2"]);
        assert!(r.iter().any(|r| matches!(r, Row::Group { kind: Kind::Table, count: 1, .. })), "counts are of what matches");
        assert_eq!((hits(&tables, &objs, false, "order"), hits(&tables, &objs, false, "nothing")), (3, 0));
        // Without schemas, and without any tree.
        let flat = [t("a", false), t("order", false)];
        assert_eq!(labels(&rows(&flat, &[o("index", "", "order_ix")], &BTreeSet::new(), true, false, "order", true)), ["Tables", "  t1", "Indexes", "  o0"]);
        assert_eq!(labels(&rows(&flat, &[], &BTreeSet::new(), true, false, "order", true)), ["t1"]);
    }
}

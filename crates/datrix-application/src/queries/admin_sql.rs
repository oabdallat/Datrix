//! Starter statements for the sidebar's right-click menus (Create, Maintenance, Rename, Drop...). Like [`super::generate_sql`] they
//! open in a new editor tab and are never run automatically, so the user reads before anything changes.
//!
//! `flavor` is the database family: `sqlite`, `duckdb`, `postgres`, `mysql`, `sqlserver`, `oracle`, `clickhouse`,
//! `db2` (anything else gets generic ANSI text).

use crate::Result;
use datrix_core::{Connection, DbObject, Dialect, TableRef, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admin {
    // Create
    Table,
    View,
    Column,
    Index,
    ForeignKey,
    Trigger,
    Schema,
    Database,
    Sequence,
    User,
    Extension,
    // Maintenance
    Truncate,
    Analyze,
    Vacuum,
    Optimize,
    Check,
}

impl Admin {
    pub fn label(self) -> &'static str {
        match self {
            Admin::Table => "Table",
            Admin::View => "View",
            Admin::Column => "Column",
            Admin::Index => "Index",
            Admin::ForeignKey => "Foreign key",
            Admin::Trigger => "Trigger",
            Admin::Schema => "Schema",
            Admin::Database => "Database",
            Admin::Sequence => "Sequence",
            Admin::User => "User / role",
            Admin::Extension => "Extension",
            Admin::Truncate => "Truncate",
            Admin::Analyze => "Analyze (statistics)",
            Admin::Vacuum => "Vacuum",
            Admin::Optimize => "Optimize / rebuild",
            Admin::Check => "Check integrity",
        }
    }
}

/// Create entries on a connection.
pub fn create_on_connection(flavor: &str) -> Vec<Admin> {
    let mut v = vec![Admin::Table, Admin::View];
    match flavor {
        "sqlite" => v.push(Admin::Database), // ATTACH
        "duckdb" => v.extend([Admin::Database, Admin::Schema, Admin::Sequence]),
        "postgres" => v.extend([Admin::Database, Admin::Schema, Admin::Sequence, Admin::User, Admin::Extension]),
        "mysql" | "clickhouse" => v.extend([Admin::Database, Admin::User]),
        "sqlserver" | "db2" => v.extend([Admin::Database, Admin::Schema, Admin::Sequence, Admin::User]),
        "oracle" => v.extend([Admin::Sequence, Admin::User]),
        _ => v.push(Admin::Schema),
    }
    v
}

/// Create entries on a schema: the kinds above that live inside one.
pub fn create_in_schema(flavor: &str) -> Vec<Admin> {
    create_on_connection(flavor).into_iter().filter(|a| matches!(a, Admin::Table | Admin::View | Admin::Sequence)).collect()
}

/// Create entries on a table.
pub fn create_on_table(flavor: &str) -> Vec<Admin> {
    let mut v = vec![Admin::Column, Admin::Index];
    if !matches!(flavor, "sqlite" | "duckdb" | "clickhouse") {
        v.push(Admin::ForeignKey);
    }
    if flavor != "clickhouse" {
        v.push(Admin::Trigger);
    }
    v.push(Admin::View);
    v
}

/// Maintenance entries on a table; empty for databases without any.
pub fn tools_on_table(flavor: &str) -> Vec<Admin> {
    let mut v = vec![];
    match flavor {
        "postgres" => v.extend([Admin::Analyze, Admin::Vacuum]),
        "sqlite" => v.extend([Admin::Analyze, Admin::Vacuum, Admin::Check]),
        "mysql" => v.extend([Admin::Analyze, Admin::Optimize, Admin::Check]),
        "sqlserver" => v.extend([Admin::Analyze, Admin::Optimize]),
        "oracle" | "db2" | "duckdb" => v.push(Admin::Analyze),
        "clickhouse" => v.push(Admin::Optimize),
        _ => {}
    }
    v
}

/// `CREATE INDEX` on a table, for `col` or a placeholder.
fn index_sql(flavor: &str, d: Dialect, table: Option<&TableRef>, col: Option<&str>) -> String {
    let t = table.map_or_else(|| "<table>".to_string(), |t| d.quote_table(t));
    let name = d.quote_ident(&format!("ix_{}_{}", table.map_or("table", |t| t.name.as_str()), col.unwrap_or("column")));
    let col = col.map_or_else(|| "<column>".to_string(), |c| d.quote_ident(c));
    if flavor == "clickhouse" {
        format!("ALTER TABLE {t}\nADD INDEX {name} ({col}) TYPE minmax GRANULARITY 1;\n")
    } else {
        format!("CREATE INDEX {name}\nON {t} ({col}){}\n", semi(d))
    }
}

/// Oracle and Db2 drivers reject a trailing `;`.
fn semi(d: Dialect) -> &'static str {
    if d == Dialect::Fetch { "" } else { ";" }
}

/// The statement for `kind`. `schema` is where a new table, view or sequence goes (empty: the connection's
/// default); `table` is the table the menu was opened on, if any.
pub fn sql(kind: Admin, flavor: &str, d: Dialect, schema: &str, table: Option<&TableRef>) -> String {
    let t = table.map_or_else(|| "<table>".to_string(), |t| d.quote_table(t));
    let base = table.map_or("table", |t| t.name.as_str());
    let id = |s: &str| d.quote_ident(s);
    let schema = real_schema(flavor, schema);
    let new = |s: &str| if schema.is_empty() { id(s) } else { format!("{}.{}", id(schema), id(s)) };
    match kind {
        Admin::Table => {
            let (key, text) = match flavor {
                "sqlite" => ("INTEGER PRIMARY KEY", "TEXT NOT NULL"),
                "postgres" | "db2" => ("BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY", "VARCHAR(255) NOT NULL"),
                "mysql" => ("BIGINT AUTO_INCREMENT PRIMARY KEY", "VARCHAR(255) NOT NULL"),
                "sqlserver" => ("BIGINT IDENTITY(1,1) PRIMARY KEY", "NVARCHAR(255) NOT NULL"),
                "oracle" => ("NUMBER GENERATED ALWAYS AS IDENTITY PRIMARY KEY", "VARCHAR2(255) NOT NULL"),
                "clickhouse" => ("UInt64", "String"),
                _ => ("INTEGER PRIMARY KEY", "VARCHAR(255) NOT NULL"),
            };
            let name = new("new_table");
            let tail = if flavor == "clickhouse" { "\nENGINE = MergeTree\nORDER BY id" } else { "" };
            format!("CREATE TABLE {name} (\n  {} {key},\n  {} {text}\n){tail}{}\n", id("id"), id("name"), semi(d))
        }
        Admin::View => format!("CREATE VIEW {} AS\nSELECT *\nFROM {t}{}\n", new("new_view"), semi(d)),
        Admin::Column => match flavor {
            "sqlserver" => format!("ALTER TABLE {t}\nADD {} NVARCHAR(255) NULL;\n", id("new_column")),
            "oracle" => format!("ALTER TABLE {t}\nADD ({} VARCHAR2(255))\n", id("new_column")),
            _ => format!("ALTER TABLE {t}\nADD COLUMN {} VARCHAR(255);\n", id("new_column")),
        },
        Admin::Index => index_sql(flavor, d, table, None),
        Admin::ForeignKey => format!(
            "ALTER TABLE {t}\nADD CONSTRAINT {}\n  FOREIGN KEY (<column>) REFERENCES <other_table> (<column>){}\n",
            id(&format!("fk_{base}_other")),
            semi(d)
        ),
        Admin::Trigger => {
            let n = id(&format!("trg_{base}"));
            match flavor {
                "postgres" => format!(
                    "CREATE OR REPLACE FUNCTION {fnn}() RETURNS trigger AS $$\nBEGIN\n  RETURN NEW;\nEND;\n$$ LANGUAGE plpgsql;\n\nCREATE TRIGGER {n}\nBEFORE INSERT OR UPDATE ON {t}\nFOR EACH ROW EXECUTE FUNCTION {fnn}();\n",
                    fnn = id(&format!("fn_trg_{base}"))
                ),
                "mysql" => format!("CREATE TRIGGER {n}\nBEFORE INSERT ON {t}\nFOR EACH ROW SET @last_insert_trigger = 1;\n"),
                "sqlserver" => format!("CREATE TRIGGER {n}\nON {t}\nAFTER INSERT, UPDATE\nAS\nBEGIN\n  SET NOCOUNT ON;\nEND;\n"),
                "duckdb" => format!("CREATE TRIGGER {n}\nAFTER INSERT ON {t}\nREFERENCING NEW TABLE AS new_rows\nFOR EACH STATEMENT\nINSERT INTO <log_table> SELECT * FROM new_rows;\n"),
                "oracle" => format!("CREATE OR REPLACE TRIGGER {n}\nBEFORE INSERT OR UPDATE ON {t}\nFOR EACH ROW\nBEGIN\n  NULL;\nEND;\n"),
                "db2" => format!("CREATE TRIGGER {n}\nAFTER INSERT ON {t}\nREFERENCING NEW AS n\nFOR EACH ROW\nBEGIN ATOMIC\n  VALUES 1;\nEND\n"),
                _ => format!("CREATE TRIGGER {n}\nAFTER INSERT ON {t}\nBEGIN\n  SELECT 1;\nEND;\n"),
            }
        }
        Admin::Schema => format!("CREATE SCHEMA {};\n", id("new_schema")),
        Admin::Database => match flavor {
            "sqlite" => "ATTACH DATABASE 'other.db' AS other;\n".into(),
            "duckdb" => "ATTACH 'other.duckdb' AS other;\n".into(),
            "postgres" => format!("CREATE DATABASE {}\n  ENCODING 'UTF8';\n", id("new_database")),
            _ => format!("CREATE DATABASE {};\n", id("new_database")),
        },
        Admin::Sequence => match flavor {
            "sqlserver" => format!("CREATE SEQUENCE {}\n  AS BIGINT START WITH 1 INCREMENT BY 1{}\n", new("new_sequence"), semi(d)),
            _ => format!("CREATE SEQUENCE {}\n  START WITH 1 INCREMENT BY 1{}\n", new("new_sequence"), semi(d)),
        },
        Admin::User => match flavor {
            "postgres" => "CREATE ROLE new_role LOGIN PASSWORD '<password>';\n".into(),
            "mysql" => "CREATE USER 'new_user'@'%' IDENTIFIED BY '<password>';\n".into(),
            "sqlserver" => "CREATE LOGIN new_login WITH PASSWORD = '<password>';\n".into(),
            "oracle" => "CREATE USER new_user IDENTIFIED BY \"<password>\"\n".into(),
            "clickhouse" => "CREATE USER new_user IDENTIFIED BY '<password>';\n".into(),
            _ => "-- creating users is done outside SQL for this database\n".into(),
        },
        Admin::Extension => "CREATE EXTENSION IF NOT EXISTS <extension>;\n".into(),
        Admin::Truncate => match flavor {
            "sqlite" => format!("-- SQLite has no TRUNCATE: this deletes every row\nDELETE FROM {t};\n"),
            "postgres" => format!("TRUNCATE TABLE {t}\n  RESTART IDENTITY;\n"),
            "oracle" => format!("TRUNCATE TABLE {t}\n"),
            _ => format!("TRUNCATE TABLE {t};\n"),
        },
        Admin::Analyze => match flavor {
            "mysql" => format!("ANALYZE TABLE {t};\n"),
            "sqlserver" => format!("UPDATE STATISTICS {t};\n"),
            "oracle" => format!("ANALYZE TABLE {t} COMPUTE STATISTICS\n"),
            "db2" => format!("CALL SYSPROC.ADMIN_CMD('RUNSTATS ON TABLE {}')\n", t.replace('\'', "''")),
            _ => format!("ANALYZE {t};\n"),
        },
        Admin::Vacuum => match flavor {
            "sqlite" => "VACUUM;\n".into(),
            _ => format!("VACUUM (ANALYZE) {t};\n"),
        },
        Admin::Optimize => match flavor {
            "sqlserver" => format!("ALTER INDEX ALL ON {t} REBUILD;\n"),
            "clickhouse" => format!("OPTIMIZE TABLE {t} FINAL;\n"),
            _ => format!("OPTIMIZE TABLE {t};\n"),
        },
        Admin::Check => match flavor {
            "sqlite" => "PRAGMA integrity_check;\n".into(),
            _ => format!("CHECK TABLE {t};\n"),
        },
    }
}

/// What can be done to one column of a table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnOp {
    Index,
    Rename,
    Drop,
}

pub fn column_sql(op: ColumnOp, flavor: &str, d: Dialect, table: &TableRef, col: &str) -> String {
    let (t, c) = (d.quote_table(table), d.quote_ident(col));
    let new = d.quote_ident(&format!("{col}_new"));
    match op {
        ColumnOp::Index => index_sql(flavor, d, Some(table), Some(col)),
        ColumnOp::Rename if flavor == "sqlserver" => format!("EXEC sp_rename {}, {}, 'COLUMN';\n", d.quote_str(&format!("{t}.{c}")), d.quote_str(&format!("{col}_new"))),
        // Not rebuilt as CHANGE COLUMN here: that silently drops any attribute (default, comment...) left out of it.
        ColumnOp::Rename if flavor == "mysql" => format!(
            "-- MySQL before 8.0 and MariaDB before 10.5 need: CHANGE COLUMN {c} {new} <its full definition>\nALTER TABLE {t}\nRENAME COLUMN {c} TO {new};\n"
        ),
        ColumnOp::Rename => format!("ALTER TABLE {t}\nRENAME COLUMN {c} TO {new}{}\n", semi(d)),
        ColumnOp::Drop => format!("ALTER TABLE {t}\nDROP COLUMN {c}{}\n", semi(d)),
    }
}

/// A table or view as a [`DbObject`], for [`drop_sql`] and [`rename_sql`].
pub fn relation(t: &TableRef, is_view: bool) -> DbObject {
    DbObject::new(if is_view { "view" } else { "table" }, t.schema.as_deref().unwrap_or(""), &t.name, "", "")
}

/// Drivers show any `PUBLIC` as `public`. Only PostgreSQL really spells it that way, so elsewhere (H2) the name is left
/// out: it is the default schema there.
fn real_schema<'a>(flavor: &str, schema: &'a str) -> &'a str {
    if flavor == "other" && schema == "public" { "" } else { schema }
}

/// `"schema"."name"`, as the database wants it in a statement.
pub fn quoted(d: Dialect, o: &DbObject) -> String {
    if o.schema.is_empty() { d.quote_ident(&o.name) } else { format!("{}.{}", d.quote_ident(&o.schema), d.quote_ident(&o.name)) }
}

/// How drivers end the detail of an index that backs a primary key or unique constraint.
const CONSTRAINT: &str = " - constraint";

/// The table an index or trigger sits on. Drivers report it in the detail: `orders`, `orders (id)`, `orders - unique`,
/// `orders - constraint`.
fn parent_table(d: Dialect, o: &DbObject) -> String {
    let t = o.detail.strip_suffix(" - unique").or_else(|| o.detail.strip_suffix(CONSTRAINT)).unwrap_or(&o.detail);
    let t = t.split_once(" (").map_or(t, |(t, _)| t);
    quoted(d, &DbObject::new("table", &o.schema, t, "", ""))
}

/// SQL keyword and full name of an object, as `DROP` and `ALTER` take them. None where the database has no such
/// statement (or Datrix does not know it), so its menu simply leaves the entry out.
fn target(flavor: &str, d: Dialect, o: &DbObject) -> Option<(&'static str, String)> {
    let full = quoted(d, &DbObject { schema: real_schema(flavor, &o.schema).into(), ..o.clone() });
    let pg = flavor == "postgres";
    let current = o.detail.contains("current");
    Some(match o.kind.as_str() {
        "table" => ("TABLE", full),
        "view" => ("VIEW", full),
        "matview" => ("MATERIALIZED VIEW", full),
        // SQLite lists its AUTOINCREMENT counters as sequences.
        "sequence" if flavor != "sqlite" => ("SEQUENCE", full),
        "synonym" => ("SYNONYM", full),
        "datatype" => (if pg && o.detail == "domain" { "DOMAIN" } else { "TYPE" }, full),
        "foreigntable" if pg => ("FOREIGN TABLE", full),
        "dictionary" => ("DICTIONARY", full),
        "package" => ("PACKAGE", full),
        "event" => ("EVENT", full),
        // One that gives a table is a kind of its own; the driver starts its detail with that word.
        "function" if flavor == "duckdb" => (if o.detail.starts_with("table ") { "MACRO TABLE" } else { "MACRO" }, full),
        "function" | "procedure" | "aggregate" => {
            let kw = match o.kind.as_str() {
                "function" => "FUNCTION",
                "procedure" => "PROCEDURE",
                _ => "AGGREGATE",
            };
            // PostgreSQL overloads: the name carries the argument types, `add(a integer)`.
            match o.name.split_once('(').filter(|_| pg) {
                // An aggregate without arguments is written `name(*)`.
                Some((n, ")")) if kw == "AGGREGATE" => (kw, format!("{}(*)", quoted(d, &DbObject::new("", &o.schema, n, "", "")))),
                Some((n, args)) => (kw, format!("{}({args}", quoted(d, &DbObject::new("", &o.schema, n, "", "")))),
                None => (kw, full),
            }
        }
        // A primary key is dropped through its table.
        "index" if flavor == "mysql" && o.name == "PRIMARY" => return None,
        "index" if matches!(flavor, "mysql" | "sqlserver") => ("INDEX", format!("{} ON {}", d.quote_ident(&o.name), parent_table(d, o))),
        "index" if flavor != "clickhouse" => ("INDEX", full),
        "trigger" if pg || flavor == "duckdb" => ("TRIGGER", format!("{} ON {}", d.quote_ident(&o.name), parent_table(d, o))),
        "trigger" => ("TRIGGER", full),
        // The database a session is in cannot be dropped or renamed from it, except on MySQL and ClickHouse.
        "database" if !current || matches!(flavor, "mysql" | "clickhouse") => ("DATABASE", full),
        "schema" if flavor == "duckdb" && o.name == "main" => return None,
        "schema" if matches!(flavor, "postgres" | "duckdb" | "sqlserver" | "db2") => ("SCHEMA", full),
        "role" if flavor == "sqlserver" => ("SERVER ROLE", full),
        "role" => ("ROLE", full),
        "login" => ("LOGIN", full),
        "user" if flavor == "mysql" => {
            let (u, h) = if o.detail.is_empty() { o.name.rsplit_once('@')? } else { (o.name.as_str(), o.detail.as_str()) };
            ("USER", format!("{}@{}", d.quote_str(u), d.quote_str(h)))
        }
        "user" => ("USER", full),
        "extension" if pg => ("EXTENSION", full),
        "publication" if pg => ("PUBLICATION", full),
        "subscription" if pg => ("SUBSCRIPTION", full),
        "eventtrigger" if pg => ("EVENT TRIGGER", full),
        _ => return None,
    })
}

/// (what it is called, such as `MATERIALIZED VIEW`; statement).
pub fn drop_sql(flavor: &str, d: Dialect, o: &DbObject) -> Option<(&'static str, String)> {
    if o.kind == "index" && o.detail.ends_with(CONSTRAINT) {
        return None; // dropped with its primary key or unique constraint, never on its own
    }
    let (kw, name) = target(flavor, d, o)?;
    let tail = if kw == "SCHEMA" && flavor == "db2" { " RESTRICT" } else { "" };
    Some((kw, format!("DROP {kw} {name}{tail}{}\n", semi(d))))
}

/// Renames to `<name>_new`, for the user to edit. None where the database cannot rename that kind of object.
pub fn rename_sql(flavor: &str, d: Dialect, o: &DbObject) -> Option<String> {
    let (kw, name) = target(flavor, d, o)?;
    let bare = format!("{}_new", o.name.split_once('(').filter(|_| flavor == "postgres").map_or(o.name.as_str(), |(n, _)| n));
    let new = d.quote_ident(&bare);
    let in_schema = quoted(d, &DbObject::new("", &o.schema, &bare, "", ""));
    let relation = matches!(o.kind.as_str(), "table" | "view");
    let s = semi(d);
    Some(match flavor {
        "postgres" if kw != "EXTENSION" => format!("ALTER {kw} {name} RENAME TO {new}{s}\n"),
        "duckdb" if relation => format!("ALTER {kw} {name} RENAME TO {new}{s}\n"),
        "mysql" if relation => format!("RENAME TABLE {name} TO {in_schema}{s}\n"),
        "clickhouse" if relation => format!("RENAME TABLE {name} TO {in_schema}{s}\n"),
        "clickhouse" if kw == "DATABASE" => format!("RENAME DATABASE {name} TO {new}{s}\n"),
        "sqlserver" if relation => format!("EXEC sp_rename {}, {}{s}\n", d.quote_str(&name), d.quote_str(&bare)),
        "sqlserver" if kw == "DATABASE" => format!("ALTER DATABASE {name} MODIFY NAME = {new}{s}\n"),
        "db2" if kw == "TABLE" => format!("RENAME TABLE {name} TO {new}{s}\n"),
        "sqlite" | "oracle" | "other" if kw == "TABLE" => format!("ALTER TABLE {name} RENAME TO {new}{s}\n"),
        _ => return None,
    })
}

/// Recomputes a materialized view or an index: (menu label, statement).
pub fn rebuild_sql(flavor: &str, d: Dialect, o: &DbObject) -> Option<(&'static str, String)> {
    let full = quoted(d, o);
    Some(match (o.kind.as_str(), flavor) {
        ("matview", "postgres") => ("Refresh its data", format!("REFRESH MATERIALIZED VIEW {full};\n")),
        ("matview", "oracle") => ("Refresh its data", format!("CALL DBMS_MVIEW.REFRESH({})\n", d.quote_str(&full))),
        ("index", "postgres") => ("Rebuild index", format!("REINDEX INDEX {full};\n")),
        ("index", "sqlite") => ("Rebuild index", format!("REINDEX {full};\n")),
        ("index", "oracle") => ("Rebuild index", format!("ALTER INDEX {full} REBUILD\n")),
        ("index", "sqlserver") => ("Rebuild index", format!("ALTER INDEX {} ON {} REBUILD;\n", d.quote_ident(&o.name), parent_table(d, o))),
        _ => return None,
    })
}

/// Runs a [`source_query`] and joins what it returns into one script: one statement per row, each ending in `;`
/// except on Oracle and Db2, which reject a final `;`.
pub fn read_source(conn: &mut dyn Connection, sql: &str, d: Dialect, name: &str) -> Result<String> {
    let rs = conn.execute(sql, 1000)?;
    // MySQL answers in a "Create Table" / "Create View" column among others.
    let only = rs.columns.iter().position(|c| c.starts_with("Create "));
    let row = |r: &Vec<Value>| -> String {
        r.iter().enumerate().filter(|(i, _)| only.is_none_or(|o| o == *i)).filter_map(|(_, v)| if let Value::Text(t) = v { Some(t.as_str()) } else { None }).collect()
    };
    let parts: Vec<String> = rs.rows.iter().map(|r| row(r).trim().trim_end_matches(';').to_string()).filter(|t| !t.is_empty()).collect();
    if parts.is_empty() {
        return Err(format!("the database returned no definition for {name} (a privilege may be missing)").into());
    }
    let end = if d == Dialect::Fetch { "\n" } else { ";\n" };
    Ok(format!("{}{end}", parts.join(";\n\n")))
}

/// How to read the stored definition of a table or view; a row's columns are parts of one text. None when the
/// database keeps none Datrix can read (a table's is then rebuilt from its columns, see `generate_sql`).
pub fn source_query(flavor: &str, d: Dialect, o: &DbObject) -> Option<String> {
    let full = quoted(d, o);
    let (name, schema) = (d.quote_str(&o.name), d.quote_str(&o.schema));
    let view = o.kind == "view";
    Some(match flavor {
        // The table first, then its indexes and triggers.
        "sqlite" => format!("SELECT sql FROM sqlite_master WHERE tbl_name = {name} AND sql IS NOT NULL ORDER BY type NOT IN ('table', 'view'), type, name"),
        // Likewise, but the text of a trigger needs its table's rows to be there first, so it comes last.
        "duckdb" => {
            let schema = if o.schema.is_empty() { "current_schema()" } else { &schema };
            let from = |list: &str, col: &str| format!("SELECT sql FROM {list}() WHERE database_name = current_database() AND schema_name = {schema} AND {col} = {name}");
            if view { from("duckdb_views", "view_name") } else { ["duckdb_tables", "duckdb_indexes", "duckdb_triggers"].map(|l| from(l, "table_name")).join(" UNION ALL ") }
        }
        "mysql" => format!("SHOW CREATE {} {full}", if view { "VIEW" } else { "TABLE" }),
        "clickhouse" => format!("SHOW CREATE TABLE {full}"),
        // With its options: replacing a view without them resets them, and `security_invoker` guards rows.
        "postgres" if view => format!(
            "SELECT {} || coalesce(' WITH (' || array_to_string(reloptions, ', ') || ')', '') || E' AS\\n' || pg_get_viewdef(oid, true) FROM pg_class WHERE oid = {}::regclass",
            d.quote_str(&format!("CREATE OR REPLACE VIEW {full}")),
            d.quote_str(&full)
        ),
        "sqlserver" if view => format!("SELECT OBJECT_DEFINITION(OBJECT_ID({}))", d.quote_str(&full)),
        "oracle" if view => {
            let owner = if o.schema.is_empty() { "USER".to_string() } else { schema };
            // The text is only the query, so its column names come from the catalog. It is a LONG: nothing can be joined to it.
            // shortcut: LISTAGG stops at 4000 bytes (an error, over a hundred long names), use DBMS_METADATA if that happens
            format!(
                "SELECT {} || (SELECT LISTAGG('\"' || column_name || '\"', ', ') WITHIN GROUP (ORDER BY column_id) FROM all_tab_columns WHERE owner = {owner} AND table_name = {name}) || ') AS' || CHR(10), text FROM all_views WHERE owner = {owner} AND view_name = {name}",
                d.quote_str(&format!("CREATE OR REPLACE VIEW {full} ("))
            )
        }
        "db2" if view => format!("SELECT text FROM syscat.views WHERE viewschema = {schema} AND viewname = {name}"),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statements_are_dialect_specific_and_never_empty() {
        for f in ["sqlite", "duckdb", "postgres", "mysql", "sqlserver", "oracle", "clickhouse", "db2", "other"] {
            let d = match f {
                "mysql" | "clickhouse" => Dialect::MySql,
                "sqlserver" => Dialect::SqlServer,
                "oracle" | "db2" => Dialect::Fetch,
                _ => Dialect::Ansi,
            };
            for k in create_on_connection(f) {
                assert!(sql(k, f, d, "", None).len() > 5, "{f} {k:?}");
            }
            for k in create_on_table(f).into_iter().chain(tools_on_table(f)) {
                assert!(!sql(k, f, d, "s", Some(&"s.t".into())).is_empty(), "{f} {k:?}");
            }
        }
    }

    #[test]
    fn examples() {
        assert_eq!(sql(Admin::Truncate, "postgres", Dialect::Ansi, "s", Some(&"s.t".into())), "TRUNCATE TABLE \"s\".\"t\"\n  RESTART IDENTITY;\n");
        assert_eq!(sql(Admin::Optimize, "mysql", Dialect::MySql, "", Some(&"t".into())), "OPTIMIZE TABLE `t`;\n");
        assert!(sql(Admin::Column, "sqlserver", Dialect::SqlServer, "dbo", Some(&"dbo.t".into())).contains("ADD \"new_column\""));
        assert!(!create_on_table("sqlite").contains(&Admin::ForeignKey));
        assert!(sql(Admin::Table, "postgres", Dialect::Ansi, "audit", None).starts_with("CREATE TABLE \"audit\".\"new_table\""), "a new table goes in the schema it was asked for in");
        assert!(sql(Admin::View, "postgres", Dialect::Ansi, "s", Some(&"s.t".into())).contains("FROM \"s\".\"t\""));
        assert_eq!(column_sql(ColumnOp::Index, "postgres", Dialect::Ansi, &"s.t".into(), "a"), "CREATE INDEX \"ix_t_a\"\nON \"s\".\"t\" (\"a\");\n");
        assert_eq!(column_sql(ColumnOp::Rename, "sqlserver", Dialect::SqlServer, &"dbo.t".into(), "a"), "EXEC sp_rename '\"dbo\".\"t\".\"a\"', 'a_new', 'COLUMN';\n");
    }

    #[test]
    fn drop_names_each_kind_the_way_its_database_wants() {
        let o = DbObject::new;
        let pg = |x: DbObject| drop_sql("postgres", Dialect::Ansi, &x).map(|(_, sql)| sql);
        let my = |x: DbObject| drop_sql("mysql", Dialect::MySql, &x).map(|(_, sql)| sql);
        let ms = |x: DbObject| drop_sql("sqlserver", Dialect::SqlServer, &x).map(|(_, sql)| sql);
        assert_eq!(pg(relation(&"audit.recent".into(), true)).unwrap(), "DROP VIEW \"audit\".\"recent\";\n", "a view is not dropped as a table");
        assert_eq!(pg(o("function", "public", "add1(a integer)", "", "")).unwrap(), "DROP FUNCTION \"public\".\"add1\"(a integer);\n");
        assert_eq!(pg(o("trigger", "public", "trg", "orders", "")).unwrap(), "DROP TRIGGER \"trg\" ON \"public\".\"orders\";\n");
        assert_eq!(pg(o("database", "", "app", "current \u{b7} 8 MB", "")), None, "not the database you are in");
        assert_eq!(pg(o("tool", "", "Locks", "", "")), None);
        assert_eq!(my(o("index", "", "ix", "orders (a,b)", "")).unwrap(), "DROP INDEX `ix` ON `orders`;\n");
        assert_eq!(my(o("index", "", "PRIMARY", "orders", "")), None);
        assert_eq!(my(o("user", "", "bob", "%", "")).unwrap(), "DROP USER 'bob'@'%';\n");
        assert_eq!(my(o("user", "", "bob@%", "", "")).unwrap(), "DROP USER 'bob'@'%';\n");
        assert_eq!(ms(o("index", "dbo", "ux", "orders - unique", "")).unwrap(), "DROP INDEX \"ux\" ON \"dbo\".\"orders\";\n");
        assert_eq!(pg(o("index", "public", "orders_pkey", "orders - constraint", "")), None, "it goes with its constraint");
        assert_eq!(ms(o("index", "dbo", "PK_orders", "orders - constraint", "")), None);
        assert_eq!(pg(o("aggregate", "public", "n()", "", "")).unwrap(), "DROP AGGREGATE \"public\".\"n\"(*);\n");
        let h2 = drop_sql("other", Dialect::Ansi, &o("sequence", "public", "S", "", "")).unwrap().1;
        assert_eq!(h2, "DROP SEQUENCE \"S\";\n", "its schema is really PUBLIC");
        assert!(sql(Admin::Table, "other", Dialect::Ansi, "public", None).starts_with("CREATE TABLE \"new_table\""));
    }

    #[test]
    fn rename_only_where_the_database_can() {
        let t = relation(&"t".into(), false);
        let v = relation(&"s.v".into(), true);
        assert_eq!(rename_sql("sqlite", Dialect::Ansi, &t).unwrap(), "ALTER TABLE \"t\" RENAME TO \"t_new\";\n");
        assert_eq!(rename_sql("sqlite", Dialect::Ansi, &v), None, "SQLite cannot rename a view");
        assert_eq!(rename_sql("postgres", Dialect::Ansi, &v).unwrap(), "ALTER VIEW \"s\".\"v\" RENAME TO \"v_new\";\n");
        assert_eq!(rename_sql("mysql", Dialect::MySql, &t).unwrap(), "RENAME TABLE `t` TO `t_new`;\n");
        assert_eq!(rename_sql("sqlserver", Dialect::SqlServer, &v).unwrap(), "EXEC sp_rename '\"s\".\"v\"', 'v_new';\n");
    }

    /// Runs every statement the menus offer on one object of each kind, on real servers (SQLite always;
    /// `DATRIX_TEST_PG` / `DATRIX_TEST_MYSQL` add those), naming objects the way the drivers list them.
    #[test]
    fn menu_statements_run_on_real_databases() {
        use datrix_core::{ConnectionConfig, Driver, Value};
        let cfg = |driver: &str, env: &str, user: &str| {
            let hp = std::env::var(env).ok()?;
            let (h, p) = hp.split_once(':')?;
            let o = [("host", h), ("port", p), ("database", "datrix"), ("user", user), ("password", "datrix"), ("tls", "off")];
            Some(ConnectionConfig { name: "t".into(), driver: driver.into(), options: o.into_iter().map(|(a, b)| (a.to_string(), b.to_string())).collect() })
        };
        let file = std::env::temp_dir().join(format!("datrix-menu-{}.db", std::process::id()));
        std::fs::File::create(&file).unwrap();
        let lite = ConnectionConfig { name: "t".into(), driver: "sqlite".into(), options: [("path".to_string(), file.display().to_string())].into() };
        let relations = ["CREATE TABLE ctxm_t(id int primary key, a int, b int)", "CREATE VIEW ctxm_v AS SELECT id FROM ctxm_t", "CREATE INDEX ctxm_i ON ctxm_t(a)"];
        let lite_more = ["CREATE TRIGGER ctxm_tr AFTER INSERT ON ctxm_t BEGIN SELECT 1; END"];
        let my_more = ["CREATE TRIGGER ctxm_tr BEFORE INSERT ON ctxm_t FOR EACH ROW SET @x = 1", "CREATE PROCEDURE ctxm_p() SELECT 1", "CREATE EVENT ctxm_e ON SCHEDULE EVERY 1 YEAR DO SELECT 1", "CREATE USER 'ctxm_u'@'%'", "CREATE DATABASE ctxm_db"];
        let pg_more = [
            "CREATE FUNCTION ctxm_f(a int, b text) RETURNS int LANGUAGE sql AS 'SELECT 1'",
            "CREATE PROCEDURE ctxm_p(a int) LANGUAGE sql AS 'SELECT 1'",
            "CREATE AGGREGATE ctxm_a(int) (SFUNC = int4pl, STYPE = int)",
            "CREATE AGGREGATE ctxm_n(*) (SFUNC = int8inc, STYPE = int8, INITCOND = '0')",
            "CREATE VIEW ctxm_o WITH (security_invoker = true) AS SELECT id FROM ctxm_t",
            "CREATE FUNCTION ctxm_tf() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN RETURN NEW; END'",
            "CREATE TRIGGER ctxm_tr BEFORE INSERT ON ctxm_t FOR EACH ROW EXECUTE FUNCTION ctxm_tf()",
            "CREATE MATERIALIZED VIEW ctxm_m AS SELECT 1 AS x",
            "CREATE SEQUENCE ctxm_s",
            "CREATE TYPE ctxm_y AS ENUM ('a')",
            "CREATE DOMAIN ctxm_d AS int",
            "CREATE SCHEMA ctxm_sch",
            "CREATE VIEW ctxm_sch.ctxm_v AS SELECT 1 AS x",
            "CREATE ROLE ctxm_r",
            "CREATE DATABASE ctxm_db",
            "CREATE PUBLICATION ctxm_pub",
        ];
        let duck_more = [
            "CREATE TABLE ctxm_k(a INT, b INT)",
            "CREATE TABLE ctxm_l(a INT)",
            "CREATE TRIGGER ctxm_tr AFTER INSERT ON ctxm_t FOR EACH STATEMENT INSERT INTO ctxm_l VALUES (1)",
            "CREATE SEQUENCE ctxm_s",
            "CREATE TYPE ctxm_y AS ENUM ('a')",
            "CREATE MACRO ctxm_f(x) AS x",
            "CREATE MACRO ctxm_g(x) AS TABLE SELECT x AS y",
            "CREATE SCHEMA ctxm_sch",
            "CREATE VIEW ctxm_sch.ctxm_v AS SELECT 1 AS x",
        ];
        type Run<'a> = (&'a str, Dialect, Box<dyn datrix_core::Connection>, Vec<&'a str>);
        let mut runs: Vec<Run> = vec![("sqlite", Dialect::Ansi, datrix_sqlite::SqliteDriver.connect(&lite).unwrap(), lite_more.to_vec())];
        let (duck, d) = crate::live::duckdb();
        runs.push(("duckdb", d, duck, duck_more.to_vec()));
        if let Some(c) = cfg("postgres", "DATRIX_TEST_PG", "postgres") {
            let d = datrix_postgres::PostgresDriver;
            runs.push(("postgres", d.dialect(), d.connect(&c).unwrap(), pg_more.to_vec()));
        }
        if let Some(c) = cfg("mysql", "DATRIX_TEST_MYSQL", "root") {
            let d = datrix_mysql::MysqlDriver;
            runs.push(("mysql", d.dialect(), d.connect(&c).unwrap(), my_more.to_vec()));
        }
        for (fl, d, mut c, more) in runs {
            let mut run = |sql: &str| c.execute(sql, 100).unwrap_or_else(|e| panic!("{fl}: {sql}\n{e}"));
            relations.iter().chain(&more).for_each(|q| drop(run(q)));
            run(&column_sql(ColumnOp::Index, fl, d, &"ctxm_t".into(), "b"));
            // DuckDB changes no table that has an index or a trigger.
            let free = if fl == "duckdb" { "ctxm_k" } else { "ctxm_t" };
            run(&column_sql(ColumnOp::Rename, fl, d, &free.into(), "a"));
            for (n, view) in [("ctxm_t", false), ("ctxm_v", true)] {
                if let Some(q) = source_query(fl, d, &relation(&n.into(), view)) {
                    let rs = run(&q);
                    assert!(rs.rows.iter().flatten().any(|v| matches!(v, Value::Text(t) if t.to_lowercase().contains("ctxm_t"))), "{fl}: {q}");
                }
            }
            run(&drop_sql(fl, d, &DbObject::new("index", "", "ix_ctxm_t_b", "ctxm_t", "")).unwrap().1);
            run(&column_sql(ColumnOp::Drop, fl, d, &free.into(), "b"));
            if fl == "postgres" {
                let ddl = run(&source_query(fl, d, &relation(&"ctxm_o".into(), true)).unwrap());
                let Value::Text(ddl) = &ddl.rows[0][0] else { panic!("{ddl:?}") };
                assert!(ddl.contains("WITH (security_invoker=true) AS\n"), "{ddl}");
                run(ddl);
            }
            let mut list: Vec<DbObject> = c.objects().unwrap().into_iter().filter(|o| o.name.starts_with("ctxm") && o.kind != "tablesize").collect();
            list.extend(c.tables().unwrap().iter().filter(|t| t.name.name.contains("ctxm_")).map(|t| relation(&t.name, t.is_view)));
            assert!(fl != "postgres" || list.iter().any(|o| o.detail.ends_with(CONSTRAINT)), "the primary key's index is marked");
            list.retain(|o| !o.detail.ends_with(CONSTRAINT));
            // Dependants before what they depend on.
            let order = ["event", "trigger", "view", "matview", "index", "aggregate", "function", "procedure", "publication", "sequence", "datatype", "table", "schema"];
            list.sort_by_key(|o| order.iter().position(|k| *k == o.kind).unwrap_or(99));
            let mut seen = std::collections::BTreeSet::new();
            for mut o in list {
                let mut run = |sql: &str| drop(c.execute(sql, 100).unwrap_or_else(|e| panic!("{fl}: {sql}\n{e}")));
                if let Some((_, q)) = rebuild_sql(fl, d, &o) {
                    run(&q);
                }
                if let Some(q) = rename_sql(fl, d, &o).filter(|_| o.kind != "table") {
                    run(&q);
                    o.name = match o.name.split_once('(') {
                        Some((n, args)) => format!("{n}_new({args}"),
                        None => format!("{}_new", o.name),
                    };
                }
                run(&drop_sql(fl, d, &o).unwrap_or_else(|| panic!("{fl}: no DROP for {o:?}")).1);
                seen.insert(o.kind);
            }
            assert!(["view", "table", "trigger"].iter().all(|k| seen.contains(*k)), "{fl}: {seen:?}");
            assert!(!c.objects().unwrap().iter().any(|o| o.name.starts_with("ctxm")), "{fl}: something was left behind");
        }
        let _ = std::fs::remove_file(file);
    }

    /// What the menu offers for DuckDB runs there as it is, but for the names left to fill in.
    #[test]
    fn duckdb_templates_run() {
        let (mut c, d) = crate::live::duckdb();
        c.execute("CREATE TABLE t(id INTEGER)", 1).unwrap();
        c.execute("CREATE TABLE log(id INTEGER)", 1).unwrap();
        let t: TableRef = "t".into();
        let all = create_on_connection("duckdb").into_iter().chain(create_on_table("duckdb")).chain(tools_on_table("duckdb")).chain([Admin::Truncate]);
        for a in all.filter(|a| *a != Admin::Database) {
            let text = sql(a, "duckdb", d, "main", Some(&t)).replace("<log_table>", "log").replace("<column>", "id");
            c.execute(&text, 10).unwrap_or_else(|e| panic!("{a:?}: {text}\n{e}"));
            c.execute("DROP VIEW IF EXISTS new_view", 1).unwrap();
            c.execute("CREATE OR REPLACE TABLE t(id INTEGER)", 1).unwrap();
        }
        c.execute("CREATE INDEX ix ON t(id)", 1).unwrap();
        c.execute("CREATE TRIGGER g AFTER INSERT ON t FOR EACH STATEMENT INSERT INTO log VALUES (1)", 1).unwrap();
        let ddl = read_source(c.as_mut(), &source_query("duckdb", d, &relation(&t, false)).unwrap(), d, "t").unwrap();
        let at = |s: &str| ddl.find(s).unwrap_or_else(|| panic!("{s}: {ddl}"));
        assert!(at("CREATE TABLE") < at("CREATE INDEX") && at("CREATE INDEX") < at("CREATE TRIGGER"));
    }

    #[test]
    fn reads_a_stored_definition_into_one_script() {
        use datrix_core::{ConnectionConfig, Driver};
        let cfg = ConnectionConfig { name: "m".into(), driver: "sqlite".into(), options: [("path".to_string(), ":memory:".to_string())].into() };
        let mut c = datrix_sqlite::SqliteDriver.connect(&cfg).unwrap();
        c.execute("CREATE TABLE t(id INTEGER)", 1).unwrap();
        c.execute("CREATE INDEX t_id ON t(id)", 1).unwrap();
        let sql = source_query("sqlite", Dialect::Ansi, &relation(&"t".into(), false)).unwrap();
        let ddl = read_source(c.as_mut(), &sql, Dialect::Ansi, "t").unwrap();
        assert!(ddl.starts_with("CREATE TABLE t(id INTEGER);\n\nCREATE INDEX t_id ON t(id);"), "{ddl}");
        let none = source_query("sqlite", Dialect::Ansi, &relation(&"gone".into(), false)).unwrap();
        assert!(read_source(c.as_mut(), &none, Dialect::Ansi, "gone").unwrap_err().to_string().contains("no definition for gone"));
    }
}

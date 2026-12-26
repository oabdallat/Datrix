//! What a backup or restore has to know from the server first: its version, and what the target already holds.

use crate::Result;
use datrix_core::{Connection, Dialect, Value};

/// A product whose databases are backed up through its server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Product {
    Postgres,
    /// Or MariaDB.
    MySql,
    Mongo,
    /// Of these two, "database" means a schema here.
    Oracle,
    Db2,
}

/// The database a restore is to write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Holds {
    Missing,
    Empty,
    /// This many tables, views, routines...
    Objects(u64),
}

/// Rows of ALL_OBJECTS that are things of their own, not parts of another one or dropped.
pub(crate) const ORACLE_OBJECTS: &str = "generated = 'N' AND object_name NOT LIKE 'BIN$%' AND object_type NOT LIKE '%PARTITION' AND object_type NOT IN ('INDEX', 'LOB', 'PACKAGE BODY', 'TYPE BODY')";

/// A MongoDB command on database `db`; `rest` is more of its fields.
pub(crate) fn command(name: &str, db: &str, rest: &str) -> String {
    format!("{{\"{name}\":1,\"$db\":{}{rest}}}", serde_json::Value::from(db))
}

fn first(c: &mut dyn Connection, sql: &str) -> Result<String> {
    let rs = c.execute(sql, 1)?;
    let v = rs.rows.into_iter().next().and_then(|r| r.into_iter().next()).ok_or("the server gave no answer")?;
    Ok(v.to_string())
}

pub(crate) fn count(c: &mut dyn Connection, sql: &str) -> Result<u64> {
    first(c, sql)?.trim().parse().map_err(|_| "the server gave no number".into())
}

/// A field of a MongoDB reply, which arrives as rows of field and value.
fn field(c: &mut dyn Connection, command: &str, name: &str) -> Result<String> {
    let rs = c.execute(command, 1000)?;
    let row = rs.rows.into_iter().find(|r| r.first().is_some_and(|k| k.to_string() == name));
    row.and_then(|r| r.into_iter().nth(1)).map(|v| v.to_string()).ok_or_else(|| format!("the server did not say its {name}").into())
}

/// The server's major version, and whether it is MariaDB.
pub fn version(c: &mut dyn Connection, p: Product) -> Result<(u32, bool)> {
    let text = match p {
        Product::Postgres => return Ok(((count(c, "SHOW server_version_num")? / 10_000) as u32, false)),
        Product::MySql => first(c, "SELECT VERSION()")?,
        Product::Mongo => field(c, &command("buildInfo", "admin", ""), "version")?,
        Product::Oracle => first(c, "SELECT version FROM product_component_version WHERE ROWNUM = 1")?,
        Product::Db2 => first(c, "SELECT service_level FROM SYSIBMADM.ENV_INST_INFO")?.trim_start_matches("DB2 v").to_string(), // DB2 v12.1.0.0
    };
    let number = text.strip_prefix("5.5.5-").unwrap_or(&text); // MariaDB says so to old clients
    let major = number.split('.').next().and_then(|n| n.parse().ok()).ok_or_else(|| format!("unknown server version {text}"))?;
    Ok((major, text.contains("MariaDB")))
}

/// Refuses the databases a server keeps its accounts and settings in.
pub fn exists(c: &mut dyn Connection, p: Product, db: &str) -> Result<bool> {
    let own = |yes: bool| -> Result<()> { if yes { Err(format!("{db} belongs to the server itself: choose another").into()) } else { Ok(()) } };
    let system: &[&str] = match p {
        Product::Postgres => &["template0", "template1"],
        Product::MySql => &["mysql", "sys", "information_schema", "performance_schema"],
        Product::Mongo => &["admin", "local", "config"],
        Product::Oracle => &[], // it says so itself
        Product::Db2 => &["NULLID", "SQLJ"],
    };
    own(system.iter().any(|s| s.eq_ignore_ascii_case(db)) || (p == Product::Db2 && db.starts_with("SYS")))?;
    Ok(match p {
        Product::Postgres => count(c, &format!("SELECT count(*) FROM pg_database WHERE datname = {}", Dialect::Postgres.quote_str(db)))? > 0,
        Product::MySql => count(c, &format!("SELECT count(*) FROM information_schema.SCHEMATA WHERE SCHEMA_NAME = {}", Dialect::MySql.quote_str(db)))? > 0,
        Product::Mongo => {
            let filter = format!(",\"nameOnly\":true,\"filter\":{{\"name\":{}}}", serde_json::Value::from(db));
            field(c, &command("listDatabases", "admin", &filter), "databases")? != "[]"
        }
        Product::Oracle => {
            let rs = c.execute(&format!("SELECT oracle_maintained FROM all_users WHERE username = {}", Dialect::Fetch.quote_str(db)), 1)?;
            let found = rs.rows.first().and_then(|r| r.first()).map(|v| v.to_string());
            own(found.as_deref() == Some("Y"))?;
            found.is_some()
        }
        Product::Db2 => count(c, &format!("SELECT COUNT(*) FROM SYSCAT.SCHEMATA WHERE schemaname = {}", Dialect::Fetch.quote_str(db)))? > 0,
    })
}

/// How much a replace would remove. For PostgreSQL, `c` is open on `db` itself.
pub fn objects(c: &mut dyn Connection, p: Product, db: &str) -> Result<u64> {
    match p {
        Product::Postgres => {
            // What belongs to an extension is not the user's.
            let of = |table: &str, alias: &str, schema: &str, only: &str| {
                format!(
                    "(SELECT count(*) FROM {table} {alias} JOIN pg_namespace n ON n.oid = {alias}.{schema} WHERE n.nspname !~ '^pg_' AND n.nspname <> 'information_schema' AND {only} \
                     AND NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.classid = '{table}'::regclass AND d.objid = {alias}.oid AND d.deptype = 'e'))"
                )
            };
            let sql = format!(
                "SELECT {} + {} + {} + (SELECT count(*) FROM pg_namespace WHERE nspname !~ '^pg_' AND nspname NOT IN ('information_schema', 'public')) + (SELECT count(*) FROM pg_largeobject_metadata)",
                of("pg_class", "r", "relnamespace", "r.relkind IN ('r', 'p', 'v', 'm', 'S', 'f', 'c')"),
                of("pg_proc", "f", "pronamespace", "true"),
                of("pg_type", "t", "typnamespace", "t.typtype IN ('e', 'd', 'r')"),
            );
            count(c, &sql)
        }
        Product::MySql => {
            let db = Dialect::MySql.quote_str(db);
            count(
                c,
                &format!(
                    "SELECT (SELECT count(*) FROM information_schema.TABLES WHERE TABLE_SCHEMA = {db}) + (SELECT count(*) FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA = {db}) \
                     + (SELECT count(*) FROM information_schema.EVENTS WHERE EVENT_SCHEMA = {db})"
                ),
            )
        }
        Product::Mongo => {
            let rs = c.execute(&command("listCollections", db, ",\"nameOnly\":true"), 100_000)?;
            let name = rs.columns.iter().position(|c| c == "name");
            let own = |r: &&Vec<Value>| name.and_then(|i| r.get(i)).is_none_or(|v| !v.to_string().starts_with("system."));
            Ok(rs.rows.iter().filter(own).count() as u64)
        }
        Product::Oracle => count(c, &format!("SELECT COUNT(*) FROM all_objects WHERE owner = {} AND {ORACLE_OBJECTS}", Dialect::Fetch.quote_str(db))),
        Product::Db2 => {
            let db = Dialect::Fetch.quote_str(db);
            let of = |(view, only): (&str, &str)| format!("(SELECT COUNT(*) FROM SYSCAT.{view} WHERE {only} = {db})");
            let parts = [
                ("TABLES", "tabschema"),
                ("ROUTINES", "routineschema"),
                ("SEQUENCES", "seqtype = 'S' AND seqschema"),
                ("DATATYPES", "typeschema"),
                ("VARIABLES", "varschema"),
                ("MODULES", "moduleschema"),
            ];
            first(c, &format!("VALUES {}", parts.map(of).join(" + ")))?.trim().parse().map_err(|_| "the server gave no number".into())
        }
    }
}

/// Folders on an Oracle server that this account may read and write files in.
pub fn folders(c: &mut dyn Connection) -> Result<Vec<String>> {
    let sql = "SELECT table_name FROM all_tab_privs WHERE type = 'DIRECTORY' AND privilege IN ('READ', 'WRITE') \
               AND (grantee IN (USER, 'PUBLIC') OR grantee IN (SELECT role FROM session_roles)) \
               GROUP BY table_name HAVING COUNT(DISTINCT privilege) = 2 ORDER BY table_name";
    Ok(c.execute(sql, 1000)?.rows.into_iter().filter_map(|r| r.into_iter().next()).map(|v| v.to_string()).collect())
}

/// Database links of an Oracle schema, which only their owner can drop.
pub(crate) fn links(c: &mut dyn Connection, schema: &str) -> Result<u64> {
    count(c, &format!("SELECT COUNT(*) FROM all_objects WHERE object_type = 'DATABASE LINK' AND owner = {} AND owner <> USER", Dialect::Fetch.quote_str(schema)))
}

/// Oracle and Db2: things of other schemas that go when schema `db` is emptied, and that its backup does not bring back.
/// An Oracle account without the right to read the catalog sees only some of them.
pub fn outside(c: &mut dyn Connection, p: Product, db: &str) -> Result<Vec<String>> {
    let s = Dialect::Fetch.quote_str(db);
    let oracle = |v: &str| {
        format!(
            "SELECT 'foreign key ' || owner || '.' || table_name || '.' || constraint_name AS what FROM {v}_constraints WHERE constraint_type = 'R' AND r_owner = {s} AND owner <> {s} \
             UNION SELECT 'trigger ' || owner || '.' || trigger_name FROM {v}_triggers WHERE table_owner = {s} AND owner <> {s} \
             UNION SELECT 'index ' || owner || '.' || index_name FROM {v}_indexes WHERE table_owner = {s} AND owner <> {s} \
             UNION SELECT 'columns of table ' || owner || '.' || name || ' with a type from here' FROM {v}_dependencies WHERE referenced_owner = {s} AND referenced_type = 'TYPE' AND type = 'TABLE' AND owner <> {s} ORDER BY 1"
        )
    };
    let rs = match p {
        Product::Oracle => c.execute(&oracle("dba"), 100_000).or_else(|_| c.execute(&oracle("all"), 100_000))?,
        Product::Db2 => c.execute(
            &format!(
                "SELECT 'foreign key ' || RTRIM(tabschema) || '.' || tabname || '.' || constname FROM SYSCAT.REFERENCES WHERE reftabschema = {s} AND tabschema <> {s} \
                 UNION SELECT 'query table ' || RTRIM(tabschema) || '.' || tabname FROM SYSCAT.TABDEP WHERE dtype = 'S' AND bschema = {s} AND tabschema <> {s} ORDER BY 1"
            ),
            100_000,
        )?,
        _ => return Ok(vec![]),
    };
    Ok(rs.rows.into_iter().filter_map(|r| r.into_iter().next()).map(|v| v.to_string()).collect())
}

/// Those of `before`, an earlier answer of [`outside`], that are gone. All of them if the server does not answer any more.
pub fn lost(c: &mut dyn Connection, p: Product, db: &str, mut before: Vec<String>) -> Vec<String> {
    if !before.is_empty() {
        let now = outside(c, p, db).unwrap_or_default();
        before.retain(|o| !now.contains(o));
    }
    before
}

/// [`exists`] and [`objects`] in one, where `c` can see every database.
pub fn holds(c: &mut dyn Connection, p: Product, db: &str) -> Result<Holds> {
    if !exists(c, p, db)? {
        return Ok(Holds::Missing);
    }
    Ok(match objects(c, p, db)? {
        0 => Holds::Empty,
        n => Holds::Objects(n),
    })
}

/// MySQL: tables that a backup does not read at the same moment as the others.
pub fn not_transactional(c: &mut dyn Connection, db: &str) -> Result<Vec<String>> {
    let sql = format!("SELECT TABLE_NAME FROM information_schema.TABLES WHERE TABLE_SCHEMA = {} AND TABLE_TYPE = 'BASE TABLE' AND ENGINE <> 'InnoDB' ORDER BY TABLE_NAME", Dialect::MySql.quote_str(db));
    Ok(c.execute(&sql, 10_000)?.rows.into_iter().filter_map(|r| r.into_iter().next()).map(|v| v.to_string()).collect())
}

/// MySQL: FLOAT columns, whose values the dump tools write with six digits.
pub fn float_columns(c: &mut dyn Connection, db: &str) -> Result<Vec<String>> {
    let sql = format!(
        "SELECT CONCAT(c.TABLE_NAME, '.', c.COLUMN_NAME) FROM information_schema.COLUMNS c JOIN information_schema.TABLES t ON t.TABLE_SCHEMA = c.TABLE_SCHEMA AND t.TABLE_NAME = c.TABLE_NAME \
         WHERE c.TABLE_SCHEMA = {} AND c.DATA_TYPE = 'float' AND t.TABLE_TYPE = 'BASE TABLE' ORDER BY 1",
        Dialect::MySql.quote_str(db)
    );
    Ok(c.execute(&sql, 10_000)?.rows.into_iter().filter_map(|r| r.into_iter().next()).map(|v| v.to_string()).collect())
}

/// MySQL: what this account may not even be able to see in `db`, so that a backup leaves it out without an error. Rights that
/// come from a role are not known here.
pub fn hidden(c: &mut dyn Connection, db: &str) -> Result<Vec<&'static str>> {
    // 'user'@'host'; the user's name may hold an @.
    let me = "CONCAT(QUOTE(LEFT(CURRENT_USER(), CHAR_LENGTH(CURRENT_USER()) - CHAR_LENGTH(SUBSTRING_INDEX(CURRENT_USER(), '@', -1)) - 1)), '@', QUOTE(SUBSTRING_INDEX(CURRENT_USER(), '@', -1)))";
    let sql = format!(
        "SELECT CONCAT('all ', PRIVILEGE_TYPE) FROM information_schema.USER_PRIVILEGES WHERE GRANTEE = {me} \
         UNION ALL SELECT CONCAT('db ', PRIVILEGE_TYPE) FROM information_schema.SCHEMA_PRIVILEGES WHERE GRANTEE = {me} AND {} LIKE TABLE_SCHEMA",
        Dialect::MySql.quote_str(db)
    );
    let has: Vec<String> = c.execute(&sql, 10_000)?.rows.into_iter().filter_map(|r| r.into_iter().next()).map(|v| v.to_string()).collect();
    let any = |list: &[&str]| list.iter().any(|p| has.iter().any(|h| h == p || h.split_once(' ').is_some_and(|(_, h)| h == *p)));
    let mut out = vec![];
    if !any(&["TRIGGER"]) {
        out.push("triggers");
    }
    if !any(&["all SELECT", "SHOW_ROUTINE", "SHOW CREATE ROUTINE", "EXECUTE", "CREATE ROUTINE", "ALTER ROUTINE"]) {
        out.push("routines");
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use datrix_core::{ColumnInfo, ResultSet, TableInfo, TableRef};

    /// Answers every statement with the next of these values and remembers what it was asked.
    pub(crate) struct Fake {
        pub(crate) answers: Vec<Vec<Vec<Value>>>,
        pub(crate) asked: Vec<String>,
    }

    impl Fake {
        pub(crate) fn new(answers: Vec<Vec<Vec<Value>>>) -> Self {
            Self { answers, asked: vec![] }
        }
    }

    impl Connection for Fake {
        fn execute(&mut self, sql: &str, _: usize) -> datrix_core::Result<ResultSet> {
            self.asked.push(sql.into());
            let rows = if self.answers.is_empty() { vec![] } else { self.answers.remove(0) };
            Ok(ResultSet { rows, ..Default::default() })
        }
        fn tables(&mut self) -> datrix_core::Result<Vec<TableInfo>> {
            Ok(vec![])
        }
        fn columns(&mut self, _: &TableRef) -> datrix_core::Result<Vec<ColumnInfo>> {
            Ok(vec![])
        }
    }

    pub(crate) fn text(s: &str) -> Value {
        Value::Text(s.into())
    }

    #[test]
    fn versions() {
        let v = |p, rows| version(&mut Fake::new(vec![rows]), p).unwrap();
        assert_eq!(v(Product::Postgres, vec![vec![text("190000")]]), (19, false));
        assert_eq!(v(Product::Postgres, vec![vec![Value::Int(130014)]]), (13, false));
        assert_eq!(v(Product::MySql, vec![vec![text("8.4.13")]]), (8, false));
        assert_eq!(v(Product::MySql, vec![vec![text("11.8.2-MariaDB-ubu2404")]]), (11, true));
        assert_eq!(v(Product::MySql, vec![vec![text("5.5.5-10.6.18-MariaDB")]]), (10, true), "the prefix old replicas need");
        assert_eq!(v(Product::Mongo, vec![vec![text("ok"), Value::Float(1.0)], vec![text("version"), text("8.3.18")]]), (8, false));
        assert!(version(&mut Fake::new(vec![vec![]]), Product::Postgres).is_err());
    }

    #[test]
    fn a_limited_mysql_account_is_noticed() {
        let ask = |list: &[&str]| hidden(&mut Fake::new(vec![list.iter().map(|p| vec![text(p)]).collect()]), "shop").unwrap();
        assert_eq!(ask(&["db SELECT", "db SHOW VIEW", "all PROCESS"]), ["triggers", "routines"]);
        assert_eq!(ask(&["db SELECT", "db TRIGGER"]), ["routines"]);
        assert!(ask(&["all SELECT", "db TRIGGER"]).is_empty() && ask(&["all TRIGGER", "all SHOW_ROUTINE"]).is_empty());
        assert!(ask(&["db TRIGGER", "db EXECUTE"]).is_empty(), "then the tool itself fails if it cannot read one");
    }

    #[test]
    fn schemas_of_oracle_and_db2() {
        let v = |p, t: &str| version(&mut Fake::new(vec![vec![vec![text(t)]]]), p).unwrap().0;
        assert_eq!((v(Product::Oracle, "23.26.4.0.0"), v(Product::Db2, "DB2 v12.1.0.0  ")), (23, 12));
        let ask = |p, name: &str, answer: Vec<Vec<Value>>| exists(&mut Fake::new(vec![answer]), p, name);
        assert!(ask(Product::Oracle, "SHOP", vec![vec![text("N")]]).unwrap() && !ask(Product::Oracle, "SHOP", vec![]).unwrap());
        assert!(ask(Product::Oracle, "MDSYS", vec![vec![text("Y")]]).unwrap_err().to_string().contains("belongs to the server"));
        for name in ["SYSIBM", "SYSCAT", "NULLID", "SQLJ"] {
            assert!(ask(Product::Db2, name, vec![vec![text("1")]]).unwrap_err().to_string().contains("belongs to the server"), "{name}");
        }
        assert!(ask(Product::Db2, "SHOP", vec![vec![text("1")]]).unwrap());
    }

    #[test]
    fn names_are_quoted() {
        let name = "a\"b`c'd";
        let ask = |p| {
            let mut f = Fake::new(vec![vec![vec![Value::Int(1)]]]);
            let _ = exists(&mut f, p, name); // only the question matters here
            f.asked.remove(0)
        };
        assert!(ask(Product::Postgres).contains("'a\"b`c''d'"));
        assert!(ask(Product::MySql).contains("'a\"b`c''d'"));
        assert!(ask(Product::Mongo).contains(r#""a\"b`c'd""#));
        assert!(ask(Product::Oracle).contains("'a\"b`c''d'") && ask(Product::Db2).contains("'a\"b`c''d'"));
    }

    #[test]
    fn the_servers_own_databases_are_no_target() {
        for (p, db) in [(Product::Postgres, "template1"), (Product::MySql, "mysql"), (Product::MySql, "SYS"), (Product::Mongo, "admin")] {
            let mut f = Fake::new(vec![]);
            assert!(exists(&mut f, p, db).unwrap_err().to_string().contains("belongs to the server") && f.asked.is_empty(), "{db}");
        }
    }

    #[test]
    fn a_mongodb_database_exists_when_it_is_listed() {
        let ask = |list: &str| exists(&mut Fake::new(vec![vec![vec![text("databases"), text(list)]]]), Product::Mongo, "shop").unwrap();
        assert!(ask(r#"[{"name":"shop"}]"#) && !ask("[]"));
    }

    #[test]
    fn mongodb_does_not_count_its_own_collections() {
        let mut f = Fake { answers: vec![], asked: vec![] };
        f.answers.push(vec![vec![text("orders")], vec![text("system.views")], vec![text("v")]]);
        // The name is found by its column.
        struct Named(Fake);
        impl Connection for Named {
            fn execute(&mut self, sql: &str, n: usize) -> datrix_core::Result<ResultSet> {
                Ok(ResultSet { columns: vec!["name".into()], ..self.0.execute(sql, n)? })
            }
            fn tables(&mut self) -> datrix_core::Result<Vec<TableInfo>> {
                Ok(vec![])
            }
            fn columns(&mut self, _: &TableRef) -> datrix_core::Result<Vec<ColumnInfo>> {
                Ok(vec![])
            }
        }
        assert_eq!(objects(&mut Named(f), Product::Mongo, "shop").unwrap(), 2);
    }
}

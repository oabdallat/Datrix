//! What the sidebar lists besides tables: schemas, sequences, routines, roles, server catalogs and tools.

use crate::{lit, qualified};
use datrix_core::DbObject;
use postgres::{Client, Row};

const USER_SCHEMA: &str = "n.nspname NOT LIKE 'pg\\_%' AND n.nspname <> 'information_schema'";
const PLAIN: &str = "schemaname NOT LIKE 'pg\\_%' AND schemaname <> 'information_schema'";

pub(crate) fn read(conn: &mut Client) -> Vec<DbObject> {
    let mut f = Found { conn, out: vec![] };
    f.databases_and_schemas();
    f.relations();
    f.routines();
    f.indexes_and_triggers();
    f.per_database();
    f.server_wide();
    f.out.extend(tools());
    f.out
}

/// Column `i` as text, empty when NULL.
fn s(r: &Row, i: usize) -> String {
    r.try_get::<_, Option<String>>(i).ok().flatten().unwrap_or_default()
}

/// Shows the catalog row of an object.
fn row_of(table: &str, col: &str, name: &str) -> String {
    format!("SELECT * FROM {table} WHERE {col} = {}", lit(name))
}

struct Found<'a> {
    conn: &'a mut Client,
    out: Vec<DbObject>,
}

impl Found<'_> {
    /// Each query is best effort: a missing privilege or an old server skips that group only.
    fn run(&mut self, sql: String, f: &dyn Fn(&Row) -> DbObject) {
        if let Ok(rows) = self.conn.query(sql.as_str(), &[]) {
            self.out.extend(rows.iter().map(f));
        }
    }

    fn databases_and_schemas(&mut self) {
        self.run(
            "SELECT d.datname::text, pg_get_userbyid(d.datdba)::text, pg_size_pretty(pg_database_size(d.datname)), d.datname = current_database() \
             FROM pg_database d WHERE NOT d.datistemplate AND has_database_privilege(d.datname, 'CONNECT') ORDER BY 1"
                .into(),
            &|r| {
                let cur = r.try_get::<_, bool>(3).unwrap_or(false);
                DbObject::new("database", "", &s(r, 0), &format!("{}{}", if cur { "current · " } else { "" }, s(r, 2)), "")
            },
        );
        self.run(
            "SELECT n.nspname::text, pg_get_userbyid(n.nspowner)::text FROM pg_namespace n WHERE n.nspname NOT LIKE 'pg\\_toast%' AND n.nspname NOT LIKE 'pg\\_temp\\_%' ORDER BY 1".to_string(),
            &|r| DbObject::new("schema", "", &s(r, 0), &s(r, 1), ""),
        );
    }

    fn relations(&mut self) {
        self.run(
            format!("SELECT n.nspname::text, c.relname::text, pg_total_relation_size(c.oid)::text FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE c.relkind IN ('r','m','p') AND {USER_SCHEMA}"),
            &|r| DbObject::new("tablesize", "", &if s(r, 0) == "public" { s(r, 1) } else { format!("{}.{}", s(r, 0), s(r, 1)) }, &s(r, 2), ""),
        );
        self.run(
            format!("SELECT schemaname::text, matviewname::text, definition FROM pg_matviews WHERE {PLAIN} ORDER BY 1, 2"),
            &|r| DbObject::new("matview", &s(r, 0), &s(r, 1), "", &format!("CREATE MATERIALIZED VIEW {} AS\n{}", qualified(&s(r, 0), &s(r, 1)), s(r, 2))),
        );
        self.run(
            format!(
                "SELECT schemaname::text, sequencename::text, data_type::text || ' · next ' || coalesce((last_value + increment_by)::text, start_value::text) \
                 FROM pg_sequences WHERE {PLAIN} ORDER BY 1, 2"
            ),
            &|r| DbObject::new("sequence", &s(r, 0), &s(r, 1), &s(r, 2), &format!("SELECT * FROM {}", qualified(&s(r, 0), &s(r, 1)))),
        );
        self.run(
            format!("SELECT n.nspname::text, t.typname::text, CASE t.typtype WHEN 'e' THEN 'enum' WHEN 'd' THEN 'domain' ELSE 'composite' END, 'SELECT * FROM pg_type WHERE oid = ' || t.oid FROM pg_type t JOIN pg_namespace n ON n.oid = t.typnamespace WHERE (t.typtype IN ('e','d') OR (t.typtype = 'c' AND EXISTS (SELECT 1 FROM pg_class c WHERE c.oid = t.typrelid AND c.relkind = 'c'))) AND {USER_SCHEMA} ORDER BY 1, 2"),
            &|r| DbObject::new("datatype", &s(r, 0), &s(r, 1), &s(r, 2), &s(r, 3)),
        );
        self.run(
            format!(
                "SELECT n.nspname::text, c.relname::text, '', 'SELECT * FROM ' || quote_ident(n.nspname) || '.' || quote_ident(c.relname) \
                 FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE c.relkind = 'f' AND {USER_SCHEMA} ORDER BY 1, 2"
            ),
            &|r| DbObject::new("foreigntable", &s(r, 0), &s(r, 1), &s(r, 2), &s(r, 3)),
        );
    }

    fn routines(&mut self) {
        self.run(
            format!(
                "SELECT n.nspname::text, p.proname || '(' || pg_get_function_identity_arguments(p.oid) || ')', '', 'SELECT * FROM pg_aggregate WHERE aggfnoid = ' || p.oid \
                 FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace WHERE p.prokind = 'a' AND {USER_SCHEMA} ORDER BY 1, 2"
            ),
            &|r| DbObject::new("aggregate", &s(r, 0), &s(r, 1), &s(r, 2), &s(r, 3)),
        );
        self.run(
            format!(
                "SELECT n.nspname::text, p.proname::text, pg_get_function_identity_arguments(p.oid), p.prokind::text, pg_get_functiondef(p.oid) \
                 FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace \
                 WHERE {USER_SCHEMA} AND p.prokind IN ('f','p') \
                   AND NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.objid = p.oid AND d.deptype = 'e') \
                 ORDER BY 1, 2 LIMIT 2000"
            ),
            &|r| DbObject::new(if s(r, 3) == "p" { "procedure" } else { "function" }, &s(r, 0), &format!("{}({})", s(r, 1), s(r, 2)), "", &s(r, 4)),
        );
    }

    fn indexes_and_triggers(&mut self) {
        self.run(
            format!("SELECT schemaname::text, indexname::text, tablename::text || CASE WHEN EXISTS (SELECT 1 FROM pg_constraint k JOIN pg_class x ON x.oid = k.conindid JOIN pg_namespace n ON n.oid = x.relnamespace WHERE k.contype IN ('p','u','x') AND x.relname = indexname AND n.nspname = schemaname) THEN ' - constraint' ELSE '' END, indexdef FROM pg_indexes WHERE {PLAIN} ORDER BY 1, 3, 2 LIMIT 3000"),
            &|r| DbObject::new("index", &s(r, 0), &s(r, 1), &s(r, 2), &s(r, 3)),
        );
        self.run(
            format!(
                "SELECT n.nspname::text, t.tgname::text, c.relname::text, pg_get_triggerdef(t.oid) FROM pg_trigger t \
                 JOIN pg_class c ON c.oid = t.tgrelid JOIN pg_namespace n ON n.oid = c.relnamespace \
                 WHERE NOT t.tgisinternal AND {USER_SCHEMA} ORDER BY 1, 3, 2 LIMIT 2000"
            ),
            &|r| DbObject::new("trigger", &s(r, 0), &s(r, 1), &s(r, 2), &s(r, 3)),
        );
    }

    /// Roles, and the groups beside the schemas. Clicking one shows its catalog row.
    fn per_database(&mut self) {
        self.run(
            "SELECT rolname::text, concat_ws(', ', CASE WHEN rolsuper THEN 'superuser' END, CASE WHEN rolcanlogin THEN 'login' END, CASE WHEN rolcreatedb THEN 'createdb' END) \
             FROM pg_roles WHERE rolname NOT LIKE 'pg\\_%' ORDER BY 1"
                .into(),
            &|r| DbObject::new("role", "", &s(r, 0), &s(r, 1), ""),
        );
        self.run("SELECT extname::text, extversion FROM pg_extension ORDER BY 1".into(), &|r| DbObject::new("extension", "", &s(r, 0), &s(r, 1), ""));
        self.run("SELECT evtname::text, evtevent::text || ' · ' || evtenabled::text FROM pg_event_trigger ORDER BY 1".into(), &|r| {
            DbObject::new("eventtrigger", "", &s(r, 0), &s(r, 1), &row_of("pg_event_trigger", "evtname", &s(r, 0)))
        });
        self.run("SELECT pubname::text, pg_get_userbyid(pubowner)::text FROM pg_publication ORDER BY 1".into(), &|r| {
            DbObject::new("publication", "", &s(r, 0), &s(r, 1), &row_of("pg_publication", "pubname", &s(r, 0)))
        });
        self.run("SELECT subname::text, pg_get_userbyid(subowner)::text FROM pg_subscription ORDER BY 1".into(), &|r| {
            DbObject::new("subscription", "", &s(r, 0), &s(r, 1), &row_of("pg_subscription", "subname", &s(r, 0)))
        });
        self.run("SELECT spcname::text, pg_get_userbyid(spcowner)::text || ' · ' || pg_size_pretty(pg_tablespace_size(spcname)) FROM pg_tablespace ORDER BY 1".into(), &|r| {
            DbObject::new("tablespace", "", &s(r, 0), &s(r, 1), &row_of("pg_tablespace", "spcname", &s(r, 0)))
        });
    }

    /// pgAgent jobs (only when the extension is installed), then the System Info catalogs.
    fn server_wide(&mut self) {
        self.run("SELECT jobname::text, CASE WHEN jobenabled THEN 'enabled' ELSE 'disabled' END FROM pgagent.pga_job ORDER BY 1".into(), &|r| {
            DbObject::new("job", "", &s(r, 0), &s(r, 1), &row_of("pgagent.pga_job", "jobname", &s(r, 0)))
        });
        self.run("SELECT amname::text, amtype::text FROM pg_am ORDER BY 1".into(), &|r| {
            DbObject::new("sys", "Access Methods", &s(r, 0), if s(r, 1) == "t" { "table" } else { "index" }, &row_of("pg_am", "amname", &s(r, 0)))
        });
        self.run(
            "SELECT enc::text FROM (SELECT DISTINCT pg_encoding_to_char(i) AS enc FROM generate_series(0, 60) i) x WHERE enc <> '' ORDER BY 1".into(),
            &|r| DbObject::new("sys", "Encodings", &s(r, 0), "", &format!("SELECT {} AS encoding, pg_char_to_encoding({0}) AS id", lit(&s(r, 0)))),
        );
        self.run("SELECT DISTINCT ON (collname) collname::text, collprovider::text FROM pg_collation ORDER BY collname LIMIT 3000".into(), &|r| {
            let prov = match s(r, 1).as_str() {
                "i" => "icu",
                "c" => "libc",
                "d" => "default",
                _ => "",
            };
            DbObject::new("sys", "Collations", &s(r, 0), prov, &row_of("pg_collation", "collname", &s(r, 0)))
        });
        self.run("SELECT lanname::text, CASE WHEN lanpltrusted THEN 'trusted' ELSE 'untrusted' END FROM pg_language ORDER BY 1".into(), &|r| {
            DbObject::new("sys", "Languages", &s(r, 0), &s(r, 1), &row_of("pg_language", "lanname", &s(r, 0)))
        });
        self.run(
            "SELECT name::text, default_version || CASE WHEN installed_version IS NOT NULL THEN ' · installed' ELSE '' END FROM pg_available_extensions ORDER BY 1".into(),
            &|r| DbObject::new("sys", "Available Extensions", &s(r, 0), &s(r, 1), &row_of("pg_available_extensions", "name", &s(r, 0))),
        );
    }
}

/// Each one is a query whose result opens in a tab.
fn tools() -> Vec<DbObject> {
    let tool = |name: &str, detail: &str, sql: &str| DbObject::new("tool", "", name, detail, sql);
    vec![
        tool(
            "Session Manager",
            "pg_stat_activity",
            "SELECT pid, usename AS user, datname AS database, application_name, client_addr, state, wait_event_type, wait_event, \
             backend_start, now() - query_start AS running_for, left(query, 300) AS query \
             FROM pg_stat_activity WHERE backend_type = 'client backend' ORDER BY query_start DESC NULLS LAST",
        ),
        tool(
            "Lock Manager",
            "pg_locks",
            "SELECT l.pid, a.usename AS user, l.locktype, l.mode, l.granted, l.relation::regclass::text AS relation, a.state, \
             left(a.query, 300) AS query FROM pg_locks l LEFT JOIN pg_stat_activity a ON a.pid = l.pid ORDER BY l.granted, l.pid",
        ),
        tool(
            "Database Statistics",
            "pg_stat_database",
            "SELECT datname AS database, numbackends AS connections, xact_commit, xact_rollback, blks_read, blks_hit, \
             tup_returned, tup_fetched, tup_inserted, tup_updated, tup_deleted, deadlocks, temp_files, stats_reset \
             FROM pg_stat_database WHERE datname IS NOT NULL ORDER BY datname",
        ),
        tool("Replication", "pg_stat_replication", "SELECT * FROM pg_stat_replication"),
        tool("Server Settings", "pg_settings", "SELECT name, setting, unit, category, short_desc, source, pending_restart FROM pg_settings ORDER BY category, name"),
    ]
}

//! What each database shows in the sidebar beyond tables: databases, sequences, routines, indexes,
//! triggers, users. JDBC metadata has no portable calls for these, so each flavor lists one catalog
//! query per kind. Every query returns four text columns: schema, name, detail, ddl (use '' for none).
//! Queries are best effort: one that fails (no privilege, old server) only hides its group.

use crate::{Connection, DbObject, Value};

/// `Microsoft SQL Server` (ODBC DBMS name) -> `sqlserver`.
pub fn flavor_of_dbms(name: &str) -> String {
    let l = name.to_ascii_lowercase();
    let f = if l.contains("sql server") {
        "sqlserver"
    } else if l.contains("postgres") {
        "postgresql"
    } else if l.contains("mariadb") {
        "mariadb"
    } else if l.contains("mysql") {
        "mysql"
    } else if l.contains("oracle") {
        "oracle"
    } else if l.contains("clickhouse") {
        "clickhouse"
    } else if l.contains("db2") {
        "db2"
    } else {
        ""
    };
    f.into()
}

/// Runs a flavor's catalog queries (best effort) and returns the objects they find, plus its tools.
/// `tablesize` rows are named like the table list names tables (`schema.table`, bare for `public`/none).
pub fn list(conn: &mut dyn Connection, flavor: &str) -> Vec<DbObject> {
    // A tool the user may not run (Oracle's v$ views need a grant) is left out instead of failing on click.
    let mut out: Vec<DbObject> =
        tools(flavor).iter().filter(|(_, _, sql)| conn.execute(sql, 1).is_ok()).map(|(n, d, sql)| DbObject::new("tool", "", n, d, sql)).collect();
    let text = |r: &[Value], i: usize| match r.get(i) {
        Some(Value::Text(t)) => t.trim().to_string(),
        Some(Value::Int(n)) => n.to_string(),
        _ => String::new(),
    };
    let schema_name = |s: String| if s.eq_ignore_ascii_case("public") { "public".to_string() } else { s };
    for (kind, sql) in queries(flavor) {
        let Ok(rs) = conn.execute(&sql, 3000) else { continue };
        out.extend(rs.rows.iter().filter(|r| !text(r, 1).is_empty()).map(|r| {
            let (s, n) = (text(r, 0), text(r, 1));
            match kind {
                "database" => DbObject::new(kind, "", &n, &text(r, 2), &text(r, 3)),
                "tablesize" => DbObject::new(kind, "", &if s.is_empty() || s.eq_ignore_ascii_case("public") { n } else { format!("{s}.{n}") }, &text(r, 2), ""),
                _ => DbObject::new(kind, &schema_name(s), &n, &text(r, 2), &text(r, 3)),
            }
        }));
    }
    out
}

/// Turns the `syschema` rows a flavor reports (Oracle lists the schemas it maintains) into a `system` flag on the
/// matching `schema` objects, so the sidebar can hide them. Call after the schema and catalog objects are joined.
pub fn mark_system(objects: &mut Vec<DbObject>) {
    let names: std::collections::HashSet<String> = objects.iter().filter(|o| o.kind == "syschema").map(|o| o.name.to_ascii_lowercase()).collect();
    objects.retain(|o| o.kind != "syschema");
    for o in objects.iter_mut().filter(|o| o.kind == "schema" && names.contains(&o.name.to_ascii_lowercase())) {
        o.detail = "system".into();
    }
}

/// `jdbc:sqlserver://...` -> `sqlserver`.
pub fn flavor_of(url: &str) -> String {
    url.strip_prefix("jdbc:").and_then(|r| r.split([':', ';']).next()).unwrap_or("").to_ascii_lowercase()
}

const PG_USER: &str = "n.nspname NOT LIKE 'pg\\_%' AND n.nspname <> 'information_schema'";
const ORA_USER: &str = "(SELECT username FROM all_users WHERE oracle_maintained = 'N')";

/// (kind, sql) pairs in display order for a flavor; empty for databases we have no catalog knowledge of.
pub fn queries(flavor: &str) -> Vec<(&'static str, String)> {
    let q = |k: &'static str, s: &str| (k, s.to_string());
    match flavor {
        "postgresql" => vec![
            q("database", "SELECT '', datname::text, concat_ws(' · ', CASE WHEN datname = current_database() THEN 'current' END, pg_size_pretty(pg_database_size(datname))), '' FROM pg_database WHERE NOT datistemplate AND has_database_privilege(datname, 'CONNECT') ORDER BY 2"),
            ("tablesize", format!("SELECT n.nspname::text, c.relname::text, pg_total_relation_size(c.oid)::text, '' FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE c.relkind IN ('r','m','p') AND {PG_USER}")),
            ("matview", format!("SELECT n.nspname::text, c.relname::text, '', '' FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE c.relkind = 'm' AND {PG_USER} ORDER BY 1, 2")),
            q("sequence", "SELECT schemaname::text, sequencename::text, '', '' FROM pg_sequences WHERE schemaname NOT LIKE 'pg\\_%' AND schemaname <> 'information_schema' ORDER BY 1, 2"),
            ("datatype", format!("SELECT n.nspname::text, t.typname::text, CASE t.typtype WHEN 'e' THEN 'enum' WHEN 'd' THEN 'domain' ELSE 'composite' END, 'SELECT * FROM pg_type WHERE oid = ' || t.oid FROM pg_type t JOIN pg_namespace n ON n.oid = t.typnamespace WHERE (t.typtype IN ('e','d') OR (t.typtype = 'c' AND EXISTS (SELECT 1 FROM pg_class c WHERE c.oid = t.typrelid AND c.relkind = 'c'))) AND {PG_USER} ORDER BY 1, 2")),
            ("function", format!("SELECT n.nspname::text, p.proname || '(' || pg_get_function_identity_arguments(p.oid) || ')', '', pg_get_functiondef(p.oid) FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace WHERE {PG_USER} AND p.prokind = 'f' AND NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.objid = p.oid AND d.deptype = 'e') ORDER BY 1, 2")),
            ("procedure", format!("SELECT n.nspname::text, p.proname || '(' || pg_get_function_identity_arguments(p.oid) || ')', '', pg_get_functiondef(p.oid) FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace WHERE {PG_USER} AND p.prokind = 'p' ORDER BY 1, 2")),
            q("index", "SELECT schemaname::text, indexname::text, tablename::text || CASE WHEN EXISTS (SELECT 1 FROM pg_constraint k JOIN pg_class x ON x.oid = k.conindid JOIN pg_namespace n ON n.oid = x.relnamespace WHERE k.contype IN ('p','u','x') AND x.relname = indexname AND n.nspname = schemaname) THEN ' - constraint' ELSE '' END, indexdef FROM pg_indexes WHERE schemaname NOT LIKE 'pg\\_%' AND schemaname <> 'information_schema' ORDER BY 1, 3, 2"),
            ("trigger", format!("SELECT n.nspname::text, t.tgname::text, c.relname::text, pg_get_triggerdef(t.oid) FROM pg_trigger t JOIN pg_class c ON c.oid = t.tgrelid JOIN pg_namespace n ON n.oid = c.relnamespace WHERE NOT t.tgisinternal AND {PG_USER} ORDER BY 1, 3, 2")),
            ("foreigntable", format!("SELECT n.nspname::text, c.relname::text, '', 'SELECT * FROM ' || quote_ident(n.nspname) || '.' || quote_ident(c.relname) FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE c.relkind = 'f' AND {PG_USER} ORDER BY 1, 2")),
            ("aggregate", format!("SELECT n.nspname::text, p.proname || '(' || pg_get_function_identity_arguments(p.oid) || ')', '', 'SELECT * FROM pg_aggregate WHERE aggfnoid = ' || p.oid FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace WHERE p.prokind = 'a' AND {PG_USER} ORDER BY 1, 2")),
            q("sys", "SELECT 'Languages', lanname::text, CASE WHEN lanpltrusted THEN 'trusted' ELSE 'untrusted' END, 'SELECT * FROM pg_language' FROM pg_language ORDER BY 2"),
            q("sys", "SELECT 'Access Methods', amname::text, CASE amtype WHEN 't' THEN 'table' ELSE 'index' END, 'SELECT * FROM pg_am' FROM pg_am ORDER BY 2"),
            q("role", "SELECT '', rolname::text, concat_ws(', ', CASE WHEN rolsuper THEN 'superuser' END, CASE WHEN rolcanlogin THEN 'login' END), '' FROM pg_roles WHERE rolname NOT LIKE 'pg\\_%' ORDER BY 2"),
            q("extension", "SELECT '', extname::text, extversion, '' FROM pg_extension ORDER BY 2"),
        ],
        "sqlserver" => vec![
            q("database", "SELECT '', name, CASE WHEN name = DB_NAME() THEN 'current' ELSE '' END, '' FROM sys.databases ORDER BY name"),
            q("tablesize", "SELECT SCHEMA_NAME(t.schema_id), t.name, CAST(SUM(ps.reserved_page_count) * 8192 AS varchar(30)), '' FROM sys.tables t JOIN sys.dm_db_partition_stats ps ON ps.object_id = t.object_id WHERE t.is_ms_shipped = 0 GROUP BY t.schema_id, t.name"),
            q("sequence", "SELECT SCHEMA_NAME(schema_id), name, '', '' FROM sys.sequences ORDER BY 1, 2"),
            q("synonym", "SELECT SCHEMA_NAME(schema_id), name, base_object_name, 'CREATE SYNONYM ' + QUOTENAME(SCHEMA_NAME(schema_id)) + '.' + QUOTENAME(name) + ' FOR ' + base_object_name FROM sys.synonyms ORDER BY 1, 2"),
            q("datatype", "SELECT SCHEMA_NAME(schema_id), name, TYPE_NAME(system_type_id), 'CREATE TYPE ' + QUOTENAME(SCHEMA_NAME(schema_id)) + '.' + QUOTENAME(name) + ' FROM ' + TYPE_NAME(system_type_id) FROM sys.types WHERE is_user_defined = 1 ORDER BY 1, 2"),
            q("function", "SELECT SCHEMA_NAME(schema_id), name, '', OBJECT_DEFINITION(object_id) FROM sys.objects WHERE type IN ('FN','IF','TF') AND is_ms_shipped = 0 ORDER BY 1, 2"),
            q("procedure", "SELECT SCHEMA_NAME(schema_id), name, '', OBJECT_DEFINITION(object_id) FROM sys.objects WHERE type = 'P' AND is_ms_shipped = 0 ORDER BY 1, 2"),
            q("index", "SELECT SCHEMA_NAME(t.schema_id), i.name, t.name + CASE WHEN i.is_primary_key = 1 OR i.is_unique_constraint = 1 THEN ' - constraint' WHEN i.is_unique = 1 THEN ' - unique' ELSE '' END, '' FROM sys.indexes i JOIN sys.tables t ON t.object_id = i.object_id WHERE i.name IS NOT NULL AND t.is_ms_shipped = 0 ORDER BY 1, t.name, i.name"),
            q("trigger", "SELECT SCHEMA_NAME(o.schema_id), tr.name, o.name, OBJECT_DEFINITION(tr.object_id) FROM sys.triggers tr JOIN sys.objects o ON o.object_id = tr.parent_id WHERE tr.is_ms_shipped = 0 AND tr.parent_class = 1 ORDER BY 1, 3, 2"),
            q("externaltable", "SELECT SCHEMA_NAME(schema_id), name, '', 'SELECT * FROM ' + QUOTENAME(SCHEMA_NAME(schema_id)) + '.' + QUOTENAME(name) FROM sys.external_tables ORDER BY 1, 2"),
            q("dbtrigger", "SELECT '', name, '', OBJECT_DEFINITION(object_id) FROM sys.triggers WHERE parent_class = 0 AND is_ms_shipped = 0 ORDER BY name"),
            q("login", "SELECT '', name, type_desc, '' FROM sys.server_principals WHERE type IN ('S','U','G') AND name NOT LIKE '##%' ORDER BY name"),
            q("role", "SELECT '', name, '', '' FROM sys.server_principals WHERE type = 'R' AND name NOT LIKE '##%' ORDER BY name"),
        ],
        "mariadb" | "mysql" => vec![
            q("database", "SELECT '', schema_name, CASE WHEN schema_name = DATABASE() THEN 'current' ELSE '' END, '' FROM information_schema.schemata ORDER BY 2"),
            q("tablesize", "SELECT '', table_name, CAST(data_length + index_length AS CHAR), '' FROM information_schema.tables WHERE table_schema = DATABASE() AND table_type = 'BASE TABLE'"),
            q("sequence", "SELECT '', table_name, '', '' FROM information_schema.tables WHERE table_schema = DATABASE() AND table_type = 'SEQUENCE' ORDER BY 2"),
            q("function", "SELECT '', routine_name, '', routine_definition FROM information_schema.routines WHERE routine_schema = DATABASE() AND routine_type = 'FUNCTION' ORDER BY 2"),
            q("procedure", "SELECT '', routine_name, '', routine_definition FROM information_schema.routines WHERE routine_schema = DATABASE() AND routine_type = 'PROCEDURE' ORDER BY 2"),
            q("index", "SELECT '', index_name, CONCAT(table_name, ' (', GROUP_CONCAT(column_name ORDER BY seq_in_index), ')'), '' FROM information_schema.statistics WHERE table_schema = DATABASE() AND index_name <> 'PRIMARY' GROUP BY table_name, index_name ORDER BY table_name, index_name"),
            q("trigger", "SELECT '', trigger_name, event_object_table, action_statement FROM information_schema.triggers WHERE trigger_schema = DATABASE() ORDER BY 2"),
            q("event", "SELECT '', event_name, status, event_definition FROM information_schema.events WHERE event_schema = DATABASE() ORDER BY 2"),
            q("user", "SELECT '', CONCAT(user, '@', host), '', '' FROM mysql.user ORDER BY 2"),
            q("sys", "SELECT 'Storage Engines', engine, support, 'SELECT * FROM information_schema.engines' FROM information_schema.engines ORDER BY 2"),
            q("sys", "SELECT 'Charsets', character_set_name, default_collate_name, 'SELECT * FROM information_schema.character_sets' FROM information_schema.character_sets ORDER BY 2"),
            q("sys", "SELECT 'Collations', collation_name, character_set_name, 'SELECT * FROM information_schema.collations' FROM information_schema.collations ORDER BY 2"),
            q("sys", "SELECT 'Plugins', plugin_name, plugin_status, 'SELECT * FROM information_schema.plugins' FROM information_schema.plugins ORDER BY 2"),
        ],
        "oracle" => vec![
            q("tablesize", "SELECT USER, segment_name, TO_CHAR(SUM(bytes)), '' FROM user_segments WHERE segment_type = 'TABLE' GROUP BY segment_name"),
            q("syschema", "SELECT '', username, '', '' FROM all_users WHERE oracle_maintained = 'Y'"),
            ("matview", format!("SELECT owner, mview_name, '', '' FROM all_mviews WHERE owner IN {ORA_USER} ORDER BY 1, 2")),
            ("sequence", format!("SELECT sequence_owner, sequence_name, '', '' FROM all_sequences WHERE sequence_owner IN {ORA_USER} ORDER BY 1, 2")),
            ("function", format!("SELECT owner, object_name, '', '' FROM all_objects WHERE object_type = 'FUNCTION' AND owner IN {ORA_USER} ORDER BY 1, 2")),
            ("procedure", format!("SELECT owner, object_name, '', '' FROM all_objects WHERE object_type = 'PROCEDURE' AND owner IN {ORA_USER} ORDER BY 1, 2")),
            ("index", format!("SELECT owner, index_name, table_name || CASE WHEN (owner, index_name) IN (SELECT NVL(index_owner, owner), index_name FROM all_constraints WHERE constraint_type IN ('P', 'U') AND index_name IS NOT NULL) THEN ' - constraint' WHEN uniqueness = 'UNIQUE' THEN ' - unique' ELSE '' END, '' FROM all_indexes WHERE owner IN {ORA_USER} ORDER BY 1, 3, 2")),
            ("trigger", format!("SELECT owner, trigger_name, table_name, '' FROM all_triggers WHERE owner IN {ORA_USER} ORDER BY 1, 3, 2")),
            ("synonym", format!("SELECT owner, synonym_name, table_owner || '.' || table_name, '' FROM all_synonyms WHERE owner IN {ORA_USER} ORDER BY 1, 2")),
            ("datatype", format!("SELECT owner, type_name, typecode, '' FROM all_types WHERE owner IN {ORA_USER} ORDER BY 1, 2")),
            ("package", format!("SELECT owner, object_name, '', '' FROM all_objects WHERE object_type = 'PACKAGE' AND owner IN {ORA_USER} ORDER BY 1, 2")),
            ("user", "SELECT '', username, '', '' FROM all_users WHERE oracle_maintained = 'N' ORDER BY 2".to_string()),
            q("tablespace", "SELECT '', tablespace_name, status, '' FROM user_tablespaces ORDER BY 2"),
        ],
        "clickhouse" => vec![
            q("database", "SELECT '', name, CASE WHEN name = currentDatabase() THEN 'current' ELSE '' END, '' FROM system.databases ORDER BY name"),
            q("tablesize", "SELECT database, name, toString(total_bytes), '' FROM system.tables WHERE total_bytes IS NOT NULL AND database NOT IN ('system','INFORMATION_SCHEMA','information_schema')"),
            q("dictionary", "SELECT database, name, status, 'SELECT * FROM system.dictionaries' FROM system.dictionaries ORDER BY 1, 2"),
            q("user", "SELECT '', name, storage, '' FROM system.users ORDER BY name"),
            q("sys", "SELECT 'Table Engines', name, '', 'SELECT * FROM system.table_engines' FROM system.table_engines ORDER BY name"),
            q("sys", "SELECT 'Data Types', name, '', 'SELECT * FROM system.data_type_families' FROM system.data_type_families ORDER BY name"),
            q("role", "SELECT '', name, '', '' FROM system.roles ORDER BY name"),
        ],
        "db2" => vec![
            // Sizes come from the admin view (KB per object kind); the user's own tables only.
            q("tablesize", "SELECT TRIM(tabschema), tabname, CAST((data_object_p_size + index_object_p_size + long_object_p_size + lob_object_p_size + xml_object_p_size) * 1024 AS VARCHAR(30)), '' FROM TABLE(sysproc.admin_get_tab_info('', '')) WHERE tabschema NOT LIKE 'SYS%' AND tabschema NOT IN ('NULLID', 'SQLJ')"),
            q("function", "SELECT TRIM(routineschema), routinename, '', '' FROM syscat.routines WHERE routinetype = 'F' AND routineschema NOT LIKE 'SYS%' AND routineschema NOT IN ('NULLID', 'SQLJ') ORDER BY 1, 2"),
            q("procedure", "SELECT TRIM(routineschema), routinename, '', '' FROM syscat.routines WHERE routinetype = 'P' AND routineschema NOT LIKE 'SYS%' AND routineschema NOT IN ('NULLID', 'SQLJ') ORDER BY 1, 2"),
            q("sequence", "SELECT TRIM(seqschema), seqname, '', '' FROM syscat.sequences WHERE seqtype = 'S' AND seqschema NOT LIKE 'SYS%' ORDER BY 1, 2"),
            q("synonym", "SELECT TRIM(tabschema), tabname, base_tabname, '' FROM syscat.tables WHERE type = 'A' AND tabschema NOT LIKE 'SYS%' ORDER BY 1, 2"),
            q("index", "SELECT TRIM(indschema), indname, tabname || CASE WHEN system_required <> 0 THEN ' - constraint' ELSE '' END, '' FROM syscat.indexes WHERE indschema NOT LIKE 'SYS%' ORDER BY 1, 3, 2"),
            q("trigger", "SELECT TRIM(trigschema), trigname, tabname, text FROM syscat.triggers WHERE trigschema NOT LIKE 'SYS%' ORDER BY 1, 3, 2"),
        ],
        "h2" => vec![
            q("sequence", "SELECT sequence_schema, sequence_name, '', '' FROM information_schema.sequences WHERE sequence_schema <> 'INFORMATION_SCHEMA' ORDER BY 1, 2"),
            q("index", "SELECT index_schema, index_name, table_name || CASE WHEN (index_schema, index_name) IN (SELECT index_schema, index_name FROM information_schema.table_constraints WHERE index_name IS NOT NULL AND constraint_type <> 'FOREIGN KEY') THEN ' - constraint' ELSE '' END, '' FROM information_schema.indexes WHERE index_schema <> 'INFORMATION_SCHEMA' ORDER BY 1, 3, 2"),
            q("trigger", "SELECT trigger_schema, trigger_name, event_object_table, '' FROM information_schema.triggers WHERE trigger_schema <> 'INFORMATION_SCHEMA' ORDER BY 1, 3, 2"),
        ],
        _ => vec![],
    }
}

/// Administer entries: (name, detail, query). Each opens its query's result in a tab.
pub fn tools(flavor: &str) -> &'static [(&'static str, &'static str, &'static str)] {
    match flavor {
        "postgresql" => &[
            ("Session Manager", "pg_stat_activity", "SELECT pid, usename, datname, state, wait_event, query_start, query FROM pg_stat_activity ORDER BY pid"),
            ("Lock Manager", "pg_locks", "SELECT l.pid, l.locktype, l.mode, l.granted, c.relname FROM pg_locks l LEFT JOIN pg_class c ON c.oid = l.relation ORDER BY l.pid"),
        ],
        "sqlserver" => &[
            ("Sessions", "dm_exec_sessions", "SELECT session_id, login_name, host_name, program_name, status, cpu_time, reads, writes FROM sys.dm_exec_sessions WHERE is_user_process = 1"),
            ("Lock Manager", "dm_tran_locks", "SELECT request_session_id, resource_type, resource_database_id, request_mode, request_status FROM sys.dm_tran_locks"),
        ],
        "mariadb" | "mysql" => &[
            ("Session Manager", "processlist", "SHOW FULL PROCESSLIST"),
            ("Server Status", "global status", "SHOW GLOBAL STATUS"),
            ("Server Variables", "global variables", "SHOW GLOBAL VARIABLES"),
            ("InnoDB Status", "engine status", "SHOW ENGINE INNODB STATUS"),
        ],
        "oracle" => &[
            ("Session Manager", "v$session", "SELECT sid, serial#, username, status, osuser, machine, program FROM v$session WHERE type = 'USER'"),
            ("Lock Manager", "v$lock", "SELECT sid, type, lmode, request, block FROM v$lock WHERE type IN ('TM','TX')"),
        ],
        "clickhouse" => &[
            ("Session Manager", "system.processes", "SELECT query_id, user, elapsed, read_rows, query FROM system.processes"),
            ("Server Settings", "system.settings", "SELECT name, value, changed FROM system.settings"),
        ],
        "db2" => &[("Session Manager", "mon_get_connection", "SELECT application_handle, application_name, client_hostname FROM TABLE(MON_GET_CONNECTION(CAST(NULL AS BIGINT), -1))")],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odbc_dbms_names_map_to_flavors() {
        for (name, want) in [("Microsoft SQL Server", "sqlserver"), ("PostgreSQL", "postgresql"), ("MySQL", "mysql"), ("MariaDB", "mariadb"), ("Oracle", "oracle"), ("DB2/NT64", "db2"), ("ClickHouse", "clickhouse"), ("SQLite", "")] {
            assert_eq!(flavor_of_dbms(name), want, "{name}");
        }
    }

    #[test]
    fn flavor_comes_from_the_url() {
        assert_eq!(flavor_of("jdbc:sqlserver://;serverName=localhost;databaseName=master"), "sqlserver");
        assert_eq!(flavor_of("jdbc:postgresql://h:5432/d"), "postgresql");
        assert_eq!(flavor_of("jdbc:h2:mem:x"), "h2");
        assert_eq!(flavor_of("garbage"), "");
    }

    #[test]
    fn every_flavor_lists_known_kinds_once() {
        for f in ["postgresql", "sqlserver", "mariadb", "oracle", "clickhouse", "db2", "h2"] {
            let q = queries(f);
            assert!(!q.is_empty(), "{f}");
            let mut sqls: Vec<_> = q.iter().map(|(_, s)| s.as_str()).collect();
            sqls.sort();
            sqls.dedup();
            assert_eq!(sqls.len(), q.len(), "{f} repeats a query");
        }
        assert!(queries("unknown").is_empty());
    }
}

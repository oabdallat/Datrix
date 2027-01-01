//! DuckDB files, with the engine built in.

mod code;
mod keys;
mod value;

use code::{body, reads, returning};
use datrix_core::*;
use duckdb::arrow::datatypes::{DataType, Schema};
use duckdb::{AccessMode, Config, params};
use std::collections::HashMap;
use std::time::Instant;

pub struct DuckDbDriver;

impl Driver for DuckDbDriver {
    fn id(&self) -> &'static str {
        "duckdb"
    }
    fn display_name(&self) -> &'static str {
        "DuckDB"
    }
    fn fields(&self) -> Vec<FieldSpec> {
        datrix_core::known_fields("duckdb")
    }
    fn connect(&self, cfg: &ConnectionConfig) -> Result<Box<dyn Connection>> {
        // An empty path is a mistake, not a request for a throwaway database: that must be typed.
        let path = cfg.options.get("path").map(|p| p.trim()).filter(|p| !p.is_empty()).ok_or_else(|| Error::Connect("Database file is empty: pick a file, or type :memory: for a throwaway database".into()))?;
        // Several programs can read a file at once, but only while none may write. (A database in memory cannot be opened so.)
        let mode = if cfg.read_only() && path != ":memory:" { AccessMode::ReadOnly } else { AccessMode::Automatic };
        let open = || duckdb::Connection::open_with_flags(path, Config::default().access_mode(mode)?);
        let conn = open().map_err(|e| Error::Connect(in_use(message(e))))?;
        // The plugin host passes no USERPROFILE on, where DuckDB keeps its extensions and which `~` stands for.
        #[cfg(windows)]
        if let Some(home) = std::env::var_os("LOCALAPPDATA").as_deref().and_then(|p| std::path::Path::new(p).ancestors().nth(2)) {
            let _ = conn.execute_batch(&format!("SET home_directory = {}", Dialect::Ansi.quote_str(&home.to_string_lossy())));
        }
        Ok(Box::new(DuckConn(conn)))
    }
}

struct DuckConn(duckdb::Connection);

fn message(e: duckdb::Error) -> String {
    match e {
        duckdb::Error::DuckDBFailure(_, None) => "there is no statement to run".into(),
        duckdb::Error::DuckDBFailure(_, Some(m)) => m,
        e => e.to_string(),
    }
}

/// Linux and macOS say "Could not set lock on file", Windows "being used by another process".
fn in_use(e: String) -> String {
    if !e.contains("set lock on file") && !e.contains("used by another process") {
        return e;
    }
    format!("Another program or another Datrix connection has this file open, and DuckDB lets only one in that may write. Close it there, or make every connection to this file Read-only.\n\n{e}")
}

fn q(e: duckdb::Error) -> Error {
    Error::Query(message(e))
}

/// With its schema even if that is `public`, which [`TableRef::new`] leaves out: here `main` is the one that goes without saying.
fn table(schema: &str, name: &str) -> TableRef {
    TableRef { schema: Some(schema.into()), name: name.into() }
}

/// How a statement is run.
enum Plan {
    /// Anything but a single query: a write has to run to its end, however few of its rows are wanted.
    Other,
    Query,
    /// A query with columns that DuckDB itself has to turn into text: this statement does, for columns of these names.
    Cast(String, Vec<String>),
}

/// Types that [`value::column`] reads as they are.
fn plain(ty: &str) -> bool {
    matches!(ty, "BOOLEAN" | "TINYINT" | "SMALLINT" | "INTEGER" | "BIGINT" | "HUGEINT" | "UTINYINT" | "USMALLINT" | "UINTEGER" | "UBIGINT" | "FLOAT" | "DOUBLE" | "VARCHAR" | "BLOB" | "\"NULL\"")
}

/// Whether the statement answers with nothing but the number of rows it changed (or, for `SET` and the like, nothing).
fn only_counts(s: &Schema) -> bool {
    let [f] = &s.fields()[..] else { return false };
    // (A table with a trigger answers with `count_star()`.)
    matches!((f.name().as_str(), f.data_type()), ("Count" | "count_star()", DataType::Int64) | ("Success", DataType::Boolean))
}

impl DuckConn {
    /// `sql` has been prepared, so it is right. Nothing here may fail in DuckDB: every error, also one of syntax, ends the
    /// user's transaction. That is why it is first asked, by a function that only parses, whether it is one query.
    fn plan(&self, sql: &str) -> Result<Plan> {
        let body = body(sql);
        let describe = format!("SELECT column_name, column_type FROM (DESCRIBE {body}\n)");
        // (An error here is an earlier one's: only ROLLBACK runs then.)
        let one = "SELECT coalesce(json_array_length(json_serialize_sql(?::VARCHAR)->'statements') = 1, false)";
        let is_query = |text: &str| self.0.query_row(one, params![text], |r| r.get(0)).unwrap_or(false);
        // (Both: DESCRIBE COMMIT asks for a table of that name.)
        if returning(sql) || !is_query(sql) || !is_query(&describe) {
            return Ok(Plan::Other);
        }
        let mut st = self.0.prepare(&describe).map_err(q)?;
        let columns = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).and_then(Iterator::collect::<duckdb::Result<Vec<_>>>).map_err(q)?;
        if columns.iter().all(|(_, ty)| plain(ty)) {
            return Ok(Plan::Query);
        }
        let list: Vec<String> = columns.iter().enumerate().map(|(i, (_, ty))| if plain(ty) { format!("c{i}") } else { format!("CAST(c{i} AS VARCHAR)") }).collect();
        let names: Vec<String> = (0..columns.len()).map(|i| format!("c{i}")).collect();
        let cast = format!("SELECT {} FROM ({body}\n) AS datrix_text({})", list.join(", "), names.join(", "));
        Ok(Plan::Cast(cast, columns.into_iter().map(|(n, _)| n).collect()))
    }

    /// Rows of a catalog query, as text.
    fn catalog(&mut self, sql: &str) -> Result<Vec<Vec<String>>> {
        let text = |v: Value| if v == Value::Null { String::new() } else { v.to_string() };
        Ok(self.execute(sql, usize::MAX)?.rows.into_iter().map(|r| r.into_iter().map(text).collect()).collect())
    }
}

impl Connection for DuckConn {
    fn canceller(&self) -> Option<Canceller> {
        let h = self.0.interrupt_handle();
        Some(std::sync::Arc::new(move || h.interrupt()))
    }

    fn execute(&mut self, sql: &str, limit: usize) -> Result<ResultSet> {
        collect(|sink| self.stream(sql, limit, sink))
    }

    fn stream(&mut self, sql: &str, limit: usize, sink: Sink) -> Result<StreamEnd> {
        let start = Instant::now();
        let mut st = self.0.prepare(sql).map_err(q)?;
        let plan = self.plan(sql)?;
        // (PIVOT is a query that the plan does not know.)
        let may_stop = !matches!(plan, Plan::Other) || reads(sql);
        let mut names = None;
        if let Plan::Cast(cast, own) = plan {
            st = self.0.prepare(&cast).map_err(q)?;
            names = Some(own);
        }
        let batches = st.stream_arrow([]).map_err(q)?;
        let schema = batches.get_schema();
        if !may_stop && !returning(sql) && only_counts(&schema) {
            let mut n = 0;
            for b in batches {
                for v in value::column(b.map_err(q)?.column(0))? {
                    n += if let Value::Int(i) = v { i as u64 } else { 0 };
                }
            }
            return Ok(emit(ResultSet { affected: Some(n), elapsed_ms: start.elapsed().as_millis(), ..Default::default() }, sink));
        }
        let mut head = names.unwrap_or_else(|| schema.fields().iter().map(|f| f.name().clone()).collect());
        let (mut sent, mut seen, mut truncated) = (0, 0, false);
        for b in batches {
            let b = b.map_err(q)?;
            seen += b.num_rows() as u64;
            if !truncated {
                let take = b.num_rows().min(limit - sent);
                truncated = take < b.num_rows();
                sent += take;
                let mut rows = value::rows(&b.slice(0, take))?.into_iter().peekable();
                while rows.peek().is_some() {
                    let part = Batch { columns: std::mem::take(&mut head), rows: rows.by_ref().take(BATCH_ROWS).collect() };
                    if sink(part).is_break() {
                        truncated = true;
                        break;
                    }
                }
            }
            if truncated && may_stop {
                break;
            }
        }
        if !head.is_empty() {
            let _ = sink(Batch { columns: head, rows: vec![] });
        }
        Ok(StreamEnd { affected: (truncated && !may_stop).then_some(seen), elapsed_ms: start.elapsed().as_millis(), truncated })
    }

    fn tables(&mut self) -> Result<Vec<TableInfo>> {
        let rows = self.catalog(
            "SELECT schema_name, table_name, 'table' FROM duckdb_tables() WHERE database_name = current_database() AND NOT internal \
             UNION ALL SELECT schema_name, view_name, 'view' FROM duckdb_views() WHERE database_name = current_database() AND NOT internal ORDER BY 1, 2",
        )?;
        Ok(rows.into_iter().map(|r| TableInfo { name: table(&r[0], &r[1]), is_view: r[2] == "view" }).collect())
    }

    /// Each kind is best effort, as in the other drivers. (But an error ends the user's transaction: no query may count on luck.)
    fn objects(&mut self) -> Result<Vec<DbObject>> {
        let mut out = vec![];
        for (kind, sql) in OBJECTS {
            let rows = self.catalog(sql).unwrap_or_default();
            out.extend(rows.iter().map(|r| DbObject::new(kind, &r[0], &r[1], &r[2], &r[3])));
        }
        out.extend(TOOLS.iter().map(|(name, detail, sql)| DbObject::new("tool", "", name, detail, sql)));
        Ok(out)
    }

    fn columns(&mut self, table: &TableRef) -> Result<Vec<ColumnInfo>> {
        let lit = |s: &str| Dialect::Ansi.quote_str(s);
        let schema = table.schema.as_deref().map_or_else(|| "current_schema()".to_string(), lit);
        let rows = self.catalog(&format!(
            "SELECT c.column_name, c.data_type, c.is_nullable, c.database_name, c.schema_name, EXISTS (SELECT 1 FROM duckdb_tables() t WHERE t.database_name = c.database_name AND t.table_oid = c.table_oid AND t.has_primary_key) \
             FROM duckdb_columns() c WHERE c.database_name = current_database() AND c.schema_name = {schema} AND c.table_name = {} ORDER BY c.column_index",
            lit(&table.name)
        ))?;
        // (Not from `duckdb_constraints()`: see `foreign_keys`.)
        let keys = match rows.first() {
            Some(r) if r[5] == "true" => {
                let name = [&r[3], &r[4], &table.name].map(|n| Dialect::DuckDb.quote_ident(n)).join(".");
                self.catalog(&format!("SELECT name FROM pragma_table_info({}) WHERE pk", lit(&name)))?
            }
            _ => vec![],
        };
        Ok(rows.into_iter().map(|r| ColumnInfo { primary_key: keys.iter().any(|k| k[0] == r[0]), name: r[0].clone(), data_type: r[1].clone(), nullable: r[2] == "true" }).collect())
    }

    /// From the text of the tables: `duckdb_constraints()` fails if a check calls a macro it cannot find, which would end the
    /// user's transaction.
    fn foreign_keys(&mut self) -> Result<Vec<ForeignKey>> {
        let tables = self.catalog("SELECT schema_name, table_name, sql FROM duckdb_tables() WHERE database_name = current_database() AND NOT internal AND contains(sql, 'FOREIGN KEY') ORDER BY 1, 2")?;
        if tables.is_empty() {
            return Ok(vec![]);
        }
        // A key has the names as they were typed, in any letter case.
        let all = self.catalog("SELECT schema_name, table_name, column_name FROM duckdb_columns() WHERE database_name = current_database()")?;
        let real: HashMap<[String; 3], &Vec<String>> = all.iter().map(|r| ([r[0].clone(), r[1].to_ascii_lowercase(), r[2].to_ascii_lowercase()], r)).collect();
        let mut out = vec![];
        for t in &tables {
            for (columns, parent, ref_columns) in keys::foreign(&t[2]) {
                let of = |table: &str, c: &String| real.get(&[t[0].clone(), table.to_ascii_lowercase(), c.to_ascii_lowercase()]).copied();
                let named = |table: &str, list: &[String]| list.iter().map(|c| of(table, c).map_or_else(|| c.clone(), |r| r[2].clone())).collect();
                // (It cannot lead to another schema.)
                let ref_table = ref_columns.first().and_then(|c| of(&parent, c)).map_or(parent.as_str(), |r| r[1].as_str());
                out.push(ForeignKey { table: table(&t[0], &t[1]), columns: named(&t[1], &columns), ref_table: table(&t[0], ref_table), ref_columns: named(&parent, &ref_columns) });
            }
        }
        Ok(out)
    }
}

/// (kind, its query: schema, name, detail, source).
const OBJECTS: &[(&str, &str)] = &[
    ("schema", "SELECT '', schema_name, '', '' FROM duckdb_schemas() WHERE database_name = current_database() ORDER BY 2"),
    (
        "sequence",
        "SELECT schema_name, sequence_name, 'next ' || coalesce(last_value::HUGEINT + increment_by, start_value), sql FROM duckdb_sequences() WHERE database_name = current_database() ORDER BY 1, 2",
    ),
    (
        "datatype",
        "SELECT schema_name, type_name, lower(logical_type), 'SELECT * FROM duckdb_types() WHERE type_oid = ' || type_oid FROM duckdb_types() WHERE database_name = current_database() AND NOT internal ORDER BY 1, 2",
    ),
    (
        // The catalog does not tell the defaults of a macro's parameters, so there is no CREATE MACRO that could be trusted.
        "function",
        "SELECT schema_name, function_name, any_value(CASE function_type WHEN 'table_macro' THEN 'table ' ELSE '' END) || string_agg('(' || array_to_string(parameters, ', ') || ')', ' '), \
         'SELECT function_type, parameters, macro_definition FROM duckdb_functions() WHERE function_oid = ' || any_value(function_oid) \
         FROM duckdb_functions() WHERE database_name = current_database() AND NOT internal GROUP BY 1, 2 ORDER BY 1, 2",
    ),
    ("index", "SELECT schema_name, index_name, table_name || CASE WHEN is_unique THEN ' - unique' ELSE '' END, sql FROM duckdb_indexes() WHERE database_name = current_database() ORDER BY 1, 3, 2"),
    ("trigger", "SELECT schema_name, trigger_name, table_name, sql FROM duckdb_triggers() WHERE database_name = current_database() ORDER BY 1, 3, 2"),
];

/// (name, what it shows, statement).
const TOOLS: &[(&str, &str, &str)] = &[
    ("Database size", "file, blocks and memory", "PRAGMA database_size"),
    ("Attached databases", "files open in this session", "SELECT * FROM duckdb_databases() WHERE NOT internal"),
    ("Extensions", "installed and available", "SELECT extension_name, loaded, installed, description FROM duckdb_extensions() ORDER BY installed DESC, extension_name"),
    ("Settings", "every setting and its value", "SELECT * FROM duckdb_settings() ORDER BY name"),
    ("Memory", "what uses it now", "SELECT * FROM duckdb_memory() ORDER BY memory_usage_bytes DESC"),
];

#[cfg(test)]
mod tests;

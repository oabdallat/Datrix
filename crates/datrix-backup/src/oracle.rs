//! Backup and restore of one Oracle schema with Oracle's own Data Pump, started through SQL. Data Pump writes its file on
//! the server; it is brought here, or sent there, over the same connection, as text.

use crate::archive::{self, Manifest, Writer};
use crate::{Control, Engine, STOPPED};
use datrix_core::{Connection, Dialect, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

const DUMP: &str = "schema.dmp";
/// Bytes in one row when a file is read, and rows in one query.
const ROW: u64 = 2000;
const ROWS: u64 = 5000;
/// Bytes in one PUT_RAW (at most 32 767), and in one statement.
const RAW: usize = 15_000;
const BLOCK: usize = 60_000;
/// What a restore leaves to the target: the account and its rights; and jobs, which would start to run there.
const LEFT_OUT: &str = "'USER', 'SYSTEM_GRANT', 'ROLE_GRANT', 'DEFAULT_ROLE', 'TABLESPACE_QUOTA', 'PROCOBJ'";

/// Version of the server's time zone file. Everyone may read it.
const ZONES: &str = "SELECT property_value FROM database_properties WHERE property_name = 'DST_PRIMARY_TT_VERSION'";

fn q(s: &str) -> String {
    Dialect::Fetch.quote_str(s)
}

/// Rows of text; NULL is empty, as in Oracle.
pub(crate) fn rows(c: &mut dyn Connection, sql: &str, limit: usize) -> Result<Vec<Vec<String>>, String> {
    let rs = c.execute(sql, limit).map_err(|e| e.to_string())?;
    if rs.truncated {
        return Err("the server has more to say than expected".into());
    }
    Ok(rs.rows.into_iter().map(|r| r.into_iter().map(|v| if v == Value::Null { String::new() } else { v.to_string() }).collect()).collect())
}

pub(crate) fn first(c: &mut dyn Connection, sql: &str) -> Result<String, String> {
    rows(c, sql, 1)?.into_iter().next().and_then(|r| r.into_iter().next()).ok_or_else(|| "the server gave no answer".into())
}

pub(crate) fn number(c: &mut dyn Connection, sql: &str) -> Result<u64, String> {
    first(c, sql)?.trim().parse().map_err(|_| "the server gave no number".into())
}

fn run(c: &mut dyn Connection, sql: &str) -> Result<(), String> {
    c.execute(sql, 1).map(|_| ()).map_err(|e| e.to_string())
}

/// A name nothing else on the server has: `DTX_676A1B2C_9F3E`.
pub(crate) fn unique(prefix: &str) -> String {
    use std::hash::{BuildHasher, Hasher};
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let random = std::collections::hash_map::RandomState::new().build_hasher().finish() as u16;
    format!("{prefix}_{secs:X}_{random:04X}")
}

/// What a Data Pump job says it did. Its state proves nothing: it is COMPLETED with failed objects too.
#[derive(Debug, Default, PartialEq)]
struct Log {
    /// Rows of each table, its partitions added up.
    rows: BTreeMap<String, u64>,
    /// ORA codes in order, each with its line.
    errors: Vec<(u32, String)>,
}

/// The table and the rows of `. . exported "SHOP"."PART":"P1"   5.5 KB   1 rows`.
fn table_line(line: &str) -> Option<(String, u64)> {
    let rest = line.strip_prefix(". . ")?;
    let names: Vec<&str> = rest.split('"').collect();
    // before, schema, ".", table, ...
    let table = names.get(3)?;
    let count = names.last()?.split_whitespace().nth(2)?.parse().ok()?;
    Some((table.to_string(), count))
}

/// An error if the log does not come to its end. (The session's language, which the log follows, was set to English.)
fn read_log(text: &str) -> Result<Log, String> {
    let mut log = Log::default();
    // Without the OLAP option, its part of an export may still be registered and then fails. Such a server has no OLAP data.
    const OLAP: &str = "DBMS_CUBE_EXP";
    /// The lines that error goes on with; any other one is not part of it.
    const REST: [&str; 6] = ["BEGIN \"SYS\".\"DBMS_CUBE_EXP\"", "PLS-00201: identifier 'SYS.DBMS_CUBE_EXP'", "PL/SQL: Statement ignored", "ORA-06512", "ORA-06550", "ORA-44002"];
    let no_olap = text.contains("'SYS.DBMS_CUBE_EXP' must be declared");
    let (mut olap, mut lines) = (false, text.lines().map(str::trim).peekable());
    while let Some(line) = lines.next() {
        let starts = line.contains("ORA-39127") && line.contains(OLAP) || line.contains("ORA-31642") && lines.peek().is_some_and(|l| l.contains(OLAP));
        olap = no_olap && (starts || (olap && REST.iter().any(|r| line.starts_with(r))));
        if olap {
            continue;
        }
        if let Some((table, n)) = table_line(line) {
            *log.rows.entry(table).or_default() += n;
        }
        let code = line.find("ORA-").and_then(|at| line[at + 4..].get(..5)).and_then(|n| n.parse().ok());
        log.errors.extend(code.map(|n| (n, line.to_string())));
    }
    let last = text.lines().rev().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
    if last.starts_with("Job ") && last.contains(" completed ") {
        return Ok(log);
    }
    Err(format!("Oracle did not finish the job. The end of its log: {last}\n{}", told(&log.errors)).trim_end().into())
}

/// Oracle's words for a user: the errors, without the statements between them.
fn told(errors: &[(u32, String)]) -> String {
    let lines: Vec<&str> = errors.iter().take(8).map(|(_, l)| l.as_str()).collect();
    lines.join("\n")
}

/// Files of one run in a folder on the server.
struct ServerFiles<'a> {
    folder: &'a str,
    job: String,
}

impl ServerFiles<'_> {
    fn dump(&self) -> String {
        format!("{}.dmp", self.job)
    }
    fn log(&self) -> String {
        format!("{}.log", self.job)
    }
    fn bfile(&self, name: &str) -> String {
        format!("BFILENAME({}, {})", q(self.folder), q(name))
    }

    /// Stops what still runs and deletes both files. What could not be cleaned up is said in `why`, if the job failed, or
    /// else as a limit.
    fn clean<T>(&self, c: &mut dyn Connection, r: Result<T, String>) -> Result<(T, Option<String>), String> {
        if r.is_err() {
            // Fails when the job has ended, which is what is wanted.
            let _ = run(c, &format!("DECLARE h NUMBER; BEGIN h := DBMS_DATAPUMP.ATTACH({}); DBMS_DATAPUMP.STOP_JOB(h, 1, 0, 0); END;", q(&self.job)));
        }
        let remove = |name: &str| format!("IF DBMS_LOB.FILEEXISTS({}) = 1 THEN UTL_FILE.FREMOVE({}, {}); END IF;", self.bfile(name), q(self.folder), q(name));
        let sql = format!("BEGIN {} {} END;", remove(&self.dump()), remove(&self.log()));
        // (A job that was just stopped may hold them for a moment.)
        let mut gone = run(c, &sql);
        for _ in 0..3 {
            if gone.is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_secs(1));
            gone = run(c, &sql);
        }
        let left = gone.err().map(|e| {
            let path = first(c, &format!("SELECT directory_path FROM all_directories WHERE directory_name = {}", q(self.folder))).unwrap_or_else(|_| format!("the folder {}", self.folder));
            format!("{} and {} may still be on the server, in {path}: delete them there, as they hold the schema's data. Its job is named {}. ({e})", self.dump(), self.log(), self.job)
        });
        match (r, left) {
            (Ok(v), left) => Ok((v, left)),
            (Err(e), None) => Err(e),
            (Err(e), Some(left)) => Err(format!("{e}\n\n{left}")),
        }
    }

    /// Starts a job, waits for its end and reads its log. `setup` is PL/SQL that tells job `h` what to do.
    fn job(&self, c: &mut dyn Connection, mode: &str, setup: &str, ctl: &Control) -> Result<Log, String> {
        run(c, "ALTER SESSION SET NLS_LANGUAGE = 'AMERICAN'")?;
        let file = |name: String, kind: u8| format!("DBMS_DATAPUMP.ADD_FILE(h, {}, {}, NULL, {kind});", q(&name), q(self.folder));
        run(
            c,
            &format!(
                "DECLARE h NUMBER; BEGIN h := DBMS_DATAPUMP.OPEN({mode}, NULL, {}); {} {} {setup} DBMS_DATAPUMP.START_JOB(h); DBMS_DATAPUMP.DETACH(h); END;",
                q(&self.job),
                file(self.dump(), 1),
                file(self.log(), 3)
            ),
        )?;
        // A finished job is gone. One that died stays, and nobody works at it; its log says why.
        let mut dead = 0;
        while let Some(state) = column(c, &format!("SELECT state FROM user_datapump_jobs WHERE job_name = {}", q(&self.job)))?.first() {
            if ctl.stopped() {
                return Err(STOPPED.into());
            }
            dead = if state == "NOT RUNNING" { dead + 1 } else { 0 };
            if dead == 5 {
                break;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        read_log(&first(c, &format!("SELECT TO_CLOB({}) FROM dual", self.bfile(&self.log())))?)
    }

    /// Copies the dump file from the server to `out`; its SHA-256.
    fn fetch(&self, c: &mut dyn Connection, out: &mut dyn Write, ctl: &Control) -> Result<String, String> {
        let file = self.bfile(&self.dump());
        let size = number(c, &format!("SELECT DBMS_LOB.GETLENGTH({file}) FROM dual"))?;
        let (mut hash, mut got) = (Sha256::new(), 0);
        while got < size {
            if ctl.stopped() {
                return Err(STOPPED.into());
            }
            let n = (size - got).div_ceil(ROW).min(ROWS);
            let sql = format!(
                "WITH FUNCTION piece(p NUMBER) RETURN VARCHAR2 IS f BFILE := {file}; b RAW({ROW}); \
                 BEGIN DBMS_LOB.OPEN(f); b := DBMS_LOB.SUBSTR(f, {ROW}, p); DBMS_LOB.CLOSE(f); RETURN RAWTOHEX(b); END; \
                 SELECT piece({got} + 1 + (LEVEL - 1) * {ROW}) FROM dual CONNECT BY LEVEL <= {n} ORDER BY LEVEL"
            );
            let before = got;
            for row in rows(c, &sql, ROWS as usize)? {
                let bytes = unhex(row.first().map_or("", String::as_str))?;
                hash.update(&bytes);
                out.write_all(&bytes).map_err(|e| e.to_string())?;
                got += bytes.len() as u64;
            }
            ctl.add(got - before);
            if got == before {
                break;
            }
        }
        if got != size {
            return Err(format!("the server's file has {size} bytes, and {got} arrived"));
        }
        Ok(hex(&hash.finalize()))
    }

    /// Writes `from` as the dump file on the server.
    fn send(&self, c: &mut dyn Connection, from: &mut dyn Read, ctl: &Control) -> Result<(), String> {
        let mut mode = "wb";
        loop {
            let mut block = Vec::with_capacity(BLOCK);
            from.take(BLOCK as u64).read_to_end(&mut block).map_err(|e| e.to_string())?;
            if block.is_empty() {
                return Ok(());
            }
            if ctl.stopped() {
                return Err(STOPPED.into());
            }
            // A literal holds 4000 characters, PL/SQL joins them to 32 767.
            let raw = |part: &[u8]| part.chunks(1000).map(|l| format!("'{}'", hex(l))).collect::<Vec<_>>().join("||");
            let puts: String = block.chunks(RAW).map(|part| format!("UTL_FILE.PUT_RAW(u, HEXTORAW({}));\n", raw(part))).collect();
            run(c, &format!("DECLARE u UTL_FILE.FILE_TYPE; BEGIN u := UTL_FILE.FOPEN({}, {}, '{mode}', 32767);\n{puts}UTL_FILE.FCLOSE(u); END;", q(self.folder), q(&self.dump())))?;
            ctl.add(block.len() as u64);
            mode = "ab";
        }
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
        let _ = write!(s, "{b:02X}");
        s
    })
}

pub(crate) fn unhex(text: &str) -> Result<Vec<u8>, String> {
    let digits: Option<Vec<u8>> = text.chars().map(|c| c.to_digit(16).map(|d| d as u8)).collect();
    match digits {
        Some(d) if d.len() % 2 == 0 => Ok(d.chunks(2).map(|p| p[0] << 4 | p[1]).collect()),
        _ => Err("the server sent damaged bytes".into()),
    }
}

/// Whether code names `schema` as the owner of something: `shop.cust`, `"SHOP".cust`. Also inside strings, as code can run
/// those; in a comment it does no harm to be wrong.
fn names(code: &str, schema: &str) -> bool {
    // A quote mark within a text, or without its partner, is no name's: then what follows it counts too.
    let stray = code.contains('\'') || code.matches('"').count() % 2 == 1;
    names_in(code, schema) || (stray && names_in(&code.replace('"', " "), schema))
}

fn names_in(code: &str, schema: &str) -> bool {
    let (mut chars, mut after_dot) = (code.char_indices().peekable(), false);
    while let Some((at, ch)) = chars.next() {
        let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '#');
        let found = if ch == '"' {
            let mut end = at + 1;
            for (i, c) in chars.by_ref() {
                end = i;
                if c == '"' {
                    break;
                }
            }
            code[at + 1..end] == *schema
        } else if word(ch) {
            let mut end = at + ch.len_utf8();
            while let Some((i, c)) = chars.next_if(|(_, c)| word(*c)) {
                end = i + c.len_utf8();
            }
            code[at..end].to_uppercase() == schema
        } else {
            after_dot = if ch.is_whitespace() { after_dot } else { ch == '.' };
            continue;
        };
        while chars.next_if(|(_, c)| c.is_whitespace()).is_some() {}
        if found && !after_dot && chars.peek().is_some_and(|(_, c)| *c == '.') {
            return true;
        }
        after_dot = false;
    }
    false
}

/// Objects of `schema` whose code names it.
fn naming_itself(c: &mut dyn Connection, schema: &str) -> Result<Vec<String>, String> {
    let s = q(schema);
    let sources = [
        format!("SELECT type || ' ' || name, text FROM all_source WHERE owner = {s}"),
        format!("SELECT 'VIEW ' || view_name, text FROM all_views WHERE owner = {s}"),
        format!("SELECT 'MATERIALIZED VIEW ' || mview_name, query FROM all_mviews WHERE owner = {s}"),
        format!("SELECT 'TABLE ' || table_name, data_default FROM all_tab_columns WHERE owner = {s} AND data_default IS NOT NULL AND identity_column = 'NO'"), // (Oracle names an identity's sequence with its schema.)
        format!("SELECT 'TABLE ' || table_name, search_condition FROM all_constraints WHERE owner = {s} AND constraint_type = 'C'"),
        format!("SELECT 'INDEX ' || index_name, column_expression FROM all_ind_expressions WHERE index_owner = {s}"),
    ];
    let mut out = BTreeSet::new();
    for sql in sources {
        c.stream(&sql, i32::MAX as usize - 1, &mut |b| {
            out.extend(b.rows.into_iter().filter(|r| r.get(1).is_some_and(|t| names(&t.to_string(), schema))).map(|r| r[0].to_string()));
            std::ops::ControlFlow::Continue(())
        })
        .map_err(|e| e.to_string())?;
    }
    Ok(out.into_iter().collect())
}

/// Objects that work, as `VIEW V`. (A materialized view that is only out of date counts as not valid for Oracle.)
fn valid(c: &mut dyn Connection, schema: &str) -> Result<Vec<String>, String> {
    let sql = format!(
        "SELECT object_type || ' ' || object_name FROM all_objects WHERE owner = {} AND (status = 'VALID' OR object_type = 'MATERIALIZED VIEW') AND generated = 'N' AND object_name NOT LIKE 'BIN$%' \
         AND object_type IN ('TABLE', 'VIEW', 'MATERIALIZED VIEW', 'INDEX', 'SEQUENCE', 'SYNONYM', 'TYPE', 'TYPE BODY', 'PACKAGE', 'PACKAGE BODY', 'PROCEDURE', 'FUNCTION', 'TRIGGER') ORDER BY 1",
        q(schema)
    );
    Ok(rows(c, &sql, 1_000_000)?.into_iter().flatten().collect())
}

fn column(c: &mut dyn Connection, sql: &str) -> Result<Vec<String>, String> {
    Ok(rows(c, sql, 100_000)?.into_iter().flatten().collect())
}

pub(crate) fn list(names: &[String]) -> String {
    some(names, 5)
}

/// The first `most` names, and how many more there are.
pub fn some(names: &[String], most: usize) -> String {
    let more = names.len().saturating_sub(most);
    format!("{}{}", names[..names.len() - more].join(", "), if more > 0 { format!(" and {more} more") } else { String::new() })
}

/// A right on an object: the account that has it, and what it is.
pub(crate) type Right = (String, String);

/// Does the part of a restore that replaces the old objects of `schema`. Its result, or its error, names the accounts whose
/// `rights` on them are gone: the next try cannot tell any more.
pub(crate) fn naming_rights(
    c: &mut dyn Connection,
    schema: &str,
    rights: fn(&mut dyn Connection, &str) -> Result<Vec<Right>, String>,
    replace: impl FnOnce(&mut dyn Connection) -> Result<Vec<String>, String>,
) -> Result<Vec<String>, String> {
    let before = rights(c, schema)?;
    let r = replace(c);
    if before.is_empty() {
        return r;
    }
    let now: BTreeSet<Right> = rights(c, schema).unwrap_or_default().into_iter().collect();
    let who: BTreeSet<String> = before.into_iter().filter(|x| !now.contains(x)).map(|(who, _)| who).collect();
    if who.is_empty() {
        return r;
    }
    let gone = format!("Rights on the replaced tables, views and other objects are gone. Give them again to: {}.", some(&who.into_iter().collect::<Vec<_>>(), 20));
    match r {
        Ok(mut limits) => {
            limits.push(gone);
            Ok(limits)
        }
        Err(e) => Err(format!("{e}\n\n{gone}")),
    }
}

/// Only an account that may read the catalog sees those on another one's objects.
fn rights(c: &mut dyn Connection, schema: &str) -> Result<Vec<Right>, String> {
    let sql = |views: &str, owner: &str| {
        format!(
            "SELECT grantee, privilege || ' ' || table_name FROM {views}_tab_privs WHERE {owner} = {s} AND table_name NOT LIKE 'BIN$%' \
             UNION SELECT grantee, privilege || ' ' || table_name || '.' || column_name FROM {views}_col_privs WHERE {owner} = {s} AND table_name NOT LIKE 'BIN$%'",
            s = q(schema)
        )
    };
    let r = rows(c, &sql("dba", "owner"), 1_000_000).or_else(|_| rows(c, &sql("all", "table_schema"), 1_000_000))?;
    Ok(r.into_iter().filter_map(|r| <[String; 2]>::try_from(r).ok()).map(|[who, what]| (who, what)).collect())
}

/// Backs up `schema` of a server of version `major`, by way of its `folder` (a DIRECTORY). What the user has to know about
/// the finished backup, one sentence each.
pub fn backup(c: &mut dyn Connection, major: u32, schema: &str, folder: &str, to: &Path, ctl: &Control) -> Result<Vec<String>, String> {
    let refs = column(c, &format!("SELECT table_name || '.' || column_name FROM all_refs WHERE owner = {} ORDER BY 1", q(schema)))?;
    if !refs.is_empty() {
        return Err(format!("This schema cannot be backed up without loss: references to rows (REF) point nowhere after an import: {}.", list(&refs)));
    }
    let made = first(c, "SELECT TO_CHAR(SYSTIMESTAMP, 'YYYY-MM-DD HH24:MI') FROM dual")?;
    let mut m = Manifest::new(Engine::Oracle, major, schema, made);
    m.valid = valid(c, schema)?;
    m.names_itself = naming_itself(c, schema)?;
    m.time_zones = number(c, ZONES).unwrap_or(0);
    let jobs = column(
        c,
        &format!(
            "SELECT object_type || ' ' || object_name FROM all_objects WHERE owner = {} AND generated = 'N' \
             AND object_type IN ('JOB', 'PROGRAM', 'SCHEDULE', 'CHAIN', 'SCHEDULER GROUP', 'CREDENTIAL', 'FILE WATCHER', 'RULE', 'RULE SET', 'EVALUATION CONTEXT') ORDER BY 1",
            q(schema)
        ),
    )?;
    let links = column(c, &format!("SELECT db_link FROM all_db_links WHERE owner = {} ORDER BY 1", q(schema)))?;
    let mut limits = vec![];
    if !jobs.is_empty() {
        limits.push(format!("Scheduled jobs, and the programs, schedules and rules for them, are left out of a restore, or jobs would start to run there: {}.", list(&jobs)));
    }
    if !links.is_empty() {
        limits.push(format!("Database links go on pointing at the same servers after a restore, with their passwords: {}.", list(&links)));
    }
    let mut w = Writer::new(to)?;
    let files = ServerFiles { folder, job: unique("DTX") };
    let r = export(c, &files, schema, &mut w, &mut m, ctl);
    let (stored_open, left) = files.clean(c, r)?;
    if ctl.stopped() {
        return Err(STOPPED.into());
    }
    if stored_open {
        limits.push("Columns that are encrypted on the server are not encrypted in the backup.".into());
    }
    limits.extend(left);
    w.finish(&m)?;
    Ok(limits)
}

/// Whether encrypted data was stored unencrypted.
fn export(c: &mut dyn Connection, files: &ServerFiles, schema: &str, w: &mut Writer, m: &mut Manifest, ctl: &Control) -> Result<bool, String> {
    let setup = format!("DBMS_DATAPUMP.METADATA_FILTER(h, 'SCHEMA_EXPR', {}); DBMS_DATAPUMP.SET_PARAMETER(h, 'FLASHBACK_TIME', 'SYSTIMESTAMP');", q(&format!("IN ({})", q(schema))));
    // Oracle finds a time only to about 3 seconds, and may take an earlier moment: without this, the last changes before the
    // backup could be missing from it.
    let begun = std::time::Instant::now();
    while !cfg!(test) && begun.elapsed() < Duration::from_secs(5) {
        if ctl.stopped() {
            return Err(STOPPED.into());
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    let log = files.job(c, "'EXPORT', 'SCHEMA'", &setup, ctl)?;
    let (open, bad): (Vec<_>, Vec<_>) = log.errors.into_iter().partition(|(code, _)| *code == 39173);
    if !bad.is_empty() {
        return Err(format!("Oracle could not export everything:\n{}", told(&bad)));
    }
    m.rows = log.rows;
    m.sha256 = files.fetch(c, w.entry(DUMP)?, ctl)?;
    Ok(!open.is_empty())
}

/// Judges a finished import: what the user has to know, or why it failed. `now`: the objects that work afterwards.
fn verdict(log: &Log, now: &[String], counted: &BTreeMap<String, u64>, m: &Manifest) -> Result<Vec<String>, String> {
    let (mut limits, mut bad, mut accounts, mut i) = (vec![], vec![], BTreeSet::new(), 0);
    while let Some((code, line)) = log.errors.get(i) {
        let next = log.errors.get(i + 1).map(|(c, l)| (*c, l.as_str()));
        i += 1;
        match (*code, next) {
            // Created, but does not work: whether that is new, `valid` tells.
            (39082, _) => {}
            // A right for an account that is not here.
            (39083, Some((1917, who))) if line.contains("GRANT") => {
                accounts.insert(who.split('\'').nth(1).unwrap_or(who).to_string());
                i += 1;
            }
            (31684 | 31685, _) if line.contains("DB_LINK") => limits.push(format!("A database link was not created, as only the schema's own account can do that: {line}")),
            _ => bad.push((*code, line.clone())),
        }
    }
    if !bad.is_empty() {
        return Err(format!("Oracle could not restore everything:\n{}", told(&bad)));
    }
    if let Some((t, n)) = m.rows.iter().find(|(t, n)| counted.get(*t) != Some(n)) {
        return Err(format!("{t} had {n} rows and now has {}", counted.get(t).copied().unwrap_or(0)));
    }
    let broken: Vec<String> = m.valid.iter().filter(|o| !now.contains(o)).cloned().collect();
    if !broken.is_empty() {
        return Err(format!("All rows are there, but these do not work here, as something they use is missing: {}", list(&broken)));
    }
    if !accounts.is_empty() {
        limits.push(format!("Rights of accounts that do not exist here were left out: {}.", list(&accounts.into_iter().collect::<Vec<_>>())));
    }
    Ok(limits)
}

/// Restores the backup `from` into `schema`. `prepare` looks at the target again and empties it; it is called when the file
/// is known to be whole and has arrived on the server. Returns what the user has to know.
pub fn restore(
    c: &mut dyn Connection,
    major: u32,
    schema: &str,
    folder: &str,
    from: &Path,
    ctl: &Control,
    prepare: &mut dyn FnMut(&mut dyn Connection) -> Result<(), String>,
) -> Result<Vec<String>, String> {
    let m = archive::check(from, &|| ctl.stopped())?;
    m.fits(Engine::Oracle, major)?;
    // Oracle refuses this too (ORA-39405), but only when the schema has been emptied.
    let zones = number(c, ZONES).unwrap_or(0);
    if zones > 0 && m.time_zones > zones {
        return Err(format!("The backup's server knows newer time zone rules (version {}) than this one ({zones}), and Oracle does not import from such a server. Update the time zone file here first.", m.time_zones));
    }
    if m.schema != schema && !m.names_itself.is_empty() {
        return Err(format!(
            "This backup can only be restored as {}: some of its code names that schema, and would not work under another name, or use the other schema's data. It is in {}.",
            m.schema,
            list(&m.names_itself)
        ));
    }
    let files = ServerFiles { folder, job: unique("DTX") };
    let r = naming_rights(c, schema, rights, |c| import(c, &files, schema, from, &m, ctl, prepare));
    let (mut limits, left) = files.clean(c, r)?;
    limits.extend(left);
    Ok(limits)
}

fn import(
    c: &mut dyn Connection,
    files: &ServerFiles,
    schema: &str,
    from: &Path,
    m: &Manifest,
    ctl: &Control,
    prepare: &mut dyn FnMut(&mut dyn Connection) -> Result<(), String>,
) -> Result<Vec<String>, String> {
    let mut zip = archive::open(from)?;
    files.send(c, &mut zip.by_name(DUMP).map_err(|e| e.to_string())?, ctl)?;
    // Oracle imports a damaged file without a word, so what arrived is read back.
    if files.fetch(c, &mut std::io::sink(), ctl)? != m.sha256 {
        return Err("The backup did not arrive on the server as it is here. Nothing was changed.".into());
    }
    prepare(c)?;
    let mut setup = format!(
        "DBMS_DATAPUMP.METADATA_FILTER(h, 'EXCLUDE_PATH_EXPR', {}); DBMS_DATAPUMP.METADATA_TRANSFORM(h, 'OID', 0); DBMS_DATAPUMP.METADATA_TRANSFORM(h, 'SEGMENT_ATTRIBUTES', 0);",
        q(&format!("IN ({LEFT_OUT})"))
    );
    if m.schema != schema {
        setup += &format!(" DBMS_DATAPUMP.METADATA_REMAP(h, 'REMAP_SCHEMA', {}, {});", q(&m.schema), q(schema));
    }
    let log = files.job(c, "'IMPORT', 'FULL'", &setup, ctl)?;
    // (Whether it helped is seen below.)
    let _ = run(c, &format!("BEGIN DBMS_UTILITY.COMPILE_SCHEMA({}, FALSE); END;", q(schema)));
    let mut counted = BTreeMap::new();
    // Oracle lets nobody count these on their own.
    let nested = column(c, &format!("SELECT table_name FROM all_tables WHERE owner = {} AND nested = 'YES'", q(schema)))?;
    for t in m.rows.keys() {
        if nested.contains(t) {
            counted.extend(log.rows.get(t).map(|n| (t.clone(), *n)));
            continue;
        }
        let table = format!("{}.{}", Dialect::Fetch.quote_ident(schema), Dialect::Fetch.quote_ident(t));
        // (A missing table is one of the log's errors.)
        counted.extend(number(c, &format!("SELECT COUNT(*) FROM {table}")).ok().map(|n| (t.clone(), n)));
    }
    let now = valid(c, schema)?;
    verdict(&log, &now, &counted, m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::tests::Tmp;
    use datrix_core::{ColumnInfo, Error, ResultSet, TableInfo, TableRef};

    /// Answers each statement with what `answer` gives, and remembers it.
    struct Fake<F>(F, Vec<String>);
    impl<F: FnMut(&str) -> Result<Vec<Vec<&'static str>>, Error> + Send> Connection for Fake<F> {
        fn execute(&mut self, sql: &str, _: usize) -> datrix_core::Result<ResultSet> {
            self.1.push(sql.into());
            let rows = (self.0)(sql)?.into_iter().map(|r| r.into_iter().map(|v| Value::Text(v.into())).collect()).collect();
            Ok(ResultSet { rows, ..Default::default() })
        }
        fn tables(&mut self) -> datrix_core::Result<Vec<TableInfo>> {
            Ok(vec![])
        }
        fn columns(&mut self, _: &TableRef) -> datrix_core::Result<Vec<ColumnInfo>> {
            Ok(vec![])
        }
    }

    const EXPORT: &str = include_str!("../tests/files/oracle-export.log");
    const DONE: &str = "Job \"S\".\"J\" completed with 2 error(s) at Thu Dec 24";

    /// A server whose export makes a file of three bytes.
    fn server(sql: &str) -> Result<Vec<Vec<&'static str>>, Error> {
        Ok(match sql {
            _ if sql.contains("TO_CLOB(") => vec![vec![EXPORT]],
            _ if sql.contains("GETLENGTH") => vec![vec!["3"]],
            _ if sql.starts_with("WITH FUNCTION") => vec![vec!["010203"]],
            _ if sql.contains("TO_CHAR(SYSTIMESTAMP") => vec![vec!["2026-12-24 10:00"]],
            _ if sql.contains("directory_path") => vec![vec!["/data/dump"]],
            _ => vec![],
        })
    }

    fn backed_up(d: &Tmp) -> std::path::PathBuf {
        let to = d.0.join("s.zip");
        assert_eq!(backup(&mut Fake(server, vec![]), 23, "SHOP", "F", &to, &Control::default()), Ok(vec![]));
        to
    }

    #[test]
    fn the_log_tells_rows_and_errors() {
        let log = read_log(EXPORT).unwrap();
        assert!(log.errors.is_empty());
        assert_eq!(log.rows, [("CUST", 2000), ("MV", 1), ("Mixed Case", 0), ("PART", 2)].map(|(t, n)| (t.to_string(), n)).into());
        let import = read_log(include_str!("../tests/files/oracle-import.log")).unwrap();
        assert_eq!(import.errors.iter().map(|(c, _)| *c).collect::<Vec<_>>(), [31685, 39083, 1917, 31685, 39082, 39082]);
        assert_eq!(import.rows["CUST"], 2000);
    }

    /// OLAP was removed from this server, but not its part of an export.
    #[test]
    fn a_missing_olap_option_is_no_error() {
        const LOG: &str = include_str!("../tests/files/oracle-export-without-olap.log");
        let log = read_log(LOG).unwrap();
        assert!(log.errors.is_empty() && log.rows["T"] == 1358, "{log:?}");
        // The option is there, and failed.
        assert!(!read_log(&LOG.replace("must be declared", "is invalid")).unwrap().errors.is_empty());
        // Another error right before it.
        let e = read_log(&LOG.replacen(">>> ORA-31642", "ORA-31693: Table data object failed\n>>> ORA-31642", 1)).unwrap().errors;
        assert_eq!(e.len(), 1, "{e:?}");
        // And one right after it.
        let e = read_log(&LOG.replacen("PL/SQL: Statement ignored", "PL/SQL: Statement ignored\nORA-31693: Table data object failed\nORA-06512: at line 1", 1)).unwrap().errors;
        assert_eq!(e.len(), 2, "{e:?}");
    }

    #[test]
    fn a_log_without_its_end_is_a_failure() {
        for cut in [EXPORT.len() / 2, 0] {
            assert!(read_log(&EXPORT[..cut]).is_err());
        }
        assert!(read_log("Job \"S\".\"J\" stopped due to fatal error at Thu Dec 24").is_err());
        assert!(read_log(include_str!("../tests/files/oracle-export-german.log")).is_err(), "never taken for a success by its words");
    }

    #[test]
    fn code_that_names_its_schema_is_found() {
        for yes in ["SELECT * FROM shop.cust", "select * from \"SHOP\" . cust", "x:='delete from Shop.t'", "a(shop.f(1))", "v := '\"'; DELETE FROM shop.cust;", "v := '\"'; DELETE FROM shop.cust; w := '\"';", "\" DELETE FROM shop.cust"] {
            assert!(names(yes, "SHOP"), "{yes}");
        }
        for no in ["SELECT shop FROM t", "workshop.cust", "shop_a.cust", "\"shop\".cust", "other.shop.id", "other . shop.id", "\"SHOP", ""] {
            assert!(!names(no, "SHOP"), "{no}");
        }
        assert!(names("\"my shop\".t", "my shop"));
    }

    #[test]
    fn a_backup_cleans_up_on_the_server() {
        let d = Tmp::new("ora-clean");
        backed_up(&d);
        let mut c = Fake(server, vec![]);
        backup(&mut c, 23, "SHOP", "F", &d.0.join("s.zip"), &Control::default()).unwrap();
        assert!(c.1.last().unwrap().matches("FREMOVE").count() == 2 && !c.1.iter().any(|s| s.contains("STOP_JOB")));
        // The connection is gone while the job runs: the user is told what is left.
        let mut lost = false;
        let mut c = Fake(
            |sql: &str| {
                lost |= sql.contains("FROM user_datapump_jobs");
                if lost { Err(Error::Connect("gone".into())) } else { server(sql) }
            },
            vec![],
        );
        let to = d.0.join("lost.zip");
        let e = backup(&mut c, 23, "SHOP", "F", &to, &Control::default()).unwrap_err();
        assert!(e.contains("gone") && e.contains(".dmp") && e.contains("job is named DTX_"), "{e}");
        assert!(!to.exists() && !d.0.join("lost.zip.part").exists());
    }

    #[test]
    fn a_file_that_cannot_be_deleted_is_named() {
        let d = Tmp::new("ora-left");
        let mut c = Fake(|sql: &str| if sql.contains("FREMOVE") { Err(Error::Query("no".into())) } else { server(sql) }, vec![]);
        let limits = backup(&mut c, 23, "SHOP", "F", &d.0.join("s.zip"), &Control::default()).unwrap();
        assert!(limits[0].contains("/data/dump") && limits[0].contains(".dmp"), "{limits:?}");
    }

    #[test]
    fn a_stop_ends_the_job_on_the_server() {
        let d = Tmp::new("ora-stop");
        let ctl = Control::default();
        ctl.stop();
        let mut c = Fake(|sql: &str| if sql.contains("FROM user_datapump_jobs") { Ok(vec![vec!["EXECUTING"]]) } else { server(sql) }, vec![]);
        assert_eq!(backup(&mut c, 23, "SHOP", "F", &d.0.join("s.zip"), &ctl), Err(STOPPED.into()));
        assert!(c.1.iter().any(|s| s.contains("STOP_JOB(h, 1, 0, 0)")) && c.1.last().unwrap().contains("FREMOVE"));
        assert!(!d.0.join("s.zip").exists());
    }

    /// Oracle keeps such a job, and nobody works at it any more.
    #[test]
    fn a_job_that_died_is_no_endless_wait() {
        let d = Tmp::new("ora-dead");
        const DEAD: &str = "ORA-39095: Dump file space has been exhausted\nJob \"S\".\"J\" stopped due to fatal error at Thu Dec 24";
        let ctl = std::sync::Arc::new(Control::default());
        let late = ctl.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(10));
            late.stop();
        });
        let dead = |sql: &str| {
            if sql.contains("FROM user_datapump_jobs") {
                Ok(vec![vec!["NOT RUNNING"]])
            } else if sql.contains("TO_CLOB(") {
                Ok(vec![vec![DEAD]])
            } else {
                server(sql)
            }
        };
        let mut c = Fake(dead, vec![]);
        let e = backup(&mut c, 23, "SHOP", "F", &d.0.join("s.zip"), &ctl).unwrap_err();
        assert!(e.contains("fatal error") && e.contains("ORA-39095"), "{e}");
        assert!(c.1.iter().any(|s| s.contains("STOP_JOB")));
    }

    #[test]
    fn a_short_file_is_no_backup() {
        let d = Tmp::new("ora-short");
        let mut c = Fake(|sql: &str| if sql.contains("GETLENGTH") { Ok(vec![vec!["4"]]) } else if sql.contains("piece(3 ") { Ok(vec![]) } else { server(sql) }, vec![]);
        assert!(backup(&mut c, 23, "SHOP", "F", &d.0.join("s.zip"), &Control::default()).unwrap_err().contains("4 bytes, and 3 arrived"));
        assert!(!d.0.join("s.zip").exists());
    }

    #[test]
    fn a_restore_is_refused_before_the_target_is_touched() {
        let d = Tmp::new("ora-refuse");
        let f = backed_up(&d);
        let ask = |schema: &str, major, file: &Path, answer: fn(&str) -> Result<Vec<Vec<&'static str>>, Error>| {
            restore(&mut Fake(answer, vec![]), major, schema, "F", file, &Control::default(), &mut |_| panic!("touched")).unwrap_err()
        };
        assert!(ask("SHOP", 21, &f, server).contains("older"));
        let damaged = |sql: &str| if sql.starts_with("WITH FUNCTION") { Ok(vec![vec!["010204"]]) } else { server(sql) };
        assert!(ask("SHOP", 23, &f, damaged).contains("did not arrive"));
        // Oracle would refuse it itself (ORA-39405), but only when the schema is empty.
        let zones = |sql: &str| if sql.contains("DST_PRIMARY_TT_VERSION") { Ok(vec![vec!["44"]]) } else { server(sql) };
        let newer = d.0.join("zones.zip");
        backup(&mut Fake(|sql: &str| if sql.contains("DST_PRIMARY_TT_VERSION") { Ok(vec![vec!["46"]]) } else { server(sql) }, vec![]), 23, "SHOP", "F", &newer, &Control::default()).unwrap();
        assert!(ask("SHOP", 23, &newer, zones).contains("time zone"));
        let cut = d.0.join("cut.zip");
        std::fs::write(&cut, &std::fs::read(&f).unwrap()[..200]).unwrap();
        assert!(ask("SHOP", 23, &cut, server).contains("not whole"));
        // Code that names its own schema.
        let itself = |sql: &str| if sql.contains("FROM all_views") { Ok(vec![vec!["VIEW V", "SELECT * FROM shop.cust"]]) } else { server(sql) };
        let g = d.0.join("itself.zip");
        backup(&mut Fake(itself, vec![]), 23, "SHOP", "F", &g, &Control::default()).unwrap();
        let e = ask("SHOP2", 23, &g, server);
        assert!(e.contains("VIEW V") && e.contains("only be restored as SHOP"), "{e}");
    }

    #[test]
    fn the_verdict_on_an_import() {
        let m = Manifest { rows: [("T".to_string(), 2)].into(), valid: vec!["VIEW V".into()], ..Manifest::new(Engine::Oracle, 23, "S", String::new()) };
        let (now, counted): (Vec<String>, BTreeMap<String, u64>) = (m.valid.clone(), m.rows.clone());
        let judge = |text: &str, now: &[String], counted: &BTreeMap<String, u64>| verdict(&read_log(&format!("{text}\n{DONE}")).unwrap(), now, counted, &m);
        assert_eq!(judge("", &now, &counted), Ok(vec![]));
        assert_eq!(judge("ORA-39082: Object type VIEW:\"S\".\"V\" created with compilation warnings", &now, &counted), Ok(vec![]), "works after compiling");
        let e = judge("ORA-39082: Object type VIEW:\"S\".\"V\" created with compilation warnings", &[], &counted).unwrap_err();
        assert!(e.contains("VIEW V"), "{e}");
        let grant = "ORA-39083: Object type OBJECT_GRANT failed to create with error:\nORA-01917: user or role 'OTHER' does not exist";
        assert!(judge(grant, &now, &counted).unwrap()[0].contains("OTHER"));
        assert!(judge("ORA-31685: Object type DB_LINK:\"S\".\"LK\" failed due to insufficient privileges.", &now, &counted).unwrap()[0].contains("link"));
        for bad in ["ORA-31685: Object type MATERIALIZED_VIEW:\"S\".\"MV\" failed due to insufficient privileges.", "ORA-39083: Object type TABLE failed\nORA-00959: tablespace 'X' does not exist"] {
            assert!(judge(bad, &now, &counted).is_err(), "{bad}");
        }
        let e = judge("", &now, &[("T".to_string(), 1)].into()).unwrap_err();
        assert!(e.contains("T had 2 rows and now has 1"), "{e}");
        assert!(judge("", &now, &BTreeMap::new()).is_err());
    }

    #[test]
    fn bytes_survive_as_text() {
        let all: Vec<u8> = (0..=255).collect();
        assert_eq!(unhex(&hex(&all)).unwrap(), all);
        assert!(unhex("0").is_err() && unhex("0G").is_err() && unhex("é0").is_err());
    }
}

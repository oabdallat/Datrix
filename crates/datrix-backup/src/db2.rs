//! Backup and restore of one Db2 schema through SQL: Db2 describes its structure, Datrix copies the rows as text that
//! loses nothing. (`BACKUP DATABASE` could be started this way too, but `RESTORE` could not.)

use crate::archive::{self, Archive, Manifest, Writer};
use crate::oracle::{Right, first, hex, list, naming_rights, number, rows, unhex, unique};
use crate::{Control, Engine, STOPPED};
use datrix_core::{Connection, Dialect, Value};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Write};
use std::ops::ControlFlow;
use std::path::Path;

/// The kind of a statement about a materialized query table. Its text is as the user wrote it, so it does not tell.
const MADE_FROM_QUERY: &str = "MQT";
const STRUCTURE: &str = "structure.json";
/// What a row holds itself. A longer value is read, stored and written in pieces of [`PIECE`].
const SHORT: usize = 16_000;
/// Characters (of at most 4 bytes) or bytes; a piece is one literal, which holds 32 672 bytes.
const PIECE: usize = 8_000;
/// The size a statement is sent at. Db2 takes 2 MB.
const STATEMENT: usize = 200_000;
/// The JDBC bridge counts rows in 32 bits.
const ALL: usize = i32::MAX as usize - 1;

fn q(s: &str) -> String {
    Dialect::Fetch.quote_str(s)
}

fn id(s: &str) -> String {
    Dialect::Fetch.quote_ident(s)
}

fn run(c: &mut dyn Connection, sql: &str) -> Result<(), String> {
    c.execute(sql, 1).map(|_| ()).map_err(|e| e.to_string())
}

/// For a restore, where each statement stands alone: once more if Db2 rolled it back in favour of another session.
/// (Not in a backup that blocks changes: its locks would be gone.)
fn run_again(c: &mut dyn Connection, sql: &str) -> Result<(), String> {
    for _ in 0..4 {
        match run(c, sql) {
            Err(e) if e.contains("SQLCODE=-911") => std::thread::sleep(std::time::Duration::from_millis(200)),
            r => return r,
        }
    }
    run(c, sql)
}

fn names(c: &mut dyn Connection, sql: &str) -> Result<Vec<String>, String> {
    Ok(rows(c, sql, 1_000_000)?.into_iter().filter_map(|r| r.into_iter().next()).map(|n| n.trim_end().to_string()).collect())
}

/// How the values of a column travel as text.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
enum Type {
    Real,
    Double,
    /// `for_bit`: character data without a character set, else BINARY, VARBINARY or BLOB.
    Bytes { for_bit: bool },
    Text,
    Xml,
    Timestamp,
    Date,
    Time,
    DecFloat,
    /// Written as it reads: whole numbers, DECIMAL, BOOLEAN.
    Plain,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Column {
    name: String,
    ty: Type,
    /// GENERATED ALWAYS AS IDENTITY: takes values of ours only while it is BY DEFAULT.
    identity: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Table {
    name: String,
    columns: Vec<Column>,
}

/// One statement of the structure. `schema`: where its names without one belong.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Statement {
    kind: String,
    sql: String,
    schema: String,
}

/// A value in a backed up row: NULL, its text, or the number of its pieces in the table's second file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
enum Cell {
    Null,
    Text(String),
    Pieces(usize),
}

/// None: Datrix does not know how to copy it without loss.
fn column_type(typename: &str, codepage: &str) -> Option<Type> {
    Some(match typename {
        "REAL" => Type::Real,
        "DOUBLE" => Type::Double,
        "CHARACTER" | "VARCHAR" | "LONG VARCHAR" if codepage == "0" => Type::Bytes { for_bit: true },
        "BINARY" | "VARBINARY" | "BLOB" => Type::Bytes { for_bit: false },
        "CHARACTER" | "VARCHAR" | "LONG VARCHAR" | "CLOB" | "GRAPHIC" | "VARGRAPHIC" | "LONG VARGRAPHIC" | "DBCLOB" => Type::Text,
        "XML" => Type::Xml,
        "TIMESTAMP" => Type::Timestamp,
        "DATE" => Type::Date,
        "TIME" => Type::Time,
        "DECFLOAT" => Type::DecFloat,
        "SMALLINT" | "INTEGER" | "BIGINT" | "DECIMAL" | "BOOLEAN" => Type::Plain,
        _ => return None,
    })
}

impl Type {
    /// Whether values may be too long for a row.
    fn long(self) -> bool {
        matches!(self, Type::Bytes { .. } | Type::Text | Type::Xml)
    }
    /// SQL for the length in the units pieces are counted in.
    fn length(self, col: &str) -> String {
        match self {
            Type::Bytes { .. } => format!("LENGTH({col})"),
            Type::Xml => format!("CHARACTER_LENGTH(XMLSERIALIZE({col} AS CLOB(100M)), CODEUNITS32)"),
            _ => format!("CHARACTER_LENGTH({col}, CODEUNITS32)"),
        }
    }
    /// SQL that reads a value as text.
    fn read(self, col: &str) -> String {
        match self {
            Type::Real | Type::Double => format!("HEX({col})"),
            Type::Bytes { .. } => format!("HEX(VARBINARY({col}, {SHORT}))"),
            Type::Text => col.into(),
            Type::Xml => format!("XMLSERIALIZE({col} AS CLOB(100M))"),
            Type::Timestamp | Type::DecFloat | Type::Plain => format!("VARCHAR({col})"),
            Type::Date | Type::Time => format!("CHAR({col}, ISO)"),
        }
    }
    /// SQL that reads the units `from`..`from + n` (counted from 1).
    fn piece(self, col: &str, from: usize, n: usize) -> String {
        match self {
            Type::Bytes { .. } => format!("HEX(VARBINARY(SUBSTR({col}, {from}, {n}), {SHORT}))"),
            Type::Xml => format!("SUBSTRING(XMLSERIALIZE({col} AS CLOB(100M)), {from}, {n}, CODEUNITS32)"),
            _ => format!("SUBSTRING({col}, {from}, {n}, CODEUNITS32)"),
        }
    }
    fn units(self, text: &str) -> usize {
        if matches!(self, Type::Bytes { .. }) { text.len() / 2 } else { text.chars().count() }
    }
    /// The type a value of so many pieces is put together in. (Db2 limits what the variables of a statement could hold.)
    fn whole(self, pieces: usize) -> String {
        let (name, unit) = if matches!(self, Type::Bytes { .. }) { ("BLOB", 1) } else { ("CLOB", 4) };
        format!("{name}({})", (pieces * PIECE * unit).min(i32::MAX as usize))
    }
    /// SQL that makes the column's value of one put together in `v`.
    fn unwhole(self, v: &str) -> String {
        match self {
            Type::Bytes { for_bit: true } => format!("CAST({v} AS VARCHAR(32672) FOR BIT DATA)"),
            Type::Xml => format!("XMLPARSE(DOCUMENT {v} PRESERVE WHITESPACE)"),
            _ => v.into(),
        }
    }
}

/// A floating-point number from the bytes the server keeps it in, as text with every digit it needs.
fn float_text(ty: Type, digits: &str, little_endian: bool) -> Result<String, String> {
    let mut b = unhex(digits)?;
    if !little_endian {
        b.reverse();
    }
    let bad = |_| "the server sent a damaged number".to_string();
    if ty == Type::Real { b.try_into().map(|b| format!("{:e}", f32::from_le_bytes(b))) } else { b.try_into().map(|b| format!("{:e}", f64::from_le_bytes(b))) }.map_err(bad)
}

/// A value as SQL. The text comes from a file, so what is not quoted is checked.
fn literal(ty: Type, text: &str) -> Result<String, String> {
    let number = |ok: bool| if ok { Ok(text.replace('e', "E")) } else { Err(format!("the backup holds a damaged value: {}", text.chars().take(40).collect::<String>())) };
    let digits = |text: &str| unhex(text).map(|b| hex(&b)).map_err(|_| "the backup holds damaged bytes".to_string());
    match ty {
        Type::Real => number(text.parse::<f32>().is_ok_and(f32::is_finite)),
        Type::Double => number(text.parse::<f64>().is_ok_and(f64::is_finite)),
        Type::Plain => number(matches!(text, "TRUE" | "FALSE") || (!text.is_empty() && text.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'-' | b'.')))),
        Type::Bytes { for_bit } => Ok(format!("{}'{}'", if for_bit { "X" } else { "BX" }, digits(text)?)),
        Type::Text => Ok(q(text)),
        Type::Xml => Ok(format!("XMLPARSE(DOCUMENT CAST({} AS CLOB(100M)) PRESERVE WHITESPACE)", q(text))),
        Type::Timestamp => {
            let digits = text.rsplit_once('.').map_or(0, |(_, f)| f.len()).min(12);
            Ok(format!("TIMESTAMP({}, {})", q(text), if text.len() > 19 { digits } else { 0 }))
        }
        Type::Date => Ok(format!("DATE({})", q(text))),
        Type::Time => Ok(format!("TIME({})", q(text))),
        Type::DecFloat => Ok(format!("DECFLOAT({})", q(text))),
    }
}

/// Generated statements that can run on an empty schema and have to before rows come. A table made from a query
/// ([`MADE_FROM_QUERY`]), an alias or a constraint has to wait. A function may have to be there for a table's generated
/// column, or need a view that has to wait: see [`may_wait`].
fn before_rows(s: &Statement) -> bool {
    matches!(s.kind.as_str(), "SEQUENCE" | "TYPE") || may_wait(s) || (s.kind != MADE_FROM_QUERY && s.sql.starts_with("CREATE TABLE \""))
}

fn may_wait(s: &Statement) -> bool {
    s.kind == "FUNCTION"
}

/// A table or index without the names of production's table spaces: `IN "A", "B"`, `INDEX IN "C"`, also of its partitions.
/// (No other `IN` stands before a quoted name there; constraints are statements of their own.)
fn default_space(sql: &str) -> String {
    let (mut out, mut rest) = (String::new(), sql);
    while let Some(ch) = rest.chars().next() {
        if ch == '"' || ch == '\'' {
            let end = rest[1..].find(ch).map_or(rest.len(), |i| i + 2);
            out += &rest[..end];
            rest = &rest[end..];
        } else if rest.starts_with("IN \"") && out.ends_with(char::is_whitespace) {
            for word in ["INDEX", "LONG"] {
                if let Some(before) = out.trim_end().strip_suffix(word) {
                    out.truncate(before.len());
                }
            }
            rest = &rest[3..];
            while let Some(name) = rest.strip_prefix('"') {
                rest = name.split_once('"').map_or("", |(_, after)| after);
                rest = rest.trim_start().strip_prefix(',').map(str::trim_start).filter(|r| r.starts_with('"')).unwrap_or(rest);
            }
        } else {
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    out
}

/// Condition on SYSCAT.TABLES: not the view that Db2 keeps for itself for an index on an expression.
fn not_of_index(schema: &str) -> String {
    format!("tabname NOT IN (SELECT viewname FROM SYSCAT.INDEXES WHERE viewschema = {} AND viewname IS NOT NULL)", q(schema))
}

/// Objects that work, by kind and name.
fn objects(schema: &str) -> String {
    let s = q(schema);
    [
        format!("SELECT CASE type WHEN 'T' THEN 'TABLE ' WHEN 'V' THEN 'VIEW ' WHEN 'S' THEN 'MQT ' WHEN 'A' THEN 'ALIAS ' ELSE 'OTHER ' END || tabname FROM SYSCAT.TABLES WHERE tabschema = {s} AND status = 'N' AND {}", not_of_index(schema)),
        format!("SELECT 'INDEX ' || indname FROM SYSCAT.INDEXES WHERE tabschema = {s} AND indname NOT LIKE 'SQL%' AND indextype <> 'XPTH' AND indextype <> 'XRGN'"),
        format!("SELECT 'CONSTRAINT ' || tabname || '.' || constname FROM SYSCAT.TABCONST WHERE tabschema = {s} AND constname NOT LIKE 'SQL%'"),
        format!("SELECT 'ROUTINE ' || routinename || '(' || parm_count || ')' FROM SYSCAT.ROUTINES WHERE routineschema = {s} AND valid <> 'N' AND routinemodulename IS NULL AND origin NOT IN ('S', 'T')"),
        format!("SELECT 'TRIGGER ' || trigname FROM SYSCAT.TRIGGERS WHERE trigschema = {s} AND valid = 'Y'"),
        format!("SELECT 'SEQUENCE ' || seqname FROM SYSCAT.SEQUENCES WHERE seqschema = {s} AND seqtype = 'S'"),
        format!("SELECT 'VARIABLE ' || varname FROM SYSCAT.VARIABLES WHERE varschema = {s} AND valid = 'Y'"),
        format!("SELECT 'TYPE ' || typename FROM SYSCAT.DATATYPES WHERE typeschema = {s}"),
    ]
    .join(" UNION ALL ")
}

/// Refuses what would be lost without a word.
fn refuse(c: &mut dyn Connection, schema: &str) -> Result<(), String> {
    let s = q(schema);
    let reasons = [
        (format!("SELECT modulename FROM SYSCAT.MODULES WHERE moduleschema = {s}"), "Db2 leaves modules out when it describes a schema"),
        (format!("SELECT tabname FROM SYSCAT.TABLES WHERE tabschema = {s} AND type NOT IN ('T', 'V', 'S', 'A')"), "tables of this kind (nicknames, typed or temporary tables) cannot be copied"),
        (format!("SELECT tabname FROM SYSCAT.TABLES WHERE tabschema = {s} AND type = 'T' AND (control <> ' ' OR secpolicyid <> 0)"), "rules hide rows or columns of these tables, so a copy could lack some"),
        (format!("SELECT tabname FROM SYSCAT.TABLES WHERE tabschema = {s} AND type = 'T' AND temporaltype IN ('S', 'B')"), "the history of these tables cannot be copied"),
        (format!("SELECT tabname FROM SYSCAT.TABLES WHERE tabschema = {s} AND type = 'S' AND SUBSTR(property, 1, 1) = 'Y'"), "these query tables are filled by their users (MAINTAINED BY USER), so Db2 cannot fill them again"),
        (format!("SELECT objectname FROM SYSCAT.XSROBJECTS WHERE objectschema = {s}"), "XML schemas cannot be copied"),
        (format!("SELECT tabname FROM SYSCAT.TABLES WHERE tabschema = {s} AND type = 'T' AND status <> 'N'"), "these tables cannot be read as they are (check pending or inoperative)"),
        (
            format!(
                "SELECT n FROM (SELECT tabname FROM SYSCAT.TABLES WHERE tabschema = {s} UNION SELECT colname FROM SYSCAT.COLUMNS WHERE tabschema = {s} UNION SELECT indname FROM SYSCAT.INDEXES WHERE tabschema = {s} \
                 UNION SELECT constname FROM SYSCAT.TABCONST WHERE tabschema = {s} UNION SELECT seqname FROM SYSCAT.SEQUENCES WHERE seqschema = {s} UNION SELECT typename FROM SYSCAT.DATATYPES WHERE typeschema = {s}) AS x(n) WHERE n LIKE '%\"%'"
            ),
            "Db2 describes names with a quote mark in them wrongly",
        ),
    ];
    for (sql, why) in reasons {
        let found = names(c, &sql)?;
        if !found.is_empty() {
            return Err(format!("This schema cannot be backed up without loss: {why}: {}.", list(&found)));
        }
    }
    Ok(())
}

fn tables(c: &mut dyn Connection, schema: &str, limits: &mut Vec<String>) -> Result<Vec<Table>, String> {
    let sql = format!(
        "SELECT c.tabname, c.colname, c.typename, c.codepage, c.generated, c.identity, CASE WHEN 'Y' IN (c.rowchangetimestamp, c.rowbegin, c.rowend, c.transactionstartid) THEN 'Y' ELSE 'N' END FROM SYSCAT.COLUMNS c JOIN SYSCAT.TABLES t ON t.tabschema = c.tabschema AND t.tabname = c.tabname \
         WHERE c.tabschema = {} AND t.type = 'T' ORDER BY c.tabname, c.colno",
        q(schema)
    );
    let (mut out, mut renewed): (Vec<Table>, Vec<String>) = (vec![], vec![]);
    for r in rows(c, &sql, 1_000_000)? {
        let r: Vec<&str> = r.iter().map(|v| v.trim_end()).collect();
        let [table, name, ty, codepage, generated, identity, change] = r[..] else { return Err("the server described a column in an unknown way".into()) };
        if out.last().is_none_or(|t| t.name != table) {
            out.push(Table { name: table.into(), columns: vec![] });
        }
        if change == "Y" && generated == "A" {
            renewed.push(format!("{table}.{name}"));
        }
        if generated == "A" && identity != "Y" {
            continue; // Db2 computes it
        }
        let ty = column_type(ty, codepage).ok_or_else(|| format!("This schema cannot be backed up without loss: Datrix cannot copy the type {ty} of {table}.{name}."))?;
        let last = out.len() - 1;
        out[last].columns.push(Column { name: name.into(), ty, identity: generated == "A" });
    }
    if !renewed.is_empty() {
        limits.push(format!("These columns get the time of the restore, as Db2 always sets them itself: {}.", list(&renewed)));
    }
    Ok(out)
}

/// The statements that make the schema, in Db2's order. Db2 writes them to a table of its own, from which they go again.
fn structure(c: &mut dyn Connection, schema: &str) -> Result<Vec<Statement>, String> {
    // The table does not exist before the first call in a database.
    let before = number(c, "SELECT COALESCE(MAX(op_token), 0) FROM SYSTOOLS.DB2LOOK_INFO").unwrap_or(0);
    run(c, &format!("BEGIN DECLARE t INTEGER; CALL SYSPROC.DB2LK_GENERATE_DDL({}, t); END", q(&format!("-e -z {}", if schema.to_uppercase() == schema && !schema.contains(' ') { schema.to_string() } else { id(schema) }))))
        .map_err(|e| format!("Db2 did not describe the schema. That takes an administrator's rights (DBADM).\n{e}"))?;
    let token = number(c, &format!("SELECT COALESCE(MAX(op_token), 0) FROM SYSTOOLS.DB2LOOK_INFO WHERE op_token > {before} AND obj_type = 'SCHEMA' AND obj_name = {}", q(schema)))?;
    let r = rows(c, &format!("SELECT obj_type, sql_stmt, obj_qualifier, obj_name FROM SYSTOOLS.DB2LOOK_INFO WHERE op_token = {token} ORDER BY op_sequence"), 1_000_000);
    run(c, &format!("CALL SYSPROC.DB2LK_CLEAN_TABLE({token})"))?;
    let r = r?;
    let described: BTreeSet<&str> = r.iter().filter_map(|r| r.get(3)).map(|n| n.trim_end()).collect();
    let s = q(schema);
    let of_index = not_of_index(schema);
    let there = names(
        c,
        &format!(
            "SELECT tabname FROM SYSCAT.TABLES WHERE tabschema = {s} AND {of_index} UNION ALL SELECT specificname FROM SYSCAT.ROUTINES WHERE routineschema = {s} AND routinemodulename IS NULL AND origin NOT IN ('S', 'T') \
             UNION ALL SELECT trigname FROM SYSCAT.TRIGGERS WHERE trigschema = {s} UNION ALL SELECT seqname FROM SYSCAT.SEQUENCES WHERE seqschema = {s} AND seqtype = 'S' \
             UNION ALL SELECT varname FROM SYSCAT.VARIABLES WHERE varschema = {s} UNION ALL SELECT typename FROM SYSCAT.DATATYPES WHERE typeschema = {s}"
        ),
    )?;
    let from_query: BTreeSet<String> = names(c, &format!("SELECT tabname FROM SYSCAT.TABLES WHERE tabschema = {s} AND type = 'S'"))?.into_iter().collect();
    let missing: Vec<String> = there.into_iter().filter(|n| !described.contains(n.as_str())).collect();
    if !missing.is_empty() {
        return Err(format!("This schema cannot be backed up without loss: Db2 does not describe {}.", list(&missing)));
    }
    Ok(r.into_iter()
        .filter(|r| r[0].trim_end() != "SCHEMA") // the target has it
        .map(|r| Statement { kind: if r[0].trim_end() == "TABLE" && from_query.contains(r[3].trim_end()) { MADE_FROM_QUERY } else { r[0].trim_end() }.into(), sql: r[1].trim().into(), schema: Some(r[2].trim_end()).filter(|q| !q.is_empty()).unwrap_or(schema).into() })
        .collect())
}

/// A value too long for its row, to be read in pieces afterwards.
struct Long {
    column: usize,
    row_id: String,
    units: usize,
}

struct Rows {
    count: u64,
    long: Vec<Long>,
}

/// Rows of the table, and values that are not NULL of each column.
fn count(c: &mut dyn Connection, from: &str, t: &Table) -> Result<Vec<u64>, String> {
    let cols: String = t.columns.iter().map(|col| format!(", COUNT({})", id(&col.name))).collect();
    let r = rows(c, &format!("SELECT COUNT(*){cols} FROM {from}"), 1)?.into_iter().next().unwrap_or_default();
    r.iter().map(|n| n.trim().trim_end_matches('.').parse().map_err(|_| "the server gave no number".to_string())).collect()
}

/// Writes the rows of a table as one JSON array each; what is too long stays out.
fn copy_rows(c: &mut dyn Connection, from: &str, t: &Table, little_endian: bool, out: &mut dyn Write, ctl: &Control) -> Result<(Rows, Vec<u64>), String> {
    let mut select: Vec<String> = vec![];
    for col in &t.columns {
        let name = id(&col.name);
        if col.ty.long() {
            select.push(format!("CASE WHEN {} <= {PIECE} THEN {} END", col.ty.length(&name), col.ty.read(&name)));
            select.push(col.ty.length(&name));
        } else {
            select.push(col.ty.read(&name));
        }
    }
    if t.columns.iter().any(|c| c.ty.long()) {
        select.push("HEX(RID_BIT(t))".into());
    }
    let (mut got, mut filled, mut failed) = (Rows { count: 0, long: vec![] }, vec![0; t.columns.len()], None);
    let mut row = |r: &[Value]| -> Result<(), String> {
        let text = |i: usize| r.get(i).filter(|v| **v != Value::Null).map(|v| v.to_string());
        let (mut at, mut cells) = (0, vec![]);
        for (column, col) in t.columns.iter().enumerate() {
            let value = text(at);
            at += 1;
            let units: Option<usize> = if col.ty.long() {
                at += 1;
                text(at - 1).and_then(|n| n.trim().parse().ok())
            } else {
                None
            };
            cells.push(match (value, units) {
                (Some(v), _) if matches!(col.ty, Type::Real | Type::Double) => Cell::Text(float_text(col.ty, &v, little_endian)?),
                (Some(v), _) => Cell::Text(v),
                (None, Some(units)) if units > PIECE => {
                    got.long.push(Long { column, row_id: text(r.len() - 1).ok_or("the server did not say which row it is")?, units });
                    Cell::Pieces(units.div_ceil(PIECE))
                }
                // The bridge gives NULL for a text that is one NUL character.
                (None, Some(1..)) => return Err(format!("{}.{} holds a text that is only a NUL character (code 0), which cannot be copied", t.name, col.name)),
                (None, _) => Cell::Null,
            });
            filled[column] += u64::from(cells.last() != Some(&Cell::Null));
        }
        let line = serde_json::to_string(&cells).map_err(|e| e.to_string())?;
        ctl.add(line.len() as u64 + 1);
        got.count += 1;
        writeln!(out, "{line}").map_err(|e| e.to_string())
    };
    let end = c
        .stream(&format!("SELECT {} FROM {from} t", select.join(", ")), ALL, &mut |b| {
            failed = if ctl.stopped() { Some(STOPPED.to_string()) } else { b.rows.iter().find_map(|r| row(r).err()) };
            if failed.is_some() { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
        })
        .map_err(|e| e.to_string())?;
    match failed {
        Some(e) => Err(e),
        None if end.truncated => Err(format!("{} has more rows than can be read at once", t.name)),
        None => Ok((got, filled)),
    }
}

fn copy_pieces(c: &mut dyn Connection, from: &str, t: &Table, long: &[Long], out: &mut dyn Write, ctl: &Control) -> Result<(), String> {
    for l in long {
        let col = &t.columns[l.column];
        for start in (0..l.units).step_by(PIECE) {
            if ctl.stopped() {
                return Err(STOPPED.into());
            }
            let n = PIECE.min(l.units - start);
            let sql = format!("SELECT {} FROM {from} t WHERE RID_BIT(t) = X'{}'", col.ty.piece(&id(&col.name), start + 1, n), l.row_id);
            let piece = first(c, &sql).unwrap_or_default();
            if col.ty.units(&piece) != n {
                return Err(format!("{}.{} was changed while it was copied: try again, or block changes while copying", t.name, col.name));
            }
            ctl.add(piece.len() as u64);
            writeln!(out, "{}", serde_json::Value::from(piece)).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Backs up `schema` of a server of version `major`. `block_changes`: nobody can write to its tables meanwhile. What the user
/// has to know about the finished backup, one sentence each.
pub fn backup(c: &mut dyn Connection, major: u32, schema: &str, block_changes: bool, to: &Path, ctl: &Control) -> Result<Vec<String>, String> {
    let made = first(c, "VALUES VARCHAR_FORMAT(CURRENT TIMESTAMP, 'YYYY-MM-DD HH24:MI')")?;
    let mut m = Manifest::new(Engine::Db2, major, schema, made);
    let mut limits = vec![];
    refuse(c, schema)?;
    let tables = tables(c, schema, &mut limits)?;
    let structure = structure(c, schema)?;
    m.valid = names(c, &format!("SELECT * FROM ({}) ORDER BY 1", objects(schema)))?;
    let who: Vec<String> = rights(c, schema)?.into_iter().map(|(who, _)| who).collect::<BTreeSet<_>>().into_iter().collect();
    if !who.is_empty() {
        limits.push(format!("Rights that these accounts have on tables, views and other objects are not part of the backup: {}.", list(&who)));
    }
    let mut w = Writer::new(to)?;
    let text = serde_json::to_vec(&structure).map_err(|e| e.to_string())?;
    w.entry(STRUCTURE)?.write_all(&text).map_err(|e| e.to_string())?;
    if block_changes {
        run(c, "SET CURRENT LOCK TIMEOUT 10")?;
        run(c, "BEGIN")?;
    }
    let r = copy_all(c, schema, &tables, block_changes, &mut w, &mut m, ctl);
    if block_changes {
        // (If the connection is lost, so are the locks.)
        let _ = run(c, "ROLLBACK");
        let _ = run(c, "SET CURRENT LOCK TIMEOUT NULL"); // the database's own
    }
    let changed = r?;
    if !changed.is_empty() {
        limits.push(format!("Written to while it was copied, so tables may not fit together: {}.", list(&changed)));
    }
    if ctl.stopped() {
        return Err(STOPPED.into());
    }
    w.finish(&m)?;
    Ok(limits)
}

/// Rights of accounts on objects of the schema, which go with these objects.
fn rights(c: &mut dyn Connection, schema: &str) -> Result<Vec<Right>, String> {
    let of = [("TABAUTH", "tabschema", "tabname"), ("ROUTINEAUTH", "schema", "specificname"), ("SEQUENCEAUTH", "seqschema", "seqname"), ("VARIABLEAUTH", "varschema", "varname")];
    let sql = of.map(|(view, col, name)| format!("SELECT grantee, '{view} ' || COALESCE({name}, '*') FROM SYSCAT.{view} WHERE {col} = {} AND grantortype <> 'S'", q(schema)));
    Ok(rows(c, &sql.join(" UNION "), 1_000_000)?.into_iter().filter_map(|r| <[String; 2]>::try_from(r).ok()).map(|[who, what]| (who.trim_end().into(), what)).collect())
}

/// Copies every table; the names of those that were written to meanwhile.
fn copy_all(c: &mut dyn Connection, schema: &str, tables: &[Table], block: bool, w: &mut Writer, m: &mut Manifest, ctl: &Control) -> Result<Vec<String>, String> {
    let name = |t: &Table| format!("{}.{}", id(schema), id(&t.name));
    if block {
        for t in tables {
            run(c, &format!("LOCK TABLE {} IN SHARE MODE", name(t))).map_err(|e| format!("{} is being written to, so changes could not be blocked: {e}", t.name))?;
        }
    }
    let little_endian = first(c, "VALUES HEX(DOUBLE(1))")?.starts_with('0');
    let mut changed = vec![];
    for (i, t) in tables.iter().enumerate() {
        let from = name(t);
        let before = count(c, &from, t)?;
        let out = w.entry(&format!("{i}.json"))?;
        writeln!(out, "{}", serde_json::to_string(t).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        let (got, filled) = copy_rows(c, &from, t, little_endian, out, ctl)?;
        if !got.long.is_empty() {
            copy_pieces(c, &from, t, &got.long, w.entry(&format!("{i}.long"))?, ctl)?;
        }
        let seen: Vec<u64> = std::iter::once(got.count).chain(filled).collect();
        if seen != before {
            if count(c, &from, t)? == before {
                return Err(format!("{} did not arrive as it is on the server", t.name));
            }
            changed.push(t.name.clone());
        }
        m.rows.insert(t.name.clone(), got.count);
    }
    Ok(changed)
}

/// Restores the backup `from` into `schema`. `prepare` looks at the target again and empties it; it is called when the file
/// is known to be whole. Returns what the user has to know.
pub fn restore(
    c: &mut dyn Connection,
    major: u32,
    schema: &str,
    from: &Path,
    ctl: &Control,
    prepare: &mut dyn FnMut(&mut dyn Connection) -> Result<(), String>,
) -> Result<Vec<String>, String> {
    let m = archive::check(from, &|| ctl.stopped())?;
    m.fits(Engine::Db2, major)?;
    if m.schema != schema {
        return Err(format!("This backup can only be restored as {}: its statements name that schema.", m.schema));
    }
    let mut zip = archive::open(from)?;
    let structure: Vec<Statement> = serde_json::from_reader(BufReader::new(zip.by_name(STRUCTURE).map_err(|e| e.to_string())?)).map_err(|e| e.to_string())?;
    let (early, late): (Vec<_>, Vec<_>) = structure.into_iter().partition(before_rows);
    naming_rights(c, schema, rights, |c| {
        prepare(c)?;
        let mut rest = create(c, early, may_wait, ctl)?;
        for i in 0..m.rows.len() {
            load(c, schema, &mut zip, &mut archive::open(from)?, i, ctl)?;
        }
        rest.extend(late);
        create(c, rest, |_| false, ctl)?;
        for t in names(c, &format!("SELECT tabname FROM SYSCAT.TABLES WHERE tabschema = {} AND type = 'S'", q(schema)))? {
            run_again(c, &format!("REFRESH TABLE {}.{}", id(schema), id(&t)))?;
        }
        verify(c, schema, &m)?;
        Ok(vec![])
    })
}

/// Runs statements in order; those that fail are tried again after the others, as they may need one of them.
/// Returns those that nothing helped, if all of them `may_stay`.
fn create(c: &mut dyn Connection, mut todo: Vec<Statement>, may_stay: fn(&Statement) -> bool, ctl: &Control) -> Result<Vec<Statement>, String> {
    let mut place = String::new();
    while !todo.is_empty() {
        let (before, mut why) = (todo.len(), String::new());
        let mut again = vec![];
        for s in todo {
            if ctl.stopped() {
                return Err(STOPPED.into());
            }
            if place != s.schema {
                run_again(c, &format!("SET CURRENT SCHEMA = {}", q(&s.schema)))?;
                run_again(c, &format!("SET CURRENT PATH = SYSTEM PATH, {}", id(&s.schema)))?;
                place = s.schema.clone();
            }
            let made = matches!(s.kind.as_str(), "TABLE" | "INDEX" | MADE_FROM_QUERY) && s.sql.get(..6).is_some_and(|w| w.eq_ignore_ascii_case("CREATE"));
            let sql = if made { default_space(&s.sql) } else { s.sql.clone() };
            if let Err(e) = run_again(c, &sql) {
                if why.is_empty() && !may_stay(&s) {
                    why = format!("{e}\n{}", s.sql.trim().chars().take(300).collect::<String>());
                }
                again.push(s);
            }
        }
        if again.len() == before {
            if again.iter().all(may_stay) {
                return Ok(again);
            }
            return Err(format!("Db2 could not create {before} of the schema's objects:\n{why}"));
        }
        todo = again;
    }
    Ok(vec![])
}

fn next_line(from: &mut dyn BufRead) -> Result<Option<String>, String> {
    let mut line = String::new();
    let n = from.read_line(&mut line).map_err(|e| e.to_string())?;
    Ok((n > 0).then_some(line))
}

/// Loads table number `i`. `pieces` is the same archive again, as long values are in a file of their own.
fn load(c: &mut dyn Connection, schema: &str, zip: &mut Archive, pieces: &mut Archive, i: usize, ctl: &Control) -> Result<(), String> {
    let damaged = |e: serde_json::Error| format!("the backup is damaged: {e}");
    let mut lines = BufReader::new(zip.by_name(&format!("{i}.json")).map_err(|e| e.to_string())?);
    let t: Table = serde_json::from_str(&next_line(&mut lines)?.unwrap_or_default()).map_err(damaged)?;
    let mut long = pieces.by_name(&format!("{i}.long")).ok().map(BufReader::new);
    let table = format!("{}.{}", id(schema), id(&t.name));
    let identity = t.columns.iter().find(|c| c.identity).map(|c| format!("ALTER TABLE {table} ALTER COLUMN {} SET GENERATED", id(&c.name)));
    if let Some(alter) = &identity {
        run_again(c, &format!("{alter} BY DEFAULT"))?;
    }
    let head = format!("INSERT INTO {table} ({}) VALUES ", t.columns.iter().map(|c| id(&c.name)).collect::<Vec<_>>().join(", "));
    let helper = format!("{}.{}", id(schema), id(&unique("DATRIX_PART")));
    if long.is_some() {
        run_again(c, &format!("CREATE TABLE {helper} (n INTEGER, i INTEGER, t CLOB(32000), b BLOB(32000)) ORGANIZE BY ROW"))?;
    }
    let mut sql = String::new();
    while let Some(line) = next_line(&mut lines)? {
        if ctl.stopped() {
            return Err(STOPPED.into());
        }
        let cells: Vec<Cell> = serde_json::from_str(&line).map_err(damaged)?;
        if cells.len() != t.columns.len() {
            return Err(format!("the backup is damaged: a row of {} has {} values", t.name, cells.len()));
        }
        if cells.iter().any(|c| matches!(c, Cell::Pieces(_))) {
            let from = long.as_mut().ok_or("the backup is damaged: long values are missing")?;
            let insert = long_row(c, &helper, &head, &t, &cells, from, ctl)?;
            run_again(c, &insert).map_err(|e| format!("{}: {e}", t.name))?;
            run_again(c, &format!("DELETE FROM {helper}"))?;
        } else {
            sql += if sql.is_empty() { &head } else { ", " };
            sql += &row_values(&t, &cells)?;
        }
        ctl.add(line.len() as u64);
        if sql.len() > STATEMENT {
            run_again(c, &std::mem::take(&mut sql)).map_err(|e| format!("{}: {e}", t.name))?;
        }
    }
    if !sql.is_empty() {
        run_again(c, &sql).map_err(|e| format!("{}: {e}", t.name))?;
    }
    if long.is_some() {
        run_again(c, &format!("DROP TABLE {helper}"))?;
    }
    identity.map_or(Ok(()), |alter| run_again(c, &format!("{alter} ALWAYS")))
}

fn row_values(t: &Table, cells: &[Cell]) -> Result<String, String> {
    let mut long = 0;
    let values: Result<Vec<String>, String> = t
        .columns
        .iter()
        .zip(cells)
        .map(|(col, cell)| match cell {
            Cell::Null => Ok("NULL".into()),
            Cell::Text(v) => literal(col.ty, v),
            Cell::Pieces(_) => {
                long += 1;
                Ok(col.ty.unwhole(&format!("v{}", long - 1)))
            }
        })
        .collect();
    Ok(format!("({})", values?.join(", ")))
}

/// Puts the pieces of a row's long values into `helper`; the statement that makes the row of them.
fn long_row(c: &mut dyn Connection, helper: &str, head: &str, t: &Table, cells: &[Cell], from: &mut dyn BufRead, ctl: &Control) -> Result<String, String> {
    let (mut declare, mut join) = (String::new(), String::new());
    let long = t.columns.iter().zip(cells).filter_map(|(col, cell)| if let Cell::Pieces(n) = cell { Some((col.ty, *n)) } else { None });
    for (n, (ty, count)) in long.enumerate() {
        for i in 0..count {
            if ctl.stopped() {
                return Err(STOPPED.into());
            }
            let piece: String = serde_json::from_str(&next_line(from)?.unwrap_or_default()).map_err(|e| format!("the backup is damaged: {e}"))?;
            ctl.add(piece.len() as u64);
            let (column, value) = if matches!(ty, Type::Bytes { .. }) { ("b", literal(Type::Bytes { for_bit: false }, &piece)?) } else { ("t", q(&piece)) };
            run_again(c, &format!("INSERT INTO {helper} (n, i, {column}) VALUES ({n}, {i}, {value})"))?;
        }
        let (column, empty) = if matches!(ty, Type::Bytes { .. }) { ("b", "EMPTY_BLOB()") } else { ("t", "EMPTY_CLOB()") };
        declare += &format!("DECLARE v{n} {}; ", ty.whole(count));
        join += &format!("SET v{n} = {empty}; FOR x{n} AS SELECT {column} AS p FROM {helper} WHERE n = {n} ORDER BY i DO SET v{n} = v{n} || x{n}.p; END FOR; ");
    }
    Ok(format!("BEGIN {declare}{join}{head}{}; END", row_values(t, cells)?))
}

/// The target itself has to say that everything is there.
fn verify(c: &mut dyn Connection, schema: &str, m: &Manifest) -> Result<(), String> {
    for (t, want) in &m.rows {
        let got = number(c, &format!("SELECT COUNT(*) FROM {}.{}", id(schema), id(t)))?;
        if got != *want {
            return Err(format!("{t} had {want} rows and now has {got}"));
        }
    }
    // Db2 checks some objects only when they are used.
    let _ = run(c, &format!("CALL SYSPROC.ADMIN_REVALIDATE_DB_OBJECTS(NULL, {}, NULL)", q(schema)));
    let now: BTreeSet<String> = names(c, &objects(schema))?.into_iter().collect();
    let broken: Vec<String> = m.valid.iter().filter(|o| !now.contains(*o)).cloned().collect();
    if broken.is_empty() { Ok(()) } else { Err(format!("All rows are there, but these are missing or do not work here: {}", list(&broken))) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use datrix_core::{ColumnInfo, ResultSet, TableInfo, TableRef};

    /// Db2 rolls back the first so many statements it is given.
    struct Busy(usize, Vec<String>);
    impl Connection for Busy {
        fn execute(&mut self, sql: &str, _: usize) -> datrix_core::Result<ResultSet> {
            self.1.push(sql.into());
            if self.1.len() <= self.0 { Err(datrix_core::Error::Query("DB2 SQL Error: SQLCODE=-911, SQLSTATE=40001, SQLERRMC=2".into())) } else { Ok(ResultSet::default()) }
        }
        fn tables(&mut self) -> datrix_core::Result<Vec<TableInfo>> {
            Ok(vec![])
        }
        fn columns(&mut self, _: &TableRef) -> datrix_core::Result<Vec<ColumnInfo>> {
            Ok(vec![])
        }
    }

    /// Its text arrives as NULL, though it is one character long. Counting cannot tell while others write to the table.
    #[test]
    fn a_nul_character_is_never_taken_for_null() {
        struct Nul;
        impl Connection for Nul {
            fn execute(&mut self, _: &str, _: usize) -> datrix_core::Result<ResultSet> {
                Ok(ResultSet { rows: vec![vec![Value::Null, Value::Int(1), Value::Text("01".into())]], ..Default::default() })
            }
            fn tables(&mut self) -> datrix_core::Result<Vec<TableInfo>> {
                Ok(vec![])
            }
            fn columns(&mut self, _: &TableRef) -> datrix_core::Result<Vec<ColumnInfo>> {
                Ok(vec![])
            }
        }
        let t = Table { name: "T".into(), columns: vec![Column { name: "V".into(), ty: Type::Text, identity: false }] };
        let e = copy_rows(&mut Nul, "T", &t, true, &mut vec![], &Control::default()).map(|_| ()).unwrap_err();
        assert!(e.contains("T.V") && e.contains("NUL"), "{e}");
    }

    #[test]
    fn a_deadlock_is_tried_again() {
        let table = || vec![Statement { kind: "TABLE".into(), sql: "CREATE TABLE \"S\".\"T\" (I INT)".into(), schema: String::new() }];
        let mut c = Busy(2, vec![]);
        create(&mut c, table(), |_| false, &Control::default()).unwrap();
        assert_eq!(c.1.len(), 3);
        assert!(create(&mut Busy(99, vec![]), table(), |_| false, &Control::default()).unwrap_err().contains("-911"), "not forever");
        // While changes are blocked, a statement rolled back has given up the locks.
        let mut c = Busy(1, vec![]);
        assert!(run(&mut c, "LOCK TABLE t IN SHARE MODE").is_err() && c.1.len() == 1);
    }

    #[test]
    fn types_are_told_apart() {
        assert_eq!(column_type("VARCHAR", "0"), Some(Type::Bytes { for_bit: true }), "FOR BIT DATA");
        assert_eq!(column_type("VARCHAR", "1208"), Some(Type::Text));
        assert_eq!((column_type("INTEGER", "0"), column_type("BLOB", "0")), (Some(Type::Plain), Some(Type::Bytes { for_bit: false })));
        for unknown in ["ROW", "ARRAY", "REFERENCE", "DT", "ST_POINT", ""] {
            assert_eq!(column_type(unknown, "0"), None, "{unknown}");
        }
    }

    #[test]
    fn numbers_keep_every_bit() {
        // A simple generator: every run tries the same numbers.
        let mut bits = 0x2545_F491_4F6C_DD1Du64;
        let extremes = [f64::MAX, f64::MIN_POSITIVE, -1.5, 0.0, 1.0 / 3.0].map(f64::to_bits);
        let random = std::iter::repeat_with(|| {
            bits ^= bits << 13;
            bits ^= bits >> 7;
            bits ^= bits << 17;
            bits
        });
        for b in extremes.into_iter().chain(random.take(1000)).filter(|b| f64::from_bits(*b).is_finite()) {
            for (bytes, little) in [(b.to_le_bytes(), true), (b.to_be_bytes(), false)] {
                let sql = literal(Type::Double, &float_text(Type::Double, &hex(&bytes), little).unwrap()).unwrap();
                assert_eq!(sql.parse::<f64>().unwrap().to_bits(), b, "{sql}");
                assert!(sql.contains('E'), "{sql}: without it, Db2 takes a DECIMAL");
            }
            let f = f32::from_bits(b as u32);
            if f.is_finite() {
                let sql = literal(Type::Real, &float_text(Type::Real, &hex(&f.to_le_bytes()), true).unwrap()).unwrap();
                assert_eq!(sql.parse::<f32>().unwrap().to_bits(), f.to_bits());
            }
        }
    }

    #[test]
    fn a_file_cannot_bring_its_own_sql() {
        assert_eq!(literal(Type::Text, "it's\n\u{1f600}").unwrap(), "'it''s\n\u{1f600}'");
        assert_eq!(literal(Type::Bytes { for_bit: true }, "00ff").unwrap(), "X'00FF'");
        assert_eq!(literal(Type::Timestamp, "2026-12-24-10.00.00.123456789012").unwrap(), "TIMESTAMP('2026-12-24-10.00.00.123456789012', 12)");
        assert_eq!(literal(Type::Timestamp, "2026-12-24-10.00.00").unwrap(), "TIMESTAMP('2026-12-24-10.00.00', 0)");
        for (ty, bad) in [(Type::Plain, "1); DROP"), (Type::Plain, ""), (Type::Double, "x"), (Type::Real, "NaN"), (Type::Bytes { for_bit: false }, "0'"), (Type::Bytes { for_bit: false }, "123")] {
            assert!(literal(ty, bad).is_err(), "{ty:?} {bad}");
        }
    }

    #[test]
    fn what_comes_before_rows() {
        let s = |kind: &str, sql: &str| before_rows(&Statement { kind: kind.into(), sql: sql.into(), schema: String::new() });
        assert!(s("TABLE", "CREATE TABLE \"SHOP    \".\"T\"  (") && s("SEQUENCE", "ALTER SEQUENCE \"S\".\"SQ\" RESTART WITH 5"));
        assert!(!s("TABLE", "CREATE TABLE shop.mq AS (SELECT 1 FROM t)") && !s("TABLE", "ALTER TABLE \"S\".\"T\" ALTER COLUMN \"I\" RESTART WITH 5") && !s("TRIGGER", "CREATE TRIGGER t"));
        let table = |space: &str, part: &str| format!("CREATE TABLE \"S\".\"T\" (\n\t\"IN \" CHAR(5) DEFAULT 'IN \"x\"')\n\t {space}PARTITION BY RANGE(\"I\") (PART \"P\" STARTING(0) ENDING(9){part}, \n PART \"Q\")\n ORGANIZE BY ROW");
        assert_eq!(default_space(&table("IN \"A\", \"B\" INDEX IN \"C\" LONG IN \"D\" ", " IN \"E\"")).split_whitespace().collect::<String>(), table("", "").split_whitespace().collect::<String>());
    }

    #[test]
    fn cells_are_unmistakable_in_a_file() {
        let row = vec![Cell::Null, Cell::Text("null".into()), Cell::Text("7".into()), Cell::Text(String::new()), Cell::Pieces(7)];
        let line = serde_json::to_string(&row).unwrap();
        assert_eq!(line, r#"[null,"null","7","",7]"#);
        assert_eq!(serde_json::from_str::<Vec<Cell>>(&line).unwrap(), row);
    }
}

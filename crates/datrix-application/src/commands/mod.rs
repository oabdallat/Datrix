//! Commands: operations that change data.

pub mod delete_row;
pub mod edit_cell;
pub mod import_csv;
pub mod insert_row;

use crate::Result;
use datrix_core::{Connection, Dialect, ResultSet, Value};

/// Refuses a keyed write that would hit more or fewer than one row. Counting first matters: checking the
/// affected count after the write (as `run_one` does) is too late, autocommit has already changed all of them.
pub(crate) fn ensure_one_row(conn: &mut dyn Connection, d: Dialect, table: &str, wh: &str) -> Result<()> {
    let rs = conn.execute(&format!("SELECT count(*) FROM {} WHERE {wh}", d.quote_table(table)), 1)?;
    let n = rs.rows.first().and_then(|r| r.first()).map(|v| v.to_string()).and_then(|s| s.trim().parse::<u64>().ok());
    match n {
        Some(1) => Ok(()),
        Some(n) => Err(format!("this key matches {n} rows, not 1: nothing was changed").into()),
        None => Err("could not verify that the key matches exactly one row: nothing was changed".into()),
    }
}

/// Runs a write that must touch exactly one row.
pub(crate) fn run_one(conn: &mut dyn Connection, d: Dialect, sql: &str) -> Result<()> {
    tracing::debug!(%sql, "single-row write");
    match conn.execute(sql, 1)?.affected {
        Some(1) | None => Ok(()),
        // A ClickHouse mutation reports no row count; `ensure_one_row` checked the key beforehand.
        Some(_) if d == Dialect::ClickHouse => Ok(()),
        Some(n) => Err(format!("expected to change 1 row, changed {n}").into()),
    }
}

/// SQL literal for a primary-key value; `None` for types we won't guess at.
fn key_literal(v: &Value, d: Dialect) -> Option<String> {
    match v {
        Value::Int(i) => Some(i.to_string()),
        Value::Text(t) => Some(d.quote_str(t)),
        _ => None,
    }
}

/// `pk = value AND ...` for one result row. Refuses tables without a usable key.
pub(crate) fn where_pk(rs: &ResultSet, pks: &[&str], row: usize, d: Dialect) -> Result<String> {
    if pks.is_empty() {
        return Err("This table has no primary key, so rows cannot be changed safely".into());
    }
    let mut wh = vec![];
    for pk in pks {
        let i = rs.columns.iter().position(|c| c == pk).ok_or("the primary key column is not in this result")?;
        let cell = rs.rows.get(row).and_then(|r| r.get(i)).ok_or("row is out of range")?;
        let lit = key_literal(cell, d).ok_or("this row's key type cannot be edited safely")?;
        wh.push(format!("{} = {lit}", d.quote_ident(pk)));
    }
    Ok(wh.join(" AND "))
}

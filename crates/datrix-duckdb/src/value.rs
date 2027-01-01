//! Arrow columns, as DuckDB hands them over, to cells.

use datrix_core::{Error, Result, Value};
use duckdb::arrow::array::{Array, ArrayRef, AsArray, RecordBatch};
use duckdb::arrow::compute::cast;
use duckdb::arrow::datatypes::{DataType, Decimal128Type, FieldRef, Float32Type, Float64Type, Int64Type, UInt64Type};
use duckdb::arrow::util::display::{ArrayFormatter, FormatOptions};
use std::sync::Arc;

fn q(e: impl std::fmt::Display) -> Error {
    Error::Query(e.to_string())
}

pub(crate) fn rows(b: &RecordBatch) -> Result<Vec<Vec<Value>>> {
    let mut columns = b.columns().iter().map(|c| Ok(column(c)?.into_iter())).collect::<Result<Vec<_>>>()?;
    Ok((0..b.num_rows()).map(|_| columns.iter_mut().filter_map(Iterator::next).collect()).collect())
}

/// The type with offsets for time zones, also deep inside: Arrow does not know zones by name.
fn offsets(ty: &DataType) -> DataType {
    let inner = |f: &FieldRef| Arc::new(f.as_ref().clone().with_data_type(offsets(f.data_type())));
    match ty {
        DataType::Timestamp(unit, Some(_)) => DataType::Timestamp(*unit, Some("+00:00".into())),
        DataType::List(f) => DataType::List(inner(f)),
        DataType::FixedSizeList(f, n) => DataType::FixedSizeList(inner(f), *n),
        DataType::Struct(all) => DataType::Struct(all.iter().map(inner).collect()),
        DataType::Map(f, sorted) => DataType::Map(inner(f), *sorted),
        ty => ty.clone(),
    }
}

pub(crate) fn column(a: &ArrayRef) -> Result<Vec<Value>> {
    let cells = |f: &dyn Fn(usize) -> Value| (0..a.len()).map(|i| if a.is_null(i) { Value::Null } else { f(i) }).collect();
    let whole = |n: i128| i64::try_from(n).map_or_else(|_| Value::Text(n.to_string()), Value::Int);
    Ok(match a.data_type() {
        DataType::Null => vec![Value::Null; a.len()],
        DataType::Boolean => cells(&|i| Value::Text(a.as_boolean().value(i).to_string())),
        DataType::Int8 | DataType::Int16 | DataType::Int32 | DataType::Int64 | DataType::UInt8 | DataType::UInt16 | DataType::UInt32 => {
            let a = cast(a, &DataType::Int64).map_err(q)?;
            cells(&|i| Value::Int(a.as_primitive::<Int64Type>().value(i)))
        }
        DataType::UInt64 => cells(&|i| whole(a.as_primitive::<UInt64Type>().value(i).into())),
        // HUGEINT, which is also what SUM gives.
        DataType::Decimal128(_, 0) => cells(&|i| whole(a.as_primitive::<Decimal128Type>().value(i))),
        // Through its text: 0.1 would become 0.10000000149011612.
        DataType::Float32 => cells(&|i| {
            let x = a.as_primitive::<Float32Type>().value(i);
            Value::Float(x.to_string().parse().unwrap_or(x.into()))
        }),
        DataType::Float64 => cells(&|i| Value::Float(a.as_primitive::<Float64Type>().value(i))),
        DataType::Utf8 => cells(&|i| Value::Text(a.as_string::<i32>().value(i).into())),
        DataType::Binary => cells(&|i| Value::Blob(a.as_binary::<i32>().value(i).to_vec())),
        ty => {
            // Only what RETURNING, CALL and the like give: in a query DuckDB has made it text.
            // shortcut: so there a time with zone is in UTC, and Arrow writes lists and structs; cast them in the statement if that matters
            let options = FormatOptions::new().with_null("NULL").with_timestamp_format(Some("%Y-%m-%d %H:%M:%S%.f")).with_timestamp_tz_format(Some("%Y-%m-%d %H:%M:%S%.f+00"));
            // The statement may have written its rows by now: what cannot be shown must not look like a failure.
            let utc = cast(a, &offsets(ty)).unwrap_or_else(|_| a.clone());
            let text = ArrayFormatter::try_new(&utc, &options).ok();
            cells(&|i| Value::Text(text.as_ref().and_then(|t| t.value(i).try_to_string().ok()).unwrap_or_else(|| format!("({ty}: cannot be shown)"))))
        }
    })
}

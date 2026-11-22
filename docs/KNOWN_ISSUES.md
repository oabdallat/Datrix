# Known issues

Findings from the 2026-11-22 whole-project code review that were verified as real but deliberately
not fixed. Each says what happens, why it was left, and what the fix would involve.

## Table names containing a dot are split into schema and table

- **Where:** `Dialect::quote_table` (`crates/datrix-core/src/lib.rs`) splits on every `.`;
  `PgConn::columns` (`crates/datrix-postgres/src/lib.rs`) does `split_once('.')`.
- **What happens:** SQLite, MySQL, ODBC and JDBC `tables()` return bare names, so a legal table such as
  `v1.0_data` is quoted as `"v1"."0_data"` when browsing, editing or deleting ("no such table: v1").
  On PostgreSQL its `columns()` come back empty, so the primary key is unknown and cell editing is blocked.
- **Why not fixed:** a table name is a plain `String` across the whole app and Postgres encodes the
  schema in it (`schema.table`, bare for `public`), so a dot cannot be told apart from a separator
  without changing the model. Dots in table names are rare.
- **Proper fix:** carry schema and table separately (a small `TableRef { schema: Option<String>, name }`)
  through `TableInfo`, the application commands and the driver `columns()` call. A cheaper partial fix is
  to stop splitting for MySQL (its `tables()` never qualifies), but SQLite would stay affected.

## CSV import: empty strings and atomicity

- **Where:** `insert_batch` and `run` in `crates/datrix-application/src/commands/import_csv.rs`.
- **What happens:**
  - Every empty field becomes `NULL`, so a quoted empty string (`""`) cannot be imported as an empty
    string, and a blank in a `NOT NULL` text column fails the import.
  - `run` reports `atomic = true` whenever `BEGIN` succeeds. On MySQL with a non-transactional engine
    (MyISAM) `BEGIN` succeeds but nothing rolls back, so a failed import leaves earlier rows behind
    while the UI says the import was all-or-nothing.
- **Why not fixed:** empty-is-NULL is the documented behaviour (see the doc comment on `insert_batch`) and
  matches common import tools. The parser sees whether a field was quoted but does not expose it, because
  `Parsed.rows` is `Vec<Vec<String>>` and the UI reads it. Atomicity cannot be detected generically, since
  the storage engine is driver-specific.
- **Proper fix:** have `parse_csv` return fields as `Option<String>` (or a small `Field` type) with
  unquoted-empty as `None`, quoted-empty as `Some("")`, and map `None` to `NULL`. For atomicity, add a
  driver capability for transactional DDL/DML, or read the table engine on MySQL, and word the result
  message accordingly.

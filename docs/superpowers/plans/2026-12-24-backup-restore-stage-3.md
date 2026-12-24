# Backup and Restore (stage 3: Oracle and Db2) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Back up one Oracle or Db2 schema to a file on this computer, and restore it into the same or another server.

**Architecture:** Oracle's Data Pump runs through SQL and Datrix moves its file over the same connection. For Db2, the server supplies the structure and Datrix copies the rows. Both work on a `datrix_core::Connection`, in two new modules of `datrix-backup`. Both write a zip with a manifest. Questions about the target and emptying it stay in `datrix-application`.

**Tech Stack:** Rust 2024, `zip`, `serde`, `serde_json`, `sha2` (all in `Cargo.lock`), iced 0.14, Java for the JDBC sidecar.

**Spec:** `docs/superpowers/specs/2026-12-24-backup-restore-stage-3-design.md`

## Global Constraints

- No crate that is not in `Cargo.lock`. `datrix-backup` depends on no Datrix crate but `datrix-core`. No plugin protocol change.
- A backup is written to `<name>.part` and renamed only after every check. The whole file is checked before the target is touched.
- `COMPLETED` from Oracle proves nothing. Success needs a clean log **and** a check of the target.
- What would be lost without anyone noticing is refused; what is knowingly lacking is named in the result.
- The target schema must exist. Its account, password and rights stay.
- Restore is refused on read-only connections, in the menu and again when the job starts.
- JDBC only. ODBC entries are greyed out with a reason.
- Names go through `Dialect::Fetch.quote_ident` / `quote_str`, never into SQL as they are.
- Functions stay under 100 lines; `cargo clippy --workspace --all-targets --locked -- -D warnings` is clean.
- Commits never credit Claude. Style: `Sentence in plain words (DTX-050)`.

## What planning changed in the spec

- **Rollback does nothing on Db2 over JDBC.** Found 2026-12-24 with Datrix's own code: insert, `ROLLBACK` says OK, the row stays. The sidecar never turns auto-commit off, and Datrix sends no `BEGIN` to Oracle and Db2. So "Block changes while copying" cannot hold its lock either: another session could write. Task 1 fixes this. It is useful without the rest and can go to `main` by itself.
- **Db2's schema is created again right after it is dropped**, with its old owner. Otherwise a failed replace would leave no schema, and the rule "must exist" would block the next try.
- **The Oracle and Db2 steps themselves live in `datrix-backup`**, as PostgreSQL's `CLEAR` does. Only the questions and the emptying are in `datrix-application`.

## Review Focus

1. The server's or JVM's language is not English: log lines read differently. Codes and numbers decide, never words. Task 3.
2. A text value that is a single NUL character arrives from the sidecar as NULL. The backup must fail, not change it. Task 5.
3. A table with more rows than one read may return (the sidecar takes a 32-bit limit). `truncated` must fail the backup. Task 5.
4. The connection drops while an Oracle job runs: the job goes on alone. The message names the job and the file left on the server. Task 3.
5. `CHAR FOR BIT DATA` looks like text and is binary. It must be read as `HEX()`. Task 5.

## Files

| File | Responsibility |
|---|---|
| `crates/datrix-jdbc/sidecar/Sidecar.java` | A real transaction for Oracle and Db2 |
| `crates/datrix-backup/src/archive.rs` | The zip: manifest, writing, complete check |
| `crates/datrix-backup/src/oracle.rs` | Data Pump jobs, logs, moving the file |
| `crates/datrix-backup/src/db2.rs` | Structure, rows, values as literals |
| `crates/datrix-backup/tests/live_schema.rs` | Round trips against real servers |
| `crates/datrix-application/src/queries/backup_target.rs` | Version, existence, contents, server folders |
| `crates/datrix-application/src/commands/prepare_target.rs` | Emptying a schema |
| `crates/datrix-app/src/backup/{mod,job,view}.rs` | The dialog before a backup, the folder field, the job |
| `crates/datrix-app/src/menu/items.rs` | Entries on a schema |

## Live test setup

Branch `oabdallat/backup-restore-stage-3` from `oabdallat/backup-restore`. Start `datrix-bk3-ora` (51522, databases `FREEPDB1` and `STAGING`) and `datrix-bk3-db2b` (50002, databases `DATRIX` and `COPY1`); wait by polling. New variables, used by the live tests only:

- `DATRIX_TEST_ORACLE=host:port` with `DATRIX_TEST_ORACLE_JAR=<ojdbc jar>`; account `system`, password `datrix`.
- `DATRIX_TEST_DB2=host:port` with `DATRIX_TEST_DB2_JAR=<db2jcc4.jar>`; account `db2inst1`, password `datrix`.

The Db2 driver can be copied out of its container. Oracle's is not on this computer: `ojdbc11-23.26.4.0.0.jar` from Maven Central, the file `catalog/jdbc-lock.json` pins, checked against its hash. 8.8 MB. **Ask before downloading it.** Tests use schemas named `DATRIX_BK_*` and drop them. Run the two products at the same time, as separate commands.

---

### Task 1: Rollback that rolls back on Oracle and Db2

**Files:** Modify `crates/datrix-jdbc/sidecar/Sidecar.java`, `crates/datrix-jdbc/src/lib.rs` (tests), `crates/datrix-application/src/commands/transaction.rs`, `crates/datrix-odbc/src/lib.rs`.

**Interfaces — Produces:** for `Dialect::Fetch`, `transaction::begin` returns `Ok(true)` and sends `BEGIN`. The drivers take exactly `BEGIN`, `COMMIT` and `ROLLBACK` (any case, spaces around) as calls, not SQL, when the product is Oracle or Db2.

- [ ] **Step 1:** Write the failing live test `live_transaction` in `datrix-jdbc`, behind `DATRIX_TEST_DB2` and `DATRIX_TEST_ORACLE`: `BEGIN`, insert, `ROLLBACK` → a second connection counts 0; the same with `COMMIT` → 1; an insert after either → seen at once. Db2 also: `BEGIN`, `LOCK TABLE t IN SHARE MODE`, then an insert by a second connection with `SET CURRENT LOCK TIMEOUT 2` fails, and works after `ROLLBACK`. Also a CSV import whose second row fails: `import_csv` sends `BEGIN` already, which these servers refuse today, so its first row stays; expect 0 rows. Change the unit test in `transaction.rs` that expects no `BEGIN` for `Dialect::Fetch`.
- [ ] **Step 2:** Run it. Expected: FAIL, the count is 1 after `ROLLBACK`.
- [ ] **Step 3:** Implement in `exec`: `BEGIN` → `setAutoCommit(false)`; `COMMIT`/`ROLLBACK` → `conn.commit()`/`conn.rollback()`, then `setAutoCommit(true)`. The product comes from `DatabaseMetaData.getDatabaseProductName()`, asked once at connect. Other products are untouched: their server handles `BEGIN` itself.
- [ ] **Step 4:** Write the same test for ODBC against Db2 (`scripts/version-matrix.sh` has its image). If it fails the same way, fix it with `Connection::set_autocommit`, `commit` and `rollback` of `odbc-api`. Record what it showed in the ticket.
- [ ] **Step 5:** Run both again, then `cargo test -p datrix-application -p datrix-jdbc -p datrix-app`. Expected: PASS. Commit `Roll back for real on Oracle and Db2 (DTX-050)`.

### Task 2: The products, their targets and the archive

**Files:** Create `archive.rs`. Modify `datrix-backup/{Cargo.toml,src/lib.rs,src/file.rs}`, `backup_target.rs`, `prepare_target.rs`.

**Interfaces — Produces:**
```rust
pub enum Engine { Postgres, MySql, Mongo, Sqlite, Oracle, Db2 }
impl Engine { pub fn by_schema(self) -> bool; }                                   // Oracle, Db2
pub enum Product { Postgres, MySql, Mongo, Oracle, Db2 }                          // datrix-application
pub fn folders(c: &mut dyn Connection) -> Result<Vec<String>>;                    // backup_target: Oracle directories

pub(crate) struct Manifest { pub datrix_backup: u32, pub product: String, pub major: u32, pub schema: String, pub made: String,
                             pub rows: BTreeMap<String, u64>, pub valid: Vec<String>, pub names_itself: Vec<String>, pub limits: Vec<String>, pub sha256: Option<String> }
pub(crate) struct Writer;                                                          // over Part
impl Writer { pub fn new(to: &Path) -> Result<Self, String>; pub fn entry(&mut self, name: &str) -> Result<&mut dyn Write, String>;
              pub fn finish(self, m: &Manifest) -> Result<(), String>; }           // manifest last, then keep()
pub(crate) fn manifest(file: &Path) -> Result<Manifest, String>;                   // quick, for the dialog
pub(crate) fn check(file: &Path, stop: &dyn Fn() -> bool) -> Result<Manifest, String>;   // reads every entry to its end
```

- [ ] **Step 1:** Write the failing tests.
  - `engine_of`: `jdbc` with `jdbc_driver` `oracle` / `db2` → `Ok`, also with a `url` (the connection itself does the work); `odbc` with `odbc_provider` `oracle` / `db2` → `Err(Some("needs a JDBC connection"))`. `default_database` → `None`. `Server::new` → an error.
  - Archive: written and read back; cut at every tenth of its length → `check` fails; one byte changed in the middle of an entry → `check` fails; `datrix_backup: 2` → "made by a newer Datrix"; a zip without a manifest → `FOREIGN`. `inspect` tells product, version, schema and time.
  - `backup_target`, with `Fake`: versions `23.26.4.0.0` → 23 and `DB2 v12.1.0.0` → 12; `SYS`, `SYSTEM` and any name Oracle marks `ORACLE_MAINTAINED = 'Y'`, and `SYSIBM`, `SYSCAT`, `NULLID` → "belongs to the server"; the name `a"b'c` is quoted.
  - `prepare_target`: Db2 asks for the owner first, then `ADMIN_DROP_SCHEMA`, then `CREATE SCHEMA ... AUTHORIZATION`; without an owner in the answer it drops nothing. `Missing` for both products → "create it first" and names the statement. Something left after emptying → error.
- [ ] **Step 2:** Run `cargo test -p datrix-backup -p datrix-application --lib`. Expected: does not compile.
- [ ] **Step 3:** Implement. Oracle: `ALL_USERS`, `ALL_OBJECTS`, `PRODUCT_COMPONENT_VERSION`; folders from `ALL_TAB_PRIVS` and `ALL_DIRECTORIES` with READ and WRITE, or all for an account with `CREATE ANY DIRECTORY`. Emptying drops, in one PL/SQL block, jobs, materialized views, tables (`CASCADE CONSTRAINTS PURGE`), then every other object (types with `FORCE`), and tries again until nothing more goes. Db2: `SYSCAT.SCHEMATA`, `SYSCAT.TABLES`, `SYSCAT.ROUTINES`, `SYSCAT.SEQUENCES`, `SYSIBMADM.ENV_INST_INFO`.
- [ ] **Step 4:** Run again. Expected: PASS. Commit `Know Oracle and Db2 schemas and write a checked archive (DTX-050)`.

### Task 3: Back up an Oracle schema

**Files:** Create `oracle.rs`, `tests/live_schema.rs`.

**Interfaces — Consumes:** Task 2. **Produces:**
```rust
/// What the user has to know about the finished backup, one sentence each.
pub fn oracle::backup(c: &mut dyn Connection, schema: &str, folder: &str, to: &Path, ctl: &Control) -> Result<Vec<String>, String>;
struct Log { rows: BTreeMap<String, u64>, errors: Vec<(u32, String)> }              // ORA code and its line
fn read_log(text: &str) -> Log;                                                     // pure
fn run_job(c: &mut dyn Connection, job: &str, folder: &str, start: &str, ctl: &Control) -> Result<Log, String>;   // start, detach, poll each second, read log
fn fetch(c: &mut dyn Connection, folder: &str, name: &str, out: &mut dyn Write, ctl: &Control) -> Result<String, String>;   // its SHA-256
struct ServerFile;                                                                  // removes file and log when told to, says so if it cannot
```

- [ ] **Step 1:** Prove over JDBC what has only been tried with `sqlplus`: start and detach a job, read a log, fetch a file with a `WITH FUNCTION` query, send one with `UTL_FILE.PUT_RAW`. If the driver refuses a form, find one it takes and write a ruling. Nothing else of Tasks 3 and 4 is safe to build before this.
- [ ] **Step 2:** Write the failing tests.
  - `read_log`, on the real logs of 2026-12-24 kept as test files: partitions `"P1"` and `"P2"` of one table are added up; codes 39082, 39083, 31685 are found; the same log with German words gives the same result; a log that ends early is an error.
  - With a fake connection: a stop calls `STOP_JOB(h,1,0,0)` and removes both files; a failed `FREMOVE` puts the server path in the message; a lost connection names the job and the file; a fetched length that differs from the server's fails and leaves no `.part`.
  - Live: a schema with everything the experiments had (object type, `TIMESTAMP(9) WITH TIME ZONE`, `BINARY_FLOAT`, `CLOB`, `BLOB`, `RAW`, `JSON`, interval, identity, partitions, `"Mixed Case"`, view, package, trigger, materialized view, sequence, synonym, grant, database link, scheduled job) is backed up as its owner and as `system`; an insert during the job is not in it; a stop leaves no job, no table of it and no file on the server.
- [ ] **Step 3:** Run them. Expected: FAIL.
- [ ] **Step 4:** Implement as the spec's steps 1 to 5. Job and file are `DTX_<date>_<time>_<four random letters>`. Any `ORA-` in an export's log fails it, except 39173 (encrypted data stored unencrypted), which becomes a limit. `limits` name scheduled jobs and database links. `valid` lists the valid objects; `names_itself` lists objects whose code (`ALL_SOURCE`, views, materialized views, triggers) has the schema's name as a word followed by a dot, quoted or not, in any case.
- [ ] **Step 5:** Run again. Expected: PASS. Commit `Back up an Oracle schema (DTX-050)`.

### Task 4: Restore an Oracle schema

**Files:** Modify `oracle.rs`, `tests/live_schema.rs`.

**Interfaces — Produces:**
```rust
/// `prepare` checks the target again and empties it. Called once the file is on the server and known to be whole.
pub fn oracle::restore(c: &mut dyn Connection, schema: &str, folder: &str, from: &Path, ctl: &Control, prepare: &mut dyn FnMut(&mut dyn Connection) -> Result<(), String>) -> Result<Vec<String>, String>;
fn send(c: &mut dyn Connection, folder: &str, name: &str, from: &mut dyn Read, ctl: &Control) -> Result<(), String>;
fn verdict(log: &Log, invalid: &[String], m: &Manifest) -> Result<Vec<String>, String>;   // pure: limits, or why it failed
```

- [ ] **Step 1:** Write the failing tests.
  - `verdict`: code 1917 under 39083 for a grant → a limit naming the account; 39082 for an object valid after compiling → nothing; still invalid but valid at the source → fails; 31685 for a materialized view → fails; one table with fewer rows than the manifest → fails and names it.
  - Fake connection: a damaged zip, a newer version and another name with `names_itself` not empty are each refused **before** `prepare`; `prepare` runs only after length and hash on the server agree.
  - Live: into another database, same name: every row hash equal, all objects valid, the target's password still works, no scheduled job. Under another name without own references: works. Over a full schema: what only it had is gone. A stop during the import says "incomplete". No file is left on the server in any case.
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement as the spec's steps 1 to 6. `send` uses blocks of 60 KB, each `RAW` built from literals of 2 000 digits. The hash on the server is `DBMS_CRYPTO.HASH(bfile, HASH_SH256)`; an account without the right to `DBMS_CRYPTO` reads the file back instead. Excluded paths: `USER`, `SYSTEM_GRANT`, `ROLE_GRANT`, `DEFAULT_ROLE`, `TABLESPACE_QUOTA`, `PROCOBJ`. Compile with `DBMS_UTILITY.COMPILE_SCHEMA(schema, FALSE)`.
- [ ] **Step 4:** Run again. Expected: PASS. Commit `Restore an Oracle schema (DTX-050)`.

### Task 5: Back up a Db2 schema

**Files:** Create `db2.rs`. Modify `tests/live_schema.rs`.

**Interfaces — Consumes:** Tasks 1 and 2. **Produces:**
```rust
pub fn db2::backup(c: &mut dyn Connection, schema: &str, block_changes: bool, to: &Path, ctl: &Control) -> Result<Vec<String>, String>;
struct Column { name: String, ty: Type, identity_always: bool }
enum Type { Real, Double, Binary { large: bool }, LargeText, Xml, Timestamp(u8), DecFloat, Number, Text }
fn column_type(typename: &str, codepage: i32, scale: u8) -> Option<Type>;           // None: refuse the table
```
Archive entries: `structure.json` (list of `{kind, sql}` in Db2's order), `<n>.json` per table: first line its name and columns, then one JSON array of strings and nulls per row.

- [ ] **Step 1:** Write the failing tests.
  - `column_type`: `VARCHAR` with code page 0 → `Binary`; a distinct type, `ROW` and unknown names → `None`.
  - Fake connection: `truncated` → fails; fewer non-null values than the server counts → fails with "a value of one NUL character"; a table with row or column rules (`SYSCAT.TABLES.CONTROL`) or a system period → refused by name; a stop or an error still sends `DB2LK_CLEAN_TABLE` for its own token and `ROLLBACK` if the box was ticked.
  - Live: the schema of the experiments, plus a `CHAR FOR BIT DATA` column, a 9.6 MB `BLOB`, a 5 MB `CLOB`, an empty string beside NULL, `DECFLOAT` NaN and infinity. With the box ticked, a second session cannot write but can read, and can write afterwards. Without it, an insert during the copy gives the limit "was written to". `DB2LOOK_INFO` has no row of this run left.
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement as the spec's steps 1 to 5. With the box: `BEGIN`, `SET CURRENT LOCK TIMEOUT 10`, `LOCK TABLE` for each, `ROLLBACK` at the end; run `DB2LK_GENERATE_DDL` before that, as it commits. Its token is the newest one above the highest seen before the call whose rows are of this schema. Large values: the first piece and the length with the row, the rest by `RID_BIT()` in pieces of 16 000 bytes or characters; a length that does not come out fails the backup. Counts per table: `COUNT(*)` and `COUNT(column)` in one query.
- [ ] **Step 4:** Run again. Expected: PASS. Commit `Back up a Db2 schema (DTX-050)`.

### Task 6: Restore a Db2 schema

**Files:** Modify `db2.rs`, `tests/live_schema.rs`.

**Interfaces — Produces:**
```rust
pub fn db2::restore(c: &mut dyn Connection, schema: &str, from: &Path, ctl: &Control, prepare: &mut dyn FnMut(&mut dyn Connection) -> Result<(), String>) -> Result<Vec<String>, String>;
fn literal(ty: &Type, text: &str) -> Result<String, String>;                         // pure
fn before_rows(kind: &str, sql: &str) -> bool;                                       // sequences and plain tables
```

- [ ] **Step 1:** Write the failing tests.
  - `literal`: `Double` from 1 000 random bit patterns gives a number that parses to the same bits; so do the smallest, the largest and `-0.0`; text with `'`, line breaks and emoji; a damaged `HEX` is an error, not a panic.
  - `before_rows`: `CREATE TABLE "S"."T"  (` yes; `CREATE TABLE shop.mq AS (` no; `ALTER TABLE ... RESTART WITH` no.
  - Fake connection: another schema name, a newer version and a cut file are refused before `prepare`; the helper table is dropped after a failure too; what fails twice in a row without progress ends the loop with Db2's message.
  - Live: into `COPY1`: all values, indexes, keys, checks, routines, triggers, comments and the next identity value equal; triggers did not fire; an identity column is `GENERATED ALWAYS` again; a materialized query table answers. A replace. A stop, after which a second restore works. Rows that break a foreign key fail with that reason.
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3:** Implement as the spec's steps 1 to 6. Statements stay below 200 KB. A text longer than 32 000 bytes or a binary longer than 16 000 goes to helper table `DATRIX_PART_<random>` (`i INT, p BLOB(32000)` or `CLOB(32000)`) and is put together in one compound statement with `SET v = v || x.p`, starting from `EMPTY_BLOB()` / `EMPTY_CLOB()`. Leave out the `CREATE SCHEMA` statement, as `prepare` made it. At the end compare rows per table, and object names, kinds and validity, with the manifest.
- [ ] **Step 4:** Run again. Expected: PASS. Commit `Restore a Db2 schema (DTX-050)`.

### Task 7: Menus, dialogs and the job

**Files:** Modify `backup/{mod,job,view}.rs`, `menu/items.rs`, `tests/backup.rs`.

**Interfaces — Consumes:** everything above. **Produces:** `BackupMsg` gains `Folders(u64, Result<Vec<String>, String>)`, `Folder(String)`, `Block(bool)` and `Pick`; `State` gains `ask: Option<Ask>`, the dialog before a schema backup (`conn`, `schema`, `engine`, `folders`, `folder`, `block`). `Dialog` gains `folder: Option<String>`, and `Found` gains `folders: Vec<String>`.

- [ ] **Step 1:** Write the failing app tests, with a fake driver registered under `jdbc`:
  - Entries "Back up schema..." and "Restore schema..." are on schemas of Oracle and Db2 JDBC connections, not on the connection or its databases; greyed out with the reason for ODBC; absent on a PostgreSQL schema. System schemas have none.
  - Oracle's dialog lists the folders; **Choose file...** stays off until one is chosen; without folders it shows the `CREATE DIRECTORY` and `GRANT READ, WRITE` statements, which can be copied.
  - Db2's box is off at first, and its state reaches the job.
  - Restore: a missing schema cannot be started and says what to create; Oracle needs a folder; for both, the warning has "left incomplete"; the word to type is the schema's name; read-only changes nothing.
  - The job never puts the schema into the connection's `database` option.
  - Limits of a restore open the "has limits" dialog, with the title "The restore has limits".
- [ ] **Step 2:** Run `cargo test -p datrix-app backup`. Expected: FAIL.
- [ ] **Step 3:** Implement. Suggested name: `SHOP-2026-12-24.zip`. The dialog's texts are those drawn in the spec, word for word.
- [ ] **Step 4:** Run again and draw both dialogs with the tests' `Window` helper in both themes. Expected: PASS. Commit `Back up and restore Oracle and Db2 schemas from the sidebar (DTX-050)`.

### Task 8: Older versions, limits and documentation

**Files:** Modify `scripts/version-matrix.sh`, `CLAUDE.md`, `docs/ARCHITECTURE.md`, `README.md`, the spec's last section, and in the vault ticket 050, `tickets/README.md` and `plans/pending-manual-testing.md`.

- [ ] **Step 1:** Add the live tests to `ora_test` and `db2_test`, then run `scripts/version-matrix.sh oracle db2` in the background. Expected: PASS on every version there, or a version is refused with a reason.
- [ ] **Step 2:** Measure one schema of 1 GB per product: Datrix's memory stays under 200 MB, and Stop works in the middle. Write the times into the README.
- [ ] **Step 3:** Go through the spec's "Not tried" list. Try what these servers can do: `LONG` columns, object tables, a temporal table, a column-organised table, a Db2 account that is not an administrator, an SSH tunnel. Each works, or is refused with a reason and a test.
- [ ] **Step 4:** Update the documents: test variables, a user section with the rights an Oracle or Db2 account needs, the ticket's criteria, and the hand checks (both dialogs, both products).
- [ ] **Step 5:** Run `cargo clippy --workspace --all-targets --locked -- -D warnings` and `cargo test --workspace --locked`. Expected: no warnings, all pass.
- [ ] **Step 6:** Commit `Test schema backups on older versions and document them (DTX-050)`.

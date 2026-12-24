# Backup and Restore (stage 1) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Back up a whole PostgreSQL, MySQL/MariaDB, MongoDB or SQLite database to a file, and restore it into the same or another server.

**Architecture:** A new infrastructure crate, `datrix-backup`, finds and runs the vendor tools, as `datrix-tunnel` does with `ssh`. Questions to the server (version, what the target holds) and creating or emptying a target are use cases in `datrix-application`. `datrix-sqlite` copies its own files. `datrix-app` gets a `backup` module with the menu entries, the dialog and one background job.

**Tech Stack:** Rust 2024, std `Command` and threads, rusqlite `backup` feature, iced 0.14, `rfd`.

**Spec:** `docs/superpowers/specs/2026-12-24-backup-restore-design.md`

## Global Constraints

- No new third-party crates. `datrix-backup` depends on `datrix-core` only. No plugin protocol change.
- Files are the vendor's own format. A backup is written to `<name>.part` and renamed only after exit code 0 and the file check.
- The file is checked before anything in the target is touched.
- Passwords never appear on a command line, in a log or in an error message. Password files are readable by the user only and deleted afterwards.
- TLS on means the certificate is verified; it never falls back.
- Restore is refused on read-only connections, in the menu and again when the job starts.
- One job at a time. Each job opens its own connection and tunnel.
- Functions stay under 100 lines; `cargo clippy --workspace --all-targets --locked -- -D warnings` is clean.
- Commits never credit Claude. Style: `Sentence in plain words (DTX-050)`.

## Two changes to the spec

- **No `backup` capability in `datrix-core`.** Whether a connection can be backed up depends on its options (a JDBC preset, a URL override), not only on its driver id, so `datrix_backup::engine_of` decides.
- **PostgreSQL publications and subscriptions are left out** (`--no-publications --no-subscriptions`). A staging copy must not join production's replication.

## Review Focus

1. The tool feeding `psql` dies halfway: `psql` takes the end of input as normal and **commits half a database** (seen 2026-12-24). The old copy must survive. Task 4.
2. A `.sql` file made with `--databases` holds `USE` and `CREATE DATABASE`, and would restore over another database. Refused before the target is touched. Task 3.
3. Database names with spaces, quotes, `$`, `*` or a leading `-`. They reach the right database or are refused. Tasks 2 and 5.
4. The disk fills or the folder is not writable. The error is shown, `.part` is gone and the older backup is still there. Task 4.
5. The user picks a target, then switches tab or disconnects, or the target fills up while the dialog is open. The job uses what the dialog showed, and checks the target again at the start. Task 7.

## Files

| File | Responsibility |
|---|---|
| `crates/datrix-backup/src/lib.rs` | `Engine`, `Server`, `Version`, `engine_of`, `backup`, `restore` |
| `crates/datrix-backup/src/tools.rs` | Finding tools, reading `--version` and `--help` |
| `crates/datrix-backup/src/command.rs` | Arguments, environment, password file. Pure except for that file |
| `crates/datrix-backup/src/file.rs` | `inspect`, `.part` handling, `DEFINER` filter |
| `crates/datrix-backup/src/run.rs` | `Control`, running, piping, stopping, last lines of stderr |
| `crates/datrix-backup/tests/live.rs` | Round trips against real servers |
| `crates/datrix-sqlite/src/copy.rs` | SQLite `backup` and `restore` |
| `crates/datrix-application/src/queries/backup_target.rs` | Server version, what the target holds |
| `crates/datrix-application/src/commands/prepare_target.rs` | Create or empty a target |
| `crates/datrix-app/src/backup/{mod,job,view}.rs` | Messages and state; the job; dialog and status bar item |
| `crates/datrix-app/src/tests/backup.rs` | App tests |

Also changed: `datrix-contract/tests/layers.rs`, and in `datrix-app/src`: `main.rs`, `app.rs`, `shell.rs`, `window.rs`, `menu/{items,objects}.rs`, `sessions/{mod,connect}.rs`, `results/mod.rs` (`dialog_open`).

## Live test setup

Start `datrix-vm-pg` (55432) and `datrix-vm-mysql` (53306); `datrix-mongo` is on 57017. Copy the client tools out of the containers with `podman cp` into the scratchpad and put them first on `PATH` (PostgreSQL also needs its `libpq.so.5` on `LD_LIBRARY_PATH`). Tried on 2026-12-24: both sets run on this Fedora. Copy `mongodump` and `mongorestore` the same way. A MariaDB server needs a new container from the local `mariadb:11` image, on 127.0.0.1:53307. Wait for servers by polling, never with a fixed sleep. Tests use databases named `datrix_bk_*` and drop them.

---

### Task 1: Which connections can be backed up

**Files:** Create `crates/datrix-backup/{Cargo.toml,src/lib.rs}`. Modify `crates/datrix-contract/tests/layers.rs`.

**Interfaces — Produces:**
```rust
pub enum Engine { Postgres, MySql, Mongo, Sqlite }             // Debug, Clone, Copy, PartialEq, Eq
pub struct Version { pub major: u32, pub mariadb: bool }       // Debug, Clone, Copy, PartialEq, Eq
/// Err(None): not in this stage, show nothing. Err(Some(why)): show the entries greyed out.
pub fn engine_of(cfg: &ConnectionConfig) -> Result<Engine, Option<&'static str>>;
/// The database the connection opens; None when it names none. SQLite: the file path.
pub fn default_database(cfg: &ConnectionConfig) -> Option<String>;
pub struct Server { pub engine: Engine, pub host: String, pub port: u16, pub user: String, pub password: String,
                    pub tls: bool, pub uri: String, pub auth_source: String }   // Debug hides password and uri
impl Server { pub fn new(cfg: &ConnectionConfig) -> Result<Self, String>; }     // options after the tunnel was applied
```

- [ ] **Step 1:** Add the layer rule `only("datrix-backup", &["datrix-core"])` and write the failing tests:
  - `engine_of`: `postgres`, `mysql`, `mongodb`, `sqlite` with a path → `Ok`; `jdbc` with `jdbc_driver` `postgresql` / `mariadb` → `Ok(Postgres)` / `Ok(MySql)`; the same with a non-empty `url` → `Err(Some(_))`; `odbc` with `odbc_provider` `postgres` or `mysql` → `Err(Some(_))`; `sqlite` `:memory:` → `Err(Some(_))`; `redis`, `elastic`, JDBC `oracle`, ODBC `sqlserver` → `Err(None)`.
  - `default_database`: `mysql` without `database` → `None`; `mongodb` with `uri` `mongodb://h/shop?replicaSet=r` → `Some("shop")`, with neither → `Some("test")`, as its driver does.
  - `format!("{server:?}")` contains neither `s3cret` nor the URI's password.
- [ ] **Step 2:** Run `cargo test -p datrix-backup -p datrix-contract --test layers --lib`. Expected: does not compile.
- [ ] **Step 3:** Implement. Ports use `datrix_core::parse_port` with 5432, 3306 and 27017.
- [ ] **Step 4:** Run again. Expected: PASS.
- [ ] **Step 5:** Commit `Add a crate that knows which databases can be backed up (DTX-050)`.

### Task 2: Tools and their commands

**Files:** Create `tools.rs`, `command.rs`.

**Interfaces — Consumes:** Task 1. **Produces:**
```rust
pub struct Tool { pub path: PathBuf, pub major: u32, pub mariadb: bool, pub help: String }
pub struct Tools { pub dump: Tool, pub load: Tool, pub psql: Option<Tool> }     // load: pg_restore, mysql, mongorestore
pub fn find(engine: Engine, server: Version) -> Result<Tools, String>;
fn choose(found: Vec<Tool>, engine: Engine, server: Version) -> Result<Tool, String>;   // pure
pub(crate) struct Prepared { pub cmd: Command, pub secret: Option<SecretFile> }         // SecretFile deletes itself on drop
pub(crate) fn dump(t: &Tools, s: &Server, db: &str) -> Result<Prepared, String>;        // writes to stdout
pub(crate) fn load(t: &Tools, s: &Server, db: &str) -> Result<Prepared, String>;        // reads from stdin
pub(crate) fn unpack(t: &Tools, file: &Path) -> Command;                                 // pg_restore -f -
```

- [ ] **Step 1:** Write the failing tests.
  - `parse_version`: `pg_dump (PostgreSQL) 19.0 (Debian 19.0-2.pgdg13+1)` → 19; `mysqldump  Ver 8.4.13 for Linux on x86_64 (MySQL Community Server - GPL)` → 8, not MariaDB; `mysqldump from 12.3.4-MariaDB, client 10.20 for Linux (x86_64)` → 12, MariaDB; `mongodump version: 100.20.1` → 100.
  - `choose`: PostgreSQL takes the newest and refuses 17 for a server 19; MySQL refuses a MariaDB tool for a MySQL server and the reverse, and a tool older than the server. Each message names the tool, the version needed and the version found.
  - For every engine, with password `s3cret`, no argument contains `s3cret`; the secret file has mode 0600 (Unix) and is gone after drop.
  - Names `my db`, `a"b`, `-x`, `a=b`, `a$b` come out as one argument that cannot be read as an option or a connection string. MongoDB refuses names holding `$`, `*`, `/`, `\`, `"`, space or `.`.
- [ ] **Step 2:** Run `cargo test -p datrix-backup --lib`. Expected: does not compile.
- [ ] **Step 3:** Implement `find`: `PATH`, then `/usr/lib/postgresql/*/bin`, `/usr/pgsql-*/bin`, `/opt/homebrew/opt/{libpq,postgresql@*,mysql-client,mysql,mariadb}/bin`, `/usr/local/opt/` with the same names, and on Windows `C:\Program Files\` + `PostgreSQL\*\bin`, `MySQL\*\bin`, `MariaDB*\bin`, `MongoDB\Tools\*\bin`. MySQL looks for `mysqldump`/`mysql` and `mariadb-dump`/`mariadb`. The family comes from `--version`, never from the file name.
- [ ] **Step 4:** Implement the commands with these values:

| | Backup | Restore |
|---|---|---|
| PostgreSQL | `pg_dump -Fc --no-owner --no-acl --no-publications --no-subscriptions`, database in `PGDATABASE` | `pg_restore --no-owner --no-acl --no-publications --no-subscriptions -f - <file>` into `psql -X -q -1 -v ON_ERROR_STOP=1 -c <CLEAR> -f -` |
| MySQL/MariaDB | `--defaults-extra-file=<secret>` first, `--single-transaction --routines --events --triggers --hex-blob --no-tablespaces --default-character-set=utf8mb4 --max-allowed-packet=1G`; MySQL also `--set-gtid-purged=OFF`, and from version 8 `--column-statistics=0`; then `-- <db>` | `--defaults-extra-file=<secret>`, same character set and packet size, `--database=<db>`, plus `--system-command=OFF` or `--sandbox` when `help` lists it: a backup file must not run programs here |
| MongoDB | `--config=<secret> --db=<db> --archive --gzip` | `--config=<secret> --archive --gzip --stopOnError --nsFrom=$db$.$c$ --nsTo=<db>.$c$` |

  PostgreSQL connects through `PGHOST`, `PGPORT`, `PGUSER`, `PGPASSWORD`. A URI goes in the MongoDB config file with its database moved to `authSource` when it has none. TLS on: `PGSSLMODE=verify-full` with `PGSSLROOTCERT`, MySQL `--ssl-mode=VERIFY_IDENTITY`, MariaDB `--ssl-verify-server-cert`, both with `--ssl-ca`; the CA file is the first of `/etc/ssl/certs/ca-certificates.crt`, `/etc/pki/tls/certs/ca-bundle.crt`, `/etc/ssl/cert.pem` (PostgreSQL: `system` when there is none); MongoDB `--ssl`. TLS off: `PGSSLMODE=disable`; `--ssl-mode=DISABLED --get-server-public-key`; `--skip-ssl`; nothing.

  `CLEAR` drops, in one `DO` block, all event triggers, all schemas not named `pg_*` or `information_schema` (`CASCADE`) and all large objects, then runs `CREATE SCHEMA public`.
- [ ] **Step 5:** Run again. Expected: PASS. Commit `Find the vendor backup tools and build their commands (DTX-050)`.

### Task 3: Reading and checking backup files

**Files:** Create `file.rs`.

**Interfaces — Produces:**
```rust
pub struct FileInfo { pub engine: Engine, pub mariadb: bool, pub major: Option<u32>, pub database: Option<String>, pub made: Option<String> }
pub fn inspect(path: &Path) -> Result<FileInfo, String>;                          // quick, for the dialog
pub(crate) fn check(path: &Path, engine: Engine, t: &Tools) -> Result<(), String>; // complete, before the target is touched
pub(crate) fn strip_definer(line: &[u8]) -> Cow<'_, [u8]>;
pub(crate) struct Part;   // new(target: &Path), path(), keep() renames; drop deletes
```

- [ ] **Step 1:** Write the failing tests.
  - `inspect` tells the products apart by their first bytes (`PGDMP`, `SQLite format 3\0`, `-- MySQL dump` or `-- MariaDB dump` within the first 200 bytes, gzip `1f 8b`) and refuses anything else with "This is not a backup Datrix can restore".
  - `strip_definer`, from real output: ``CREATE DEFINER=`app`@`%` PROCEDURE `p`()`` → ``CREATE PROCEDURE `p`()``; ``/*!50013 DEFINER=`app`@`%` SQL SECURITY DEFINER */`` → `/*!50013 SQL SECURITY DEFINER */`; ``/*!50003 CREATE*/ /*!50017 DEFINER=`app`@`%`*/ /*!50003 TRIGGER...`` → `/*!50003 CREATE*/ /*!50017 */ /*!50003 TRIGGER...`; an account holding a doubled backtick. Unchanged: ``(1,'DEFINER=`a`@`b` x'),`` and the same after ``INSERT INTO `t` VALUES ``.
  - `check` for MySQL refuses a file whose last line does not start with `-- Dump completed`, and one with a line starting ``USE ` `` or `CREATE DATABASE`; it accepts a row holding that text.
  - `Part`: dropped without `keep`, the `.part` is gone and an existing target keeps its bytes; `keep` replaces it.
- [ ] **Step 2:** Run `cargo test -p datrix-backup --lib file`. Expected: does not compile.
- [ ] **Step 3:** Implement. MySQL is read line by line as bytes. PostgreSQL: `pg_restore --list` exits 0, and its header gives version, database and date. MongoDB: `mongorestore --archive=<file> --gzip --dryRun -vvv` gives ``archive server version `8.3.18` `` and the ``found collection `db.coll` `` lines; more than one database is refused. `inspect` fills what a tool must tell only when one is found.
- [ ] **Step 4:** Run again. Expected: PASS. Commit `Check backup files before using them (DTX-050)`.

### Task 4: Running, stopping and failing safely

**Files:** Create `run.rs`. Modify `lib.rs`.

**Interfaces — Consumes:** Tasks 2 and 3. **Produces:**
```rust
#[derive(Default)] pub struct Control { /* bytes, stop flag, running children */ }
impl Control { pub fn stop(&self); pub fn stopped(&self) -> bool; pub fn bytes(&self) -> u64; pub fn add(&self, n: u64); }
pub const STOPPED: &str = "Stopped";
pub fn backup(s: &Server, v: Version, db: &str, to: &Path, ctl: &Control) -> Result<(), String>;
pub fn restore(s: &Server, v: Version, db: &str, from: &Path, ctl: &Control, prepare: &mut dyn FnMut() -> Result<(), String>) -> Result<(), String>;
```
`prepare` creates or empties the target. It is called once, after the tools are found and `check` has passed.

- [ ] **Step 1:** Write the failing tests, with small `sh` scripts as tools (`#[cfg(unix)]`):
  - The source writes half its output and exits 1: the loader is **killed**, never given a normal end of input. The script proves it: it creates a marker file only when its stdin ends.
  - The loader exits 3 early while the source still writes: returns the loader's error, no hang.
  - `stop()` during a run returns `STOPPED` within 2 seconds and leaves no child and no `.part`.
  - A tool that writes 10 MB to stderr does not block, and the error holds its last lines (at most 4 KB).
  - A failed backup, and one into a read-only folder, leave an existing file unchanged.
  - A damaged file returns an error and `prepare` was not called.
- [ ] **Step 2:** Run `cargo test -p datrix-backup --lib run`. Expected: does not compile.
- [ ] **Step 3:** Implement. Datrix copies the bytes between the processes itself (counting them, and filtering `DEFINER` lines in a MySQL backup). At the end of the source it waits for the source's exit code, and closes the loader's stdin only if that is 0; otherwise it kills the loader. Windows gets `CREATE_NO_WINDOW`, as in `datrix-tunnel`.
- [ ] **Step 4:** Run again. Expected: PASS. Commit `Run backup tools so that a failure never looks like success (DTX-050)`.

### Task 5: Asking the server and preparing the target

**Files:** Create `queries/backup_target.rs`, `commands/prepare_target.rs`; list both in their `mod.rs`.

**Interfaces — Produces** (no dependency on `datrix-backup`; the dialect or query language tells the products apart):
```rust
pub enum Product { Postgres, MySql, Mongo }
pub enum Holds { Missing, Empty, Objects(u64) }                                              // PartialEq
pub fn version(c: &mut dyn Connection, p: Product) -> Result<(u32, bool)>;                   // (major, is MariaDB)
pub fn exists(c: &mut dyn Connection, p: Product, db: &str) -> Result<bool>;
pub fn objects(c: &mut dyn Connection, p: Product, db: &str) -> Result<u64>;                 // PostgreSQL: c is open on db
pub fn not_transactional(c: &mut dyn Connection, db: &str) -> Result<Vec<String>>;           // MySQL: tables that are not InnoDB
pub fn prepare_target::execute(c: &mut dyn Connection, p: Product, db: &str, holds: &Holds) -> Result<()>;
```

- [ ] **Step 1:** Write the failing tests: versions from `190000` → 19, `8.4.13` → 8, `11.8.2-MariaDB` → 11 and MariaDB, `{"version":"8.3.18"}` → 8. SQL for the name ``a"b`c'd`` is quoted for each product. `execute` on `Missing` creates the database (MongoDB: nothing, it appears on first write). On `Objects`: PostgreSQL does nothing (`CLEAR` does it inside the transaction), MySQL reads `SHOW CREATE DATABASE`, drops, and runs that text again so the character set stays, MongoDB sends `dropDatabase` with `$db`. On `Empty`: nothing.
- [ ] **Step 2:** Run `cargo test -p datrix-application --lib backup_target` and `... prepare_target`. Expected: does not compile.
- [ ] **Step 3:** Implement. Objects counted: tables, views, routines, sequences, types; MongoDB collections and views.
- [ ] **Step 4:** Run again. Expected: PASS. Commit `Look at a restore target before changing it (DTX-050)`.

### Task 6: SQLite

**Files:** Create `crates/datrix-sqlite/src/copy.rs`; modify its `lib.rs` and `Cargo.toml` (`features = ["bundled", "backup"]`).

**Interfaces — Produces** (`step` gets the bytes copied so far and returns false to stop):
```rust
pub fn backup(db: &Path, to: &Path, step: &mut dyn FnMut(u64) -> bool) -> Result<()>;
pub fn restore(from: &Path, db: &Path, step: &mut dyn FnMut(u64) -> bool) -> Result<()>;
pub fn objects(db: &Path) -> Result<u64>;    // 0 for a missing file, without creating it
```

- [ ] **Step 1:** Write the failing tests: a round trip with a table, index, trigger, view, blob, NULL and emoji; a restore over a database in WAL mode that another connection has open, which then sees the new rows; a restore stopped halfway leaves the old rows; a corrupt source is refused by `PRAGMA quick_check` with the target unchanged; a missing source is an error and creates no file.
- [ ] **Step 2:** Run `cargo test -p datrix-sqlite`. Expected: does not compile.
- [ ] **Step 3:** Implement with `rusqlite::backup::Backup`, 1000 pages a step. Sources open read-only. A target that stays locked for 10 seconds is an error that says another program is using it.
- [ ] **Step 4:** Run again. Expected: PASS. Commit `Back up and restore SQLite files (DTX-050)`.

### Task 7: The job, menus and dialog

**Files:** Create `backup/{mod,job,view}.rs`, `tests/backup.rs`; modify the `datrix-app` files listed above.

**Interfaces — Consumes:** everything above. **Produces:**
```rust
pub(crate) enum BackupMsg {
    Backup(String, String), BackupTo(String, String, Option<PathBuf>),               // connection, database
    Restore(String, String), RestoreFrom(String, String, Option<PathBuf>),
    Looked(u64, Result<Found, String>), Name(String), LookAgain, Typed(String), Cancel, Go,
    Stop, Done(Result<String, String>),
}
pub(crate) struct State { pub job: Option<Job>, pub dialog: Option<Dialog>, gen: u64 }
pub(crate) fn open_fresh(reg: &Registry, full: ConnectionConfig) -> Result<(Box<dyn Connection>, ConnectionConfig, Hold), String>;  // sessions/connect.rs
```
`open_fresh` is the tunnel, JDBC and connect steps that `App::connect` runs today, moved out so both use them.

- [ ] **Step 1:** Write the failing app tests, on SQLite files:
  - A backup and a restore through messages give the same rows.
  - A read-only connection: `Restore` is locked, sending `Go` changes nothing, a backup works.
  - A target with objects: `Go` does nothing until `Typed` equals the name exactly. An empty or missing one needs no typing. With `Environment::Prod` it always does, and the dialog's text has `PRODUCTION`.
  - The target fills up between `Looked` and `Go`: the job stops with "has changed since you looked" and changes nothing.
  - `Looked` with an older number than the dialog's is dropped.
  - A second job is refused with the first one named. `WindowMsg::Close` during a job asks first; `CloseNow` stops it.
  - A failed job opens a dialog with the reason; a stopped one only sets the status.
  - Menus: ODBC PostgreSQL shows the reason greyed out, Redis shows neither entry, a MySQL connection without a database shows them on its databases only.
- [ ] **Step 2:** Run `cargo test -p datrix-app backup`. Expected: does not compile.
- [ ] **Step 3:** Implement `job.rs`: `open_fresh`, `version`, then `backup`, or `restore` with `prepare_target` as `prepare` after comparing `Holds` with what the dialog showed. SQLite goes to `datrix_sqlite`. When it ends well, refresh the target's open session. The result names the file and its size, and adds the MongoDB "not a single point in time" note or the non-InnoDB tables.
- [ ] **Step 4:** Implement the entries after `Refresh` in `connection_menu` and `database_menu`, the dialog as drawn in the spec (with the older-server warning and, for MySQL and MongoDB, "If this fails, the database is left incomplete"), and the status bar item with Stop. Redraw it from the existing 150 ms `tick`.
- [ ] **Step 5:** Run again, then draw the dialog and status bar with the tests' `Window` helper in both themes. Expected: PASS. Commit `Back up and restore a database from the sidebar (DTX-050)`.

### Task 8: Real servers and documentation

**Files:** Create `crates/datrix-backup/tests/live.rs`. Modify `CLAUDE.md`, `docs/ARCHITECTURE.md`, `README.md`, and in the vault ticket 050, `tickets/README.md` and `plans/pending-manual-testing.md`.

- [ ] **Step 1:** Write the live tests behind `DATRIX_TEST_PG`, `DATRIX_TEST_MYSQL` (MySQL or MariaDB, by its version) and `DATRIX_TEST_MONGO`. Dev-dependencies: the three drivers and `datrix-application`. Each engine: a round trip into a new name with every object kind the spec lists, NULL, NaN and infinity (PostgreSQL, MongoDB), binary, emoji, a 64-bit integer above 2^53, a generated column and an owner or definer that is missing on the target; a replace that removes what only the old copy had; a stop during a backup. PostgreSQL also: a replace that fails keeps the old copy. MySQL: the MariaDB tool is refused for a MySQL server.
- [ ] **Step 2:** Run the engines at the same time, as separate commands: `cargo test -p datrix-backup --test live postgres`, `... mysql`, `... mongo`, then `mysql` again against MariaDB. Expected: PASS, and `datrix_bk_*` databases gone.
- [ ] **Step 3:** Measure one 1 GB PostgreSQL backup and restore: Datrix's own memory stays under 200 MB, and Stop works in the middle.
- [ ] **Step 4:** Test TLS once per engine with a certificate the system does not trust. Expected: refused, not sent in the clear.
- [ ] **Step 5:** Update the documents: the crate in the architecture diagram and layer list, the test setup in `CLAUDE.md`, a user section in `README.md` naming the tools to install, the ticket's done and open criteria, and the hand checks (dialogs; Windows and macOS tool folders; an SSH tunnel).
- [ ] **Step 6:** Run `cargo clippy --workspace --all-targets --locked -- -D warnings`, then `cargo test --workspace --locked`. Expected: no warnings, all pass.
- [ ] **Step 7:** Commit `Test backups against real servers and document them (DTX-050)`.

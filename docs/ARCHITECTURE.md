# Datrix architecture

Hexagonal (ports and adapters) in four layers, one crate per boundary. Arrows only point inward;
`crates/datrix-contract/tests/layers.rs` fails the build if one points out.

```
 Presentation     datrix-app         Iced UI, composition root. Owns no SQL, no driver code.
      |
 Application      datrix-application Use cases: commands/ (write) and queries/ (read).
      |
 Domain           datrix-core        Value, ResultSet, Dialect, Capabilities, and the ports:
      ^                              Driver, Connection, Registry.
      |
 Infrastructure   datrix-sqlite / -duckdb / -postgres / -mysql / -redis / -odbc / -jdbc   driver adapters
                  datrix-plugins + datrix-plugin-api                   out-of-process driver host
                  datrix-store                                         saved connections + OS keyring
                  datrix-tunnel                                        SSH tunnels
                  datrix-backup                                        runs pg_dump, mysqldump, mongodump...;
                                                                     Oracle and Db2 through a Connection
```

Support crate: `datrix-contract` holds the driver contract suite and the layer-rule test.

## Rules

1. `datrix-core` depends on no workspace crate. `datrix-application` depends only on `datrix-core`.
   Adapters depend on the domain (and `plugin-api`), never on application or UI.
2. The UI never builds SQL and never reads a query's result itself: that is a use case's job. It may call a
   `Connection` read directly (`tables`, `columns`, `foreign_keys`, `objects`) and stream the user's own text,
   since a use case that only forwards the call adds nothing.
3. Dialect differences live in `core::Dialect`; capability differences in `core::Capabilities`.
   No `if driver == "mysql"` anywhere else.
4. Database work runs on worker threads (`blocking()` in the UI); the UI thread only reduces messages.
5. A new driver is finished when `datrix_contract::run` passes for it.

## Adding a use case

1. Add `commands/<name>.rs` (writes) or `queries/<name>.rs` (reads) in `datrix-application`.
   Signature: `fn execute(conn: &mut dyn Connection, d: Dialect, ...) -> Result<T>`.
   Keep a pure `sql(...)` builder next to it so it can be unit-tested without a database.
2. Add one test: a pure assertion on the SQL, plus one SQLite round trip.
3. In the feature's folder in `datrix-app` add a variant to its message enum, spawn the use case through
   `blocking(...)`, and handle its result message. Rendering goes in the feature's `view.rs`.

## Inside datrix-app

One module per feature: `connections`, `drivers`, `sessions`, `sidebar`, `tabs`, `editor`, `results`, `menu`, `er`,
`history`, `settings`, `updates`, `objects`, `backup`, `window`. Each has its message enum, its handler `App::update_<feature>` and its view; most
also have a `State`. `app.rs` ties them together: `App` holds the states, `Msg` wraps the feature messages
(`Msg::Editor(EditorMsg::Run)`), `update` passes each to its feature. `shell.rs` and `workspace.rs` lay out the window,
`widgets.rs`, `theme.rs` and `icons.rs` are shared, `platform.rs` holds what only one operating system needs.

* A new thing the user can do goes to the feature it belongs to, not to `app.rs`.
* `tests/` drives the whole app with messages and draws it without a window.
* Functions stay under 100 lines (Clippy's `too_many_lines`, an error in CI).

## Adding a driver

Implement `Driver` + `Connection` in a new `datrix-<db>` crate (or as a plugin binary using
`datrix-plugin-api`), add a case to `datrix-contract/tests/drivers.rs`: `run` for a SQL driver, `console` for one
without tables. If its SQL dialect or capabilities differ, extend `Dialect::for_driver` / `Capabilities::for_driver`.

## Drivers that are not SQL (DTX-011)

Redis, Elasticsearch and MongoDB use the same `Connection` port as the SQL drivers; there is no second port. Each
takes its own console language in `execute`, `tables()` is empty, and its sidebar is `objects()`: `DbObject`s whose
`kind` the tree groups (`key`, `docindex`, `collection`, `tool`...) and whose `ddl` is the command a click runs.

What makes them differ is in `Capabilities`, never in a driver id: `query_language` (`Sql`, `RedisCommands`, `Rest`,
`MongoJson`; its `label()` is the `lang` the use cases take: "SQL", "CMD", "REST", "JSON"), `tables` (false: the
editor is a console, and creating, dropping, renaming and the ER diagram are not offered) and `keys` (numbered
databases of keys that one command can change together, so all of the server's sessions refresh). `read_only::wrap`
judges text by the capability's language. `datrix-contract::console` is the contract these drivers pass: no tables,
the sidebar's tools run, the row limit holds for every kind of reply, nonsense fails without losing the connection,
streams keep to the limit.

Considered and not done:
* **A second port** (`DocumentConnection`, `KeyValueConnection`) with typed browse calls. Three drivers show the text
  port carries these stores; a second port would double the plugin protocol, the read-only wrapper and the session
  code for no feature that needs it yet. Revisit with a feature that cannot be a command, such as paged key browsing
  with typed value editors.
* **Nested values in `Value`** (`Value::Doc`, `KeyEntry`). Nested data travels as JSON text, which the grid already
  shows collapsed. A new `Value` variant on the wire fails to decode in an app older than the plugin, and plugins come
  from the latest release whatever the app's version (decisions/2026-12-14). Add it with the value viewer (DTX-006),
  behind a protocol version the host announces, which `Request::Hello` does not carry yet.
* **New protocol messages.** `Execute`, `Stream` and `Objects` carry the consoles; capabilities are worked out by the
  host from the driver id (`Capabilities::for_driver`), so they need no message either.

## Decisions

| Topic | Choice | Why |
|---|---|---|
| UI | Iced | already built; retained Elm loop suits message-per-operation |
| Async | sync drivers on a blocking pool | drivers (rusqlite, odbc, jdbc bridge) are sync; `tokio::spawn_blocking` keeps the UI free |
| Plugins | out-of-process, postcard over stdio, signed catalog | crashes and licences stay isolated |
| CQRS | file-per-use-case, no bus | gives the structure and testability without a framework |
| `shared` crate | not created | shared types live in the domain; DTOs live in the use case that returns them |
| Events | Iced `Msg` + `Task` | already an event system; a second bus would duplicate it |

## Streaming and cancellation

```
UI thread            worker thread (one per run)           database
  Msg::Run  ---------> conn.stream(sql, limit, sink) ----->  cursor / row iterator
  Msg::Stream(batch) <-- sink: bounded channel (4 batches) <-- 500 rows at a time
  Msg::CancelRun ---> stop flag (checked per batch) + Canceller (interrupts a running statement)
```

* `Connection::stream` hands rows to a sink in `BATCH_ROWS` batches; the first batch carries the
  column names. The sink returns `Break` to stop. `execute` is just `collect(stream)`.
* Backpressure: the channel is bounded, so a slow UI slows the driver instead of buffering.
* Cancel has two layers. The stop flag ends the stream at the next batch. `Connection::canceller`
  interrupts a statement that has produced nothing yet: SQLite interrupt handle, PostgreSQL cancel
  request, MySQL `KILL QUERY` from a second connection. Plugins stream over protocol v3 with a
  per-batch `Continue(bool)` handshake; a v2 plugin falls back to `Execute`.
* Across the process boundary, `Cancel` (protocol v5) is the one request sent while another runs: the plugin reads its
  stdin on a thread of its own and calls the driver's canceller. Killing the plugin is not a cancel, as a server may
  finish (and commit) a statement whose client has left. The host repeats it every second and ends the process after 5;
  it does so at once for older plugins, and a driver without a canceller ends itself. Only then is the connection
  `closed()`, its transaction lost, until `reopen()`. Quitting, disconnecting and closing a tab stop what runs the same way first,
  and a plugin whose stdin closes (the host crashed) cancels too.
* One run is several requests, so the app repeats the cancel until the run gives the connection back (`sessions::Stop`),
  and never after. Whether the manual transaction survived is asked of the connection, not assumed (`sessions::Held`):
  without the BEGIN it needs, a statement would be committed at once, so it is refused instead.
* Postgres reads SELECTs through a server-side cursor (`FETCH FORWARD n`) in a read-only transaction that is
  committed at the end (what the server allows there, such as `set_config`, must take effect) and rolled back on a
  stop. MySQL and SQLite iterate lazily. ODBC fetches `BATCH_ROWS` at a time through a bound text buffer and cancels with `SQLCancel` on the
  running statement handle (the one ODBC call that is legal from another thread). The buffer (`datrix-odbc/src/text.rs`)
  also reads drivers that write 32-bit lengths on 64-bit systems: IBM's `libdb2.so`, the only library in IBM's
  standalone ODBC package (`clidriver`). Db2's `libdb2o.so` writes 64-bit ones; both work. JDBC's Java sidecar
  sends rows as it reads them and keeps a reader thread, so `CANCEL` calls `Statement.cancel()`; an
  early stop sends `CANCEL` and drains the reply.
* The grid appends batches as they arrive; a run id drops late batches of an older run.
* Each run reads up to `ROW_LIMIT` (100 000) rows. **Fetch more** appends the next page by re-running
  the query as `SELECT * FROM (<sql>) AS datrix_page LIMIT n OFFSET m` (`queries/fetch_more.rs`),
  because the shared connection can't hold a cursor open. Only a single plain SELECT/WITH is
  pageable; unordered queries may page inconsistently; MySQL rejects duplicate column names in the
  wrapper. Hard stop at `MAX_ROWS` (1 000 000) to bound memory.
* Table tabs load lazily: `PAGE_ROWS` (200) rows, and more when less than a screen of rows is left below
  (`App::load_more`, SQL in `queries/browse_table.rs`). Pages are appended in the user's sort plus the primary key, so
  the first load waits for the column list. Without a single-column unique key (composite keys, views, ODBC, ClickHouse)
  or with an `ORDER BY` in the filter, separate pages could repeat or skip rows (or be slow to sort), so one query for twice the rows replaces the ones shown. Refresh and saved edits swap rows in
  place (`Load::Replace`) and keep the scroll position.

## SQL suggestions

`queries/autocomplete/` is pure: text, cursor and the known schema in, a ranked list out. `tokens` splits the text,
`statement` finds the tables in scope and their columns, `context` tells what fits at the cursor, `suggest` offers it and
`candidates` ranks it (vocabulary per dialect in `sql_words.rs`). It names the tables whose columns it lacks; the app (`hints.rs`) reads those and the foreign keys in the
background, once each (a failed read is retried after 5 seconds), and refills the open list. iced's text editor does not expose its caret, so `hints::Watch` wraps it
and reads the position it reports to the input method. Enter only takes a suggestion where no new name can stand, so it
never swallows an alias; Tab always takes one.

## Query history

`datrix-store/src/history.rs` appends one JSON line per statement to `history.jsonl` beside `connections.json` (mode 0600,
as typed, so it can hold passwords): at most 5000 entries and 8 MB, the oldest go first. `run_ended` writes it for what
the user ran (`run_for_user`); what a click in the sidebar runs, Refresh, rows of a table tab, "Fetch more" and edits in the grid are not in it. A statement whose tab or window closes is
written then. The History page reads the file each time it opens.

## Next on this architecture

* Persistent workspace layout (open tabs and their SQL).
* Typed driver capabilities from the plugin manifest instead of `for_driver(id)`.

## Key-value stores (Redis, Valkey)

`datrix-redis` implements the same `Connection` port without SQL: `execute` runs each line of the editor as a
command in redis-cli syntax and turns the reply into a grid (maps are key/value rows, lists one row per item,
`INFO` section/field/value). `tables()` is empty; `objects()` lists the databases (`db0`..), the first 1000 keys
(SCAN, never KEYS; kind `key`, a click runs the command that shows its value) and tools (INFO, CLIENT LIST...).
RESP3 is used when the server speaks it (Redis 6+, Valkey), RESP2 otherwise. A dedicated key-value port with
typed editors and paged key browsing was left for later by DTX-011 (see "Drivers that are not SQL").

## DuckDB

`datrix-duckdb` compiles DuckDB in and runs as a plugin like the other drivers (65 MB, about 24 MB to download).

* **One writer.** DuckDB locks its file against every other process while one may write; read-only connections share it.
  Each connection is a process of its own, so a second one to the same file is refused, with advice.
* **Any error ends the transaction**, one of syntax too, there are no savepoints, and `COMMIT` then rolls back without an
  error. `Dialect::DuckDb` says so: a failed edit or import inside the user's transaction tells that all of it is lost.
  The driver itself must not try a statement that may fail: `json_serialize_sql`, which only parses, tells it whether it
  has one query, and only then does it ask for the column types.
* **Values.** The Rust crate cannot read every type (`VARIANT`, `TIME_NS`) and loses time zones, so a query with other
  columns than numbers, text, booleans and blobs is wrapped, and DuckDB casts those to text itself.
* **Backup** (`datrix-backup/src/duckdb.rs`) runs on the open session, as nobody else gets in beside it, and on a
  connection in memory where there is none or it is read-only. `COPY FROM DATABASE (SCHEMA)` makes all but the triggers, which
  are made again from their text at the end. The rows are copied table by table, parents first, as DuckDB does not find a
  parent that the same statement inserts; in a table that refers to itself they go in step by step. Where two schemas have a
  macro of the same name, a stand-in takes its place while the tables are made, and indexes are made again after the rows.
  Backup and restore are one transaction each.
* **Foreign keys** are read from the text of the tables: `duckdb_constraints()` fails on a check whose macro is out of reach.

## Search servers (Elasticsearch, OpenSearch)

`datrix-elastic` uses the same port over the REST API (ureq). The editor is a console in Kibana Dev Tools syntax:
a request line (`GET /_cat/indices`) with an optional JSON body below it; text with no request line is SQL, sent to
`_sql` (Elasticsearch) or `_plugins/_sql` (OpenSearch, detected from `GET /`). Replies become grids: search hits
one row per document (`_id` plus flattened `_source`), aggregations one row per bucket, SQL its own columns, `_cat`
(always asked for as JSON) one row per entry, other objects one row per dotted field; writes report an affected
count. `tables()` is empty; `objects()` lists indices and data streams (kind `docindex`, a click runs a search)
and cluster tools. The app's REST console runs the request under the cursor and asks before deleting whole indices
or data streams, and before `_delete_by_query`. SQL follows its cursor up to the row limit and closes it.

## Document databases (MongoDB)

`datrix-mongodb` uses the same port through the official `mongodb` crate (sync API). The editor is a console of
database commands written as JSON documents (Extended JSON: `{"$oid": "..."}`), one after another:
`{"find": "users", "filter": {...}}`, `{"aggregate": "users", "pipeline": [...]}`. A command runs in the connection's
database, or in the one its `"$db"` key names. Cursor commands (`find`, `aggregate`, `listCollections`,
`listIndexes`) are read up to the row limit and the cursor is then killed; their documents become one column per
top-level field, nested values as relaxed Extended JSON text. Writes report `n` (`nModified` for updates) unless the
reply has `writeErrors`, which are shown instead. `objects()` lists databases (the current one marked, so another
opens as `connection / database`), the current database's collections (kind `collection`, a click runs a `find`)
and server tools. The app's console (`lang` "JSON") runs the document under the cursor (`sqlsplit::documents`);
read-only allows only known read commands, and an aggregation with `$out` / `$merge` counts as a write. It asks before
`drop`, `dropDatabase` and a `delete` with an empty filter.

Documents are edited from the results of one `find` (`application::commands::documents`), never cell by cell: the grid
shows typed values as text, and writing that text back would turn a date or an ObjectId into a string. Every write
names its document by `_id`; the grid shows an ObjectId as `ObjectId('...')`, as mongosh does, so a row's `_id` keeps its
type. Edit document reads the document again with `"$datrix": "json"` (a key the driver takes out before it sends the
command: the documents come back as `_id` and `document` columns, in Extended JSON that writes the same types back,
64-bit integers as `$numberLong`) and opens it in a tab as an `update` that replaces it; New document opens an `insert`
with the grid's fields. Both run like anything typed in the console, so read-only, the production question and the
sidebar refresh apply. Delete runs one `delete` with a filter per selected `_id`, after a second click like rows, and
fails if fewer documents went than were asked for.

## Read-only and production connections

`environment` and `read_only` are saved in `ConnectionConfig::options`, not as fields: the struct is also sent to the
driver plugins, and a new field would break the installed ones. A read-only connection is wrapped once, when it is
opened (`application::read_only::wrap`), so the console and every use case pass the same check: only statements known
to read run. The text is read with the quoting and comment rules of the connection's dialect (`sqlsplit::readings`);
where a setting or an unknown database leaves more than one way to read it, every way must pass. The server refuses
writes too where it can: MySQL and SQLite by a session setting (`Capabilities::read_only_session`, or the dialect's for
ODBC and JDBC), DuckDB by opening the file read-only, PostgreSQL by a read-only transaction around each statement, because older PgBouncer versions hand a
session setting on to the pool's other clients. The UI turns its buttons off with `App::locked`, which is a
convenience, not the guard. On a production connection the editor asks before UPDATE, DELETE, DROP and TRUNCATE.

## Driver install on demand

Only SQLite ships in the binary. Every other driver is a signed plugin from the catalog
(`DATRIX_CATALOG`). The connection form lists catalog drivers too; picking one that is not installed
shows an install prompt (name, version, "signed catalog + pinned hash, separate process") instead of
the fields. After `plugins::install` the registry reloads and the form fills in (defaults, and the
saved password for an existing connection). Connecting to a saved connection whose driver is missing
opens the same prompt and connects as soon as the install finishes. No driver is downloaded without
the user pressing **Install driver**.

## App updates

`datrix-plugins/src/update.rs` finds a newer version in the same signed catalog (`Catalog.app`), read at startup unless
that is turned off, and installs it when the user presses **Update**. `Install::detect` tells how this copy was installed
and so what is replaced; a copy of a package manager only gets a link to the release page. The restart goes through the
question that quitting asks, and the new version is started last (`App::start_new_version`). The table per package is in
docs/RELEASING.md.

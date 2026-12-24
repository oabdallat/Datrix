# Backup and restore, stage 1

PostgreSQL, MySQL/MariaDB, MongoDB and SQLite. Ticket: DTX-050. Status: approved and built 2026-12-24.

## Why

DBAs copy a whole database from production to staging, and from staging to development, again and again. The target is
usually another server, which often holds an older copy and does not have the source's accounts.

**It works if** the copy has every table, view, index, trigger, routine, sequence and row of the source, and anything less
is reported as a failure. **It fails, even if it runs, if** it reports success for a backup that cannot be restored,
changes data on the way, or replaces the wrong database.

## Stages

1. This document.
2. SQL Server, Redis/Valkey, Elasticsearch/OpenSearch, ClickHouse.
3. Oracle, Db2.

Stages 2 and 3 get their own design. Until then their menus do not show the two entries.

## Not in stage 1

Scheduling (DTX-023), masking personal data, single tables or schemas, schema-only copies, accounts and permissions,
server-wide objects, conversion between database products, downloading the vendor tools.

## Approaches

| | Good | Bad |
|---|---|---|
| A. Datrix writes every format | Nothing to install | Must recreate every kind of object of ten databases; a missed one goes unnoticed |
| B. Vendor tools only | Most complete | No suitable tool for Redis, Elasticsearch, ClickHouse and others |
| **C. Vendor tools where good, Datrix elsewhere** | Complete where it matters most, covers all | Tools must be installed in a suitable version |

Osama picked C on 2026-12-24.

## What the user sees

Right-click a connection, or one of its databases: **Back up database...** and **Restore database...**.

Back up asks where to save (`shop-2026-12-24.dump`) and starts. Restore asks for a file, then:

    Restore into "Staging"
    File      shop-2026-12-24.dump   PostgreSQL 19.0, database shop, 24 Dec 10:37
    Database  [ shop            ]
    ! "shop" exists and has 42 tables. Everything in it will be replaced.
      Type  shop  to confirm  [            ]
                                        [Cancel]  [Replace and restore]

* A name that does not exist is created, with no confirmation. An existing empty database needs none either.
* A target marked Prod adds "This is a PRODUCTION connection" and always needs the typed name.
* Read-only connections can be backed up. Restore is greyed out for them, and the job checks again before it starts.
* The status bar shows `Backing up shop - 1.2 GB - 3:12 [Stop]` and the user goes on working. One job at a time.
* A failure opens a dialog with the last lines the tool wrote. Quitting during a job asks first, then stops it.

## Rules for every database

* **Files are the vendor's own format**, with nothing of Datrix in them, so `pg_restore`, `mysql`, `mongorestore` and
  `sqlite3` can use them without Datrix.
* A backup is written to `<name>.part` and renamed only after the tool exits with 0 and the file passes its check. A failed
  or stopped backup deletes the `.part` file and leaves an older file of the same name alone.
* The file is checked before anything in the target is touched: right product, complete, readable.
* If the target server is an older major version than the source, the dialog warns.
* Each job opens its own connection and SSH tunnel, so it holds up no tab and outlives a disconnect.
* Passwords go through the environment or a temporary file only the user can read, deleted afterwards. Never on the command
  line or in the log.
* TLS follows the connection: when on, the certificate is verified. A tool that cannot do that fails; it never falls back.
* Accounts and permissions are left out.

## Each database

| | Backup | Restore | If a replace fails |
|---|---|---|---|
| PostgreSQL | `pg_dump -Fc --no-owner --no-acl` | `pg_restore -1 -f -` into `psql` | Old copy is untouched |
| MySQL/MariaDB | the server family's dump tool, one transaction, with routines, events and triggers | the family's client | Target is incomplete; the dialog says so beforehand |
| MongoDB | `mongodump --archive --gzip --db` | `mongorestore --stopOnError`, renamed with `--nsFrom/--nsTo` | As MySQL |
| SQLite | SQLite's online backup (built in) | the same, into the target file | Old copy is untouched |

**PostgreSQL.** Clearing the target (its schemas and large objects) and restoring run in one transaction. The tool must be at
least the server's major version: the newest one found is used. A policy that names a missing role fails the restore, with
nothing changed.

**MySQL/MariaDB.** The tool must be of the server's own family. MariaDB's `mysqldump` (the only one on Fedora) exits 0 on
MySQL 8.4 but writes values for generated columns, which MySQL refuses on restore. So `--version` is read, not the file
name, and a file of the other family is refused. `DEFINER=` accounts are removed from the backup only where a line *starts*
as a definition (`CREATE DEFINER=`, `/*!50013 DEFINER=`, `/*!50003 CREATE*/ /*!50017 DEFINER=`): row lines can contain
the same text. Tables that are not InnoDB are not covered by the one transaction; the result names them. It also names `FLOAT` columns,
which the tools round to six digits, and says when the account may not see triggers or routines.

**MongoDB.** One database cannot be dumped at a single point in time while it is written to; the backup's result says so.
A replace drops the target database first.

**PostgreSQL.** `pg_restore` writes the final `COMMIT`, and only when it got to the end. `psql -1` was the first choice and is
wrong: it commits when its input ends, also when Datrix was killed, and `pg_restore` without `-1` commits after large objects.

**SQLite.** Restore is through SQLite's locks, so another program with the file open is safe. `PRAGMA quick_check` runs on
the backup first.

## Finding the tools

`PATH`, then each system's usual folders (`/usr/lib/postgresql/*/bin`, `/usr/pgsql-*/bin`, `C:\Program Files\PostgreSQL\*\bin`,
Homebrew, and the MySQL, MariaDB and MongoDB equivalents). No tool, or an unsuitable version: a dialog names what is needed
and why. A path setting is left out until someone needs one.

JDBC connections to PostgreSQL and MariaDB/MySQL use the same tools when they have host and port fields. ODBC connections and
JDBC URL overrides do not say where the server is in a form the tools take, so there the entries are greyed out with the reason.

## Where the code goes

* `datrix-backup`: new infrastructure crate, a sibling of `datrix-tunnel`, as both run system programs. Finds tools, builds
  commands, runs and stops them, checks files. It depends on `datrix-core` only, and `layers.rs` gets that rule.
* `datrix-sqlite`: `backup` and `restore` functions, with rusqlite's `backup` feature switched on (no new dependency).
* `datrix-backup::engine_of` decides which connections can be backed up, so the UI does not ask for driver names.
* `datrix-app`: a `backup` module with its message enum, state, dialog and job.

No plugin protocol change: installed driver plugins keep working.

## Tests

* Without a database: commands never contain the password; version and family choice; `DEFINER` removal leaves row lines
  alone; damaged, foreign and truncated files are refused; `.part` handling; typed name, Prod and read-only guards.
* SQLite round trip, always. PostgreSQL, MySQL, MariaDB and MongoDB round trips behind the existing `DATRIX_TEST_*`
  variables: every object kind, NULL, NaN, binary, emoji, generated columns, a missing account, a replace, a failed replace
  and a stop.
* By hand, added to `pending-manual-testing.md`: the dialogs, and Windows and macOS tool folders.

## Tried on 2026-12-24

PostgreSQL 19, MySQL 8.4 and MongoDB 8 containers, throwaway databases:

* PostgreSQL: a replace that failed at its last statement kept the old copy; a good one kept NaN, infinity, binary,
  sequences and a materialized view; `pg_restore --list` refused a truncated file.
* MySQL: MariaDB's tool failed as described; MySQL's own round trip kept everything, with either client. A plain search and
  replace of `DEFINER` changed a row.
* MongoDB: restoring under another name kept 64-bit integers, decimals, binary, indexes and views, without knowing the
  source's name; `--dryRun` accepts a file with half its data missing, so Datrix reads the
  whole file itself.
* Later the same day, by the live tests: MariaDB 11, SQLite, refusal of untrusted certificates by all four, and 1 GB of
  PostgreSQL (Datrix stays near 10 MB of memory).
* Not tried: a trusted certificate, SSH tunnels, replica sets, Windows, macOS.

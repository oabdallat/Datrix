# DuckDB

Ticket: DTX-014 (its first half). Status: **approved by Osama, 2026-12-31**: "make sure everything is standard and goes with other
or like the other databases are implemented. Same functionality, same everything."

## Why

DuckDB is the usual file format for local analytics. Datrix should open such a file as it opens a SQLite one. **It fails, even
if it runs, if** it shows a value differently than DuckDB does, reports a commit that did not happen, or damages the file.

## Goals

* A driver like the others: wizard, sidebar (schemas, tables, views, indexes, triggers, sequences, macros, types), editing, CSV
  import, completion, Explain, Stop, manual transactions, read-only, right-click menus.
* Back up and restore, which "same everything" includes. (My reading: the first proposal left it out.)

## Not in this step

Dropping a CSV, Parquet or JSON file on Datrix to open it (the rest of DTX-014); MotherDuck; databases attached to the open one
in the sidebar. `SELECT * FROM 'data.parquet'` and `COPY ... TO` work in the editor as they do in DuckDB.

## Approaches

| | For | Against |
|---|---|---|
| **Native plugin** (chosen) | Installed like PostgreSQL's; the engine stays out of the app and crashes alone | One more binary to build for each platform |
| Built in, like SQLite | No download | Puts a large C++ engine into every copy of Datrix |
| JDBC catalog entry | Little code | Needs Java for a local file |

## Decisions

* **One writer.** DuckDB locks a file for one process, and each Datrix connection is a process. A second one gets an error that
  says so. A read-only connection opens the file read-only, which several can do at once and which refuses writes itself.
* **Values** are shown in DuckDB's own words. Dates, decimals, lists, structs and the like are cast to text by DuckDB.
* **`Dialect::DuckDb`** is a dialect of its own: no savepoints, any error ends the transaction, and COMMIT then rolls back without
  an error. So in manual mode a failed edit or import costs the whole open transaction, and Datrix says so.
* **Backup** is a DuckDB file made with `COPY FROM DATABASE`, under a temporary name until it is complete. It goes through the
  open connection when there is one, because of the lock, and is refused while that has uncommitted changes.
* **Restore** replaces everything in one transaction: if it fails, the old data is still there.

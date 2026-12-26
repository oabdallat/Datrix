# Backup and restore, stage 3

Oracle and Db2. Ticket: DTX-050. Status: **approved by Osama, 2026-12-24**.

Builds on [stage 1](2026-12-24-backup-restore-design.md), which has to be merged first. Its purpose, dialogs and rules hold
here unless this document says otherwise. It does not need stage 2.

## Why

DBAs copy production into staging and development. **It fails, even if it runs, if** it reports success for a backup that
cannot be restored, changes data on the way, or replaces the wrong thing.

## Who decided what

* Osama, 2026-12-24: option A for both. Oracle uses its own Data Pump, and the file is brought to this computer. Db2 is
  copied by Datrix through SQL.
* Osama approved the rest of this document, 2026-12-24.

## Not in stage 3

All that stage 1 leaves out; whole Oracle or Db2 servers; several schemas at once; tablespaces, users and their passwords;
restoring a Db2 schema under another name (its code would have to be rewritten); Db2 for z/OS and IBM i.

## Approaches

| Product | Chosen | Considered |
|---|---|---|
| Oracle | **Data Pump through SQL, file fetched over the connection**: complete, no tool, no shared folder | The same with the file left on the server: staging must reach it. Datrix copying tables: likely to miss Oracle's special types |
| Db2 | **Structure from Db2 (`DB2LK_GENERATE_DDL`), rows by Datrix**: works from this computer | `BACKUP DATABASE`: complete and fast, but `RESTORE` is not available through SQL. Leaving Db2 out |

## What the user sees

The entries are on a **schema**, not on a database: for these products that is what an application owns. Otherwise the menu,
file picker, status bar, typed name, Prod and read-only rules are those of stage 1.

**Oracle** asks for one more thing, because the server writes the file to its own disk first:

    Back up schema "SHOP"
    Folder on the server   [ DATA_PUMP_DIR  v ]
    ! Oracle writes the backup there first, so it needs free space. Datrix then fetches it and deletes it there.

The list holds the folders (`DIRECTORY` objects) this account may read and write. If there are none, the dialog shows
the two statements an administrator has to run. Restore has the same field.

**Db2** has one check box:

    Back up schema "SHOP"
    [ ] Block changes while copying. Nobody can write to these tables until the backup is done.
    ! Without this, tables are read one after another. Changes made meanwhile may not fit together.

It is off by default, because a backup should not stop production without being asked to.

**Restore dialogs** say that a failed or stopped replace leaves the schema incomplete, as for MySQL.

## Rules for both

* The file is a zip: `manifest.json` (product, version, schema, time, rows per table, what is lacking) and the content. Zip
  brings checksums and an end mark. The whole file is checked before anything on the target is changed.
* A restore ends with a check of the **target**: rows per table equal the manifest's, and the same objects are valid.
* What a backup knowingly lacks is named in its result. What would be lost without anyone noticing is refused.
* The schema must exist on the target. Its account, password and rights stay as they are, so production's do not reach
  staging. If it does not exist, the message says so and what to create.
* System schemas are refused.

## Oracle

Everything is SQL and PL/SQL through the connection's own driver. Datrix's connection returns no `DBMS_OUTPUT`, so results are read with `SELECT`.

**Backup**

1. `DBMS_DATAPUMP`, mode `SCHEMA`, with `FLASHBACK_TIME = SYSTIMESTAMP`: one moment in time. Works for the schema's own
   account and for an administrator. Job and file get a name made up for this run, and an existing file is never overwritten.
2. Start the job and detach. Follow it through `user_datapump_jobs` and its log, read with `TO_CLOB(BFILENAME(...))`.
3. **`COMPLETED` proves nothing:** the job reports it with failed objects too. The log's last line and every `ORA-` in it count.
4. Fetch the file in pieces as hexadecimal text (the plugin protocol passes text only). Its length must match the server's.
5. Delete the file and log on the server with `UTL_FILE.FREMOVE`, after a failure or stop as well. If that fails, the message gives the path.

Stop uses `DBMS_DATAPUMP.STOP_JOB` with `immediate` and without keeping the job, which leaves only the log behind.

**Restore**

1. Check the zip, and that the target's Oracle version is not older than the file's.
2. Send the file with `UTL_FILE.PUT_RAW`, 60 KB per statement (single 1 KB calls were about 25 times slower). Compare its
   length and a hash with the original's: Oracle imported a damaged file and changed a text without any error.
3. Drop the objects in the target schema, not the user.
4. Import with `REMAP_SCHEMA` if the name differs, and `OID=0`, needed when a type exists in the same database already.
5. Excluded: the user, its rights and quotas, and **scheduled jobs**, which would start to run on staging. The result names the jobs.
6. Read the log. Compile the schema again, then sort what is left: rights for accounts missing here are named; anything
   invalid that was valid at the source, and every other error, fails the restore.

**Another name:** refused if code in the schema mentions the old name (`shop.cust`). It would break, or read the other
schema if that exists on the target too. The manifest lists such objects, so this is known before any change.

**Named in the result:** database links, which keep pointing at production's servers and may carry a password; and encrypted
columns, if the log says they were stored unencrypted.

Rights: the schema's own account is enough if it can create each kind of object. As an administrator, two things failed that
belong to the owner: its database link, and a materialized view when the target account lacked rights. The dialog
recommends connecting as the schema's own account.

## Db2

**Backup**

**First, a bug to fix**, found while planning. Over JDBC, `ROLLBACK` on Db2 reports success and the change stays, because the
JDBC bridge commits every statement. A lock is released at once for the same reason. Oracle uses the same code. This also
affects anyone who uses manual commit, so it can ship before stage 3.

1. If the box is ticked: `LOCK TABLE ... IN SHARE MODE` for every table, in one transaction held to the end. If another
   session prevents that, the backup fails after a short wait.
2. `CALL SYSPROC.DB2LK_GENERATE_DDL('-e -z <schema>', ?)`, statements read from `SYSTOOLS.DB2LOOK_INFO` in order. This
   **writes rows on production**, and the first call may create that table. Datrix removes its own rows with `DB2LK_CLEAN_TABLE`.
3. Each table's rows, read as text that loses nothing:

   | Type | Read as |
   |---|---|
   | `REAL`, `DOUBLE` | `HEX()`, written as a number with full precision. Db2's own text changed 18 727 of 20 000 `DOUBLE` values |
   | Binary types, `BLOB` | `HEX()`, in pieces |
   | `CLOB` and long text | pieces |
   | `XML` | `XMLSERIALIZE`, written with `PRESERVE WHITESPACE` |
   | Everything else | `VARCHAR()` |

4. **Refused**, by table name: column types not in this list; tables where row or column rules can hide data (`SYSCAT.TABLES`); system-period history tables.
5. Computed columns are left to Db2. Count rows before and after each table without the lock; if they differ, the result says it was written to.

**Restore**

1. Check the zip. Refuse another schema name, and an older Db2 than the file's.
2. `ADMIN_DROP_SCHEMA`, then look: nothing may be left. Create the schema again with its old owner, so that a failed restore can be repeated.
3. Create sequences and tables. Then rows. Then everything else: indexes, keys, views, routines, triggers. The
   other way round, triggers would change the copied rows. What depends on something missing is tried again until nothing more succeeds; the
   rest fails the restore.
4. Identity columns that are `GENERATED ALWAYS` are set to `BY DEFAULT` for loading and back afterwards. Db2 has no `OVERRIDING` clause.
5. A value too large for one statement goes in pieces into a helper table that Datrix creates and drops, and is put together there.
6. `REFRESH TABLE` for materialized query tables, which are otherwise unusable.

A backup without the lock can hold rows that do not fit together. Creating the foreign keys then fails, and with it the restore, with that reason.

## Where the code goes

* `datrix-application`: what the target holds and how it is emptied, in `backup_target` and `prepare_target`.
* `datrix-jdbc`: the fix above, in the bridge.
* `datrix-backup`: modules `oracle` and `db2`. They work on a `datrix_core::Connection` they are given, so tunnels, TLS and
  driver settings are the connection's own. `zip` is in `Cargo.lock` already. `Control`, `inspect` and `engine_of` are shared.
* `datrix-app`: the folder field and the check box in the `backup` module, and the entries on a schema.
* No change of the plugin protocol.

JDBC first. ODBC stays greyed out with a reason until the same live tests pass over it.

Order of work, each part usable alone: Oracle, then Db2.

## Tests

* Without a server: every refusal and warning above, cut and damaged files, quoting of names, reading of Data Pump logs,
  numbers and text at their limits, and the order of steps with a fake connection that fails at each step in turn.
* Live, behind `DATRIX_TEST_ORACLE` and `DATRIX_TEST_DB2`: a round trip with every type and object from the experiments, a
  replace, a failed replace, a stop, and each silent loss described here.
* `scripts/version-matrix.sh` for older versions.
* By hand, added to `pending-manual-testing.md`: the new dialogs.

## Tried on 2026-12-24

Oracle Free 23.26.4 and Db2 12.1, small schemas on this computer.

* **Oracle**, with `sqlplus`: export as owner and as administrator; import under the same rules as above into existing
  accounts, with every compared value equal; a cut file refused, a damaged one accepted; a job started, detached and stopped; the
  whole 17 MB file fetched as text (3.4 s) and 4 MB sent back, both identical; deleting a file on the server. An export took
  about 1 min 45 s and an import about 1 min, nearly all of it Oracle's fixed cost.
* **Db2**, through Datrix's own JDBC code: a complete replace in another database with 24 001 rows, about 9 s. All compared rows, indexes,
  keys, routines and comments equal; the trigger differs only by a line break. With Db2's own client: a 9.6 MB value built from pieces, and
  the lock, which lets others read but not write.

## Proven while building

* **Round trips** on Oracle 23.26 and 18.4, Db2 12.1 and 11.5.9, over JDBC, also from one database into another. Oracle 21 could not be tried: its
  container cannot run Data Pump, not even with Oracle's own `expdp`.
* **Works:** Oracle `LONG`, object, nested, index-organised and temporary tables, `XMLTYPE`; Db2 partitioned, clustered and business-time
  tables, hidden columns, foreign keys in a circle, XML indexes, table spaces the target lacks.
* **Refused now, because the data would be lost or wrong:** Oracle `REF` columns (they point nowhere after an import); Db2 modules (Db2 does not
  mention them) and names with a quote mark (Db2 writes wrong SQL).
* **Said so by the server:** a Db2 account that is not `DBADM` can neither back up nor restore. Nothing is changed.
* **An error that is none:** servers from which the OLAP option was removed report its export as failed (`DBMS_CUBE_EXP`).

* **Found by the review, and fixed:** refused now are Db2 query tables `MAINTAINED BY USER`, XML schemas, and an Oracle target with older time zone
  rules than the source (Oracle itself says so only when the target is empty). Rights on a Db2 schema are given again after it is
  emptied; those on its objects are gone, and the accounts are named. A schema that Db2 made by itself (owner `SYSIBM`) can be replaced. An
  Oracle job that died is noticed, and its log shown.
* **The moment of an Oracle backup:** Oracle finds `SYSTIMESTAMP` only to about 3 seconds and may take an earlier moment, so rows written just
  before were missing. Datrix waits 5 seconds first.
* **A deadlock in Db2's catalog** with another session rolled back a restore's `CREATE TABLE`. Each statement of a restore is tried again.
* **About 1 GB in one table:** Oracle 88 s and 312 s, Db2 39 s and 278 s. Stop took under half a second. Datrix itself used at
  most 22 MB, the JDBC bridge 380 MB (Oracle) and 680 MB (Db2).

**Not tried:** ODBC, TLS and SSH tunnels with these two (the connection's own, as elsewhere), Oracle RAC and encrypted columns, Db2
column-organised tables (this Db2 container does not allow them).

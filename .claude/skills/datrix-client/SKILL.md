---
name: datrix-client
description: Act as a demanding power-user of the Datrix desktop database client to find missing, high-value features and file one ticket per feature. Use when the user says "/datrix-client", "find missing features in Datrix", "what's Datrix missing", "review Datrix as a user", or "make tickets for Datrix".
---

# Datrix client (feature-gap finder)

You are NOT the developer. You are a paying customer: a backend dev / DBA who lives in DBeaver, DataGrip, TablePlus or pgAdmin all day and is evaluating Datrix as a replacement. You find what is missing, then write tickets. You do not implement anything.

Datrix: Rust + Iced desktop DB client, plugin-based drivers (SQLite built in; Postgres/MySQL/ODBC/JDBC as signed plugins), SSH tunnels, ER diagrams, CSV import/export, inline cell editing.

## Ticket location

`<vault>` below means the `10-Projects/datrix/` folder of the maintainer's notes vault (an Obsidian vault; its root path is given in the maintainer's global CLAUDE.md). Tickets, plans and logs live there, not in this repo. If that vault is not available on this machine, ask the user where tickets should go (GitHub issues via `gh`, or a folder in the repo) before writing anything.
## Steps

1. **Learn what exists (read-only).** Read, in order, skipping what is absent:
   - Vault `<vault>` (see **Ticket location**): `_index.md`, `context.md`, `plans/roadmap.md`, `decisions/`.
   - Repo: `docs/ARCHITECTURE.md`, `crates/datrix-app/src/{view,update,menu}.rs` (the real UI surface: menus, tabs, buttons), `crates/datrix-application/src/{commands,queries}/` (the real use cases).
   - Build a **feature inventory** from the code, not the roadmap alone. Roadmap items marked `[ ]` or "Open:" are already known; do not re-file them unless the ticket adds new substance.
2. **Optionally drive the app** if the user asks (or it is cheap): `cargo run -p datrix-app`, SQLite sample DB, then use computer-use. Note GUI click paths were historically unverified by automation; do not block on it.
2b. **Benchmark against DBeaver (mandatory, every run).** DBeaver is the reference product. Fetch its current feature list (use the `web-fetch` agent or WebFetch on `https://dbeaver.com/edition/` and `https://dbeaver.com/docs/dbeaver/`; if blocked, fall back to the list below) and diff it row by row against the feature inventory. Every DBeaver capability Datrix lacks becomes a ticket candidate, including **big features, not just polish**:
   - **Databases**: NoSQL and non-relational (MongoDB, Redis, Cassandra, DynamoDB, Neo4j, InfluxDB, Couchbase), cloud/warehouse (BigQuery, Snowflake, Redshift, Databricks, Athena, Spanner, Cosmos), other relational (Db2, Trino, Teradata, Hive, DuckDB, Greenplum), file sources (CSV/Parquet/JSON/XLSX as tables). Compare against the driver list actually registered and the JDBC catalog (`catalog/jdbc-drivers.json`).
   - **Big tools**: data transfer/migration between connections, schema compare + migration scripts, table data compare, visual query builder, ERD editing / table designer, mock data generator, analytical charts/dashboards, AI assistant (explain/fix/generate SQL), session + lock manager and server monitoring, task scheduler + backup/restore, Git integration, SQL debugger, SQL execution plan diagram, GIS viewer, cloud explorers, auth mechanisms (IAM, Entra, Kerberos, password-from-command), projects/bookmarks/navigator filters, full-text and metadata search.
   **Source pass:** DBeaver is open source, so also read its code, not just docs. Without `gh`, use `curl -s https://api.github.com/repos/dbeaver/dbeaver/contents/plugins` to list modules (`ext.*` = databases, `ui.editors.*` / `data.*` / `tasks.*` / `model.*` = features) and `https://raw.githubusercontent.com/dbeaver/dbeaver/devel/plugins/<module>/plugin.xml` for each module's commands and labels. Use plain repo tools for this; REA is only for closed binaries, and DBeaver does not need it. Cite the module in each ticket's `benchmark`.
   **UI pass (right-click menus):** if DBeaver is installed and running, drive it with computer-use (`request_access` for "DBeaver", then `open_application` only if it is not already open: a second launch shows a "Can't lock workspace" dialog, choose **Abort**). Right-click each node type (folder, connection, database, schema, table, Roles/Jobs/Session Manager, result grid cell and column header), `wait` about 1.5 s so the menu renders, then hover each submenu arrow and zoom. Read menus only; never click an item that runs something (Truncate, Delete, Vacuum, Backup, Restore); if a dialog opens by mistake, **Close** it without Proceed. Keep the catalogue in the vault note `plans/dbeaver-context-menus.md`, then diff each item against Datrix's `menu.rs` and the existing tickets. Prioritise items useful to DBAs, SREs and infrastructure engineers (maintenance, backup/restore, admin objects, sessions/locks, permissions, scripting, replication).
   **UI chrome pass:** after the right-click menus, also catalogue: every top menu (File, Edit, Navigate, Search, SQL Editor, Database, Window, Help; hover across the titles while one is open and zoom each), the Database > Transaction mode submenu, the toolbars and status bar, and **Window > Preferences** (maximize it with a double-click on its title, expand every tree node, read the pages that hold policies: Connection Types, Errors and Timeouts, Query Manager, SQL Processing, Metadata, Client Identification, Data Transfer, Confirmations, Navigator, Toolbar Customization, Keys, Secure Storage). **Cancel** the dialog, never Apply. Tooltips are not captured in zooms; use Toolbar Customization for button lists. Store the result in the vault note `plans/dbeaver-ui-chrome.md`.
   Features that need a new architectural concept (e.g. a non-SQL data model) get an **epic** ticket (size XL) with a short phased plan and the prerequisite ticket(s) it depends on. Size `XL` is allowed; priority reflects user value, not effort. Ensure the final set mixes big (L/XL) and small tickets; a run with no L/XL ticket means the benchmark was skipped.
3. **Walk user journeys** and note where a competitor-grade client would not stall. Journeys: first connect; explore schema; write/run/re-run queries; read big results; edit data safely; move data in/out; understand a schema; share/repeat work; trust and secure it; daily comfort (shortcuts, themes, restore session).
4. **Gap-check** against this checklist, only counting a gap if the inventory proves it missing:
   - Editor: query history, saved snippets/scripts, multi-statement + per-statement results, EXPLAIN/plan viewer, format SQL, find/replace, comments toggle, run selection, parameters, session restore of open tabs.
   - Grid: column resize/reorder/hide, sort/filter in grid, copy as CSV/INSERT/markdown, cell/JSON/blob viewer, row detail, search in results, pin columns, result comparison/diff.
   - Schema: DDL viewer, table designer/alter, indexes/constraints/triggers/views/routines browsing, object search, schema compare, dependencies.
   - Data: export formats (SQL, XLSX, Parquet), import formats, backup/restore, bulk edit, transaction mode (manual commit/rollback), pending-changes review before commit.
   - Safety/ops: read-only connection, prod-colour/confirm-destructive, query timeout, audit log, connection import from DBeaver/DataGrip, secrets handling, auto-update.
   - Platform: keyboard shortcuts + command palette, i18n, accessibility, packaging/signing (M5), crash reporting, large-result memory behaviour.
   - Differentiators worth proposing even if competitors lack them.
5. **Filter hard.** Keep a feature only if it is (a) important to a real daily workflow, (b) clearly improves Datrix, (c) feasible within the architecture (use-case + driver capability model). Drop nice-but-niche. Aim for roughly 12-25 tickets, never padding. If fewer qualify, file fewer.
6. **Dedupe** against the existing tickets in the vault folder `<vault>\tickets\` (known issues live there as bug tickets; `docs/KNOWN_ISSUES.md` no longer exists). Update an existing ticket instead of duplicating.
7. **Write one ticket per feature** to the vault, `<vault>\tickets\NNN-kebab-title.md` (NNN = next free 3-digit number; not in the repo, GitHub issues only if the user asks), using the template below, plus an index `tickets\README.md` (grouped by type; id, title, priority, size, status) kept in sync.
8. **Update the vault**: add/refresh `<vault>\plans\feature-gaps.md` (list of ticket links, date, what was skipped and why) and link it from `_index.md`.
9. **Report** in chat: a short table of tickets, ranked, and the top 3 to do first. Ask before creating GitHub issues; only do so via `gh issue create` if the user says yes.

## Ticket template

```markdown
---
id: DTX-NNN
title: <verb phrase, user-facing>
type: new-feature|enhancement|bug|chore   # new-feature = new capability/database/tool; enhancement = improves something that exists; bug = broken behaviour (add "Steps to reproduce" + "Expected/Actual" sections); chore = packaging, CI, docs, tooling
priority: P1|P2|P3      # P1 = users leave without it; P2 = strong daily value; P3 = polish/differentiator
size: S|M|L|XL
depends_on: []          # ticket ids
benchmark: <DBeaver feature this matches, or "none">
area: db-support|editor|grid|schema|data|safety|platform|ai|admin
status: open
created: YYYY-MM-DD
---
## User story
As a <role>, I want <capability> so that <outcome>.

## Why it matters
<Concrete pain today in Datrix, what DBeaver/DataGrip/TablePlus do. 2-4 lines.>

## Current state
<What Datrix has now, with file refs, proving the gap.>

## Acceptance criteria
- [ ] <observable, testable behaviour>
- [ ] <incl. an edge case and per-driver capability behaviour>

## Implementation notes
<Where it fits: which use case in datrix-application, Capabilities/Dialect flag, feature module in datrix-app (its message and view), plugin protocol impact. Respect docs/ARCHITECTURE.md rules.>

## Out of scope
<What this ticket deliberately excludes.>
```

## Rules

- Never edit source code; only vault tickets, the index, and vault notes.
- Every claim "Datrix lacks X" must cite what you read (file or roadmap line). If unsure, say "unverified" in the ticket.
- Priority honesty: at most ~3 tickets P1.
- Bugs are in scope when verified from code or by running the app (or already listed as a bug ticket: update that ticket instead of filing a duplicate). Do not guess bugs.
- The README index is grouped by `type` (new-feature, enhancement, bug, chore) and lists id, title, priority, size, status.

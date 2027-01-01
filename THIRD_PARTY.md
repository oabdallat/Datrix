# Third-party notices

Datrix itself is Copyright (C) 2026 Osama Abdallat, under the GNU General Public License, version 3 or (at your option)
any later version; see `LICENSE`.

## Database drivers (additional permission)

Additional permission under GNU GPL version 3 section 7:

If you modify Datrix, or any covered work, by linking or combining it with a database driver or database client library
(such as a JDBC driver, an ODBC driver or driver manager, or a database vendor's client library), or a modified version
of one, containing parts covered by the terms of that driver's or library's license, the licensors of Datrix grant you
additional permission to convey the resulting work.

This does not change the license of the driver or library itself.

## Lucide icons (ISC)

The SVG icons in `crates/datrix-app/assets/icons/` are from [Lucide](https://lucide.dev)
(`lucide-static` 1.76.0). Some Lucide icons derive from Feather (MIT). The full ISC licence text is in
`crates/datrix-app/assets/icons/LICENSE`; keep it with any distribution of the app.

## Fonts (SIL Open Font License 1.1)

The UI fonts in `crates/datrix-app/assets/fonts/` are bundled and loaded at startup:

- **Geist** (Vercel) for the Graphite theme UI text. Licence: `OFL-Geist.txt`.
- **JetBrains Mono** (JetBrains) for Graphite code and numbers. Licence: `OFL-JetBrainsMono.txt`.
- **IBM Plex Sans** and **IBM Plex Mono** (IBM) for the Paper theme. Licence: `OFL-IBMPlex.txt`.

Keep the licence files with any distribution of the app.

## Database logos

`crates/datrix-app/assets/logos/` holds the PostgreSQL, MySQL, MariaDB, SQLite, Oracle, SQL Server, ClickHouse, DuckDB, MongoDB and IBM (for Db2) marks from [Simple Icons](https://simpleicons.org) (CC0 1.0; SQL Server and IBM from v11.14.0, which still carried them). The marks are trademarks of their owners and are used only to identify the matching driver.

## OpenSSL (Apache License 2.0)

The Linux builds of the PostgreSQL and Redis drivers include [OpenSSL](https://www.openssl.org), under the
[Apache License 2.0](https://www.openssl.org/source/license.html).

## DuckDB (MIT)

The DuckDB driver includes [DuckDB](https://duckdb.org), Copyright Stichting DuckDB Foundation, under the
[MIT License](https://github.com/duckdb/duckdb/blob/main/LICENSE).

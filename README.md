<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="crates/datrix-app/assets/brand/kit/lockup-horizontal-reversed.svg">
  <img alt="Datrix" src="crates/datrix-app/assets/brand/kit/lockup-horizontal.svg" height="72">
</picture>

### One fast, native window for all your databases

Browse schemas, run SQL and edit data in PostgreSQL, MySQL, SQLite, SQL Server, Oracle,<br>
MongoDB, Redis, Elasticsearch and more. Written in Rust. No browser engine inside.

[![Latest release](https://img.shields.io/github/v/release/oabdallat/Datrix?label=release&color=1b9cc6)](https://github.com/oabdallat/Datrix/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/oabdallat/Datrix/total?color=1b9cc6)](https://github.com/oabdallat/Datrix/releases)
![Platforms](https://img.shields.io/badge/platforms-Windows%20%7C%20Linux%20%7C%20macOS-12161c)
[![License](https://img.shields.io/badge/license-GPL--3.0--or--later-12161c)](LICENSE)

**[Download](#download)** · [Databases](#databases) · [Features](#features) · [Shortcuts](#keyboard-shortcuts) · [Security](#security) · [FAQ](#faq) · [Build](#build-from-source)

<img alt="Datrix showing a table in the data grid, with the schema sidebar on the left" src="screenshots/grid.png" width="100%">

</div>

## Download

Get the files from the **[latest release](https://github.com/oabdallat/Datrix/releases/latest)**. `<version>` is the release number, such as `0.1.5`.

| System | File | Install |
|---|---|---|
| **Windows** 10/11, x64 | `datrix-<version>-windows-x64-setup.exe` | Run it. No admin rights needed. |
| | `datrix-<version>-windows-x64.zip` | Portable: unzip and run `Datrix.exe` |
| **Debian 13+, Ubuntu 24.04+**, x64 | `datrix-<version>-linux-amd64.deb` | `sudo apt install ./datrix-<version>-linux-amd64.deb` |
| **Fedora 43+**, x64 | Nothing to download | `sudo dnf copr enable oabdallat/datrix`, then `sudo dnf install datrix` |
| **Fedora 42+**, x64, without COPR | `datrix-<version>-linux-x86_64.rpm` | `sudo dnf install ./datrix-<version>-linux-x86_64.rpm` |
| **Other Linux** (glibc 2.39+), x64 | `datrix-<version>-linux-x86_64.AppImage` | `chmod +x` the file, then run it |
| | `datrix-<version>-linux-x64.tar.gz` | Portable: unpack and run `datrix` |
| **macOS** 11+, Apple silicon | `datrix-<version>-macos-arm64.dmg` | Drag Datrix to Applications |

> [!NOTE]
> Datrix is not code-signed yet, so your system warns you the first time.
> **Windows:** choose **More info**, then **Run anyway**.
> **macOS:** if it refuses to open, go to **System Settings > Privacy & Security** and choose **Open Anyway**.

The other files in a release (`postgres-…`, `mysql-…`, `catalog.json` and so on) are drivers and their signed list. Datrix downloads them for you.

## Databases

SQLite works out of the box. For anything else, choose the database in **New connection** and Datrix offers to install its driver.

| Database | Native | JDBC | ODBC | Tested versions |
|---|:---:|:---:|:---:|---|
| SQLite | ✅ built in | | | 3 |
| DuckDB | ✅ | | | 2.0 |
| PostgreSQL | ✅ | ✅ | ✅ | 11 to 18 |
| MySQL | ✅ | ✅ | ✅ | 5.7, 8.0, 8.4, 9 |
| MariaDB | ✅ | ✅ | ✅ | 10.6, 10.11, 11.4, 11.8, 12 |
| MongoDB | ✅ | | | |
| Redis / Valkey | ✅ | | | |
| Elasticsearch | ✅ | | | 7.17, 8.19, 9.5 |
| OpenSearch | ✅ | | | 1.3, 2.19, 3.10 |
| SQL Server | | ✅ | ✅ | 2017, 2019, 2022, 2025 |
| Oracle | | ✅ | ✅ | 18c, 21c, 23ai |
| ClickHouse | | ✅ | ✅ | 24.8, 25.3, 25.8, 26.3 |
| IBM Db2 | | ✅ | ✅ | 11.5, 12.1 |
| Anything else | | ✅ your jar | ✅ your driver | |

- **Native** drivers need nothing else installed.
- **JDBC** needs Java 11 or newer. If you have none, Datrix offers to download a private copy.
- **ODBC** uses the drivers installed on your system (on Linux and macOS, through unixODBC).

## Features

### Edit data without fear

Change as many cells as you like. Edits stay tinted in the grid until you **Save** or **Cancel** them together, and **Preview SQL** shows the exact statements first.

- Select blocks of cells, copy them as TSV, CSV, JSON, SQL `INSERT` or Markdown, and paste from a spreadsheet
- Filter by a cell's value, follow a foreign key to the row it points at, sort by clicking a header
- Open long values in a side panel, or see one row as a form
- Import CSV files; export results, or every row of a table, to CSV, JSON, TSV, SQL or Markdown

### Write SQL

<img alt="The SQL editor with a query and its results below" src="screenshots/sql.png" width="100%">

- Completion for your own tables and columns
- Run the statement under the cursor, the selection, or the whole script
- `EXPLAIN` in one click, and **Stop** for a query that takes too long
- Switch to manual transactions and commit or roll back yourself

### See how it fits together

<img alt="An entity-relationship diagram of a schema" src="screenshots/er.png" width="100%">

- ER diagrams drawn from your foreign keys
- A sidebar with what each database really has: views, indexes, triggers, sequences, routines, users and table sizes
- Generate `SELECT`, `INSERT`, `UPDATE`, `DELETE` and DDL from any table

### More than SQL

- **MongoDB:** browse collections, create, edit and delete documents from the results grid, and run commands from a JSON console
- **Redis and Valkey:** browse keys in folders, edit them, and use a command console that asks before it runs something like `FLUSHALL`
- **Elasticsearch and OpenSearch:** browse indices and documents, and send REST requests from a console

### Back up and restore

Right-click a connection, database or schema to back it up or restore it. SQLite, DuckDB, Oracle and Db2 need no extra tools; PostgreSQL, MySQL, MariaDB and MongoDB use the vendor's own. See [Back up and restore](docs/BACKUP.md) for what each one needs and leaves out.

### Make it yours

Dark and light themes that follow your system, a choice of accent colours, three interface sizes, and folders to organise your connections. Mark a connection **Read-only** and Datrix refuses everything that is not a known read.

## Keyboard shortcuts

On macOS, use <kbd>⌘</kbd> instead of <kbd>Ctrl</kbd>.

| Keys | Action |
|---|---|
| <kbd>Ctrl</kbd> + <kbd>Enter</kbd> | Run the selection, or the statement under the cursor |
| <kbd>Alt</kbd> + <kbd>X</kbd> | Run the whole script |
| <kbd>Tab</kbd> | Accept the suggested completion |
| <kbd>Ctrl</kbd> + <kbd>T</kbd> / <kbd>Ctrl</kbd> + <kbd>W</kbd> | New query / close tab |
| <kbd>F2</kbd> or <kbd>Enter</kbd> | Edit the selected cell |
| <kbd>Delete</kbd> | Set the selected cells to `NULL` (until you save, you can cancel) |
| <kbd>Shift</kbd> + arrows | Extend the selection |
| <kbd>Ctrl</kbd> + <kbd>C</kbd> / <kbd>Ctrl</kbd> + <kbd>V</kbd> | Copy / paste cells |
| <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>C</kbd> | Copy cells with column names |
| <kbd>F7</kbd> | Show or hide the value panel |

## Security

- **Passwords go to your system keyring** (Windows Credential Manager, macOS Keychain, or the Secret Service on Linux). If no keyring is available, Datrix refuses to save the password instead of writing it to a file.
- **Drivers are verified.** The driver catalog is signed, the public key is built into the app, and every driver file must match its pinned SHA-256 before Datrix runs it.
- **Drivers are isolated.** Each one runs as its own process, so a driver crash does not take Datrix down.
- **SSH tunnels** use your own `ssh` client, with your keys, agent and config. A server whose host key has changed is refused.

## FAQ

<details>
<summary><b>Is Datrix free?</b></summary>

Yes, for any use, at home or at work. Datrix is free and open source software under the [GNU GPL](LICENSE), version 3 or later. Versions up to 0.1.1 were released under the PolyForm Noncommercial license.
</details>

<details>
<summary><b>Where is the source code?</b></summary>

Here, in this repository. See [Build from source](#build-from-source).
</details>

<details>
<summary><b>Is there a Flatpak or a Snap?</b></summary>

Not yet. Use COPR, the `.deb`, `.rpm` or AppImage for now.
</details>

<details>
<summary><b>Linux: Datrix cannot save my password</b></summary>

Datrix needs a running Secret Service, such as GNOME Keyring or KWallet. GNOME and KDE include one. On a minimal desktop, install `gnome-keyring`.
</details>

<details>
<summary><b>Linux: the AppImage does not start</b></summary>

If it complains about FUSE, run it with `--appimage-extract-and-run`.
</details>

<details>
<summary><b>How do I update?</b></summary>

Datrix shows a button in the toolbar when a new version is out. If you installed from COPR, `sudo dnf upgrade` brings it. With a downloaded `.deb` or `.rpm`, download the new version and install it over the old one. Your connections and settings are kept.

Versions up to 0.1.1 came from the old `datrix-releases` repository and do not look for updates: install the latest version from here once.
</details>

## Help and feedback

Found a bug or missing something? [Open an issue](https://github.com/oabdallat/Datrix/issues/new). Please include your operating system, the Datrix version, and the database and version you connected to. **Never paste passwords or connection strings that contain them.**

## Build from source

You need the stable Rust toolchain, plus:

| System | Packages |
|---|---|
| Debian, Ubuntu | `build-essential pkg-config perl libdbus-1-dev unixodbc-dev` |
| Fedora | `gcc gcc-c++ make pkgconf perl dbus-devel unixODBC-devel` |
| macOS | `brew install unixodbc` |
| Windows | Visual Studio's C++ tools, or the GNU toolchain with MSYS2 (see [CLAUDE.md](CLAUDE.md)) |

The first build of the DuckDB driver compiles DuckDB itself, which takes some minutes. A JDK 11+ is optional: it precompiles the JDBC driver's Java part, so users need only a Java runtime.

```sh
cargo run -p datrix-app
```

Only SQLite is built in. To use the other drivers from a local build (close Datrix first):

```sh
cargo build -p datrix-duckdb -p datrix-postgres -p datrix-mysql -p datrix-redis -p datrix-elastic -p datrix-mongodb -p datrix-odbc -p datrix-jdbc
cargo run -p datrix-plugins --example dev_install -- target/debug duckdb postgres mysql redis elastic mongodb odbc jdbc
```

### Test

```sh
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

Tests that need a real database skip themselves unless you set their `DATRIX_TEST_*` variables, listed in
[CLAUDE.md](CLAUDE.md). `scripts/version-matrix.sh` runs them in Docker against every supported server version.

### Layout

| Crate | Role |
|---|---|
| `datrix-app` | The iced user interface |
| `datrix-application` | Use cases: queries and commands |
| `datrix-core` | Domain types and the driver traits |
| `datrix-sqlite`, `-duckdb`, `-postgres`, `-mysql`, `-redis`, `-elastic`, `-mongodb`, `-odbc`, `-jdbc` | Drivers; all but SQLite run as separate plugin processes |
| `datrix-plugins`, `datrix-plugin-api` | Plugin host, signed catalog and wire protocol |
| `datrix-store`, `datrix-tunnel` | Saved connections and keyring; SSH tunnels |
| `datrix-backup` | Backup and restore through the vendors' tools |
| `datrix-contract` | One test suite every driver must pass, and the layering test |

### Docs

- [Architecture](docs/ARCHITECTURE.md): layers, rules, adding a use case or a driver
- [Releasing](docs/RELEASING.md): versions, the signed driver catalog, packages
- [Flatpak](docs/FLATPAK.md): what is ready and what Flathub still needs
- [Brand](docs/BRAND.md): logo and colours

## License

Copyright (C) 2026 Osama Abdallat.

Datrix is free software: you can redistribute it and/or modify it under the terms of the
[GNU General Public License](LICENSE) as published by the Free Software Foundation, either version 3 of the License, or
(at your option) any later version. It comes without any warranty.

An [additional permission](THIRD_PARTY.md#database-drivers-additional-permission) allows combining it with database
drivers under other licenses. Third-party notices: [THIRD_PARTY.md](THIRD_PARTY.md). Database names and logos are trademarks of their
owners.

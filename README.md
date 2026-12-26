<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="crates/datrix-app/assets/brand/kit/lockup-horizontal-reversed.svg">
  <img alt="Datrix" src="crates/datrix-app/assets/brand/kit/lockup-horizontal.svg" height="64">
</picture>

A native desktop database client, written in Rust with [iced](https://iced.rs).
</div>

This is the source. For downloads, screenshots and the user guide, see
**[datrix-releases](https://github.com/oabdallat/datrix-releases)**.

## Build and run

You need the stable Rust toolchain, plus:

| System | Packages |
|---|---|
| Debian, Ubuntu | `build-essential pkg-config perl libdbus-1-dev unixodbc-dev` |
| Fedora | `gcc gcc-c++ make pkgconf perl dbus-devel unixODBC-devel` |
| macOS | `brew install unixodbc` |
| Windows | Visual Studio's C++ tools, or the GNU toolchain with MSYS2 (see [CLAUDE.md](CLAUDE.md)) |

A JDK 11+ is optional: it precompiles the JDBC driver's Java part, so users need only a Java runtime.

```sh
cargo run -p datrix-app
```

Only SQLite is built in. To use the other drivers from a local build (close Datrix first):

```sh
cargo build -p datrix-postgres -p datrix-mysql -p datrix-redis -p datrix-elastic -p datrix-mongodb -p datrix-odbc -p datrix-jdbc
cargo run -p datrix-plugins --example dev_install -- target/debug postgres mysql redis elastic mongodb odbc jdbc
```

## Back up and restore

Right-click a connection or one of its databases: **Back up database...** and **Restore database...**. SQLite needs nothing
else. The others use the vendor's own tools, found on `PATH` or in their usual folders:

| Database | Tools | Version |
|---|---|---|
| PostgreSQL | `pg_dump`, `pg_restore`, `psql` | The server's major version or newer |
| MySQL | `mysqldump`, `mysql` from MySQL, not MariaDB's | The server's major version or newer |
| MariaDB | `mariadb-dump`, `mariadb` | The server's major version or newer |
| MongoDB | [MongoDB Database Tools](https://www.mongodb.com/docs/database-tools/) | Any |

The files are the tools' own formats, so they also work without Datrix. Accounts and permissions are not part of a backup.
A restore into PostgreSQL or SQLite that fails leaves the old data as it was; into MySQL, MariaDB or MongoDB it leaves the
database incomplete.

What the tools do not copy exactly:

- MySQL and MariaDB: values in `FLOAT` columns are rounded to six digits (`DOUBLE` is exact), and triggers or routines the
  account has no right to see are left out. Datrix says so after such a backup.
- PostgreSQL: settings made with `ALTER DATABASE ... SET`, publications and subscriptions are left out, and tables go to the
  default tablespace.

### Oracle and Db2

For these, right-click a **schema**: **Back up schema...** and **Restore schema...**. They need a JDBC connection and no
tool. The file is a zip, for Datrix only. The schema must exist on the target; its password and rights stay as they are.

- **Oracle** (18 and newer): Oracle's Data Pump writes its file to a folder on the server, and Datrix fetches it and deletes it
  there. The account needs `READ` and `WRITE` on a `DIRECTORY`, and to back up or restore another account's schema also
  the roles `DATAPUMP_EXP_FULL_DATABASE` or `DATAPUMP_IMP_FULL_DATABASE`. Scheduled jobs, and the programs, schedules
  and rules for them, are not restored. Schemas with `REF` columns are refused. A restore names the accounts that lost
  rights on the objects it replaced, as far as the account may read the catalog (`SELECT_CATALOG_ROLE`).
- **Db2** (11.5 and newer): the account needs `DBADM`. The schema keeps its name. A restore removes the rights that accounts
  had on the tables and other objects it replaces, and names those accounts. Schemas with modules, own column types, XML
  schemas, row or column rules, system-period tables or query tables `MAINTAINED BY USER` are refused.

A restore replaces the whole schema. Foreign keys and triggers of other schemas on its tables (on Db2 also query tables made
from them) go with it: the dialog names them before you confirm, and the result again. A restore that fails or is stopped
leaves the schema incomplete. The backup says what it leaves out.

One table of about 1 GB, on one computer: Oracle 1.5 minutes to back up and 5 to restore, Db2 40 seconds and 5 minutes. The
JDBC bridge (Java) used up to 700 MB of memory meanwhile.

## Test

```sh
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

Tests that need a real database skip themselves unless you set their `DATRIX_TEST_*` variables, listed in
[CLAUDE.md](CLAUDE.md). `scripts/version-matrix.sh` runs them in Docker against every supported server version.

## Layout

| Crate | Role |
|---|---|
| `datrix-app` | The iced user interface |
| `datrix-application` | Use cases: queries and commands |
| `datrix-core` | Domain types and the driver traits |
| `datrix-sqlite`, `-postgres`, `-mysql`, `-redis`, `-elastic`, `-mongodb`, `-odbc`, `-jdbc` | Drivers; all but SQLite run as separate plugin processes |
| `datrix-plugins`, `datrix-plugin-api` | Plugin host, signed catalog and wire protocol |
| `datrix-store`, `datrix-tunnel` | Saved connections and keyring; SSH tunnels |
| `datrix-backup` | Backup and restore through the vendors' tools |
| `datrix-contract` | One test suite every driver must pass, and the layering test |

## Docs

- [Architecture](docs/ARCHITECTURE.md): layers, rules, adding a use case or a driver
- [Releasing](docs/RELEASING.md): versions, the signed driver catalog, packages
- [Flatpak](docs/FLATPAK.md): what is ready and what Flathub still needs
- [Brand](docs/BRAND.md): logo and colours

## License

[PolyForm Noncommercial 1.0.0](LICENSE). Third-party notices: [THIRD_PARTY.md](THIRD_PARTY.md).

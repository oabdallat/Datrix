# Datrix

Rust desktop database client. GUI is iced 0.14 (it draws its own UI, no DOM, so browser automation tools cannot drive it). Cargo workspace under `crates/`: `datrix-core` (traits, `Dialect`, `Capabilities`), `datrix-application` (use cases), `datrix-app` (iced UI), `datrix-store`, `datrix-tunnel`, `datrix-backup` (whole-database backup through `pg_dump`, `mysqldump`, `mongodump`), `datrix-plugins`/`datrix-plugin-api`, drivers (`datrix-sqlite` built in; `datrix-postgres`, `datrix-mysql`, `datrix-redis` (Redis and Valkey), `datrix-elastic` (Elasticsearch and OpenSearch), `datrix-mongodb`, `datrix-odbc`, `datrix-jdbc` run as signed plugin processes), and `datrix-contract` (one driver contract suite). Layering rules are in `docs/ARCHITECTURE.md`; `datrix-contract/tests/layers.rs` fails if a dependency points outward.

## Commands

- Run the app: `cargo run -p datrix-app`
- Lint (CI uses this exact form): `cargo clippy --workspace --all-targets --locked -- -D warnings`
- Test (CI): `cargo test --workspace --locked`

## Gotchas

- **Live-database tests are opt-in.** Without their env vars they silently skip, so a green `cargo test` says nothing about the database paths. Set `DATRIX_TEST_PG=host:port` and `DATRIX_TEST_MYSQL=host:port` (user `postgres` / `root`, password `datrix`, database `datrix`, TLS off). Others: `DATRIX_TEST_ODBC`, `DATRIX_TEST_ODBC_MSSQL`, `DATRIX_TEST_ODBC_ANY=<connection string>` (full ODBC suite for any supported database), `DATRIX_TEST_REDIS=host:port` (Redis or Valkey, no password, TLS off; uses databases 14 and 15 and flushes them), `DATRIX_TEST_ELASTIC=host:port` (Elasticsearch or OpenSearch, security off, plain HTTP) and `DATRIX_TEST_ELASTIC_TLS=host:port` (ES 8 default security, user `elastic`, password `datrix`), `DATRIX_TEST_MONGO=host:port` (no auth, TLS off; uses database `datrix_test` and drops it), `DATRIX_TEST_PLUGIN_PG=<datrix-plugin-postgres exe>` / `DATRIX_TEST_PLUGIN_REDIS=<datrix-plugin-redis exe>` / `DATRIX_TEST_PLUGIN_ELASTIC=<datrix-plugin-elastic exe>` / `DATRIX_TEST_PLUGIN_MONGO=<datrix-plugin-mongodb exe>` (plugin e2e), `DATRIX_TEST_H2_JAR` with `DATRIX_REQUIRE_SIDECAR_JAR=1` (JDBC sidecar, needs JDK 11+), `DATRIX_TEST_NET=1` (catalog downloads).
- **Backup tests need the vendor tools.** `cargo test -p datrix-backup --test live` uses `DATRIX_TEST_PG`, `DATRIX_TEST_MYSQL` (run it once against MySQL and once against MariaDB; PostgreSQL once with the newest server and once with 13 to 16, as newer tools write settings those do not know) and `DATRIX_TEST_MONGO`, with tools of the server's version on `PATH`. They can be copied out of the test containers with `podman cp`; PostgreSQL's also need the container's `libpq.so.5` on `LD_LIBRARY_PATH`. Fedora's `mysqldump` is MariaDB's, which Datrix refuses for a MySQL server. Databases `datrix_bk_*` are created and dropped.
- **Server version matrix.** `scripts/version-matrix.sh [pg mysql mariadb mssql oracle clickhouse db2]` runs the native, JDBC and ODBC suites against every supported server version in Docker (`PATHS="native jdbc odbc"` picks which; never more than 4 containers). ODBC runs in a Linux image with each vendor's driver, built from `scripts/odbc-linux`. Without a JDK, `DATRIX_SIDECAR_JAR=<absolute path to a jar>` embeds a sidecar compiled elsewhere (see the script's header).
- **Windows toolchain.** If Visual Studio has no C++ tools, use `stable-x86_64-pc-windows-gnu` with MSYS2 and put its `ucrt64\bin` (default `C:\msys64\ucrt64\bin`) on `PATH`; otherwise GNU `link.exe` shadows MSVC's. Release builds use MSVC in CI.
- **Drivers are plugins.** An installed plugin is pinned by `sha256` in its `plugin.json`. After changing a driver crate, rebuild its `datrix-plugin-<id>` binary and reinstall it with the new hash; the copy fails while Datrix is running.
- **"docker test" connections.** `cargo run -p datrix-store --example docker_connections` saves one connection per provider (native, JDBC, ODBC) into a "docker test" folder, pointing at the test containers (ports in the example's header). `cargo run -p datrix-plugins --example dev_install -- target/debug jdbc postgres mysql odbc` installs freshly built plugin exes (close Datrix first). The host strips the environment of plugins (`ENV_ALLOW` in `datrix-plugins/src/host.rs`); a missing variable such as `USERPROFILE` breaks Java drivers.
- **GUI automation.** Computer-use clicks and keys do reach the iced window (verified 2026-11-24). If clicks in one screen region "do nothing", another window (often the Claude app, hidden in screenshots) sits on top and swallows mouse moves, so iced acts on a stale cursor: move Datrix clear of it. There are still no automated GUI tests.

## Project skills

- `/datrix-client`: acts as a demanding DBA evaluating Datrix against DBeaver; files feature-gap tickets.
- `/datrix-qa`: acts as a QA engineer; runs the suites against real databases, probes for bugs, files verified bug tickets.

Both write tickets, plans and logs to the maintainer's notes vault (see "Ticket location" in each skill), not to this repo.

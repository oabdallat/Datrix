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
| `datrix-contract` | One test suite every driver must pass, and the layering test |

## Docs

- [Architecture](docs/ARCHITECTURE.md): layers, rules, adding a use case or a driver
- [Releasing](docs/RELEASING.md): versions, the signed driver catalog, packages
- [Flatpak](docs/FLATPAK.md): what is ready and what Flathub still needs
- [Brand](docs/BRAND.md): logo and colours

## License

[PolyForm Noncommercial 1.0.0](LICENSE). Third-party notices: [THIRD_PARTY.md](THIRD_PARTY.md).

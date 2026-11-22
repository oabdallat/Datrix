# Publishing drivers (signed catalog)

Only SQLite ships inside Datrix. The other drivers are plugins that the app downloads on demand from
a **signed catalog**. This is how that catalog is produced and hosted.

```
git tag v0.1.0 ──▶ release.yml
                    ├─ plugins (Windows, Linux, macOS arm64)   build + `datrix-pack entries`   no key
                    └─ publish (Linux)                          `datrix-pack sign` + gh release   key
                                      │
   GitHub release v0.1.0:  catalog.json, catalog.json.sig, postgres-<platform>-0.1.0[.exe], ...
                                      │
   app:  https://github.com/<owner>/<repo>/releases/latest/download/catalog.json
```

Plugin files are listed in the catalog by relative name, so they resolve next to whichever
`catalog.json` was fetched. `releases/latest/download/...` always points at the newest release, so
the built-in URL never changes.

Trust chain (unchanged): catalog signed with ed25519, public key compiled into the app, each entry
pins the SHA-256 of its executable, https only, the installer runs the binary once to confirm it is
the plugin it claims to be. A compromised release host can withhold drivers but cannot ship a binary
the app will accept without the private key.

## JDBC drivers

The catalog also lists JDBC drivers (PostgreSQL, MariaDB/MySQL, SQL Server, Oracle, ClickHouse, IBM Db2). They
are jar sets for the generic JDBC plugin, not plugins themselves, and they come from Maven Central
without Datrix redistributing anything.

* `catalog/jdbc-drivers.json` is the hand-written list: class, URL template, default port, license
  and the Maven coordinates (`group:artifact:version[:classifier]`). Set `"resolve": true` on a driver
  and `jdbc-lock` also follows its compile/runtime dependencies through the POMs (parents, properties,
  `dependencyManagement`, exclusions; optional/test/provided are skipped). It refuses BOM imports and
  version ranges, in which case list those jars by hand. This runs only on the publisher's machine: the
  app never resolves anything, and every resolved jar is still hash-pinned in the lock.
* `catalog/jdbc-lock.json` is generated and committed. It pins each jar's Central URL, SHA-256 and
  size, so a hash change shows up in review:

  ```
  cargo run -p datrix-plugins --bin datrix-pack -- jdbc-lock catalog/jdbc-drivers.json catalog/jdbc-lock.json
  cargo run -p datrix-plugins --bin datrix-pack -- jdbc-lock --verify catalog/jdbc-drivers.json catalog/jdbc-lock.json
  ```

* The release job verifies the lock against Maven Central, then `sign` embeds it in `catalog.json`.
  The client downloads each jar, refuses it unless the SHA-256 matches the *signed* catalog, stores it
  in `<data dir>/datrix/jdbc-drivers/<id>/<version>/`, and re-hashes it every time a connection starts.
* To add or bump a driver: edit `jdbc-drivers.json`, run `jdbc-lock`, review the diff, check the
  license, commit both files.
* IBM Db2: the jar comes from Maven Central, where IBM publishes it under its International Program
  License Agreement. Datrix does not redistribute it; the install prompt shows the license first.
* The JDBC plugin embeds a precompiled Java sidecar (built by `crates/datrix-jdbc/build.rs` when a JDK
  is present), so users need a Java **runtime** 11+, not a JDK. Release builds set
  `DATRIX_REQUIRE_SIDECAR_JAR=1` so they fail rather than ship the source-launch fallback.

## Java runtime

JDBC drivers need Java 11+. When the computer has none (`JAVA_HOME`, then `PATH`), the install prompt
offers an Eclipse Temurin JRE as part of the same download, and Drivers & plugins has a Java runtime
card (install/remove). A Java the user already has always wins.

* `catalog/jre-lock.json` pins the Temurin archive (URL, SHA-256, size) per platform from the Adoptium
  API; commit it and `sign` embeds it in the catalog:

  ```
  cargo run -p datrix-plugins --bin datrix-pack -- jre-lock 21 catalog/jre-lock.json
  cargo run -p datrix-plugins --bin datrix-pack -- jre-lock --verify 21 catalog/jre-lock.json
  ```

  Update it when a new Temurin 21 release ships (security fixes) and release a new catalog.
* The app verifies the hash, unpacks into `<data dir>/datrix/java/<version>/` (zip-slip and links
  refused), runs `java -version` once, and only then moves it into place. Cancelling leaves nothing.

## One-time setup

1. Generate the production key on a trusted machine (never commit it):

   ```
   cargo run -p datrix-plugins --bin datrix-pack -- keygen release-signing.key
   ```

   It prints the **public key**. The file holds the **private key**.
2. In the GitHub repo settings:
   * secret `DATRIX_SIGNING_KEY` = contents of `release-signing.key`
   * variable `DATRIX_PUBLISHER_KEY` = the printed public key
3. Delete the local `release-signing.key` after storing it in a password manager.

The dev key in `~/.datrix-dev/signing.key` and the fallback public key in `main.rs` are for local
work only. A release build that does not set `DATRIX_PUBLISHER_KEY` would trust the dev key.

## Releasing

1. `git tag v0.1.0 && git push origin v0.1.0` publishes the plugins and the catalog.
2. Build the app with the two compile-time settings (the app packaging job, M5, should do this):

   ```
   DATRIX_PUBLISHER_KEY=<public key> \
   DATRIX_CATALOG_URL=https://github.com/<owner>/<repo>/releases/latest/download/catalog.json \
   cargo build --release -p datrix-app
   ```

   At runtime `DATRIX_CATALOG=<path or https URL>` overrides the built-in URL (private mirrors,
   air-gapped installs, testing a catalog before release).

## Local rehearsal

```
datrix-pack entries out 0.1.0 "postgres|PostgreSQL|desc|target/release/datrix-plugin-postgres.exe"
datrix-pack sign out ~/.datrix-dev/signing.key
DATRIX_CATALOG=out/catalog.json datrix-app
```

## Known limits

* One trusted public key is compiled in. Rotating it needs an app update; a later step can accept a
  list of keys so an old and a new key overlap.
* macOS is built for Apple silicon only; add an Intel runner to the matrix if needed.
* The workflows have not been run yet (no remote), and the Linux/macOS builds are untested.
* A newer release replaces the catalog for everyone; there is no per-driver version pinning or
  rollback beyond re-tagging.
* The downloaded Java runtime is not re-hashed file by file on every connect (jars are); its archive
  hash is checked at install time and `java -version` must run.
* The Java runtime is Temurin 21 for every driver; there is no per-driver Java version.
* The resolver handles ordinary POMs only (no BOM imports, no version ranges).
* Other vendors on request.

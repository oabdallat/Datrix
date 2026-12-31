# Publishing drivers (signed catalog)

Only SQLite ships inside Datrix. The other drivers are plugins that the app downloads on demand from
a **signed catalog**. This is how that catalog is produced and hosted.

Everything a user fetches is a file of a GitHub release in this repo. Up to 0.1.1 it was a separate repo,
`datrix-releases`: those versions have its address built in, so it must stay online for them to install drivers.

```
tag `v<Cargo.toml version>` pushed by hand ──▶ release.yml
   ├─ draft            creates a DRAFT release for the tag, or reuses yours
   ├─ plugins (Windows, Linux, macOS arm64)   build + `datrix-pack entries`   no key
   ├─ app (3 OSes)                             build, archive, installer
   ├─ publish (Linux), after both              `datrix-pack app` + `sign` + upload    signing key
   └─ finalize         every job green ──▶ the draft is published (and becomes "latest")
                                      │
   release v0.0.1:  catalog.json, catalog.json.sig, postgres-<platform>-0.0.1[.exe],
                    datrix-0.0.1-<platform>.zip|tar.gz, installers, ...
                                      │
   app:  https://github.com/oabdallat/Datrix/releases/latest/download/catalog.json
```

Plugin files are listed in the catalog by relative name, so they resolve next to whichever
`catalog.json` was fetched. `releases/latest/download/...` always points at the newest release, so
the built-in URL never changes.

Trust chain (unchanged): catalog signed with ed25519, public key compiled into the app, each entry
pins the SHA-256 of its executable, https only, the installer runs the binary once to confirm it is
the plugin it claims to be. A compromised release host can withhold drivers but cannot ship a binary
the app will accept without the private key.

## App updates

The same signed catalog lists the app's own packages (`app`: version, platform, kind, SHA-256, size, release page;
written by `datrix-pack app`). The app reads it at startup (Settings > About turns that off) and offers a newer version
in the toolbar. One click downloads the package, checks its hash and installs it; another restarts Datrix.

| Installed from | The update |
|---|---|
| Windows setup | runs the new setup with `/SILENT` while Datrix closes, then opens Datrix again, also when the setup was declined or cancelled; an "all users" install asks for an administrator |
| Windows zip, Linux/macOS tar.gz | replaces the executable (Windows keeps the old one as `.old-<n>` until a later start) |
| macOS `.app` | replaces the whole `Datrix.app` from the `.dmg` |
| AppImage | replaces the file, under the name the user gave it |
| `.deb`, `.rpm`, or a folder the user cannot write | only opens the release page: the package manager owns those files |

* Except for the Windows setup, the new version is first run with `--version`; if it does not start, the old one stays.
* Packages are listed by the address of their own release, so an offer still downloads after a newer release is out.
* The Windows setup closes every Datrix window, so Restart first asks the user to close the other ones.
* Versions up to 0.1.1 have no updater: their users install the next version by hand, once.
* A release is only offered when its version in `Cargo.toml` is higher (semver), so a catalog of an older release
  served again offers nothing.

## Linux app stores

The `.deb` and `.rpm` carry an AppStream catalog (`packaging/linux/make-catalog.sh`, made from the metainfo file), so KDE
Discover and Ubuntu's App Center can show an installed Datrix with its page. In App Center, switch the search filter to
"Debian packages".

* App Center loads the icon from `crates/datrix-app/assets/brand/kit/png/icon-512.png` on `main`: never move or rename it.
* This does not let people find Datrix in a store before they install it. The license (GPL-3.0-or-later) is
  accepted by COPR, Fedora's own repositories and Flathub; of these only [COPR](#copr-fedora) is prepared.

### COPR (Fedora)

COPR builds Datrix from source and serves it as a `dnf` repository, so Fedora users get updates with their system. Its
recipe is `.copr/Makefile` (vendors the crates, makes the source RPM) and `packaging/linux/datrix.spec`; the build itself
has no network. It is x86_64 only, like the drivers for Linux.

One time, with `copr-cli` logged in:

```bash
copr-cli create datrix --chroot fedora-43-x86_64 --chroot fedora-44-x86_64 --chroot fedora-45-x86_64 --chroot fedora-rawhide-x86_64 --description "Desktop client for SQL databases, MongoDB, Redis and Elasticsearch. Source: https://github.com/oabdallat/Datrix"
```

For every version, after its GitHub release is published (the package downloads its drivers from there):

```bash
copr-cli buildscm oabdallat/datrix --clone-url https://github.com/oabdallat/Datrix --commit v<version> --method make_srpm --spec packaging/linux/datrix.spec
```

* A successful build goes straight to users. There is no webhook on purpose: it would also build unreleased pushes.
* `v0.1.3` has no recipe yet: build that version with `--commit main`.
* Users install with `sudo dnf copr enable oabdallat/datrix && sudo dnf install datrix`.
* `DATRIX_PUBLISHER_KEY` is written in the spec: when the signing key changes, change it there too.

### Snap Store

`packaging/linux/make-snap.sh <version> <datrix-app binary> <out dir>` builds the snap (strict confinement, recipe in
`packaging/linux/snap/`). It is not part of `release.yml` yet. To publish one, with a developer account:
`snapcraft login`, once `snapcraft register datrix` (the name is permanent), then
`snapcraft upload --release=stable datrix-<version>-linux-amd64.snap`.

* The keyring and `~/.ssh` stay closed until the user runs `sudo snap connect datrix:password-manager-service` and
  `sudo snap connect datrix:ssh-keys`. Datrix must be restarted after the first one, and
  opens no SSH tunnel before the second.
* A snap cannot write `~/.ssh/known_hosts`: SSH servers it meets are remembered in `~/snap/datrix/common/known_hosts`.
* A Snap or Flatpak copy does not look for updates: its store brings them.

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

## First release checklist
Do these once, in order.

**1. Repositories**
- [x] `main` is pushed; `ci` is green on all three OSes (the JDBC job needs network).

**2. Signing key** (the catalog is signed; the app only trusts this key)
- [ ] On a trusted machine: `cargo run -p datrix-plugins --bin datrix-pack -- keygen release-signing.key`. It prints the **public key**; the file holds the **private key**.
- [ ] Repo > Settings > Secrets and variables > Actions:
  - [ ] **Secret** `DATRIX_SIGNING_KEY` = contents of `release-signing.key`.
  - [ ] **Variable** (not a secret) `DATRIX_PUBLISHER_KEY` = the printed public key.
- [ ] Put `release-signing.key` in a password manager, then delete the local file. Losing it means shipping a new app build with a new public key.
- [ ] Never use `~/.datrix-dev/signing.key` for a release; release builds refuse the dev key.

**3. Locks** (the release job re-checks them against the network)
- [ ] `datrix-pack jdbc-lock --verify catalog/jdbc-drivers.json catalog/jdbc-lock.json` passes.
- [ ] `datrix-pack jre-lock --verify 21 catalog/jre-lock.json` passes (if Temurin moved on, re-run `jre-lock 21 ...` and commit).

**4. Version**
- [ ] `version` in `Cargo.toml` `[workspace.package]` is the number you are releasing (first: `0.0.1`); `cargo check --locked` is clean; committed and pushed.

**5. Release (by hand)**
- [ ] `ci` passed on this code. The release itself runs no tests. For a change that is risky on Windows or macOS, first run Actions > `ci` > Run workflow.
- [ ] Push the tag, as in [Releasing](#releasing) below. Never press **Publish release** yourself: `finalize` does it.
- [ ] Actions > `release`: `version`, `draft`, `plugins` (3 OSes), `publish`, `app` (3 OSes) and `finalize` are green. If one fails, fix it and re-run the failed jobs: the draft is reused and uploads use `--clobber`. The release stays a draft (invisible) until `finalize` passes.

**6. Verify the release**
- [ ] https://github.com/oabdallat/Datrix/releases shows `v0.0.1`, not a draft, with: `catalog.json`, `catalog.json.sig`, plugin files per OS, `datrix-0.0.1-windows-x64.zip`, `-linux-x64.tar.gz`, `-macos-arm64.tar.gz`, `-windows-x64-setup.exe`, `-macos-arm64.dmg`, `-linux-x86_64.AppImage`, `-linux-amd64.deb`, `-linux-x86_64.rpm`.
- [ ] Open that URL in a private browser window (not logged in): the files download.
- [ ] Windows: install the setup `.exe` (SmartScreen will warn: unsigned), launch, uninstall.
- [ ] macOS: open the `.dmg`, drag to Applications, right-click > Open the first time.
- [ ] Linux: `chmod +x` the AppImage and run it (needs FUSE, or `--appimage-extract-and-run`).
- [ ] Debian/Ubuntu: `sudo apt install ./datrix-0.0.1-linux-amd64.deb`, launch from the app menu, `sudo apt remove datrix`.
- [ ] Fedora: `sudo dnf install ./datrix-0.0.1-linux-x86_64.rpm`, launch Datrix from the app menu (the taskbar shows its icon, not a generic one), `sudo dnf remove datrix`.
- [ ] Search for Datrix in App Center ("Debian packages") and in Discover: the result, its icon and its page are there.
- [ ] On a computer with the previous version (setup, `.dmg`, AppImage): the toolbar offers the new one, Update and Restart open it, Settings > About shows its number.
- [ ] In the installed app: New connection > PostgreSQL > install the driver. This proves the compiled-in key and catalog URL work end to end.

**7. Afterwards**
- [ ] Note what broke and what you changed in the vault (`plans/roadmap.md`, M5) and tick the items there.
- [ ] Still open: code signing and notarisation, a checksums file.

## Releasing

Versions start at **0.0.1** and live in one place: `[workspace.package] version` in `Cargo.toml` (every crate
inherits it). To release:

1. Bump `version` in `Cargo.toml` (and run `cargo check` so `Cargo.lock` follows), add the version to `<releases>` and
   the screenshot URL's tag in `packaging/linux/*.metainfo.xml` (`release.yml` refuses a version that is missing there),
   commit, push to `main`. Update the README and `screenshots/` in the same commit.
2. Optional: on GitHub, draft a release for the new tag, write the notes and **Save draft**. Do not publish it. Without a
   draft the notes are generated from the merged pull requests, and you can edit them later.
3. Push the tag on that commit: `git tag v<version> && git push origin v<version>`. This triggers `release.yml`, which
   first fails if the tag is not `v` plus the `Cargo.toml` version, then builds everything and uploads it to the draft.
   When every job has passed, `finalize` publishes it:
   * the driver plugins for Windows, Linux and macOS, plus the signed `catalog.json` / `catalog.json.sig`, which also pins the app packages below;
   * the app per OS: a portable archive (`datrix-<version>-<platform>.zip|tar.gz`) **and an installer**,
     built by the scripts in `packaging/`: Windows `datrix-<v>-windows-x64-setup.exe` (Inno Setup, per-user
     by default, Start-menu entry, uninstaller), macOS `datrix-<v>-macos-arm64.dmg` (drag to Applications),
     Linux `datrix-<v>-linux-x86_64.AppImage` (appimagetool pinned by SHA-256), `datrix-<v>-linux-amd64.deb`
     (Debian 13+, Ubuntu 24.04+) and `datrix-<v>-linux-x86_64.rpm`
     (Fedora/RHEL; `rpmbuild` runs in a `fedora:latest` container so the package requires Fedora's library names;
     a `-` in the version becomes `~`, so `0.0.1-alpha` installs as `0.0.1~alpha`, older than `0.0.1`). The app is built with the
     two compile-time settings a release needs: `DATRIX_PUBLISHER_KEY` (repo variable) and
     `DATRIX_CATALOG_URL` (set by the workflow to this repo's `.../releases/latest/download/catalog.json`).
4. When the release is out, build it on [COPR](#copr-fedora).
5. Installers are **not code-signed yet**: Windows SmartScreen and macOS Gatekeeper will warn (macOS:
   right-click > Open). Signing/notarisation and a checksums file are the remaining M5 items.

Re-running the workflow on the same release is safe (`--clobber`): the app packages and the signed catalog are replaced in
one step, at the end. To build the app locally:

```
DATRIX_PUBLISHER_KEY=<public key> DATRIX_CATALOG_URL=https://github.com/oabdallat/Datrix/releases/latest/download/catalog.json cargo build --release -p datrix-app
```

At runtime `DATRIX_CATALOG=<path or https URL>` overrides the built-in URL (private mirrors, air-gapped
installs, testing a catalog before release).

## Local rehearsal

```
datrix-pack entries out 0.0.1 "postgres|PostgreSQL|desc|target/release/datrix-plugin-postgres.exe"
datrix-pack sign out ~/.datrix-dev/signing.key
DATRIX_CATALOG=out/catalog.json datrix-app
```

## Known limits

* One trusted public key is compiled in. Rotating it needs an app update; a later step can accept a
  list of keys so an old and a new key overlap.
* macOS is built for Apple silicon only; add an Intel runner to the matrix if needed.
* A newer release replaces the catalog for everyone; there is no per-driver version pinning or
  rollback beyond re-tagging.
* The downloaded Java runtime is not re-hashed file by file on every connect (jars are); its archive
  hash is checked at install time and `java -version` must run.
* The Java runtime is Temurin 21 for every driver; there is no per-driver Java version.
* The resolver handles ordinary POMs only (no BOM imports, no version ranges).
* Other vendors on request.

# Publishing drivers (signed catalog)

Only SQLite ships inside Datrix. The other drivers are plugins that the app downloads on demand from
a **signed catalog**. This is how that catalog is produced and hosted.

The source repo (`Datrix`) is **private**, and users cannot download from a private repo, so everything a
user fetches is published to a separate **public** repo, `datrix-releases`, that holds release files only.

```
release published by hand in the private repo ──▶ release.yml
   ├─ public-release   creates a DRAFT release `v<Cargo.toml version>` in datrix-releases
   ├─ plugins (Windows, Linux, macOS arm64)   build + `datrix-pack entries`   no key
   ├─ app (3 OSes)                             build, archive, installer
   ├─ publish (Linux), after both              `datrix-pack app` + `sign` + upload    signing key
   └─ finalize         every job green ──▶ the draft is published (and becomes "latest")
                                      │
   datrix-releases v0.0.1:  catalog.json, catalog.json.sig, postgres-<platform>-0.0.1[.exe],
                            datrix-0.0.1-<platform>.zip|tar.gz, installers, ...
                                      │
   app:  https://github.com/<owner>/datrix-releases/releases/latest/download/catalog.json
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

* App Center loads the icon from `icons/datrix-512.png` on `main` of `datrix-releases`: never move or rename it.
* This does not let people find Datrix in a store before they install it. COPR and Fedora's own repositories only take
  licenses on Fedora's allowed list, and PolyForm Noncommercial is not there. Flathub builds source-available apps from
  source, which is private here.

### Snap Store

`packaging/linux/make-snap.sh <version> <datrix-app binary> <out dir>` builds the snap (strict confinement, recipe in
`packaging/linux/snap/`). It is not part of `release.yml` yet. To publish one, with a developer account:
`snapcraft login`, once `snapcraft register datrix` (the name is permanent), then
`snapcraft upload --release=stable datrix-<version>-linux-amd64.snap`.

* The keyring and `~/.ssh` stay closed until the user runs `sudo snap connect datrix:password-manager-service` and
  `sudo snap connect datrix:ssh-keys`.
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
- [x] Private source repo `Datrix` exists and `main` is pushed; `ci` is green on all three OSes (the JDBC job needs network).
- [x] Public repo `datrix-releases` exists (release files only, no source).
- [ ] Create a **fine-grained personal access token** (GitHub > Settings > Developer settings > Personal access tokens > Fine-grained): resource owner = you, **only** repository `datrix-releases`, permission **Contents: Read and write**, a 1-year expiry (put the renewal date in your calendar). Store it in the **private** repo as secret `RELEASES_TOKEN`. It can touch nothing else.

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
- [ ] `ci` passed on this code. The release itself runs no tests (it costs about 150 billed minutes as it is). For a change that is risky on Windows or macOS, first run Actions > `ci` > Run workflow: about 210 more.
- [ ] In the private `Datrix` repo: Releases > Draft a new release > a tag that contains the version (`v0.0.1`) on `main` > notes > **Publish release**. The notes are copied to the public release. (A draft triggers nothing; the pre-release flag is ignored, the public release is always a normal one so `latest` works.)
- [ ] Actions > `release`: `version`, `public-release`, `plugins` (3 OSes), `publish`, `app` (3 OSes) and `finalize` are green. If one fails, fix it and re-run the failed jobs: the draft is reused and uploads use `--clobber`. The public release stays a draft (invisible) until `finalize` passes.

**6. Verify the release**
- [ ] https://github.com/<owner>/datrix-releases/releases shows `v0.0.1`, not a draft, with: `catalog.json`, `catalog.json.sig`, plugin files per OS, `datrix-0.0.1-windows-x64.zip`, `-linux-x64.tar.gz`, `-macos-arm64.tar.gz`, `-windows-x64-setup.exe`, `-macos-arm64.dmg`, `-linux-x86_64.AppImage`, `-linux-amd64.deb`, `-linux-x86_64.rpm`.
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
inherits it). Nothing is released by pushing a tag. You do it by hand:

1. Bump `version` in `Cargo.toml` (and run `cargo check` so `Cargo.lock` follows), add the version to `<releases>` and
   the screenshot URL's tag in `packaging/linux/*.metainfo.xml` (`release.yml` refuses a version that is missing there),
   commit, push to `main`. Update the README and `screenshots/` in `datrix-releases` first: the release tags that repo.
2. On GitHub create a release: a tag that contains the Cargo.toml version as a whole token (`v0.0.1`, `Datrix-v0.0.1`, `v0.0.1-alpha`; not `v0.0.10`) on that
   commit, write the notes, **Publish release**.
3. Publishing triggers `release.yml`, which first fails if the tag does not contain the `Cargo.toml` version
   (file names use the Cargo.toml version, not the tag), then builds everything and uploads it to a **draft**
   release `v<version>` in the public `datrix-releases` repo, using the `RELEASES_TOKEN` secret. When every job
   has passed, `finalize` publishes it. The private repo's own release is never used by users.
   * the driver plugins for Windows, Linux and macOS, plus the signed `catalog.json` / `catalog.json.sig`, which also pins the app packages below;
   * the app per OS: a portable archive (`datrix-<version>-<platform>.zip|tar.gz`) **and an installer**,
     built by the scripts in `packaging/`: Windows `datrix-<v>-windows-x64-setup.exe` (Inno Setup, per-user
     by default, Start-menu entry, uninstaller), macOS `datrix-<v>-macos-arm64.dmg` (drag to Applications),
     Linux `datrix-<v>-linux-x86_64.AppImage` (appimagetool pinned by SHA-256), `datrix-<v>-linux-amd64.deb`
     (Debian 13+, Ubuntu 24.04+) and `datrix-<v>-linux-x86_64.rpm`
     (Fedora/RHEL; `rpmbuild` runs in a `fedora:latest` container so the package requires Fedora's library names;
     a `-` in the version becomes `~`, so `0.0.1-alpha` installs as `0.0.1~alpha`, older than `0.0.1`). The app is built with the
     two compile-time settings a release needs: `DATRIX_PUBLISHER_KEY` (repo variable) and
     `DATRIX_CATALOG_URL` (set by the workflow to the public repo's `.../releases/latest/download/catalog.json`).
4. Installers are **not code-signed yet**: Windows SmartScreen and macOS Gatekeeper will warn (macOS:
   right-click > Open). Signing/notarisation and a checksums file are the remaining M5 items.

Re-running the workflow on the same release is safe (`--clobber`): the app packages and the signed catalog are replaced in
one step, at the end. To build the app locally:

```
DATRIX_PUBLISHER_KEY=<public key> DATRIX_CATALOG_URL=https://github.com/<owner>/datrix-releases/releases/latest/download/catalog.json cargo build --release -p datrix-app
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

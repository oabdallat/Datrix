//! Updating Datrix itself from the signed catalog.
//!
//! Same trust model as the plugins: the catalog (`Catalog.app`) is signed and pins the SHA-256 of each package. How a
//! package goes in depends on how this copy was installed ([`Install`]); a copy that belongs to a package manager, or
//! that this user cannot write, is only pointed to the download page.

use crate::install::{fetch_with, load_catalog, platform, sha, swap_in, Progress, CANCELLED};
use crate::java::{no_window, runs_within, untgz, unzip};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

const MAX_PACKAGE: u64 = 512 * 1024 * 1024;

/// One app package of a release.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppPackage {
    pub version: String,
    /// e.g. `windows-x86_64`; same naming as plugin entries.
    pub platform: String,
    /// `setup` (Inno Setup), `dmg`, `appimage`, `zip` or `tgz` (portable archives).
    pub kind: String,
    /// Absolute https URL, or a path/URL relative to the catalog.
    pub url: String,
    pub sha256: String,
    pub size: u64,
    /// The release's web page: its notes and every download.
    pub page: String,
}

pub fn validate(p: &AppPackage) -> Result<(), String> {
    let hash_ok = p.sha256.len() == 64 && p.sha256.bytes().all(|b| b.is_ascii_hexdigit());
    let kind_ok = matches!(p.kind.as_str(), "setup" | "dmg" | "appimage" | "zip" | "tgz");
    if Version::parse(&p.version).is_err() || !hash_ok || !kind_ok || p.size == 0 || p.size > MAX_PACKAGE || !p.page.starts_with("https://") {
        return Err(format!("invalid app package '{}' ({} {})", p.version, p.platform, p.kind));
    }
    Ok(())
}

/// How this copy of Datrix was installed, with the file or folder an update replaces.
#[derive(Debug, Clone, PartialEq)]
pub enum Install {
    /// Windows installer: the new one is run.
    Setup,
    /// macOS `Datrix.app`.
    Bundle(PathBuf),
    AppImage(PathBuf),
    /// The bare executable of a portable archive.
    Portable(PathBuf),
    /// A .deb or .rpm, or a place this user cannot write.
    Managed,
}

/// The unpacked or mounted folder and the file, when `exe` runs from an AppImage. The folder must hold this very
/// executable: the variables are inherited by everything started from an AppImage.
fn appimage(exe: &Path) -> Option<(PathBuf, PathBuf)> {
    let dir = PathBuf::from(std::env::var_os("APPDIR")?);
    exe.starts_with(&dir).then_some((dir, std::env::var_os("APPIMAGE")?.into()))
}

/// Whether this is an AppImage that runs unpacked (`--appimage-extract-and-run`, for systems without FUSE) instead of
/// mounted. The new version has to run in the same way.
pub fn runs_unpacked() -> bool {
    let dir = std::env::current_exe().ok().and_then(|exe| appimage(&exe)).map(|(dir, _)| dir);
    dir.is_some_and(|d| !d.file_name().is_some_and(|n| n.to_string_lossy().starts_with(".mount_")))
}

/// Whether this copy came from the Snap Store or Flathub, which bring the new version by themselves.
pub fn from_store() -> bool {
    std::env::current_exe().is_ok_and(|exe| in_store(&exe))
}

fn in_store(exe: &Path) -> bool {
    cfg!(target_os = "linux") && (exe.starts_with("/snap") || exe.starts_with("/app"))
}

impl Install {
    pub fn detect() -> Self {
        let Ok(exe) = std::env::current_exe() else { return Self::Managed };
        Self::of(&exe, appimage(&exe).map(|(_, file)| file))
    }

    fn of(exe: &Path, appimage: Option<PathBuf>) -> Self {
        // A link keeps pointing at the file it names: that file is the one to replace. (On Windows this would only add `\\?\`.)
        let real = |p: &Path| if cfg!(windows) { p.to_path_buf() } else { p.canonicalize().unwrap_or_else(|_| p.to_path_buf()) };
        let exe = real(exe);
        if exe.with_file_name("unins000.exe").is_file() {
            return Self::Setup;
        }
        let (target, found) = if let Some(a) = appimage {
            let a = real(&a);
            (a.clone(), Self::AppImage(a))
        } else if let Some(b) = exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app")) {
            (b.to_path_buf(), Self::Bundle(b.to_path_buf()))
        } else if cfg!(target_os = "linux") && exe.starts_with("/usr") && !exe.starts_with("/usr/local") {
            return Self::Managed;
        } else {
            (exe.clone(), Self::Portable(exe))
        };
        // Creating the staging folder is the one sure test of "may I write here" on every system.
        let Ok(stage) = stage_for(&target) else { return Self::Managed };
        let _ = std::fs::remove_dir(stage);
        if target.exists() { found } else { Self::Managed }
    }

    fn takes(&self, kind: &str) -> bool {
        match self {
            Self::Setup => kind == "setup",
            Self::Bundle(_) => kind == "dmg",
            Self::AppImage(_) => kind == "appimage",
            Self::Portable(_) => matches!(kind, "zip" | "tgz"),
            Self::Managed => false,
        }
    }
}

/// A newer version of Datrix.
#[derive(Debug, Clone, PartialEq)]
pub struct Update {
    pub version: String,
    pub page: String,
    /// What to install and where; none: the user has to get it from `page`.
    pub package: Option<(AppPackage, Install)>,
}

/// The newest release in `packages` when it is newer than `current`. An older catalog served again offers nothing.
fn choose(packages: &[AppPackage], current: &str, how: impl FnOnce() -> Install) -> Option<Update> {
    let newest = packages.iter().max_by_key(|p| Version::parse(&p.version).ok())?;
    if Version::parse(&newest.version).ok()? <= Version::parse(current).ok()? {
        return None;
    }
    let how = how();
    let package = packages.iter().find(|p| p.version == newest.version && how.takes(&p.kind)).cloned();
    Some(Update { version: newest.version.clone(), page: newest.page.clone(), package: package.map(|p| (p, how)) })
}

/// Asks the catalog at `src` for a version newer than `current`.
pub fn check_update(src: &str, pubkey: &[u8; 32], current: &str) -> Result<Option<Update>, String> {
    Ok(choose(&load_catalog(src, pubkey)?.app, current, Install::detect))
}

/// Held shared by every running Datrix of this installation, for as long as it runs.
static RUNNING: OnceLock<File> = OnceLock::new();

/// Lets the other windows know about this one. Only Windows needs it: an installer cannot replace a program in use.
pub fn mark_running() {
    if !cfg!(windows) {
        return;
    }
    let Some(dir) = setup_dir() else { return };
    let _ = dir.parent().map(std::fs::create_dir_all);
    if let Ok(f) = hold(&dir.with_extension("lock")) {
        let _ = RUNNING.set(f);
    }
}

fn hold(lock: &Path) -> std::io::Result<File> {
    let f = std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(lock)?;
    f.lock_shared()?;
    Ok(f)
}

/// Runs `act` unless another process holds `running` too; `false`: it did not run.
fn when_alone(running: Option<&File>, act: impl FnOnce()) -> bool {
    let Some(f) = running else {
        act();
        return true;
    };
    // Windows does not turn a shared lock into an exclusive one.
    let _ = f.unlock();
    let alone = !matches!(f.try_lock(), Err(TryLockError::WouldBlock));
    if alone {
        act();
        let _ = f.unlock();
    }
    let _ = f.lock_shared();
    alone
}

/// Removes what an earlier update could not: on Windows a running program cannot be deleted, nor a running installer.
/// Another window may still be waiting to run its installer: then nothing is removed.
pub fn clean_up() {
    if !cfg!(windows) {
        return;
    }
    when_alone(RUNNING.get(), || {
        if let Ok(exe) = std::env::current_exe() {
            remove_old(&exe);
        }
        if let Some(d) = setup_dir() {
            let _ = std::fs::remove_dir_all(d);
        }
    });
}

/// What starts the new version once this one closes.
#[derive(Debug, Clone, PartialEq)]
pub struct Restart {
    program: PathBuf,
    args: Vec<String>,
    /// The installer runs some time after it was downloaded: it must still be the same file.
    sha256: Option<String>,
}

impl Restart {
    /// An installer closes every window of Datrix, and fails when one stays open to ask about unsaved work.
    pub fn can_start(&self) -> Result<(), String> {
        if self.sha256.is_some() && !when_alone(RUNNING.get(), || ()) {
            return Err("close the other Datrix windows first, then press Restart to update again".into());
        }
        Ok(())
    }

    /// The installer is still the one that was downloaded.
    pub fn verify(&self) -> Result<(), String> {
        let Some(want) = &self.sha256 else { return Ok(()) };
        let bytes = std::fs::read(&self.program).map_err(|e| format!("the downloaded installer is gone: {e}"))?;
        if sha(&bytes) != *want {
            return Err("the downloaded installer was changed; refusing to run it".into());
        }
        Ok(())
    }

    /// An installer waits until this process has ended.
    pub fn spawn(&self) -> Result<(), String> {
        self.verify()?;
        if self.sha256.is_some() {
            return run_setup(&self.program).map_err(|e| format!("cannot start the installer: {e}"));
        }
        Command::new(&self.program).args(&self.args).spawn().map(|_| ()).map_err(|e| format!("cannot start the new version: {e}"))
    }
}

/// Runs the installer, and opens Datrix again once it ends: also when the user declined the administrator prompt or
/// cancelled it, which leaves the old version. Datrix cannot wait itself, its own file is being replaced.
#[cfg(windows)]
fn run_setup(setup: &Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let mut cmd = Command::new(Path::new(&root).join(r"System32\cmd.exe"));
    // `set /p` waits for a line or for the end of its input, which is when this process ends and its file is free.
    // The paths go through variables, so that nothing in them is read as a command.
    cmd.raw_arg(r#"/D /S /C "set /p DATRIX_WAIT= & start "" /wait "%DATRIX_SETUP%" /SILENT /NORESTART & start "" "%DATRIX_EXE%"""#);
    cmd.env("DATRIX_SETUP", setup).env("DATRIX_EXE", std::env::current_exe()?);
    cmd.stdin(std::process::Stdio::piped());
    no_window(&mut cmd);
    std::mem::forget(cmd.spawn()?.stdin.take()); // closed by Windows with the process
    Ok(())
}

#[cfg(not(windows))]
fn run_setup(_: &Path) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// Downloads and verifies `pkg`, and puts it in place (the installer only runs on [`Restart::spawn`]). On any failure
/// the current version stays.
pub fn install_update(pkg: &AppPackage, how: &Install, p: &Progress) -> Result<Restart, String> {
    validate(pkg)?;
    if pkg.platform != platform() || !how.takes(&pkg.kind) {
        return Err("this package is for another kind of installation".into());
    }
    p.begin("Datrix", pkg.size);
    let bytes = fetch_with(&pkg.url, pkg.size as usize, p)?;
    let want = pkg.sha256.to_lowercase();
    if bytes.len() as u64 != pkg.size || sha(&bytes) != want {
        return Err("the downloaded update does not match the catalog hash; refusing to install".into());
    }
    let target = match how {
        Install::Setup => {
            let next = save_setup(&bytes, want)?;
            return if p.cancelled() { Err(CANCELLED.into()) } else { Ok(next) };
        }
        Install::Managed => return Err("this copy is updated by the system's package manager".into()),
        Install::Bundle(t) | Install::AppImage(t) | Install::Portable(t) => t,
    };
    let stage = stage_for(target)?;
    let put = || {
        let new = unpack(&bytes, how, &stage)?;
        if new.is_file() {
            // On disk before it replaces the old one: a power cut must not leave an empty program. And before it runs:
            // an AppImage can stay in use for a moment, and Linux does not open a running program for writing.
            std::fs::OpenOptions::new().write(true).open(&new).and_then(|f| f.sync_all()).map_err(|e| format!("cannot save the new version: {e}"))?;
        }
        let exe = if matches!(how, Install::Bundle(_)) { new.join("Contents/MacOS/Datrix") } else { new.clone() };
        // Long, because Windows Defender can hold a program it has not seen before for 20 seconds and more.
        if !runs_within(&exe, "--version", Duration::from_secs(120)) {
            return Err("the new version does not start on this computer; the current one is kept".to_string());
        }
        if p.cancelled() {
            return Err(CANCELLED.into());
        }
        if new.is_dir() { swap_in(&new, target) } else { swap_file(&new, target) }
    };
    let done = put();
    let _ = std::fs::remove_dir_all(&stage);
    done?;
    Ok(match how {
        Install::Bundle(app) => Restart { program: "/usr/bin/open".into(), args: vec!["-n".into(), app.to_string_lossy().into()], sha256: None },
        _ => Restart { program: target.clone(), args: vec![], sha256: None },
    })
}

/// An empty folder beside `target`: on the same disk, so that the new version is put in place by a rename.
fn stage_for(target: &Path) -> Result<PathBuf, String> {
    let dir = target.with_file_name(format!(".datrix-update-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).map_err(|e| format!("cannot write beside {}: {e}", target.display()))?;
    Ok(dir)
}

/// Unpacks the package into `stage` and returns the file (or `.app` folder) that replaces the installed one.
fn unpack(bytes: &[u8], how: &Install, stage: &Path) -> Result<PathBuf, String> {
    match how {
        Install::AppImage(_) => {
            let new = stage.join("Datrix.AppImage");
            std::fs::write(&new, bytes).map_err(|e| e.to_string())?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
            }
            Ok(new)
        }
        Install::Bundle(_) => from_dmg(bytes, stage),
        _ => {
            if cfg!(windows) { unzip(bytes, stage)? } else { untgz(bytes, stage)? }
            // One top folder, `datrix-<version>-<platform>`, with the executable in it.
            let name = if cfg!(windows) { "Datrix.exe" } else { "datrix" };
            let dirs = std::fs::read_dir(stage).map_err(|e| e.to_string())?.flatten();
            dirs.map(|e| e.path().join(name)).find(|p| p.is_file()).ok_or_else(|| format!("the archive has no {name}"))
        }
    }
}

/// Copies `Datrix.app` out of the disk image.
fn from_dmg(bytes: &[u8], stage: &Path) -> Result<PathBuf, String> {
    let (dmg, mount, new) = (stage.join("Datrix.dmg"), stage.join("mount"), stage.join("Datrix.app"));
    std::fs::write(&dmg, bytes).map_err(|e| e.to_string())?;
    let run = |c: &mut Command| match c.output() {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => Err(format!("cannot read the disk image: {}", String::from_utf8_lossy(&o.stderr).trim())),
        Err(e) => Err(format!("cannot read the disk image: {e}")),
    };
    run(Command::new("/usr/bin/hdiutil").args(["attach", "-nobrowse", "-readonly", "-noautoopen", "-mountpoint"]).arg(&mount).arg(&dmg))?;
    let copied = run(Command::new("/usr/bin/ditto").arg(mount.join("Datrix.app")).arg(&new));
    let _ = run(Command::new("/usr/bin/hdiutil").args(["detach", "-force"]).arg(&mount));
    copied.map(|()| new)
}

/// `<file>.old-<n>`, the first that is free: where Windows keeps a running executable until a later start. Another
/// window may still run from the one of an earlier update.
fn aside(file: &Path) -> PathBuf {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    (1..).map(|n| file.with_file_name(format!("{name}.old-{n}"))).find(|p| !p.exists()).expect("a free name")
}

/// Removes every [`aside`] of `file`.
fn remove_old(file: &Path) {
    let prefix = format!("{}.old-", file.file_name().unwrap_or_default().to_string_lossy());
    for e in file.parent().and_then(|d| std::fs::read_dir(d).ok()).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().strip_prefix(&prefix).is_some_and(|n| n.parse::<u32>().is_ok()) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Puts the file `new` at `dest`. On failure the old one is still there.
fn swap_file(new: &Path, dest: &Path) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("cannot put the new version in place, the old one is kept: {e}");
    if cfg!(windows) {
        // A running program can be renamed there, but not replaced.
        let old = aside(dest);
        std::fs::rename(dest, &old).map_err(failed)?;
        return std::fs::rename(new, dest).map_err(|e| {
            let _ = std::fs::rename(&old, dest);
            failed(e)
        });
    }
    std::fs::rename(new, dest).map_err(failed)
}

/// Where this installation keeps its installer; another copy of Datrix has its own.
fn setup_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(dirs::cache_dir()?.join("datrix").join(format!("update-{}", &sha(exe.as_os_str().as_encoded_bytes())[..16])))
}

fn save_setup(bytes: &[u8], sha256: String) -> Result<Restart, String> {
    let dir = setup_dir().ok_or("no folder for downloads")?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let program = dir.join("datrix-setup.exe");
    std::fs::write(&program, bytes).map_err(|e| e.to_string())?;
    Ok(Restart { program, args: vec![], sha256: Some(sha256) })
}

/// Opens a web page in the default browser, without waiting for it.
pub fn open_page(url: &str) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("refusing to open a page that is not https".into());
    }
    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
        c
    } else {
        Command::new(if cfg!(target_os = "macos") { "/usr/bin/open" } else { "xdg-open" })
    };
    no_window(&mut cmd);
    let mut child = cmd.arg(url).spawn().map_err(|_| format!("Could not open the browser. The page is {url}"))?;
    // Some systems keep this process for as long as the browser runs.
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkg(version: &str, kind: &str) -> AppPackage {
        AppPackage { version: version.into(), platform: platform(), kind: kind.into(), url: "x".into(), sha256: "0".repeat(64), size: 1, page: "https://example.invalid/r".into() }
    }

    struct Dir(PathBuf);
    impl Dir {
        fn new(name: &str) -> Self {
            let d = std::env::temp_dir().join(format!("datrix-update-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Self(d.canonicalize().unwrap())
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn only_a_newer_version_is_offered() {
        let all = [pkg("0.9.0", "appimage"), pkg("0.10.0", "appimage"), pkg("0.10.0", "tgz")];
        let how = || Install::AppImage("/x".into());
        assert_eq!(choose(&all, "0.9.0", how).unwrap().package.unwrap().0, all[1]); // not by text: "0.9.0" > "0.10.0"
        assert!(choose(&all, "0.10.0", how).is_none() && choose(&all, "1.0.0", how).is_none() && choose(&[], "0.1.0", how).is_none());
        assert!(choose(&all, "0.10.0-alpha", how).is_some());
        // Nothing this copy could install by itself: the page is still offered.
        assert!(choose(&all, "0.9.0", || Install::Managed).is_some_and(|u| u.package.is_none()));
        assert!(choose(&all, "0.9.0", || Install::Setup).is_some_and(|u| u.package.is_none()));
    }

    #[test]
    fn bad_packages_are_dropped() {
        assert!(validate(&pkg("1.0.0", "dmg")).is_ok());
        for p in [pkg("1.0", "dmg"), pkg("1.0.0", "msi"), AppPackage { page: "file:///etc".into(), ..pkg("1.0.0", "dmg") }, AppPackage { sha256: "0".into(), ..pkg("1.0.0", "dmg") }, AppPackage { size: 0, ..pkg("1.0.0", "dmg") }] {
            assert!(validate(&p).is_err(), "{p:?}");
        }
    }

    #[test]
    fn the_kind_of_installation_is_recognised() {
        let d = Dir::new("kind");
        let file = |p: &str| {
            let f = d.0.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(&f, "x").unwrap();
            f
        };
        let exe = file("portable/datrix");
        assert_eq!(Install::of(&exe, None), Install::Portable(exe.clone()));
        let image = file("Datrix.AppImage");
        assert_eq!(Install::of(&exe, Some(image.clone())), Install::AppImage(image));
        assert_eq!(Install::of(&file("Datrix.app/Contents/MacOS/Datrix"), None), Install::Bundle(d.0.join("Datrix.app")));
        file("setup/unins000.exe");
        assert_eq!(Install::of(&file("setup/Datrix.exe"), None), Install::Setup);
        assert_eq!(Install::of(&d.0.join("gone/datrix"), None), Install::Managed);
        if cfg!(target_os = "linux") {
            assert_eq!(Install::of(Path::new("/usr/bin/env"), None), Install::Managed);
            assert!(in_store(Path::new("/snap/datrix/x1/usr/bin/datrix")) && in_store(Path::new("/app/bin/datrix")));
            assert!(!in_store(Path::new("/usr/bin/datrix")) && !in_store(Path::new("/apps/datrix")));
        }
        assert!(!std::fs::read_dir(&d.0).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with(".datrix-update")));
    }

    /// Shell scripts stand in for the two versions.
    #[cfg(unix)]
    #[test]
    fn an_update_replaces_the_file_only_when_it_is_the_right_one_and_runs() {
        let d = Dir::new("swap");
        let (target, source) = (d.0.join("Datrix.AppImage"), d.0.join("new"));
        let how = Install::AppImage(target.clone());
        std::fs::write(&target, "old").unwrap();
        let offer = |body: &str| {
            std::fs::write(&source, body).unwrap();
            AppPackage { url: source.to_string_lossy().into(), sha256: sha(body.as_bytes()), size: body.len() as u64, ..pkg("9.9.9", "appimage") }
        };
        let kept = |r: Result<Restart, String>, why: &str| {
            let e = r.unwrap_err();
            assert!(e.contains(why), "{e}");
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "old");
        };
        let good = offer("#!/bin/sh\nexit 0\n");
        kept(install_update(&AppPackage { sha256: "0".repeat(64), ..good.clone() }, &how, &Progress::default()), "hash");
        kept(install_update(&good, &Install::Portable(target.clone()), &Progress::default()), "another kind");
        kept(install_update(&offer("#!/bin/sh\nexit 1\n"), &how, &Progress::default()), "does not start");

        let good = offer("#!/bin/sh\nexit 0\n");
        let next = install_update(&good, &how, &Progress::default()).unwrap();
        assert_eq!(next, Restart { program: target.clone(), args: vec![], sha256: None });
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "#!/bin/sh\nexit 0\n");
        assert_eq!(std::fs::read_dir(&d.0).unwrap().count(), 2, "the staging folder is gone");
    }

    /// An AppImage's mount helper runs from the file, and can outlive the test run for a moment.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_new_version_that_is_still_running_is_put_in_place() {
        let d = Dir::new("busy");
        let (target, source, src) = (d.0.join("Datrix.AppImage"), d.0.join("new"), d.0.join("new.rs"));
        std::fs::write(&target, "old").unwrap();
        std::fs::write(&src, r#"fn main() { if std::env::args().any(|a| a == "--version") { std::process::Command::new(std::env::current_exe().unwrap()).arg("stay").spawn().unwrap(); } else { std::thread::sleep(std::time::Duration::from_secs(2)); } }"#).unwrap();
        assert!(Command::new("rustc").arg("-o").args([&source, &src]).status().unwrap().success());
        let body = std::fs::read(&source).unwrap();
        let good = AppPackage { url: source.to_string_lossy().into(), sha256: sha(&body), size: body.len() as u64, ..pkg("9.9.9", "appimage") };
        install_update(&good, &Install::AppImage(target.clone()), &Progress::default()).unwrap();
        assert!(std::fs::read(&target).unwrap() == body);
    }

    /// Cancelled while the new version is tried out, after the download.
    #[cfg(unix)]
    #[test]
    fn a_late_cancel_keeps_the_current_version() {
        let d = Dir::new("cancel");
        let (target, source, trying) = (d.0.join("Datrix.AppImage"), d.0.join("new"), d.0.join("trying"));
        std::fs::write(&target, "old").unwrap();
        let body = format!("#!/bin/sh\ntouch '{}'\nsleep 1\n", trying.display());
        std::fs::write(&source, &body).unwrap();
        let good = AppPackage { url: source.to_string_lossy().into(), sha256: sha(body.as_bytes()), size: body.len() as u64, ..pkg("9.9.9", "appimage") };
        let p = Progress::new();
        let (p2, how) = (p.clone(), Install::AppImage(target.clone()));
        let run = std::thread::spawn(move || install_update(&good, &how, &p2));
        while !trying.exists() && !run.is_finished() {
            std::thread::sleep(Duration::from_millis(10));
        }
        p.cancel();
        assert!(run.join().unwrap().is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "old");
    }

    #[test]
    fn another_window_is_noticed() {
        let d = Dir::new("windows");
        let open = || hold(&d.0.join("running.lock")).unwrap();
        let (a, b) = (open(), open());
        let mut ran = 0;
        assert!(!when_alone(Some(&a), || ran += 1) && !when_alone(Some(&b), || ran += 1));
        drop(b);
        assert!(when_alone(Some(&a), || ran += 1) && when_alone(None, || ran += 1));
        assert_eq!(ran, 2);
        // Still held afterwards.
        assert!(!when_alone(Some(&open()), || ()));
    }

    #[test]
    fn every_old_executable_gets_its_own_name_and_is_removed() {
        let d = Dir::new("aside");
        let exe = d.0.join("Datrix.exe");
        for n in 1..=2 {
            assert_eq!(aside(&exe), d.0.join(format!("Datrix.exe.old-{n}")));
            std::fs::write(aside(&exe), "x").unwrap();
        }
        for keep in ["Datrix.exe", "Datrix.exe.old-mine", "Other.exe.old-1"] {
            std::fs::write(d.0.join(keep), "x").unwrap();
        }
        remove_old(&exe);
        assert_eq!(std::fs::read_dir(&d.0).unwrap().count(), 3);
    }

    #[test]
    fn a_changed_installer_is_not_run() {
        let d = Dir::new("setup");
        let program = d.0.join("setup.exe");
        std::fs::write(&program, "changed").unwrap();
        let r = Restart { program, args: vec![], sha256: Some(sha(b"original")) };
        assert!(r.spawn().unwrap_err().contains("changed"));
    }
}

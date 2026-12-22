//! The update button: what it offers, and that restarting asks about unsaved work like quitting does.

use super::dialogs::Saving;
use crate::app::Msg;
use crate::settings::SettingsMsg;
use crate::updates::UpdatesMsg as U;
use datrix_plugins::update::{AppPackage, Install, Update};

fn offer(package: Option<(AppPackage, Install)>) -> Msg {
    Msg::Updates(U::Checked(false, Ok(Some(Box::new(Update { version: "9.9.9".into(), page: "https://example.invalid/r".into(), package })))))
}

#[test]
fn what_the_check_found_is_shown() {
    let mut t = Saving::new("updates");
    t.send(Msg::Updates(U::Checked(false, Err("no network".into()))));
    assert!(t.app.updates.note.is_none() && t.app.update_button(false).is_none(), "a failed check at startup is quiet");
    t.send(Msg::Settings(SettingsMsg::Show));
    t.send(Msg::Updates(U::Checked(true, Err("no network".into()))));
    assert!(matches!(&t.app.updates.note, Some(Err(e)) if e.contains("no network")));
    t.send(Msg::Updates(U::Checked(true, Ok(None))));
    assert_eq!(t.app.updates.note, Some(Ok("Datrix is up to date".into())));
    t.send(offer(None));
    assert!(t.app.update_button(false).is_some() && t.app.update_button(true).is_some());

    t.send(Msg::Settings(SettingsMsg::CheckUpdates(false)));
    assert!(!Saving::store(&t.dir).ui_settings().updates);
}

/// Two windows with Settings open: a switch in one must not undo the other's.
#[test]
fn a_switch_keeps_what_another_window_turned_off() {
    let mut a = Saving::new("updates-two");
    let b = Saving::store(&a.dir);
    a.send(Msg::Settings(SettingsMsg::Show));
    b.save_ui_settings(&datrix_store::UiSettings { history: false, ..b.ui_settings() }).unwrap();
    a.send(Msg::Settings(SettingsMsg::CheckUpdates(false)));
    assert!(!b.ui_settings().history && !b.ui_settings().updates && !a.app.settings.history);
    a.send(Msg::Settings(SettingsMsg::CheckUpdates(true)));
    b.save_ui_settings(&datrix_store::UiSettings { updates: false, ..b.ui_settings() }).unwrap();
    a.send(Msg::Settings(SettingsMsg::KeepHistory(true)));
    assert!(b.ui_settings().history && !b.ui_settings().updates);
}

#[cfg(unix)]
#[test]
fn an_update_installs_and_restarts_after_asking() {
    use crate::window::WindowMsg;
    use datrix_plugins::update::install_update;
    use datrix_plugins::{Progress, platform};
    use sha2::{Digest, Sha256};
    let mut t = Saving::new("update-install");
    std::fs::create_dir_all(&t.dir).unwrap();
    let (target, source, ran) = (t.dir.join("Datrix.AppImage"), t.dir.join("new"), t.dir.join("ran"));
    // The new version: it notes when it is started for real.
    let body = format!("#!/bin/sh\n[ \"$1\" = --version ] || touch '{}'\n", ran.display());
    std::fs::write(&target, "old").unwrap();
    std::fs::write(&source, &body).unwrap();
    let pkg = AppPackage {
        version: "9.9.9".into(),
        platform: platform(),
        kind: "appimage".into(),
        url: source.to_string_lossy().into(),
        sha256: hex::encode(Sha256::digest(&body)),
        size: body.len() as u64,
        page: "https://example.invalid/r".into(),
    };
    let how = Install::AppImage(target.clone());

    let wrong = AppPackage { sha256: "0".repeat(64), ..pkg.clone() };
    assert!(install_update(&wrong, &how, &Progress::default()).is_err());
    t.send(offer(Some((wrong, how.clone()))));
    t.send(Msg::Updates(U::Install));
    assert!(t.app.updates.ready.is_none() && t.app.status.contains("hash"), "{}", t.app.status);

    t.send(offer(Some((pkg, how))));
    t.send(Msg::Updates(U::Install));
    assert!(t.app.updates.ready.is_some() && t.app.updates.progress.is_none(), "{}", t.app.status);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), body);

    // Unsaved SQL: it asks first, and closing the window later is not a restart.
    let id = t.app.active;
    let tab = t.app.tab(id).unwrap();
    (tab.editor, tab.typed) = (iced::widget::text_editor::Content::with_text("select 1"), true);
    t.send(Msg::Updates(U::Restart));
    assert!(t.app.confirm.is_some() && t.app.updates.restarting);
    t.send(Msg::Window(WindowMsg::Escape));
    t.send(Msg::Window(WindowMsg::Close));
    assert!(!t.app.updates.restarting && t.app.start_new_version() && !ran.exists());

    t.send(Msg::Window(WindowMsg::Escape));
    t.send(Msg::Updates(U::Restart));
    let driver = Progress::new();
    t.app.drivers.progress = Some(driver.clone());
    assert!(t.app.start_new_version() && driver.cancelled(), "a driver download does not hold the old version open");
    let start = std::time::Instant::now();
    while !ran.exists() {
        assert!(start.elapsed().as_secs() < 10, "the new version was not started");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

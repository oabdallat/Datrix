//! A newer Datrix: the check at startup, the download, and the restart into it.

use crate::app::{App, Msg};
use crate::drivers::trust::{PUBLISHER_KEY, catalog_source};
use crate::icons::{Ico, Tone};
use crate::sessions::blocking;
use crate::settings::SettingsMsg;
use crate::theme as th;
use crate::theme::txt as text;
use crate::widgets::{El, btn, notice, sbtn, small, switch, tip};
use datrix_plugins as plugins;
use datrix_plugins::update::{self, Restart, Update};
use iced::widget::{column, row};
use iced::{Center, Task};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub(crate) enum UpdatesMsg {
    /// `true`: the user asked, and is told the result whatever it is.
    Check(bool),
    Checked(bool, Result<Option<Box<Update>>, String>),
    Install,
    Installed(Result<Restart, String>),
    Cancel,
    /// Opens the release's web page.
    Page,
    Restart,
}

#[derive(Default)]
pub(crate) struct State {
    checking: bool,
    pub(crate) found: Option<Box<Update>>,
    /// Live download state while the update installs.
    pub(crate) progress: Option<Arc<plugins::Progress>>,
    /// The update is in place: what starts it.
    pub(crate) ready: Option<Restart>,
    /// Datrix is closing in order to start the new version.
    pub(crate) restarting: bool,
    pub(crate) note: Option<Result<String, String>>,
}

impl App {
    /// The check at startup, unless it is turned off or this build has no signed catalog to ask.
    pub(crate) fn check_at_start(&mut self) -> Task<Msg> {
        if self.settings.updates && !update::from_store() && catalog_source().is_some() { self.update(Msg::Updates(UpdatesMsg::Check(false))) } else { Task::none() }
    }

    pub(crate) fn update_updates(&mut self, msg: UpdatesMsg) -> Task<Msg> {
        let u = &mut self.updates;
        match msg {
            UpdatesMsg::Check(asked) => {
                if u.checking || u.progress.is_some() || u.ready.is_some() {
                    return Task::none();
                }
                (u.checking, u.note) = (true, None);
                let check = || {
                    update::clean_up();
                    let src = catalog_source().ok_or("This build has no release catalog to check.")?;
                    update::check_update(&src, &plugins::parse_pubkey(PUBLISHER_KEY)?, env!("CARGO_PKG_VERSION")).map(|u| u.map(Box::new))
                };
                return Task::perform(blocking(check), move |r| Msg::Updates(UpdatesMsg::Checked(asked, r)));
            }
            UpdatesMsg::Checked(asked, r) => {
                u.checking = false;
                match r {
                    Ok(found) => {
                        u.note = (asked && found.is_none()).then(|| Ok("Datrix is up to date".into()));
                        u.found = found;
                    }
                    Err(e) if asked => u.note = Some(Err(format!("Could not check for updates: {e}"))),
                    Err(e) => tracing::info!("update check: {e}"), // offline at startup is nobody's problem
                }
            }
            UpdatesMsg::Install => {
                if u.progress.is_some() || u.ready.is_some() {
                    return Task::none();
                }
                let Some((pkg, how)) = u.found.as_ref().and_then(|f| f.package.clone()) else { return Task::none() };
                let prog = plugins::Progress::new();
                (u.progress, u.note) = (Some(prog.clone()), None);
                return Task::perform(blocking(move || update::install_update(&pkg, &how, &prog)), |r| Msg::Updates(UpdatesMsg::Installed(r)));
            }
            UpdatesMsg::Installed(r) => {
                let cancelled = u.progress.take().is_some_and(|p| p.cancelled());
                match r {
                    Ok(next) => u.ready = Some(next),
                    Err(_) if cancelled => {}
                    Err(e) => self.update_failed(e),
                }
            }
            UpdatesMsg::Cancel => {
                if let Some(p) = &u.progress {
                    p.cancel();
                }
            }
            UpdatesMsg::Page => {
                if let Some(Err(e)) = u.found.as_ref().map(|f| update::open_page(&f.page)) {
                    self.update_failed(e);
                }
            }
            UpdatesMsg::Restart => {
                u.restarting = u.ready.is_some();
                return if self.restart_blocked() { Task::none() } else { self.ask_quit() };
            }
        }
        Task::none()
    }

    /// In the status bar for who pressed the toolbar's button, and in Settings.
    fn update_failed(&mut self, e: String) {
        self.status = format!("Update: {e}");
        self.updates.note = Some(Err(e));
    }

    /// Closing in order to restart, which cannot work now: says why, and does not restart.
    pub(crate) fn restart_blocked(&mut self) -> bool {
        let Some(next) = self.updates.ready.as_ref().filter(|_| self.updates.restarting) else { return false };
        let bad = next.verify();
        let Err(e) = bad.clone().and_then(|()| next.can_start()) else { return false };
        if bad.is_err() {
            self.updates.ready = None; // to be downloaded again
        }
        self.updates.restarting = false;
        self.update_failed(e);
        true
    }

    /// Starts the new version as the last thing before this one closes; `false`: that failed, stay open.
    pub(crate) fn start_new_version(&mut self) -> bool {
        if !std::mem::take(&mut self.updates.restarting) {
            return true;
        }
        if let Some(Err(e)) = self.updates.ready.take().map(|r| r.spawn()) {
            self.update_failed(e);
            return false;
        }
        // The process ends only when its downloads do.
        if let Some(p) = &self.drivers.progress {
            p.cancel();
        }
        true
    }

    /// The toolbar's update button; nothing while there is no update.
    pub(crate) fn update_button(&self, narrow: bool) -> Option<El<'_>> {
        let u = &self.updates;
        let button = |ico, label: String, m, hint| {
            let label = if narrow { String::new() } else { label };
            Some(tip(sbtn(ico, Tone::OnAccent, label, Some(Msg::Updates(m)), th::primary), hint))
        };
        if u.ready.is_some() {
            return button(Ico::Refresh, "Restart to update".into(), UpdatesMsg::Restart, "Close Datrix and open the new version");
        }
        if u.progress.is_some() {
            return Some(row![text(self.update_progress()).size(12).style(th::t_dim), small(Ico::Close, "Cancel the update", Msg::Updates(UpdatesMsg::Cancel), false)].spacing(4).align_y(Center).into());
        }
        let found = u.found.as_ref()?;
        match found.package {
            Some(_) => button(Ico::Download, format!("Update to {}", found.version), UpdatesMsg::Install, "Download and install the new version of Datrix"),
            None => button(Ico::Download, format!("Get {}", found.version), UpdatesMsg::Page, "A new version of Datrix is out: open its download page"),
        }
    }

    fn update_progress(&self) -> String {
        let (done, total) = self.updates.progress.as_ref().map_or((0, 0), |p| p.bytes());
        if total > 0 && done < total { format!("Downloading {}%", done * 100 / total) } else { "Installing...".into() }
    }

    /// The "Updates" field of Settings > About.
    pub(crate) fn update_settings_view(&self) -> El<'_> {
        if update::from_store() {
            return text("Installed by your app store, which also updates it.").size(12.5).into();
        }
        let u = &self.updates;
        let mut action = row![].spacing(8).align_y(Center);
        if let Some(b) = self.update_button(false) {
            action = action.push(b);
        }
        if u.found.is_some() {
            action = action.push(btn("What's new", Some(Msg::Updates(UpdatesMsg::Page)), th::subtle));
        } else {
            action = action.push(btn(if u.checking { "Checking..." } else { "Check now" }, (!u.checking).then_some(Msg::Updates(UpdatesMsg::Check(true))), th::subtle));
        }
        let auto = row![switch(self.settings.updates, Msg::Settings(SettingsMsg::CheckUpdates(!self.settings.updates))), text("Check when Datrix starts").size(12.5)].spacing(8).align_y(Center);
        let mut col = column![auto, text("Reads the release list on GitHub and sends nothing about you. Nothing is installed until you press Update.").size(11.5).style(th::t_faint), action].spacing(8);
        if let Some(n) = &u.note {
            col = col.push(match n {
                Ok(m) => notice(m.as_str(), true),
                Err(m) => notice(m.as_str(), false),
            });
        }
        col.into()
    }
}

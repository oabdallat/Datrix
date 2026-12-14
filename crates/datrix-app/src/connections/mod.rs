//! Saved connections and the dialog that creates and edits them.

mod form;
mod form_view;
pub(crate) mod providers;
mod save;
mod wizard;
mod wizard_view;

use crate::app::{App, Msg};
use crate::sessions::SessionsMsg;
use datrix_core::ConnectionConfig;
use iced::Task;
use std::collections::BTreeMap;
use std::time::Instant;

#[derive(Debug, Clone)]
pub(crate) enum ConnectionsMsg {
    FormTab(FormTab),
    DriverSearch(String),
    DriverKind(DriverKind),
    SelectDriver(String),
    ContinueDriver,
    FormSaveConnect,
    NewConn,
    NewConnIn(String),
    FormFolder(FolderOpt),
    EditConn(String),
    DeleteConn(String),
    FormName(String),
    PickDriver(String),
    /// Switch the open form to another way of reaching the same database (native, JDBC, ODBC).
    SetVariant(String),
    /// Driver step done: on to the connection fields.
    ConfirmDriver,
    FormBack,
    FormSsh(bool),
    FormToggle(String, bool),
    FormField(String, String),
    FormSave,
    FormClearPw,
    FormTest,
    TestDone(Result<(), String>),
    FormCancel,
    Browse(String),
    BrowseCancelled,
}

const CONN_NAME: &str = "conn-name";

pub(crate) struct Form {
    pub(crate) original: Option<String>,
    pub(crate) name: String,
    pub(crate) driver: String,
    pub(crate) values: BTreeMap<String, String>,
    pub(crate) note: Option<Result<String, String>>,
    pub(crate) busy: bool,
    pub(crate) folder: String,
    pub(crate) step: Step,
    /// The chosen driver is not installed: show the install prompt instead of failing.
    pub(crate) need_install: bool,
    /// What to do as soon as that install finishes.
    pub(crate) after: Option<After>,
    /// Connect through an SSH tunnel; off means the ssh_* values are ignored and dropped on save.
    pub(crate) ssh_on: bool,
    pub(crate) ui: FormUi,
    /// Why the saved password could not be read on Edit (blank password then means "keep").
    pub(crate) pw_note: Option<String>,
    /// The user asked to delete the stored password on Save.
    pub(crate) clear_pw: bool,
}

/// View-only state of the new-connection dialog.
#[derive(Default)]
pub(crate) struct FormUi {
    pub(crate) tab: FormTab,
    /// Step 1: the highlighted driver tile.
    pub(crate) sel: Option<String>,
    pub(crate) search: String,
    pub(crate) kind: DriverKind,
    /// Last tile click, to recognise a double click.
    pub(crate) last: Option<(String, Instant)>,
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub(crate) enum FormTab {
    #[default]
    General,
    Ssh,
    Tls,
    Advanced,
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub(crate) enum DriverKind {
    #[default]
    All,
    Relational,
    Analytics,
    Generic,
}

/// New-connection wizard: first pick the database, then fill in its fields.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    Pick,
    /// Native, JDBC or ODBC for the chosen database (skipped when there is only one way).
    Driver,
    Fields,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum After {
    Connect,
    Test,
    Save,
}

/// Pick-list entry for a folder path ("" = top level).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FolderOpt(pub(crate) String);

impl std::fmt::Display for FolderOpt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_empty() { "(top level)" } else { &self.0 })
    }
}

impl App {
    pub(crate) fn update_connections(&mut self, msg: ConnectionsMsg) -> Task<Msg> {
        match msg {
            ConnectionsMsg::FormTab(t) => {
                if let Some(f) = &mut self.form {
                    f.ui.tab = t;
                }
                Task::none()
            }
            ConnectionsMsg::DriverSearch(s) => {
                if let Some(f) = &mut self.form {
                    f.ui.search = s;
                }
                Task::none()
            }
            ConnectionsMsg::DriverKind(k) => {
                if let Some(f) = &mut self.form {
                    f.ui.kind = k;
                }
                Task::none()
            }
            ConnectionsMsg::SelectDriver(id) => self.select_driver(id),
            // The picked tile if the search still shows it, else the first match.
            ConnectionsMsg::ContinueDriver => match self.form.as_ref().and_then(|f| {
                let shown = self.pick_shown(f);
                f.ui.sel.clone().filter(|s| shown.iter().any(|o| &o.0 == s)).or_else(|| shown.into_iter().next().map(|o| o.0))
            }) {
                Some(id) => self.update(Msg::Connections(ConnectionsMsg::PickDriver(id))),
                None => Task::none(),
            },
            ConnectionsMsg::FormSaveConnect => {
                let name = self.form_config().map(|c| c.name).unwrap_or_default();
                let t = self.update(Msg::Connections(ConnectionsMsg::FormSave));
                if self.form.is_none() && !name.is_empty() { Task::batch([t, self.update(Msg::Sessions(SessionsMsg::Connect(name)))]) } else { t }
            }
            ConnectionsMsg::NewConn => self.new_connection(),
            ConnectionsMsg::NewConnIn(folder) => {
                let t = self.update(Msg::Connections(ConnectionsMsg::NewConn));
                if let Some(f) = &mut self.form {
                    f.folder = folder;
                }
                t
            }
            ConnectionsMsg::FormFolder(o) => {
                if let Some(f) = &mut self.form {
                    f.folder = o.0;
                }
                Task::none()
            }
            ConnectionsMsg::EditConn(name) => self.edit_connection(name),
            ConnectionsMsg::DeleteConn(name) => self.delete_connection(name),
            ConnectionsMsg::FormName(n) => {
                if let Some(f) = &mut self.form {
                    f.name = n;
                }
                Task::none()
            }
            ConnectionsMsg::PickDriver(id) => self.pick_driver(id),
            ConnectionsMsg::SetVariant(pick) => self.set_variant(pick),
            ConnectionsMsg::ConfirmDriver => {
                if let Some(f) = &mut self.form {
                    f.step = Step::Fields;
                }
                iced::widget::operation::focus(CONN_NAME)
            }
            ConnectionsMsg::FormBack => self.form_back(),
            ConnectionsMsg::FormSsh(on) => {
                if let Some(f) = &mut self.form {
                    f.ssh_on = on;
                }
                Task::none()
            }
            ConnectionsMsg::FormToggle(k, on) => {
                if let Some(f) = &mut self.form {
                    f.values.insert(k, if on { "on" } else { "off" }.to_string());
                }
                Task::none()
            }
            ConnectionsMsg::FormField(k, v) => self.form_field(k, v),
            ConnectionsMsg::FormTest => self.test_connection(),
            ConnectionsMsg::TestDone(r) => {
                if let Some(f) = &mut self.form {
                    f.busy = false;
                    f.note = Some(r.map(|_| "Connection successful".to_string()));
                }
                Task::none()
            }
            ConnectionsMsg::FormSave => self.save_connection(),
            ConnectionsMsg::FormClearPw => self.clear_password(),
            ConnectionsMsg::FormCancel => {
                self.form = None;
                Task::none()
            }
            ConnectionsMsg::Browse(key) => Task::perform(
                async { rfd::AsyncFileDialog::new().pick_file().await.map(|f| f.path().to_string_lossy().to_string()) },
                move |p| p.map_or(Msg::Connections(ConnectionsMsg::BrowseCancelled), |p| Msg::Connections(ConnectionsMsg::FormField(key.clone(), p))),
            ),
            ConnectionsMsg::BrowseCancelled => Task::none(),
        }
    }

    fn form_config(&self) -> Option<ConnectionConfig> {
        let f = self.form.as_ref()?;
        let mut options = f.values.clone();
        if !f.ssh_on {
            options.retain(|k, _| !k.starts_with("ssh_"));
        }
        Some(ConnectionConfig { name: f.name.trim().to_string(), driver: f.driver.clone(), options })
    }
}

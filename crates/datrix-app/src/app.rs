//! The application: its state, its messages and the two halves of the Elm loop.
//!
//! Each feature module owns its part of the state, its message enum, the handler for it and its view. This file only
//! routes: [`App::update`] hands a message to its feature, [`App::view`] stacks the layers the features draw.

use crate::backup::BackupMsg;
use crate::connections::{ConnectionsMsg, Form};
use crate::drivers::DriversMsg;
use crate::drivers::install::build_registry;
use crate::editor::EditorMsg;
use crate::er::{ErMsg, ErState};
use crate::history::HistoryMsg;
use crate::menu::{Confirm, Menu, MenuMsg};
use crate::objects::ObjectsMsg;
use crate::platform::{DRAGGING, set_dragging, store_cursor};
use crate::results::edits::EditsMsg;
use crate::results::transfer::TransferMsg;
use crate::results::{ResultsMsg, grid};
use crate::sessions::{Asked, Session, SessionsMsg};
use crate::settings::{SettingsMsg, ThemeMode, ui_scale};
use crate::sidebar::SidebarMsg;
use crate::tabs::TabsMsg;
use crate::tabs::model::Tab;
use crate::tabs::strip::RevealTab;
use crate::updates::UpdatesMsg;
use crate::widgets::{El, READ_ONLY};
use crate::window::WindowMsg;
use crate::{backup, drivers, editor, history, results, settings, sidebar, theme, updates, window};
use datrix_application::queries::data_tools::CopyFmt;
use datrix_core::{ConnectionConfig, Registry};
use datrix_plugins as plugins;
use datrix_store::{Layout, Store};
use iced::keyboard::key::Named;
use iced::widget::{canvas, column, row, scrollable};
use iced::{Fill, Point, Size, Subscription, Task, keyboard};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

pub(crate) struct App {
    pub(crate) window: window::State,
    pub(crate) settings: settings::State,
    pub(crate) drivers: drivers::State,
    pub(crate) sidebar: sidebar::State,
    pub(crate) editor: editor::State,
    pub(crate) results: results::State,
    pub(crate) history: history::State,
    pub(crate) updates: updates::State,
    pub(crate) backup: backup::State,
    pub(crate) menu: Option<Menu>,
    pub(crate) confirm: Option<Confirm>,
    /// The connection dialog, while it is open.
    pub(crate) form: Option<Form>,
    /// The ER diagram page, while it is open.
    pub(crate) er: Option<ErState>,
    pub(crate) registry: Arc<Registry>,
    pub(crate) store: Option<Store>,
    pub(crate) saved: Vec<ConnectionConfig>,
    /// What an ODBC connection turned out to be (`postgresql`, `sqlserver`...), remembered across runs so its
    /// logo shows before it is connected. A DSN name says nothing about the database behind it.
    pub(crate) products: BTreeMap<String, String>,
    pub(crate) sessions: Vec<Session>,
    /// Connections being opened (saved name, or `name / database`), shown with a spinner in the tree.
    pub(crate) connecting: BTreeSet<String>,
    /// The tab that asked for each in-flight connection; it is the one bound when the connect lands.
    pub(crate) connect_tab: BTreeMap<String, u64>,
    pub(crate) tabs: Vec<Tab>,
    pub(crate) active: u64,
    pub(crate) next_id: u64,
    /// A connection picked while the active tab showed another one's table: the next new tab uses it.
    pub(crate) wanted: Option<String>,
    /// Every tab was closed: show the empty state (a hidden placeholder tab keeps the rest simple).
    pub(crate) home: bool,
    /// What the user asked of a tab whose connection was closed, done once that is open: (tab, action) by connection.
    pub(crate) resume: BTreeMap<String, Asked>,
    /// Connections lost in manual commit mode: they are in it again once open.
    pub(crate) lost_manual: BTreeSet<String>,
    pub(crate) status: String,
}

/// Everything that can happen, by the feature that handles it.
#[derive(Debug, Clone)]
pub(crate) enum Msg {
    Noop,
    CopyText(String),
    Window(WindowMsg),
    Menu(MenuMsg),
    Settings(SettingsMsg),
    Drivers(DriversMsg),
    Connections(ConnectionsMsg),
    Sidebar(SidebarMsg),
    Objects(ObjectsMsg),
    Sessions(SessionsMsg),
    Tabs(TabsMsg),
    Editor(EditorMsg),
    Results(ResultsMsg),
    Edits(EditsMsg),
    Transfer(TransferMsg),
    Er(ErMsg),
    History(HistoryMsg),
    Updates(UpdatesMsg),
    Backup(BackupMsg),
}

impl App {
    pub(crate) fn new() -> Self {
        Self::with_store(Store::open_default())
    }

    /// The app as the window opens, with what it looks up then: the system's theme and a newer version.
    pub(crate) fn start() -> (Self, Task<Msg>) {
        let mut app = Self::new();
        let check = app.check_at_start();
        (app, Task::batch([iced::system::theme().map(|v| Msg::Settings(SettingsMsg::SystemTheme(v))), check]))
    }

    pub(crate) fn with_store(store: Result<Store, datrix_store::StoreError>) -> Self {
        let (store, saved, mut status) = match store {
            Ok(s) => match s.migrate_embedded().and_then(|_| s.list()) {
                Ok(l) => (Some(s), l, "Ready".to_string()),
                Err(e) => (Some(s), vec![], format!("Could not read saved connections: {e}")),
            },
            Err(e) => (None, vec![], format!("Saved connections unavailable: {e}")),
        };
        let layout = match store.as_ref().map(|s| s.layout()) {
            Some(Ok(l)) => l,
            Some(Err(e)) => {
                status = format!("Could not read connection folders: {e}");
                Layout::default()
            }
            None => Layout::default(),
        };
        let ui = store.as_ref().map(|s| s.ui_settings()).unwrap_or_default();
        theme::set_fonts(ui.dark);
        let (reg, warnings) = build_registry();
        let status = warnings.first().cloned().unwrap_or(status);
        let mut app = Self {
            window: window::State { size: Size::new(1180.0, 720.0), cursor: Point::ORIGIN, mods: keyboard::Modifiers::default(), fitted: false, placement: ui.window },
            settings: settings::State { open: false, dark: ui.dark, mode: ThemeMode::from_key(&ui.mode), accent: theme::Accent::from_key(&ui.look), scale: ui_scale(ui.scale), history: ui.history, updates: ui.updates },
            drivers: drivers::State {
                jdbc: plugins::jdbc::jdbc_dir().map(|d| plugins::jdbc::installed_jdbc(&d)).unwrap_or_default(),
                system_java: plugins::java::system_java().is_some(),
                java: plugins::java::java_dir().and_then(|d| plugins::java::installed_java(&d)).map(|(d, _)| d),
                ..Default::default()
            },
            sidebar: sidebar::State::new(layout, ui.sidebar),
            editor: editor::State::default(),
            results: results::State::default(),
            history: history::State::default(),
            updates: updates::State::default(),
            backup: backup::State::default(),
            menu: None,
            confirm: None,
            form: None,
            er: None,
            registry: Arc::new(reg),
            products: store.as_ref().map(|s| s.products()).unwrap_or_default(),
            store,
            saved,
            sessions: vec![],
            connecting: BTreeSet::new(),
            connect_tab: BTreeMap::new(),
            tabs: vec![],
            active: 0,
            next_id: 1,
            wanted: None,
            home: false,
            resume: BTreeMap::new(),
            lost_manual: BTreeSet::new(),
            status,
        };
        // Start on the empty state: a query needs a connection, which the user picks first.
        app.add_tab("Query 1".into(), "", None);
        app.home = true;
        app
    }

    pub(crate) fn update(&mut self, msg: Msg) -> Task<Msg> {
        let (before, shown, status) = (self.active, self.grid_shown(), self.status.clone());
        let strip_before = self.strip_key();
        let streamed = if let Msg::Editor(EditorMsg::Stream(id, ..)) = &msg { Some(*id) } else { None };
        let work = Self::background_work(&msg);
        let mut t = self.update_inner(msg);
        if let Some(quiet) = work {
            t = Task::batch([t, self.drop_lost(quiet)]);
        }
        if let Some(id) = streamed {
            // The end may have been reached while rows were loading; iced sends no second scroll event for that.
            let due = self.active == id && self.tab(id).is_some_and(|t| t.near_end() && !t.hold);
            let more = if due { self.load_more(id) } else { Task::none() };
            t = Task::batch([t, more, self.load_fks(id)]);
        }
        if self.active != before && self.status == status {
            self.status = self.active_tab().state(); // it was about the other tab
        }
        if self.active != before || (self.grid_shown() && !shown) {
            // Every tab's grid is the same widget to iced: without this a tab takes over the last one's scroll
            // offset, and a table tab would load rows until it got there. And a grid that was not drawn for a while
            // (a page or the messages in its place) starts at the top.
            let y = self.active_tab().scroll_y;
            t = Task::batch([t, iced::widget::operation::scroll_to(grid::BODY_ID, scrollable::AbsoluteOffset { x: None, y: Some(y) })]);
        }
        if self.strip_key() != strip_before {
            t = Task::batch([t, iced_runtime::task::effect(iced_runtime::Action::widget(RevealTab::default()))]);
        }
        set_dragging(self.editor.split.is_some() || self.sidebar.resize.is_some() || self.results.col_drag.is_some() || self.sidebar.drag.is_some());
        t
    }

    fn update_inner(&mut self, msg: Msg) -> Task<Msg> {
        if matches!(msg, Msg::Edits(EditsMsg::EditKey | EditsMsg::StartEdit | EditsMsg::Apply(true) | EditsMsg::NullSel | EditsMsg::Paste)) && self.active_tab().refreshing() {
            self.status = "Refreshing the rows; edit them in a moment".into();
            return Task::none();
        }
        if self.locked(&msg) {
            // A key pressed elsewhere was not meant for the rows.
            let key = matches!(msg, Msg::Edits(EditsMsg::EditKey | EditsMsg::NullSel | EditsMsg::Paste));
            if !key || (self.grid_ready() && self.active_tab().table.is_some()) {
                self.status = format!("{READ_ONLY}: nothing was changed");
            }
            return Task::none();
        }
        // Keyboard shortcuts do not reach the tabs behind a dialog.
        if matches!(msg, Msg::Tabs(TabsMsg::CloseActive | TabsMsg::NewTab)) && self.dialog_open() {
            return Task::none();
        }
        if let Some(name) = self.closed_connection_of(&msg) {
            return self.ask_connect(name, msg);
        }
        self.leave_pages(&msg);
        match msg {
            Msg::Noop => Task::none(),
            Msg::CopyText(s) => iced::clipboard::write(s),
            Msg::Window(m) => self.update_window(m),
            Msg::Menu(m) => self.update_menu(m),
            Msg::Settings(m) => self.update_settings(m),
            Msg::Drivers(m) => self.update_drivers(m),
            Msg::Connections(m) => self.update_connections(m),
            Msg::Sidebar(m) => self.update_sidebar(m),
            Msg::Objects(m) => self.update_objects(m),
            Msg::Sessions(m) => self.update_sessions(m),
            Msg::Tabs(m) => self.update_tabs(m),
            Msg::Editor(m) => self.update_editor(m),
            Msg::Results(m) => self.update_results(m),
            Msg::Edits(m) => self.update_edits(m),
            Msg::Transfer(m) => self.update_transfer(m),
            Msg::Er(m) => self.update_er(m),
            Msg::History(m) => self.update_history(m),
            Msg::Updates(m) => self.update_updates(m),
            Msg::Backup(m) => self.update_backup(m),
        }
    }

    /// Closes the pages drawn over the tabs when `msg` shows something else.
    fn leave_pages(&mut self, msg: &Msg) {
        if matches!(
            msg,
            Msg::Connections(ConnectionsMsg::NewConn | ConnectionsMsg::EditConn(_))
                | Msg::Sessions(SessionsMsg::Connect(_))
                | Msg::Results(ResultsMsg::OpenTable(..))
                | Msg::Tabs(TabsMsg::SelectTab(_) | TabsMsg::NewTab)
        ) {
            self.er = None;
            self.settings.open = false;
        }
        // The Drivers page opens on top of a diagram, which is there again when it closes.
        if matches!(msg, Msg::Drivers(DriversMsg::Show)) {
            self.settings.open = false;
        }
        if matches!(msg, Msg::Tabs(TabsMsg::SelectTab(_) | TabsMsg::NewTab) | Msg::Results(ResultsMsg::OpenTable(..)) | Msg::Sessions(SessionsMsg::Connect(_))) {
            self.drivers.open = false;
        }
    }

    pub(crate) fn view(&self) -> El<'_> {
        let page: El = if self.drivers.open {
            self.plugins_view()
        } else if let Some(e) = &self.er {
            self.er_view(e)
        } else {
            self.workspace()
        };
        let main = column![self.tab_strip(), page].width(Fill).height(Fill);
        let base: El = column![self.toolbar(), row![self.sidebar(), main].height(Fill), self.statusbar()].into();
        let mut layers = vec![base, canvas(theme::Probe).width(1).height(1).into()];
        if self.er.is_none() && !self.drivers.open && let Some(h) = self.hints_layer() {
            layers.push(h);
        }
        if let Some(d) = self.sidebar.drag.as_ref().filter(|d| d.live) {
            layers.push(self.ghost_layer(d));
        }
        if let Some(f) = &self.form {
            layers.push(self.form_view(f));
        }
        if let Some(d) = &self.backup.dialog {
            layers.push(self.restore_view(d));
        }
        if let Some(a) = &self.backup.ask {
            layers.push(self.ask_view(a));
        }
        if self.er.is_none() && !self.drivers.open && !self.home && self.form.is_none() {
            let t = self.active_tab();
            if let (Some(table), Some(vals)) = (&t.table, &t.inserting) {
                layers.push(self.insert_dialog(table, vals));
            }
        }
        if self.settings.open {
            layers.push(self.settings_view());
        }
        if let Some(m) = &self.menu {
            layers.push(self.menu_layer(m));
        }
        if let Some(c) = &self.confirm {
            layers.push(self.confirm_layer(c));
        }
        // Always a stack: swapping the root widget type when a menu opens would rebuild the tree and reset the sidebar scroll.
        iced::widget::Stack::with_children(layers).into()
    }

    pub(crate) fn subscription(&self) -> Subscription<Msg> {
        use iced::{event, mouse, window, Event};
        // A download's progress bar is read from a shared counter: any message draws it again.
        let every = |ms| iced::time::every(Duration::from_millis(ms)).map(|_| Msg::Noop);
        let tick = if self.drivers.progress.is_some() || self.updates.progress.is_some() {
            every(150)
        } else if self.backup.job.is_some() {
            every(1000) // hours, perhaps, in which the user works on
        } else {
            Subscription::none()
        };
        let events = event::listen_with(|e, status, _| match e {
            // Every move is recorded, but only a drag turns it into a message: each message rebuilds the whole
            // view (grid, tree, toolbar), which must not happen whenever the mouse merely passes over the window.
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                store_cursor(position);
                DRAGGING.load(Ordering::Relaxed).then_some(Msg::Window(WindowMsg::Cursor(position)))
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => Some(Msg::Window(WindowMsg::GlobalUp)),
            // No row or cell took the right click: it only closes an open menu.
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) if status == event::Status::Ignored => Some(Msg::Menu(MenuMsg::Pick(Box::new(Msg::Noop)))),
            Event::Window(window::Event::Resized(s)) | Event::Window(window::Event::Opened { size: s, .. }) => Some(Msg::Window(WindowMsg::Resized(s))),
            Event::Window(window::Event::Moved(_)) => Some(Msg::Window(WindowMsg::Moved)),
            Event::Keyboard(keyboard::Event::KeyPressed { key: keyboard::Key::Named(Named::Escape), .. }) => Some(Msg::Window(WindowMsg::Escape)),
            Event::Keyboard(keyboard::Event::KeyPressed { key: keyboard::Key::Named(Named::F2), .. }) => Some(Msg::Edits(EditsMsg::EditKey)),
            Event::Keyboard(keyboard::Event::KeyPressed { key: keyboard::Key::Character(c), modifiers, .. }) if modifiers.command() && c.as_str() == "w" => Some(Msg::Tabs(TabsMsg::CloseActive)),
            Event::Keyboard(keyboard::Event::KeyPressed { key: keyboard::Key::Character(c), modifiers, .. }) if modifiers.command() && c.as_str() == "t" => Some(Msg::Tabs(TabsMsg::NewTab)),
            Event::Keyboard(keyboard::Event::ModifiersChanged(m)) => Some(Msg::Window(WindowMsg::Mods(m))),
            Event::Keyboard(keyboard::Event::KeyPressed { key: keyboard::Key::Named(Named::F7), .. }) => Some(Msg::Results(ResultsMsg::TogglePanel)),
            // The grid keys only act when no text box took the key.
            Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) if status == event::Status::Ignored => match key {
                keyboard::Key::Named(n) => {
                    let ext = modifiers.shift();
                    match n {
                        Named::ArrowUp => Some(Msg::Results(ResultsMsg::MoveSel(-1, 0, ext))),
                        Named::ArrowDown => Some(Msg::Results(ResultsMsg::MoveSel(1, 0, ext))),
                        Named::ArrowLeft => Some(Msg::Results(ResultsMsg::MoveSel(0, -1, ext))),
                        Named::ArrowRight => Some(Msg::Results(ResultsMsg::MoveSel(0, 1, ext))),
                        Named::PageUp => Some(Msg::Results(ResultsMsg::MoveSel(-20, 0, ext))),
                        Named::PageDown => Some(Msg::Results(ResultsMsg::MoveSel(20, 0, ext))),
                        Named::Home if modifiers.command() => Some(Msg::Results(ResultsMsg::MoveSel(-1_000_000, -1_000_000, ext))),
                        Named::End if modifiers.command() => Some(Msg::Results(ResultsMsg::MoveSel(1_000_000, 1_000_000, ext))),
                        Named::Home => Some(Msg::Results(ResultsMsg::MoveSel(0, -1_000_000, ext))),
                        Named::End => Some(Msg::Results(ResultsMsg::MoveSel(0, 1_000_000, ext))),
                        Named::Delete => Some(Msg::Edits(EditsMsg::NullSel)), // stages NULL (Save writes it, Cancel drops it); deleting rows is the toolbar button or the cell menu
                        Named::Enter => Some(Msg::Window(WindowMsg::EnterKey)),
                        Named::Tab => Some(Msg::Window(WindowMsg::FocusNext(modifiers.shift()))),
                        Named::F2 => Some(Msg::Edits(EditsMsg::EditKey)),
                        _ => None,
                    }
                }
                keyboard::Key::Character(c) if modifiers.command() && c.as_str() == "c" => Some(Msg::Results(ResultsMsg::CopySel(CopyFmt::Tsv, modifiers.shift()))),
                keyboard::Key::Character(c) if modifiers.command() && c.as_str() == "a" => Some(Msg::Results(ResultsMsg::SelectAll)),
                keyboard::Key::Character(c) if modifiers.command() && c.as_str() == "v" => Some(Msg::Edits(EditsMsg::Paste)),
                _ => None,
            },
            _ => None,
        });
        Subscription::batch([events, tick, iced::system::theme_changes().map(|v| Msg::Settings(SettingsMsg::SystemTheme(v))), iced::window::close_requests().map(|_| Msg::Window(WindowMsg::Close))])
    }
}

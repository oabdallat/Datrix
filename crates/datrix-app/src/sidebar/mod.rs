//! The sidebar: the tree of connections, its folders, and dragging rows between them.

mod folders;
mod rows;
pub(crate) mod tree;
mod view;

use crate::app::{App, Msg};
use crate::platform::cursor_now;
use crate::sessions::{SessionsMsg, blocking, with_conn};
use crate::sidebar::folders::{FOLDER_INPUT, FolderEdit};
use datrix_core::TableRef;
use datrix_store::Layout;
use iced::{Point, Task};
use std::collections::BTreeSet;

#[derive(Debug, Clone)]
pub(crate) enum SidebarMsg {
    Filter(String),
    Hover(String),
    HoverOff(String),
    RowDown(String),
    ClickTable(String, TableRef),
    ToggleSystem,
    SideStart,
    /// Put a connection into a folder ("" = top level).
    MoveConn(String, String),
    ToggleNode(String, String),
    ToggleTable(String, TableRef),
    NewFolder(String),
    RenameFolder(String),
    DeleteFolder(String),
    ToggleFolder(String),
    FolderName(String),
    FolderOk,
    FolderCancel,
}

const SIDEBAR_W: f32 = 260.0;

pub(crate) const SIDEBAR_MIN: f32 = 220.0;

pub(crate) const SIDEBAR_MAX: f32 = 420.0;

/// A sidebar drag in progress. `key` is the row ("c:name" / "f:path"); it only becomes `live`
/// once the cursor has moved a few pixels, so plain clicks stay clicks.
pub(crate) struct Drag {
    pub(crate) key: String,
    pub(crate) start: Point,
    pub(crate) live: bool,
}

/// The connection tree: what is unfolded, hovered, dragged and filtered.
pub(crate) struct State {
    pub(crate) filter: String,
    pub(crate) width: f32,
    /// The (cursor x, width) the right edge was grabbed at.
    pub(crate) resize: Option<(f32, f32)>,
    /// Row under the mouse ("c:name" / "f:path"); its actions are only shown then.
    pub(crate) hover: Option<String>,
    pub(crate) drag: Option<Drag>,
    /// Row last clicked ("c:name", "f:path" or "t:conn/table").
    pub(crate) picked: Option<String>,
    pub(crate) layout: Layout,
    pub(crate) collapsed: BTreeSet<String>,
    pub(crate) folder_edit: Option<FolderEdit>,
    /// Connected connections whose table list is folded away.
    pub(crate) shut_conns: BTreeSet<String>,
    /// Shows the server's own schemas, databases and tables (pg_catalog, sys, sqlite_*...).
    pub(crate) show_system: bool,
}

fn place_label(folder: &str) -> String {
    if folder.is_empty() { "the top level".to_string() } else { format!("'{folder}'") }
}

impl State {
    pub(crate) fn new(layout: Layout, width: Option<f32>) -> Self {
        Self {
            filter: String::new(),
            width: width.unwrap_or(SIDEBAR_W).clamp(SIDEBAR_MIN, SIDEBAR_MAX),
            resize: None,
            hover: None,
            drag: None,
            picked: None,
            // Folders start folded on launch.
            collapsed: layout.folders.clone(),
            layout,
            folder_edit: None,
            shut_conns: BTreeSet::new(),
            show_system: false,
        }
    }
}

impl App {
    pub(crate) fn update_sidebar(&mut self, msg: SidebarMsg) -> Task<Msg> {
        match msg {
            SidebarMsg::Filter(s) => {
                self.sidebar.filter = s;
                Task::none()
            }
            SidebarMsg::Hover(h) => {
                self.sidebar.hover = Some(h);
                Task::none()
            }
            // Only clears its own row: moving up a list, the next row's enter arrives before this exit.
            SidebarMsg::HoverOff(h) => {
                if self.sidebar.hover.as_deref() == Some(h.as_str()) {
                    self.sidebar.hover = None;
                }
                Task::none()
            }
            SidebarMsg::RowDown(key) => {
                self.menu = None;
                self.window.cursor = cursor_now();
                self.sidebar.drag = Some(Drag { key, start: self.window.cursor, live: false });
                Task::none()
            }
            SidebarMsg::ToggleSystem => {
                self.sidebar.show_system = !self.sidebar.show_system;
                Task::none()
            }
            SidebarMsg::ClickTable(sess, table) => {
                self.sidebar.picked = Some(format!("t:{sess}/{table}"));
                self.update(Msg::Sidebar(SidebarMsg::ToggleTable(sess, table)))
            }
            SidebarMsg::SideStart => {
                self.window.cursor = cursor_now();
                self.sidebar.resize = Some((self.window.cursor.x, self.sidebar.width));
                self.editor.refocus = self.editor.caret.is_some();
                Task::none()
            }
            SidebarMsg::ToggleNode(sess, key) => {
                if let Some(s) = self.sessions.iter_mut().find(|s| s.name == sess)
                    && !s.nodes.remove(&key)
                {
                    s.nodes.insert(key);
                }
                Task::none()
            }
            SidebarMsg::MoveConn(name, folder) => {
                self.move_conn(&name, &folder);
                Task::none()
            }
            SidebarMsg::ToggleTable(sess, table) => self.toggle_table(sess, table),
            SidebarMsg::NewFolder(parent) => {
                self.sidebar.folder_edit = Some(FolderEdit { target: None, parent, name: String::new() });
                iced::widget::operation::focus(FOLDER_INPUT)
            }
            SidebarMsg::RenameFolder(path) => {
                let name = path.rsplit('/').next().unwrap_or_default().to_string();
                self.sidebar.folder_edit = Some(FolderEdit { target: Some(path), parent: String::new(), name });
                Task::batch([iced::widget::operation::focus(FOLDER_INPUT), iced::widget::operation::select_all(FOLDER_INPUT)])
            }
            SidebarMsg::FolderName(n) => {
                if let Some(e) = &mut self.sidebar.folder_edit {
                    e.name = n;
                }
                Task::none()
            }
            SidebarMsg::FolderCancel => {
                self.sidebar.folder_edit = None;
                Task::none()
            }
            SidebarMsg::FolderOk => self.save_folder(),
            SidebarMsg::DeleteFolder(path) => {
                // Its connections move up one level, where their names may be taken.
                let mut after = self.sidebar.layout.clone();
                after.delete(&path);
                let now = &self.sidebar.layout;
                // (Two that share a folder already are no reason to keep this one.)
                let meet = |a: &str, b: &str| after.label_of(a) == after.label_of(b) && after.folder_of(a) == after.folder_of(b) && now.folder_of(a) != now.folder_of(b);
                if let Some(c) = self.saved.iter().find(|c| self.saved.iter().any(|o| meet(&c.name, &o.name))) {
                    self.status = format!("Not deleted: there would be two connections named '{}' in {}. Rename one first", after.label_of(&c.name), place_label(after.folder_of(&c.name)));
                    return Task::none();
                }
                self.sidebar.layout = after;
                self.sidebar.collapsed.remove(&path);
                self.save_layout();
                Task::none()
            }
            SidebarMsg::ToggleFolder(path) => {
                if !self.sidebar.collapsed.remove(&path) {
                    self.sidebar.collapsed.insert(path);
                }
                Task::none()
            }
        }
    }

    fn toggle_table(&mut self, sess: String, table: TableRef) -> Task<Msg> {
        let Some(s) = self.sessions.iter_mut().find(|s| s.name == sess) else { return Task::none() };
        if !s.open.remove(&table) {
            s.open.insert(table.clone());
            if !s.cols.contains_key(&table) {
                let conn = s.conn.clone();
                let t = table.clone();
                return Task::perform(blocking(move || with_conn(&conn, |c| c.columns(&t))), move |r| {
                    Msg::Sessions(SessionsMsg::ColumnsLoaded(sess.clone(), table.clone(), r))
                });
            }
        }
        Task::none()
    }

    fn move_conn(&mut self, name: &str, dest: &str) {
        if self.sidebar.layout.folder_of(name) == dest {
            return;
        }
        let label = self.sidebar.layout.label_of(name).to_string();
        if self.name_taken(&label, dest, Some(name)) {
            self.status = format!("Not moved: {} already has a connection named '{label}'", place_label(dest));
            return;
        }
        self.sidebar.layout.place(name, dest);
        self.status = format!("Moved {label} to {}", place_label(dest));
        self.reveal_folder(dest);
        self.save_layout();
    }

    /// Unfolds `folder` and every folder around it, so that what was just put there shows.
    pub(crate) fn reveal_folder(&mut self, folder: &str) {
        let mut path = folder;
        while !path.is_empty() {
            self.sidebar.collapsed.remove(path);
            path = path.rsplit_once('/').map_or("", |(p, _)| p);
        }
    }

    /// Finishes a sidebar drag: `key` is the dragged row, `over` the row under the cursor.
    pub(crate) fn drop_row(&mut self, key: &str, over: Option<&str>) {
        // Empty space in the list (no row under the cursor) is the top level; a connection means
        // "next to it"; a table is not a place to put things.
        let dest = match over {
            None if self.over_list() => String::new(),
            Some(o) => match o.split_once(':') {
                Some(("f", p)) => p.to_string(),
                Some(("c", n)) => self.sidebar.layout.folder_of(n).to_string(),
                _ => return,
            },
            None => return,
        };
        let label = place_label(&dest);
        match key.split_once(':') {
            // (Not a database of a connection: it stays with that.)
            Some(("c", name)) if self.saved.iter().all(|c| c.name != name) => return,
            Some(("c", name)) => return self.move_conn(name, &dest),
            Some(("f", path)) => match self.sidebar.layout.move_folder(path, &dest) {
                Ok(new) => {
                    if new != path {
                        let re = |p: &String| match p.strip_prefix(path) {
                            Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("{new}{rest}"),
                            _ => p.clone(),
                        };
                        self.sidebar.collapsed = self.sidebar.collapsed.iter().map(re).collect();
                    }
                    self.status = format!("Moved folder to {label}");
                }
                Err(e) => {
                    self.status = e;
                    return;
                }
            },
            _ => return,
        }
        self.sidebar.collapsed.remove(&dest);
        self.save_layout();
    }

    /// Whether the cursor is inside the sidebar's scrolling connection list (not the header/footer).
    fn over_list(&self) -> bool {
        // Below the toolbar (36), the CONNECTIONS header and the filter box; above the footer (33) and status bar (24).
        self.window.cursor.x < self.sidebar.width && self.window.cursor.y > 66.0 && self.window.cursor.y < self.window.size.height - 24.0 - 33.0
    }
}

//! Connection folders.

use crate::app::{App, Msg};
use iced::Task;

pub(super) const FOLDER_INPUT: &str = "folder-name";

/// Inline name box under the CONNECTIONS header: create `parent/name`, or rename `target`.
pub(crate) struct FolderEdit {
    pub(crate) target: Option<String>,
    pub(crate) parent: String,
    pub(crate) name: String,
}

impl App {
    pub(super) fn save_folder(&mut self) -> Task<Msg> {
        let Some(e) = self.sidebar.folder_edit.take() else { return Task::none() };
        let r = match &e.target {
            None => self.sidebar.layout.add(&e.parent, &e.name),
            Some(p) => self.sidebar.layout.rename(p, &e.name),
        };
        match r {
            Ok(path) => {
                self.sidebar.collapsed.remove(&e.parent);
                if e.target.is_some() {
                    // keep collapse state on the renamed folder
                    self.sidebar.collapsed = self.sidebar.collapsed.iter().map(|c| if Some(c) == e.target.as_ref() { path.clone() } else { c.clone() }).collect();
                }
                self.save_layout();
            }
            Err(msg) => {
                self.status = msg;
                self.sidebar.folder_edit = Some(e); // keep the box open so the name can be fixed
            }
        }
        Task::none()
    }

    pub(crate) fn save_layout(&mut self) {
        if let Some(Err(e)) = self.store.as_ref().map(|s| s.save_layout(&self.sidebar.layout)) {
            self.status = format!("Could not save folders: {e}");
        }
    }
}

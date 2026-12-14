//! Cell edits, staged until Save writes them.

use crate::app::{App, Msg};
use crate::results::grid;
use crate::sessions::{Conn, blocking};
use datrix_application::commands::edit_cell::EditCell;
use datrix_application::commands::{edit_cell, insert_row};
use datrix_application::queries::data_tools;
use datrix_core::Connection;
use iced::Task;

#[derive(Debug, Clone)]
pub(crate) enum EditsMsg {
    StartEdit,
    /// Write every staged cell edit.
    SaveEdits,
    /// Open the UPDATE statements the staged edits would run, in a new tab (nothing is executed).
    PreviewEdits,
    /// Drop every staged cell edit.
    DiscardEdits,
    EditText(String),
    Apply(bool),
    Applied(u64, bool, Result<(), String>),
    StartInsert,
    CancelInsert,
    InsertField(String, String),
    DoInsert,
    DeleteRow,
    /// Delete key: stage NULL in every selected cell.
    NullSel,
    /// Ctrl+V: read the clipboard, then [`EditsMsg::PasteText`].
    Paste,
    PasteText(Option<String>),
    /// New-row form pre-filled with the selected row (keys left empty).
    DuplicateRow,
    /// Enter / F2 in the grid: edit the selected cell unless a dialog or page is on top.
    EditKey,
}

impl App {
    pub(crate) fn update_edits(&mut self, msg: EditsMsg) -> Task<Msg> {
        match msg {
            EditsMsg::EditKey if !self.grid_ready() => Task::none(),
            EditsMsg::EditKey | EditsMsg::StartEdit => {
                let id = self.active;
                let Some(t) = self.tab(id) else { return Task::none() };
                match (t.selected, &t.table) {
                    (Some((r, c)), Some(_)) => {
                        t.editing = Some((r, c));
                        Task::batch([iced::widget::operation::focus(grid::EDIT_ID), iced::widget::operation::select_all(grid::EDIT_ID)])
                    }
                    _ => Task::none(),
                }
            }
            EditsMsg::EditText(s) => {
                let id = self.active;
                if let Some(t) = self.tab(id) {
                    t.edit = s;
                }
                Task::none()
            }
            EditsMsg::Apply(null) => self.apply(null),
            EditsMsg::DiscardEdits => self.discard_edits(),
            EditsMsg::SaveEdits => self.save_edits(),
            EditsMsg::PreviewEdits => self.preview_edits(),
            EditsMsg::Applied(id, clear, r) => self.applied(id, clear, r),
            EditsMsg::StartInsert => self.start_insert(),
            EditsMsg::CancelInsert => {
                let id = self.active;
                if let Some(t) = self.tab(id) {
                    t.inserting = None;
                }
                Task::none()
            }
            EditsMsg::InsertField(k, v) => {
                let id = self.active;
                if let Some(m) = self.tab(id).and_then(|t| t.inserting.as_mut()) {
                    m.insert(k, v);
                }
                Task::none()
            }
            EditsMsg::DoInsert => {
                let id = self.active;
                let t = self.active_tab();
                let (Some(table), Some(vals), Some(sess)) = (&t.table, &t.inserting, &t.session) else { return Task::none() };
                let Some(s) = self.session(sess) else { return Task::none() };
                let (d, table, vals) = (self.dialect(sess), table.clone(), vals.clone());
                self.exec_one(id, s.conn.clone(), false, move |conn| insert_row::execute(conn, d, &table, &vals))
            }
            EditsMsg::DeleteRow => self.delete_rows(),
            EditsMsg::NullSel => self.null_sel(),
            EditsMsg::Paste => {
                if !self.grid_ready() || self.active_tab().table.is_none() {
                    return Task::none();
                }
                iced::clipboard::read().map(|v| Msg::Edits(EditsMsg::PasteText(v)))
            }
            EditsMsg::PasteText(text) => self.paste_text(text),
            EditsMsg::DuplicateRow => self.duplicate_row(),
        }
    }

    /// Enter: stage the text box. Set NULL: stage NULL. Nothing is written until SaveEdits.
    pub(crate) fn apply(&mut self, null: bool) -> Task<Msg> {
        let id = self.active;
        let Some(t) = self.tab(id) else { return Task::none() };
        if null {
            if let Some((r, c)) = t.editing.or(t.selected) {
                t.editing = None;
                if t.original_is_null(r, c) {
                    t.pending.remove(&(r, c));
                } else {
                    t.pending.insert((r, c), None);
                }
                t.edit = t.current(r, c);
            }
        } else {
            t.stage();
        }
        Task::none()
    }

    /// Drop every staged cell edit.
    fn discard_edits(&mut self) -> Task<Msg> {
        let id = self.active;
        if let Some(t) = self.tab(id) {
            t.editing = None;
            t.pending.clear();
            if let Some((r, c)) = t.selected {
                t.edit = t.current(r, c);
            }
        }
        Task::none()
    }

    /// Write every staged cell edit.
    fn save_edits(&mut self) -> Task<Msg> {
        let id = self.active;
        if let Some(t) = self.tab(id) {
            t.stage();
        }
        let t = self.active_tab();
        let (Some(table), Some(Ok(rs)), Some(sess)) = (&t.table, &t.result, &t.session) else { return Task::none() };
        if t.pending.is_empty() {
            return Task::none();
        }
        let Some(s) = self.session(sess) else { return Task::none() };
        let pks: Vec<String> =
            s.cols.get(table).into_iter().flatten().filter(|c| c.primary_key).map(|c| c.name.clone()).collect();
        // Key columns last, so a row's other cells are still found by its old key.
        let mut edits: Vec<(usize, usize, Option<String>)> = t.pending.iter().map(|(&(r, c), v)| (r, c, v.clone())).collect();
        edits.sort_by_key(|&(_, c, _)| rs.columns.get(c).is_some_and(|n| pks.contains(n)));
        let (d, table, rs) = (self.dialect(sess), table.clone(), rs.clone());
        self.exec_one(id, s.conn.clone(), false, move |conn| {
            let pks: Vec<&str> = pks.iter().map(String::as_str).collect();
            let total = edits.len();
            for (done, (r, c, new)) in edits.into_iter().enumerate() {
                edit_cell::execute(conn, d, &EditCell { table: &table, rows: &rs, pks: &pks, row: r, col: c, new: new.as_deref() })
                    .map_err(|e| format!("{e} ({done} of {total} edits were already written; the rest are still staged)"))?;
            }
            Ok(())
        })
    }

    /// Open the UPDATE statements the staged edits would run, in a new tab (nothing is executed).
    fn preview_edits(&mut self) -> Task<Msg> {
        let id = self.active;
        if let Some(t) = self.tab(id) {
            t.stage();
        }
        let t = self.active_tab();
        let (Some(table), Some(Ok(rs)), Some(sess)) = (&t.table, &t.result, &t.session) else { return Task::none() };
        let Some(s) = self.session(sess) else { return Task::none() };
        let pks: Vec<String> = s.cols.get(table).into_iter().flatten().filter(|c| c.primary_key).map(|c| c.name.clone()).collect();
        let pk_refs: Vec<&str> = pks.iter().map(String::as_str).collect();
        let d = self.dialect(sess);
        let mut edits: Vec<(usize, usize, Option<String>)> = t.pending.iter().map(|(&(r, c), v)| (r, c, v.clone())).collect();
        edits.sort_by_key(|&(_, c, _)| rs.columns.get(c).is_some_and(|n| pks.contains(n)));
        let mut lines = vec![];
        for (r, c, new) in &edits {
            match edit_cell::sql(&EditCell { table, rows: rs, pks: &pk_refs, row: *r, col: *c, new: new.as_deref() }, d) {
                Ok(q) => lines.push(format!("{q};")),
                Err(e) => lines.push(format!("-- row {}, column {}: {e}", r + 1, rs.columns.get(*c).map_or("?", String::as_str))),
            }
        }
        let (sess, title, text) = (sess.clone(), format!("Changes to {table}"), lines.join("\n"));
        let tab = self.add_tab(title, &text, Some(sess));
        self.active = tab;
        Task::none()
    }

    fn applied(&mut self, id: u64, clear: bool, r: Result<(), String>) -> Task<Msg> {
        match r {
            Ok(()) => {
                let Some(t) = self.tab(id) else { return Task::none() };
                let n = t.pending.len();
                t.confirm_delete = false;
                t.inserting = None;
                t.editing = None;
                t.pending.clear();
                if clear {
                    t.selected = None;
                }
                let done = t.changed.take();
                self.status = match done {
                    Some(m) => m,
                    None if n > 1 => format!("{n} cells changed"),
                    None => "1 row changed".into(),
                };
                self.rerun(id)
            }
            Err(e) => {
                if let Some(t) = self.tab(id) {
                    t.changed = None;
                }
                self.status = format!("Change failed: {e}");
                Task::none()
            }
        }
    }

    /// Delete key: stage NULL in every selected cell.
    fn null_sel(&mut self) -> Task<Msg> {
        if !self.grid_ready() {
            return Task::none();
        }
        let id = self.active;
        let Some(t) = self.tab(id) else { return Task::none() };
        let (Some((r0, c0, r1, c1)), Some(_)) = (t.span(), &t.table) else { return Task::none() };
        if t.editing.is_some() || t.inserting.is_some() || (r1 - r0 + 1) * (c1 - c0 + 1) > 10_000 {
            return Task::none();
        }
        for r in r0..=r1 {
            for c in c0..=c1 {
                if t.original_is_null(r, c) {
                    t.pending.remove(&(r, c));
                } else {
                    t.pending.insert((r, c), None);
                }
            }
        }
        Task::none()
    }

    fn paste_text(&mut self, text: Option<String>) -> Task<Msg> {
        let Some(text) = text.filter(|t| !t.is_empty()) else { return Task::none() };
        if !self.grid_ready() {
            return Task::none();
        }
        let id = self.active;
        let Some(t) = self.tab(id) else { return Task::none() };
        let (Some((r0, c0, r1, c1)), Some(_), Some(Ok(rs))) = (t.span(), &t.table, &t.result) else { return Task::none() };
        if t.editing.is_some() || t.inserting.is_some() {
            return Task::none();
        }
        let (nrows, ncols) = (rs.rows.len(), rs.columns.len());
        let grid = data_tools::parse_tsv(&text);
        let Some(first) = grid.first() else { return Task::none() };
        // One value into a block fills the block; a block of values lands at the top-left cell.
        let single = grid.len() == 1 && first.len() == 1;
        let (h, w) = if single { (r1 - r0 + 1, c1 - c0 + 1) } else { (grid.len(), grid.iter().map(Vec::len).max().unwrap_or(0)) };
        let mut n = 0;
        for dr in 0..h {
            for dc in 0..w {
                let (r, c) = (r0 + dr, c0 + dc);
                if r >= nrows || c >= ncols || n >= 10_000 {
                    continue;
                }
                let src = if single { Some(&first[0]) } else { grid.get(dr).and_then(|row| row.get(dc)) };
                let Some(src) = src else { continue };
                // Text is text: a pasted "NULL" is the four letters (Delete / Set NULL stage a real NULL).
                let new = Some(src.clone());
                let same = match &new {
                    None => t.original_is_null(r, c),
                    Some(s) => !t.original_is_null(r, c) && t.original(r, c) == *s,
                };
                if same {
                    t.pending.remove(&(r, c));
                } else {
                    t.pending.insert((r, c), new);
                }
                n += 1;
            }
        }
        self.status = format!("Pasted {n} cell(s); Save writes them, Cancel drops them");
        Task::none()
    }

    /// Runs a single-row write use case on a worker thread.
    pub(super) fn exec_one(
        &mut self,
        tab: u64,
        conn: Conn,
        clear: bool,
        f: impl FnOnce(&mut dyn Connection) -> datrix_application::Result<()> + Send + 'static,
    ) -> Task<Msg> {
        Task::perform(
            blocking(move || {
                let mut g = conn.lock().unwrap_or_else(|e| e.into_inner());
                f(g.as_mut()).map_err(|e| e.to_string())
            }),
            move |r| Msg::Edits(EditsMsg::Applied(tab, clear, r)),
        )
    }
}

//! Cell edits, staged until Save writes them.

use crate::widgets::count_of;
use crate::app::{App, Msg};
use crate::results::grid;
use crate::sessions::{blocking, take_in_tx, Stop};
use datrix_application::commands::edit_cell::EditCell;
use datrix_application::commands::transaction::{self, Failed};
use datrix_application::commands::{edit_cell, insert_row};
use datrix_application::queries::data_tools;
use datrix_core::Connection;
use iced::Task;

/// A staged cell edit: row, column, new value (`None` = NULL).
pub(crate) type Staged = (usize, usize, Option<String>);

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
    /// A write finished: (tab, clear the selection, the cell edits it wrote; or why it failed and the ones that are
    /// written nevertheless).
    Applied(u64, bool, Result<Vec<Staged>, (String, Vec<Staged>)>),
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
    /// MongoDB: a new tab with an insert of a document like the grid's.
    NewDocument,
    /// MongoDB: read the selected row's document, then open it as an update in a new tab.
    EditDocument,
    /// The document [`EditsMsg::EditDocument`] read: (session, collection, `_id` and document columns).
    DocumentRead(String, datrix_application::commands::documents::Source, Result<datrix_core::ResultSet, String>),
}

impl App {
    pub(crate) fn update_edits(&mut self, msg: EditsMsg) -> Task<Msg> {
        match msg {
            EditsMsg::EditKey if !self.grid_ready() => Task::none(),
            // A document is edited whole, as JSON: there is no table to write a cell back to.
            EditsMsg::EditKey | EditsMsg::StartEdit | EditsMsg::EditDocument if self.doc_source(self.active_tab()).is_some() => self.edit_document(),
            EditsMsg::EditDocument => Task::none(),
            EditsMsg::NewDocument => self.new_document(),
            EditsMsg::DocumentRead(sess, src, r) => self.document_read(sess, src, r),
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
                if let Some(t) = self.tab(id) {
                    t.insert_error = None;
                    if let Some(m) = &mut t.inserting {
                        m.insert(k, v);
                    }
                }
                Task::none()
            }
            EditsMsg::DoInsert => {
                let id = self.active;
                let t = self.active_tab();
                let (Some(table), Some(vals), Some(sess)) = (&t.table, &t.inserting, &t.session) else { return Task::none() };
                let (d, sess, table, vals) = (self.dialect(sess), sess.clone(), table.clone(), vals.clone());
                self.exec_one(id, &sess, false, vec![], move |conn, in_tx| transaction::atomic(conn, d, &table, in_tx, |conn, _| insert_row::execute(conn, d, &table, &vals)))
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
        let mut edits: Vec<Staged> = t.pending.iter().map(|(&(r, c), v)| (r, c, v.clone())).collect();
        edits.sort_by_key(|&(_, c, _)| rs.columns.get(c).is_some_and(|n| pks.contains(n)));
        let (d, sess, table, rs) = (self.dialect(sess), sess.clone(), table.clone(), rs.clone());
        self.exec_one(id, &sess, false, edits.clone(), move |conn, in_tx| {
            let pks: Vec<&str> = pks.iter().map(String::as_str).collect();
            let cells: Vec<EditCell> = edits.iter().map(|(r, c, new)| EditCell { table: &table, rows: &rs, pks: &pks, row: *r, col: *c, new: new.as_deref() }).collect();
            edit_cell::execute_all(conn, d, &table, &cells, in_tx)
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

    fn applied(&mut self, id: u64, clear: bool, r: Result<Vec<Staged>, (String, Vec<Staged>)>) -> Task<Msg> {
        match r {
            Ok(written) => {
                let Some(t) = self.tab(id) else { return Task::none() };
                let n = written.len();
                t.confirm_delete = false;
                t.inserting = None;
                t.insert_error = None;
                if clear {
                    t.selected = None;
                }
                let said = match t.changed.take() {
                    Some(m) => m,
                    None if n > 1 => format!("{n} cells changed"),
                    None => "1 row changed".into(),
                };
                if n > 0 && t.table.is_some() && !t.browse.keyed {
                    // Without a key to sort by the database may hand out a changed row last, or not on this page at all.
                    // shortcut: what a trigger or the column's type made of the value shows after the next refresh; read
                    // the written rows back by their key if that confuses.
                    t.show_written(written);
                    self.status = said;
                    return Task::none();
                }
                t.editing = None;
                t.pending.clear();
                t.said = Some(said.clone());
                self.status = said;
                self.reread_documents(id).unwrap_or_else(|| self.rerun(id))
            }
            Err((e, written)) => {
                let said = format!("Change failed: {e}");
                if let Some(t) = self.tab(id) {
                    t.changed = None;
                    t.insert_error = t.inserting.is_some().then(|| e.clone());
                    t.show_written(written); // and not undone
                    t.said = Some(said.clone());
                }
                self.status = said;
                // A delete of documents has no transaction: some may have gone, so show what is left.
                self.reread_documents(id).unwrap_or_else(Task::none)
            }
        }
    }

    /// Tab `id` shows documents: reads them again, and the sidebar's counts, after deleting some.
    fn reread_documents(&mut self, id: u64) -> Option<Task<Msg>> {
        let sess = self.tabs.iter().find(|t| t.id == id).filter(|t| self.doc_source(t).is_some())?.session.clone()?;
        if let Some(t) = self.tab(id) {
            t.confirm_delete = false;
        }
        Some(Task::batch([self.rerun(id), self.refresh(&sess)]))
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
        self.status = format!("Pasted {}; Save writes them, Cancel drops them", count_of(n as u64, "cell"));
        Task::none()
    }

    /// Runs a write use case on a worker thread, in the user's transaction when commit is manual. `f` is told whether it
    /// is in one. `cells`: the edits it writes, in order.
    pub(super) fn exec_one(
        &mut self,
        tab: u64,
        sess: &str,
        clear: bool,
        cells: Vec<Staged>,
        f: impl FnOnce(&mut dyn Connection, bool) -> Result<(), Failed> + Send + 'static,
    ) -> Task<Msg> {
        let Some(conn) = self.session(sess).map(|s| s.conn.clone()) else { return Task::none() };
        if self.refuse_busy(sess) {
            let why = self.status.clone();
            return self.applied(tab, clear, Err((why, vec![])));
        }
        let (begin, in_tx) = self.enter_tx(sess);
        Task::perform(
            async move {
                let run = blocking(move || {
                    let mut g = take_in_tx(&conn, begin, in_tx, &Stop::default())?;
                    Ok(f(g.as_mut(), in_tx))
                });
                match run.await {
                    Ok(Ok(())) => Ok(cells),
                    Ok(Err(e)) => Err((e.error, cells.into_iter().take(e.kept).collect())),
                    Err(e) => Err((e, vec![])),
                }
            },
            move |r| Msg::Edits(EditsMsg::Applied(tab, clear, r)),
        )
    }
}

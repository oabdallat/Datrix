//! MongoDB documents in a results grid: a new one, edit one, delete some. Editing and inserting open the command in a
//! tab, to change and run like any other (`commands::documents`).

use crate::app::{App, Msg};
use crate::results::edits::EditsMsg;
use crate::sessions::{blocking, with_conn};
use crate::tabs::model::Tab;
use datrix_application::commands::documents::{self, Source};
use datrix_application::commands::transaction::Failed;
use datrix_core::{ResultSet, Value};
use iced::Task;

impl App {
    /// The collection a tab's rows are documents of (it ran one `find`), and its grid's `_id` column if it has one.
    pub(crate) fn doc_source(&self, t: &Tab) -> Option<(Source, Option<usize>)> {
        let sess = t.session.as_deref()?;
        if t.table.is_some() || self.lang(Some(sess)) != "JSON" {
            return None;
        }
        let Some(Ok(rs)) = &t.result else { return None };
        Some((documents::source(&t.sql)?, rs.columns.iter().position(|c| c == "_id")))
    }

    /// The `_id` of the active tab's row `r` as Extended JSON, or why there is none.
    fn doc_id(rs: &ResultSet, col: Option<usize>, r: usize) -> Result<String, String> {
        let c = col.ok_or("These results have no _id column: run the find without leaving _id out")?;
        rs.rows.get(r).and_then(|row| row.get(c)).and_then(documents::id_json).ok_or_else(|| format!("Row {} has no _id to name its document by", r + 1))
    }

    /// A new tab with an `insert` of a document with the grid's fields.
    pub(super) fn new_document(&mut self) -> Task<Msg> {
        let t = self.active_tab();
        let (Some((src, _)), Some(Ok(rs)), Some(sess)) = (self.doc_source(t), &t.result, t.session.clone()) else { return Task::none() };
        let text = documents::insert_text(&src, &rs.columns);
        self.active = self.add_tab(format!("New {} document", src.collection), &text, Some(sess));
        Task::none()
    }

    /// Reads the selected row's document as Extended JSON, then opens it in a tab as an `update` ([`Self::document_read`]).
    pub(super) fn edit_document(&mut self) -> Task<Msg> {
        let t = self.active_tab();
        let (Some((src, col)), Some((r, _)), Some(Ok(rs)), Some(sess)) = (self.doc_source(t), t.selected, &t.result, t.session.clone()) else {
            return Task::none();
        };
        let Some(conn) = self.session(&sess).map(|s| s.conn.clone()) else { return Task::none() };
        let id = match Self::doc_id(rs, col, r) {
            Ok(id) => id,
            Err(e) => {
                self.status = e;
                return Task::none();
            }
        };
        let cmd = documents::read_command(&src, &id);
        self.status = "Reading the document...".into();
        Task::perform(blocking(move || with_conn(&conn, |c| c.execute(&cmd, 1))), move |r| Msg::Edits(EditsMsg::DocumentRead(sess.clone(), src.clone(), r)))
    }

    pub(super) fn document_read(&mut self, sess: String, src: Source, r: Result<ResultSet, String>) -> Task<Msg> {
        let rs = match r {
            Ok(rs) => rs,
            Err(e) => {
                self.status = format!("Could not read the document: {e}");
                return Task::none();
            }
        };
        let Some([Value::Text(id), Value::Text(body)]) = rs.rows.first().map(Vec::as_slice) else {
            self.status = "The document is not there any more: refresh the results".into();
            return Task::none();
        };
        let text = documents::edit_text(&src, id, body);
        self.active = self.add_tab(format!("Edit {} document", src.collection), &text, Some(sess));
        self.status = "Change the document, then run the update to save it".into();
        Task::none()
    }

    /// Deletes the documents of the selected rows, after a second click (like rows), then reads the results again.
    pub(super) fn delete_documents(&mut self, src: Source, col: Option<usize>) -> Task<Msg> {
        let id = self.active;
        let t = self.active_tab();
        let (Some((r, _)), Some(Ok(rs)), Some(sess)) = (t.selected, &t.result, t.session.clone()) else { return Task::none() };
        let (first, last) = t.span().map_or((r, r), |(r0, _, r1, _)| (r0, r1));
        let ids: Result<Vec<String>, String> = (first..=last).map(|r| Self::doc_id(rs, col, r)).collect();
        let ids = match ids {
            Ok(ids) => ids,
            Err(e) => {
                self.status = e;
                return Task::none();
            }
        };
        let Some(t) = self.tab(id) else { return Task::none() };
        if !t.confirm_delete {
            t.confirm_delete = true;
            return Task::none();
        }
        t.changed = Some(if ids.len() == 1 { "1 document deleted".into() } else { format!("{} documents deleted", ids.len()) });
        self.exec_one(id, &sess, true, vec![], move |conn, _| documents::delete(conn, &src, &ids).map_err(|e| Failed { error: e.to_string(), kept: 0 }))
    }
}

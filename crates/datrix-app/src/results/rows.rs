//! Inserting and deleting whole rows.

use crate::app::{App, Msg};
use crate::results::edits::EditsMsg;
use crate::theme as th;
use crate::theme::txt as text;
use crate::widgets::{El, dbtn, dialog, dinput, dlg_title, notice};
use datrix_application::commands::delete_row;
use datrix_core::{TableRef, Value};
use iced::widget::{Column, Space, column, container, row};
use iced::{Center, Fill, Task};
use std::collections::BTreeMap;

/// First field of the New row dialog, focused when it opens.
const INSERT_FIRST: &str = "datrix-insert-first";

impl App {
    pub(super) fn start_insert(&mut self) -> Task<Msg> {
        let id = self.active;
        let t = self.active_tab();
        let names: Vec<String> = match (&t.table, &t.session) {
            (Some(tb), Some(se)) => self
                .session(se)
                .and_then(|s| s.cols.get(tb))
                .map(|c| c.iter().map(|c| c.name.clone()).collect())
                .unwrap_or_default(),
            _ => vec![],
        };
        if names.is_empty() {
            self.status = "Column list not loaded yet".into();
        } else if let Some(t) = self.tab(id) {
            t.insert_error = None;
            t.inserting = Some(names.into_iter().map(|n| (n, String::new())).collect());
            return iced::widget::operation::focus(INSERT_FIRST);
        }
        Task::none()
    }

    pub(super) fn delete_rows(&mut self) -> Task<Msg> {
        if !self.grid_ready() {
            return Task::none();
        }
        if let Some((src, col)) = self.doc_source(self.active_tab()) {
            return self.delete_documents(src, col);
        }
        let id = self.active;
        let t = self.active_tab();
        let (Some(table), Some((r, _)), Some(Ok(rs)), Some(sess)) = (&t.table, t.selected, &t.result, &t.session) else {
            return Task::none();
        };
        // Every row the selection touches goes (a block of cells deletes its rows).
        let (first, last) = t.span().map_or((r, r), |(r0, _, r1, _)| (r0, r1));
        if !t.confirm_delete {
            if let Some(t) = self.tab(id) {
                t.confirm_delete = true;
            }
            return Task::none();
        }
        let Some(s) = self.session(sess) else { return Task::none() };
        let pks: Vec<String> =
            s.cols.get(table).into_iter().flatten().filter(|c| c.primary_key).map(|c| c.name.clone()).collect();
        let (d, sess, table, rs) = (self.dialect(sess), sess.clone(), table.clone(), rs.clone());
        let count = last - first + 1;
        if let Some(t) = self.tab(id) {
            t.changed = Some(if count == 1 { "1 row deleted".into() } else { format!("{count} rows deleted") });
        }
        self.exec_one(id, &sess, true, vec![], move |conn, in_tx| {
            let pks: Vec<&str> = pks.iter().map(String::as_str).collect();
            delete_row::execute_rows(conn, d, &table, &rs, &pks, first..=last, in_tx)
        })
    }

    /// New-row form pre-filled with the selected row (keys left empty).
    pub(super) fn duplicate_row(&mut self) -> Task<Msg> {
        let id = self.active;
        let t = self.active_tab();
        let (Some(tb), Some(se), Some((r, _)), Some(Ok(rs))) = (&t.table, &t.session, t.selected, &t.result) else { return Task::none() };
        let Some(cols) = self.session(se).and_then(|s| s.cols.get(tb)) else {
            self.status = "Column list not loaded yet".into();
            return Task::none();
        };
        // Key columns stay empty so the database hands out a new key; NULL cells stay empty (column default).
        let vals: BTreeMap<String, String> = cols
            .iter()
            .map(|c| {
                let v = rs.columns.iter().position(|n| *n == c.name).and_then(|i| rs.rows.get(r).and_then(|row| row.get(i)));
                (c.name.clone(), if c.primary_key { String::new() } else { v.filter(|v| !matches!(v, Value::Null | Value::Blob(_))).map(|v| v.to_string()).unwrap_or_default() })
            })
            .collect();
        if let Some(t) = self.tab(id) {
            t.insert_error = None;
            t.inserting = Some(vals);
        }
        Task::none()
    }

    /// The new-row form as a dialog, so it never squeezes the data grid.
    pub(crate) fn insert_dialog<'a>(&'a self, table: &'a TableRef, vals: &'a BTreeMap<String, String>) -> El<'a> {
        let mut c = Column::new().spacing(10).push(text("Leave a field empty to use the column default.").size(12).style(th::t_dim));
        // Table order (not alphabetical), with the type and key marked.
        let cols = self.active_tab().session.as_deref().and_then(|s| self.session(s)).and_then(|s| s.cols.get(table));
        let mut keys: Vec<&String> = vals.keys().collect();
        keys.sort_by_key(|k| cols.and_then(|c| c.iter().position(|x| &x.name == *k)).unwrap_or(usize::MAX));
        for (i, k) in keys.into_iter().enumerate() {
            let v = &vals[k];
            let key = k.clone();
            let field = dinput("(default)", v).on_input(move |x| Msg::Edits(EditsMsg::InsertField(key.clone(), x))).on_submit(Msg::Edits(EditsMsg::DoInsert));
            let meta = cols.and_then(|c| c.iter().find(|x| &x.name == k)).map(|x| format!("{}{}{}", x.data_type, if x.primary_key { " \u{b7} primary key" } else { "" }, if x.nullable { "" } else { " \u{b7} not null" })).unwrap_or_default();
            c = c.push(
                column![
                    row![text(k.as_str()).size(12).font(th::medium()).style(th::t_dim), text(meta).size(10.5).font(th::mono()).style(th::t_faint)].spacing(8).align_y(Center),
                    if i == 0 { field.id(INSERT_FIRST) } else { field }
                ]
                .spacing(4),
            );
        }
        let foot = row![Space::new().width(Fill), dbtn("Cancel", Some(Msg::Edits(EditsMsg::CancelInsert)), th::subtle), dbtn("Insert row", Some(Msg::Edits(EditsMsg::DoInsert)), th::primary)].spacing(8).align_y(Center);
        // In the footer, so it shows however far the fields are scrolled.
        let (foot, foot_h): (El, f32) = match &self.active_tab().insert_error {
            Some(e) => (column![container(notice(e.as_str(), false)).max_height(90).clip(true), foot].spacing(10).into(), 152.0),
            None => (foot.into(), 52.0),
        };
        dialog(dlg_title(format!("New row \u{b7} {table}"), "", Msg::Edits(EditsMsg::CancelInsert)), None, c, foot, 520.0, self.window.size.height, foot_h)
    }
}

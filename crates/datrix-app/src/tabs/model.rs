//! What one tab holds: its SQL, its rows, the selection and the edits staged on them.

use crate::widgets::count_of;
use crate::results::edits::Staged;
use crate::results::{TableView, grid};
use crate::sessions::{Conn, Held, Stop};
use datrix_application::commands::import_csv;
use datrix_core::{ResultSet, TableRef, Value};
use iced::widget::text_editor::{self, Action, Cursor, Edit, Position};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::Instant;

/// Where the rows of a run go.
#[derive(Default)]
pub(crate) enum Load {
    /// A new result.
    #[default]
    Fresh,
    /// Behind the rows already there (their count when the run started).
    Append(usize),
    /// Collected here and swapped in at the end, so the grid keeps its rows and its place meanwhile.
    Replace { rows: ResultSet, keep_selection: bool },
}

/// What a table tab's rows were read with. Later pages must use the same, not a filter typed since.
#[derive(Default)]
pub(crate) struct Browse {
    pub(crate) filter: String,
    pub(crate) order: Vec<(String, bool)>,
    /// `order` ends in a unique key, so a separately read page fits behind the rows already there.
    pub(crate) keyed: bool,
}

/// A text of the SQL editor and where its caret was.
type Step = (String, Position);

/// What Ctrl+Z and Ctrl+Y go through; iced's editor keeps no history of its own.
#[derive(Default)]
pub(crate) struct Undo {
    back: Vec<Step>,
    forward: Vec<Step>,
    /// The kind of edit a further one like it joins, so that a typed word is one step.
    run: Option<char>,
}

impl Undo {
    pub(crate) fn can(&self, redo: bool) -> bool {
        !if redo { &self.forward } else { &self.back }.is_empty()
    }

    /// Drops the last step: its edit was taken back by other means.
    pub(crate) fn forget(&mut self) {
        self.back.pop();
        self.run = None;
    }

    fn push(&mut self, step: Step) {
        self.forward.clear();
        self.back.push(step);
        // shortcut: every step holds the whole text, so long scripts get fewer steps; store the changes if that is too few.
        while self.back.len() > 200 || (self.back.len() > 1 && self.back.iter().map(|s| s.0.len()).sum::<usize>() > 32 << 20) {
            self.back.remove(0);
        }
    }
}

/// The character an action types. An input method hands over ordinary letters one by one as pasted text.
pub(crate) fn typed_char(a: &Action) -> Option<char> {
    match a {
        Action::Edit(Edit::Insert(c)) => Some(*c),
        Action::Edit(Edit::Paste(s)) if s.chars().count() == 1 => s.chars().next(),
        _ => None,
    }
}

pub(crate) struct Tab {
    pub(crate) id: u64,
    pub(crate) title: String,
    /// The connection it was made on, for good. It need not be open; None: it was deleted, or there never was one.
    pub(crate) session: Option<String>,
    pub(crate) editor: text_editor::Content,
    pub(crate) undo: Undo,
    pub(crate) result: Option<Result<Arc<ResultSet>, String>>,
    pub(crate) widths: Vec<f32>,
    pub(crate) scroll_y: f32,
    pub(crate) view_h: f32,
    pub(crate) running: bool,
    /// Set for tabs opened from the schema tree; enables cell editing when the primary key is known.
    pub(crate) table: Option<TableRef>,
    /// Data / Structure switch and the WHERE condition of a table tab.
    pub(crate) view: TableView,
    pub(crate) filter: String,
    /// Column and direction (true = DESC) of the table preview.
    pub(crate) order: Option<(String, bool)>,
    pub(crate) sql: String,
    pub(crate) selected: Option<(usize, usize)>,
    pub(crate) edit: String,
    /// New-row form (column -> text); empty fields are left to the column default.
    pub(crate) inserting: Option<BTreeMap<String, String>>,
    pub(crate) confirm_delete: bool,
    /// A parsed CSV waiting for the user to confirm the import.
    pub(crate) import: Option<Arc<import_csv::Parsed>>,
    /// Which run the incoming batches belong to; late batches of an older run are dropped.
    pub(crate) run: u64,
    /// The connection and start of the statement in flight, if the user ran it: it goes to the history.
    pub(crate) user_run: Option<(String, Instant)>,
    /// Set by Cancel; the worker checks it between batches.
    pub(crate) stop: Option<Arc<Stop>>,
    /// The run is the read of a table's column list, which comes before its first rows.
    pub(crate) reading_columns: bool,
    /// The connection the last run went to: the one open under the same name may be a newer one.
    pub(crate) ran_on: Weak<Mutex<Held>>,
    /// How far the SQL editor is scrolled, in px.
    pub(crate) top: f32,
    /// Why the new row could not be inserted, shown in its dialog.
    pub(crate) insert_error: Option<String>,
    /// The user changed the SQL: closing the tab asks first.
    pub(crate) typed: bool,
    /// More rows can be fetched with [`EditorMsg::FetchMore`].
    pub(crate) can_more: bool,
    /// What the run in flight does with its rows, and how many its SQL asks for.
    pub(crate) load: Load,
    pub(crate) asked: usize,
    /// The last load of more rows failed or was stopped: scrolling does not try again, the button does.
    pub(crate) hold: bool,
    /// The SQL editor is visible. Tabs opened from the schema tree start with it hidden.
    pub(crate) show_sql: bool,
    /// The cell being edited in place.
    pub(crate) editing: Option<(usize, usize)>,
    /// Staged cell edits (row, col) -> new value (`None` = NULL), written together by Save.
    pub(crate) pending: BTreeMap<(usize, usize), Option<String>>,
    /// Last cell click, to recognise a double click.
    pub(crate) last_click: Option<(usize, usize, Instant)>,
    /// The other corner of a multi-cell selection; `selected` is the corner the cursor is in.
    pub(crate) anchor: Option<(usize, usize)>,
    /// Side panel with the selected cell's whole value (F7).
    pub(crate) panel: bool,
    /// One row shown as a vertical form instead of the grid.
    pub(crate) record: bool,
    /// Exact number of rows the table (with its filter) holds, once asked for.
    pub(crate) total: Option<u64>,
    pub(crate) browse: Browse,
    /// Bumped whenever the rows a count would describe change, so a count still in flight is dropped.
    pub(crate) count_gen: u32,
    /// What the last write did, for the status line ("3 rows deleted"); the generic message is used when empty.
    pub(crate) changed: Option<String>,
    /// The same, kept until the rows are read again, so that the row count does not replace it.
    pub(crate) said: Option<String>,
    /// Find-in-results text; Enter jumps to the next cell containing it.
    pub(crate) find: String,
    /// Statements of a running script still to go, and (done, total).
    pub(crate) queue: std::collections::VecDeque<String>,
    pub(crate) script: Option<(usize, usize)>,
}

impl Tab {
    /// Why the grid is empty, once that is known: the columns come before the first rows.
    pub(crate) fn no_rows(&self) -> Option<&'static str> {
        if self.running || !matches!(&self.result, Some(Ok(rs)) if rs.rows.is_empty()) {
            return None;
        }
        Some(match (&self.table, self.browse.filter.trim().is_empty()) {
            _ if self.hold => "Stopped before the first rows came.",
            (Some(_), true) => "This table is empty.",
            (Some(_), false) => "No row matches the filter.",
            (None, _) => "The query returned none.",
        })
    }

    /// Everything in the tab that an action reads: the SQL and its cursor, the cells selected and edited, the filter.
    pub(crate) fn input(&self) -> String {
        format!("{:?}", (self.editor.text(), self.editor.cursor(), (self.selected, self.anchor), (self.editing, &self.edit, &self.pending), &self.inserting, (&self.filter, &self.browse.filter, &self.order), self.view))
    }

    /// What is lost when the tab closes, if anything.
    pub(crate) fn unsaved(&self) -> Option<&'static str> {
        let sql = self.typed && !self.editor.text().trim().is_empty();
        let cells = !self.pending.is_empty() || self.editing.is_some_and(|(r, c)| self.edit != self.current(r, c));
        match (sql, cells) {
            (true, true) => Some("typed SQL and cell edits"),
            (true, false) => Some("typed SQL"),
            (false, true) => Some("cell edits"),
            (false, false) => None,
        }
    }

    /// Every action of the user on the SQL text goes through here, so that it can be undone.
    pub(crate) fn perform(&mut self, a: Action) {
        if !a.is_edit() {
            if !matches!(a, Action::Scroll { .. }) {
                self.undo.run = None;
            }
            return self.editor.perform(a);
        }
        self.typed = true;
        let typed = typed_char(&a);
        let run = match &a {
            _ if typed.is_some() => Some('i'),
            Action::Edit(Edit::Backspace) => Some('b'),
            Action::Edit(Edit::Delete) => Some('d'),
            _ => None,
        };
        let joins = run.is_some() && run == self.undo.run && !typed.is_some_and(char::is_whitespace);
        let before = (!joins).then(|| {
            // Undo puts the caret at the end of what was selected.
            let cur = self.editor.cursor();
            let end = cur.selection.filter(|s| (s.line, s.column) > (cur.position.line, cur.position.column)).unwrap_or(cur.position);
            (self.editor.text(), end)
        });
        self.editor.perform(a);
        self.undo.run = run;
        if let Some(b) = before.filter(|b| b.0 != self.editor.text()) {
            self.undo.push(b);
        }
    }

    pub(crate) fn undo_step(&mut self, redo: bool) {
        let u = &mut self.undo;
        let (from, to) = if redo { (&mut u.forward, &mut u.back) } else { (&mut u.back, &mut u.forward) };
        let Some((text, position)) = from.pop() else { return };
        to.push((self.editor.text(), self.editor.cursor().position));
        u.run = None;
        self.editor = text_editor::Content::with_text(&text);
        self.editor.move_to(Cursor { position, selection: None });
    }

    /// A table tab on its Structure page: columns instead of rows, so the row actions do not apply.
    pub(crate) fn shows_structure(&self) -> bool {
        self.table.is_some() && self.view == TableView::Structure
    }

    /// A table tab that still waits for the column list before its first rows are read.
    pub(crate) fn awaits_columns(&self) -> bool {
        self.running && self.reading_columns
    }

    /// Starts a run on `conn` in place of the one that may still be going on. Stop reaches both: the old one is not
    /// cancelled on the server here, as that could cost the user's open transaction.
    pub(crate) fn new_run(&mut self, conn: &Conn) -> Arc<Stop> {
        let old = self.stop.take().filter(|_| self.running).inspect(|s| s.press());
        let stop = Arc::new(Stop::after(old.filter(|_| std::ptr::addr_eq(self.ran_on.as_ptr(), Arc::as_ptr(conn)))));
        self.run += 1;
        self.running = true;
        self.stop = Some(stop.clone());
        self.ran_on = Arc::downgrade(conn);
        stop
    }

    /// The rows on screen are about to be replaced by fresh ones, so an edit started now would be on old values.
    pub(crate) fn refreshing(&self) -> bool {
        self.awaits_columns() || (self.running && matches!(self.load, Load::Replace { keep_selection: false, .. }))
    }

    /// Less than one screen of loaded rows is left below the visible ones.
    pub(crate) fn near_end(&self) -> bool {
        matches!(&self.result, Some(Ok(rs)) if rs.rows.len() as f32 * grid::ROW_H - (self.scroll_y + self.view_h) < self.view_h)
    }

    pub(crate) fn row_count(&self) -> usize {
        match &self.result {
            Some(Ok(rs)) => rs.rows.len(),
            _ => 0,
        }
    }

    /// Forgets the statements of a script that have not run yet.
    pub(crate) fn end_script(&mut self) {
        self.queue.clear();
        self.script = None;
    }

    /// The selected block as (first row, first col, last row, last col).
    pub(crate) fn span(&self) -> Option<(usize, usize, usize, usize)> {
        let (r, c) = self.selected?;
        let (ar, ac) = self.anchor.unwrap_or((r, c));
        Some((r.min(ar), c.min(ac), r.max(ar), c.max(ac)))
    }

    /// Puts newly read rows in place of the ones shown, keeping the scroll position as far as they reach.
    pub(crate) fn swap_rows(&mut self, rows: ResultSet, keep_selection: bool) {
        if !matches!(&self.result, Some(Ok(old)) if old.columns == rows.columns) {
            self.widths = grid::widths(&rows);
        }
        if !keep_selection || self.span().is_some_and(|(_, _, r, _)| r >= rows.rows.len()) {
            self.selected = None;
            self.anchor = None;
        }
        self.confirm_delete = false; // the armed "click again" was about the old rows
        self.scroll_y = self.scroll_y.min((rows.rows.len() as f32 * grid::ROW_H - self.view_h).max(0.0));
        self.result = Some(Ok(Arc::new(rows)));
    }

    /// Cells that are written now: shown as loaded, no longer staged.
    pub(crate) fn show_written(&mut self, cells: Vec<Staged>) {
        for (r, c, new) in cells {
            if let Some(Ok(rs)) = self.result.as_mut()
                && let Some(cell) = Arc::make_mut(rs).rows.get_mut(r).and_then(|row| row.get_mut(c))
            {
                *cell = match (&*cell, &new) {
                    (_, None) => Value::Null,
                    (Value::Int(_), Some(s)) if s.parse::<i64>().is_ok_and(|n| n.to_string() == *s) => Value::Int(s.parse().unwrap_or_default()),
                    (_, Some(s)) => Value::Text(s.clone()),
                };
            }
            // Not when it was changed again meanwhile.
            if self.pending.get(&(r, c)) == Some(&new) {
                self.pending.remove(&(r, c));
            }
        }
    }

    /// What the status bar says about the tab when it comes to the front.
    pub(crate) fn state(&self) -> String {
        match &self.result {
            _ if self.running => "Running...".into(),
            Some(Ok(rs)) if !rs.columns.is_empty() => format!("{} \u{b7} {} ms", count_of(rs.rows.len() as u64, "row"), rs.elapsed_ms),
            Some(Err(_)) => "Error".into(),
            _ => "Ready".into(),
        }
    }

    /// Text of a cell as loaded (NULL shows as empty).
    pub(crate) fn original(&self, r: usize, c: usize) -> String {
        match &self.result {
            Some(Ok(rs)) => match rs.rows.get(r).and_then(|row| row.get(c)) {
                Some(Value::Null) | None => String::new(),
                Some(v) => v.to_string(),
            },
            _ => String::new(),
        }
    }

    pub(crate) fn original_is_null(&self, r: usize, c: usize) -> bool {
        matches!(&self.result, Some(Ok(rs)) if matches!(rs.rows.get(r).and_then(|row| row.get(c)), Some(Value::Null)))
    }

    /// Text a cell should open with: its staged value if it has one.
    pub(crate) fn current(&self, r: usize, c: usize) -> String {
        match self.pending.get(&(r, c)) {
            Some(v) => v.clone().unwrap_or_default(),
            None => self.original(r, c),
        }
    }

    /// Moves the text box content into the staged edits (or drops the stage when it equals the loaded value)
    /// and closes the text box.
    pub(crate) fn stage(&mut self) {
        if let Some((r, c)) = self.editing.take() {
            // Untouched text box (even over a staged NULL): nothing to do.
            if self.edit != self.current(r, c) {
                if self.edit == self.original(r, c) {
                    self.pending.remove(&(r, c));
                } else {
                    self.pending.insert((r, c), Some(self.edit.clone()));
                }
            }
        }
    }
}

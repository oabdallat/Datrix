//! The SQL editor.

mod hints;
mod run;
pub(crate) use datrix_application::queries::sqlsplit;
pub(crate) mod stream;
pub(crate) mod view;

use crate::app::{App, Msg};
use crate::editor::stream::StreamEvent;
use crate::menu::{MenuMsg, Target};
use crate::platform::cursor_now;
use datrix_core::{ColumnInfo, TableRef};
use iced::widget::text_editor::{self, Action, Edit};
use iced::{Point, Task};
use std::sync::Arc;
use std::time::Instant;

#[derive(Debug, Clone)]
pub(crate) enum EditorMsg {
    SplitStart,
    /// Runs a statement the user confirmed (FLUSHALL...): (tab, statement).
    RunConfirmed(u64, String),
    Edit(text_editor::Action),
    Undo,
    Redo,
    Cut,
    /// Read the clipboard, then [`EditorMsg::PasteText`].
    Paste,
    PasteText(Option<String>),
    /// Right click at this place of the text: opens the menu.
    RightClick(Point),
    Run,
    RunScript,
    RunScriptConfirmed,
    Explain,
    ToggleSql,
    Stream(u64, u64, StreamEvent),
    CancelRun,
    FetchMore,
    Accept(usize),
    /// Ctrl+Space: suggest here.
    Suggest,
    HintKey(hints::HintKey),
    /// Columns read for autocomplete: (session, table, result).
    HintCols(String, TableRef, Result<Vec<ColumnInfo>, String>),
    /// Where the caret was drawn, and how far the text is scrolled (None: not known from the caret).
    Caret(Option<Point>, Option<f32>),
}

/// What the SQL editors of all tabs share; the text itself belongs to its tab.
pub(crate) struct State {
    /// Height in px, and the drag in progress (start y, start height).
    pub(crate) height: f32,
    pub(crate) split: Option<(f32, f32)>,
    /// The editor had the focus when a divider was grabbed: it gets it back when the divider is let go.
    pub(crate) refocus: bool,
    /// The next Run script skips the destructive-command question (the user just answered it).
    pub(crate) script_confirmed: bool,
    /// The open suggestion list, and where the caret was last drawn (None without focus).
    pub(crate) hints: Option<hints::Hints>,
    pub(crate) caret: Option<Point>,
}

impl Default for State {
    fn default() -> Self {
        Self { height: 236.0, split: None, refocus: false, script_confirmed: false, hints: None, caret: None }
    }
}

impl App {
    pub(crate) fn update_editor(&mut self, msg: EditorMsg) -> Task<Msg> {
        match msg {
            EditorMsg::SplitStart => {
                self.window.cursor = cursor_now();
                self.editor.split = Some((self.window.cursor.y, self.editor.height));
                self.editor.refocus = self.editor.caret.is_some();
                Task::none()
            }
            EditorMsg::RunConfirmed(id, sql) => self.run_confirmed(id, sql),
            EditorMsg::RunScriptConfirmed => {
                self.editor.script_confirmed = true;
                self.update(Msg::Editor(EditorMsg::RunScript))
            }
            EditorMsg::Edit(a) => self.edit_sql(a),
            EditorMsg::Undo | EditorMsg::Redo => {
                self.editor.hints = None;
                let id = self.active;
                if let Some(t) = self.tab(id) {
                    t.undo_step(matches!(msg, EditorMsg::Redo));
                }
                Task::none()
            }
            EditorMsg::Cut => match self.active_tab().editor.selection() {
                Some(s) => Task::batch([iced::clipboard::write(s), self.edit_sql(Action::Edit(Edit::Delete))]),
                None => Task::none(),
            },
            EditorMsg::Paste => iced::clipboard::read().map(|v| Msg::Editor(EditorMsg::PasteText(v))),
            EditorMsg::PasteText(Some(s)) => self.edit_sql(Action::Edit(Edit::Paste(Arc::new(s)))),
            EditorMsg::PasteText(None) => Task::none(),
            EditorMsg::RightClick(p) => {
                // The menu is about the selection if there is one, otherwise about the place clicked.
                if self.active_tab().editor.selection().is_none() {
                    let _ = self.edit_sql(Action::Click(p));
                }
                self.editor.hints = None;
                let open = self.update(Msg::Menu(MenuMsg::Open(Target::Editor)));
                Task::batch([open, iced::widget::operation::focus(view::EDITOR_ID)])
            }
            EditorMsg::Run => self.run(false),
            EditorMsg::Explain => self.run(true),
            EditorMsg::RunScript => self.run_script(),
            EditorMsg::ToggleSql => {
                let id = self.active;
                if let Some(t) = self.tab(id) {
                    t.show_sql = !t.show_sql;
                }
                Task::none()
            }
            EditorMsg::Stream(id, run, ev) => self.stream_event(id, run, ev),
            EditorMsg::FetchMore => self.fetch_more(),
            EditorMsg::CancelRun => self.cancel_run(),
            EditorMsg::Accept(i) => self.accept(i),
            EditorMsg::HintKey(k) => self.hint_key(k),
            EditorMsg::Suggest => self.suggest(true),
            EditorMsg::HintCols(sess, table, r) => self.hint_cols(sess, table, r),
            EditorMsg::Caret(p, top) => {
                let id = self.active;
                if let (Some(top), Some(t)) = (top, self.tab(id)) {
                    t.top = top;
                }
                self.caret_moved(p);
                Task::none()
            }
        }
    }

    /// Columns read for autocomplete: (session, table, result).
    fn hint_cols(&mut self, sess: String, table: TableRef, r: Result<Vec<ColumnInfo>, String>) -> Task<Msg> {
        let Some(s) = self.sessions.iter_mut().find(|s| s.name == sess) else { return Task::none() };
        // A table that cannot be read only has no suggestions: no reason to interrupt with an error.
        match r {
            Ok(c) => drop(s.cols.entry(table).or_insert(c)),
            Err(_) => {
                s.cols_asked.insert(table, Some(Instant::now()));
                return Task::none();
            }
        }
        self.hints_loaded(&sess)
    }
}

//! The History page under the editor: every statement the user ran, kept across restarts.

use crate::app::{App, Msg};
use crate::editor::sqlsplit;
use crate::editor::view::EDITOR_ID;
use crate::icons::{Ico, Tone};
use crate::menu::MenuMsg;
use crate::results::ResTab;
use crate::tabs::model::Tab;
use crate::theme as th;
use crate::theme::txt as text;
use crate::widgets::{El, empty, input, meta, one_line, pick, sbtn};
use datrix_store::{HISTORY_MAX, HistoryEntry};
use iced::widget::text_editor::{Action, Content, Edit, Motion};
use iced::widget::{Column, Space, button, column, container, row, scrollable};
use iced::{Center, Fill, Task};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

#[derive(Debug, Clone)]
pub(crate) enum HistoryMsg {
    Find(String),
    /// Only this connection's statements (None: all).
    Conn(Option<String>),
    /// Once: into the active editor. Twice: a new tab.
    Click(usize),
    Clear,
    ClearNow,
}

/// Rows drawn at once; the filter reaches the others.
const SHOWN: usize = 200;

/// Characters of a statement its row shows.
const PREVIEW: usize = 300;

const ALL: &str = "All connections";

#[derive(Default)]
pub(crate) struct State {
    /// Newest first, as read when the page was opened.
    entries: Vec<HistoryEntry>,
    /// Those the filters let through: the view is rebuilt too often to search them each time.
    shown: Vec<usize>,
    find: String,
    conn: Option<String>,
    last_click: Option<Click>,
}

struct Click {
    /// The row under the pointer, and the statement it showed then: a run that ends meanwhile moves the list.
    index: usize,
    entry: HistoryEntry,
    at: Instant,
    /// The tab the statement went into, with its editor and `typed` from before. None: it opened a tab.
    before: Option<(u64, Content, bool)>,
}

impl State {
    /// The entries the filters let through, with their index.
    pub(crate) fn matching(&self) -> impl Iterator<Item = (usize, &HistoryEntry)> {
        self.shown.iter().filter_map(|&i| Some((i, self.entries.get(i)?)))
    }

    /// To be called after every change of the entries or the filters.
    fn filter(&mut self) {
        let needle = self.find.trim().to_lowercase();
        let fits = |e: &HistoryEntry| self.conn.as_ref().is_none_or(|c| *c == e.conn) && (needle.is_empty() || e.sql.to_lowercase().contains(&needle));
        self.shown = (0..self.entries.len()).filter(|&i| fits(&self.entries[i])).collect();
    }
}

/// "2026-12-16 14:03:22" on the user's clock.
fn when(at: u64) -> String {
    let Ok(t) = time::OffsetDateTime::from_unix_timestamp((at / 1000) as i64) else { return String::new() };
    let t = t.to_offset(time::UtcOffset::local_offset_at(t).unwrap_or(time::UtcOffset::UTC));
    format!("{}-{:02}-{:02} {:02}:{:02}:{:02}", t.year(), u8::from(t.month()), t.day(), t.hour(), t.minute(), t.second())
}

/// `new` as it is to be inserted between `before` and `after`, so that each statement stays one of its own. `sql`: they
/// are divided by `;`, not by lines as on the Redis and Elasticsearch consoles.
fn between(before: &str, after: &str, new: &str, sql: bool) -> String {
    let count = |s: String| sqlsplit::statements(&s).len();
    // Something written behind `s` is a statement of its own.
    let ended = |s: &str| !sql || count(format!("{s}\nx")) > count(s.to_string());
    let newline = if before.rsplit('\n').next().is_some_and(|l| !l.trim().is_empty()) { "\n" } else { "" };
    // A comment at its end must not swallow what comes behind it.
    let close = if ended(&format!("{new};")) { "" } else { "\n" };
    if !ended(before) {
        // Inside a statement (a subquery, say) only the user knows how it fits.
        let end = if after.trim().is_empty() { [";", "\n;"].into_iter().find(|end| ended(&format!("{before}{end}"))) } else { None };
        return end.map_or_else(|| format!("{newline}{new}{close}"), |end| format!("{end}\n{new}"));
    }
    let end = if after.trim().is_empty() || !sql { String::new() } else { format!("{close};") };
    let next = if after.lines().next().is_some_and(|l| !l.trim().is_empty()) { "\n" } else { "" };
    format!("{newline}{new}{end}{next}")
}

/// The start of a text on one line.
fn preview(s: &str) -> String {
    let start: String = s.chars().take(PREVIEW).collect();
    start.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl App {
    pub(crate) fn update_history(&mut self, msg: HistoryMsg) -> Task<Msg> {
        match msg {
            HistoryMsg::Find(s) => {
                self.history.find = s;
                self.history.filter();
            }
            HistoryMsg::Conn(c) => {
                self.history.conn = c;
                self.history.filter();
            }
            HistoryMsg::Click(i) => return self.history_click(i),
            HistoryMsg::Clear => {
                let text = "Delete the whole query history, of every connection? This cannot be undone.".to_string();
                return self.update(Msg::Menu(MenuMsg::Ask(text, "Clear history", Box::new(Msg::History(HistoryMsg::ClearNow)))));
            }
            HistoryMsg::ClearNow => {
                if let Some(Err(e)) = self.store.as_ref().map(|s| s.clear_history()) {
                    self.status = format!("Could not clear the history: {e}");
                }
                self.load_history();
            }
        }
        Task::none()
    }

    pub(crate) fn load_history(&mut self) {
        self.history.last_click = None;
        self.history.entries = match self.store.as_ref().map(|s| s.history()) {
            Some(Ok(all)) => all,
            Some(Err(e)) => {
                self.status = format!("Could not read the history: {e}");
                vec![]
            }
            None => vec![],
        };
        // A filter on a connection that is gone from the list could not be seen or undone there.
        if self.history.conn.as_ref().is_some_and(|c| !self.history.entries.iter().any(|e| e.conn == *c)) {
            self.history.conn = None;
        }
        self.history.filter();
    }

    /// Keeps a statement that ended. Returns what to tell the user when that failed.
    pub(crate) fn remember(&mut self, conn: String, sql: String, started: Instant, ms: u64, outcome: (Option<u64>, Option<String>)) -> Option<String> {
        self.sync_history();
        if !self.settings.history {
            return None;
        }
        let at = SystemTime::now().checked_sub(started.elapsed()).and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as u64);
        let (rows, error) = outcome;
        let e = HistoryEntry { at, conn, sql, ms, rows, error };
        if let Err(why) = self.store.as_ref()?.add_history(&e) {
            return Some(format!("not kept in the history: {why}"));
        }
        if self.results.tab == ResTab::History {
            self.history.entries.insert(0, e);
            self.history.entries.truncate(HISTORY_MAX);
            self.history.filter();
        }
        None
    }

    /// Keeps the statement `tab` is still running: nobody will be there when it ends.
    pub(crate) fn remember_unfinished(&mut self, tab: &mut Tab, why: &str) {
        if let Some((conn, started)) = tab.user_run.take() {
            self.remember(conn, tab.sql.clone(), started, started.elapsed().as_millis() as u64, (None, Some(why.into())));
        }
    }

    fn history_click(&mut self, i: usize) -> Task<Msg> {
        let Some(e) = self.history.entries.get(i).cloned() else { return Task::none() };
        self.editor.hints = None;
        let again = self.history.last_click.take().filter(|c| c.at.elapsed() < Duration::from_millis(350));
        let before = match again {
            // The first click opened the tab already, which may have put another row under the pointer.
            Some(Click { before: None, .. }) => return Task::none(),
            Some(Click { index, entry, before: Some((id, editor, typed)), .. }) if index == i => {
                if let Some(t) = self.tab(id) {
                    (t.editor, t.typed) = (editor, typed);
                    t.undo.forget(); // the first click's insert
                }
                return self.history_tab(entry);
            }
            // No editor to see it in. (Showing it would move the list away from under a double click.)
            _ if self.active_tab().table.is_some() || !self.active_tab().show_sql => None,
            _ => {
                let id = self.active;
                self.tab(id).map(|t| (id, t.editor.clone(), t.typed, t.editor.cursor())).map(|(id, mut old, typed, cursor)| {
                    old.move_to(cursor);
                    (id, old, typed)
                })
            }
        };
        let opens = before.is_none();
        self.history.last_click = Some(Click { index: i, entry: e.clone(), at: Instant::now(), before });
        if opens {
            return self.history_tab(e);
        }
        let id = self.active;
        let sql = self.lang(self.active_tab().session.as_deref()) == "SQL";
        if let Some(t) = self.tab(id) {
            // Behind selected text, not in its place.
            if t.editor.cursor().selection.is_some() {
                t.perform(Action::Move(Motion::Right)); // only lets go of the selection, at its end
            }
            let end = t.editor.cursor().position;
            let text = t.editor.text();
            let (before, after) = text.split_at(sqlsplit::offset(&text, end.line, end.column));
            t.perform(Action::Edit(Edit::Paste(Arc::new(between(before, after, &e.sql, sql)))));
        }
        iced::widget::operation::focus(EDITOR_ID)
    }

    /// Opens a statement in a new tab, on the connection it ran on. If that was deleted the user picks one: it must not
    /// run on another database unnoticed.
    fn history_tab(&mut self, e: HistoryEntry) -> Task<Msg> {
        let open = self.session(&e.conn).is_some();
        let known = open || self.saved_of(&e.conn).is_some();
        if !known {
            self.status = format!("This ran on {}, which is gone. Click a connection in the sidebar to run it there", e.conn);
        } else if !open {
            self.status = format!("This ran on {}, which is not open. Connect to run it", self.conn_title(&e.conn));
        }
        self.add_tab(format!("Query {}", self.tabs.len() + 1), &e.sql, known.then_some(e.conn));
        iced::widget::operation::focus(EDITOR_ID)
    }

    pub(crate) fn history_view(&self) -> El<'_> {
        let h = &self.history;
        let conns: BTreeSet<&str> = h.entries.iter().map(|e| e.conn.as_str()).collect();
        let conns: Vec<(String, String)> = conns.into_iter().map(|c| (self.conn_title(c), c.to_string())).collect();
        let options = std::iter::once(ALL.to_string()).chain(conns.iter().map(|(title, _)| title.clone())).collect();
        let picked = h.conn.as_ref().map_or_else(|| ALL.into(), |c| self.conn_title(c));
        let choice = pick(options, picked, move |t| Msg::History(HistoryMsg::Conn(conns.iter().find(|(title, _)| *title == t).map(|(_, c)| c.clone()))));
        let mut bar = row![
            container(input("Find in the statements", &h.find).on_input(|s| Msg::History(HistoryMsg::Find(s)))).max_width(300).width(Fill),
            container(choice).width(if self.narrow_page() { 130.0 } else { 200.0 }),
        ]
        .spacing(8)
        .align_y(Center);
        if !self.narrow_page() {
            bar = bar.push(meta("Click: insert \u{b7} double-click: new tab"));
        }
        let clear = (!h.entries.is_empty()).then_some(Msg::History(HistoryMsg::Clear));
        let bar = bar.push(Space::new().width(Fill)).push(sbtn(Ico::Trash, Tone::Dim, "Clear history", clear, th::subtle));

        let total = h.matching().count();
        let list: El = if total > 0 {
            let mut col = Column::new().padding([4, 8]);
            for (i, e) in h.matching().take(SHOWN) {
                col = col.push(entry_row(i, e, self.conn_title(&e.conn)));
            }
            if total > SHOWN {
                col = col.push(container(meta(format!("The newest {SHOWN} of {total}. Use the filters to find older ones."))).padding([8, 8]));
            }
            scrollable(col.width(Fill)).style(th::scroll).width(Fill).height(Fill).into()
        } else if !h.entries.is_empty() {
            empty("Nothing found", "No statement matches the filters.")
        } else if self.settings.history {
            empty("No history yet", "Statements you run are listed here.")
        } else {
            empty("History is off", "Turn it on in Settings to keep the statements you run.")
        };
        column![container(bar).height(36).padding([0, 10]).align_y(Center), th::hline(), list].into()
    }
}

fn entry_row(i: usize, e: &HistoryEntry, conn: String) -> El<'_> {
    let went = match (&e.error, e.rows) {
        (Some(_), _) => text(format!("Failed \u{b7} {} ms", e.ms)).style(th::t_danger),
        (None, Some(n)) => text(format!("{n} {} \u{b7} {} ms", if n == 1 { "row" } else { "rows" }, e.ms)).style(th::t_dim),
        (None, None) => text(format!("{} ms", e.ms)).style(th::t_dim),
    };
    let mut what = Column::new().push(one_line(text(preview(&e.sql)).size(12).font(th::mono()).style(th::t_ink), f32::INFINITY));
    if let Some(m) = &e.error {
        what = what.push(one_line(text(preview(m)).size(11.5).style(th::t_danger), f32::INFINITY));
    }
    let line = row![
        container(text(when(e.at)).size(11.5).font(th::mono()).style(th::t_faint)).width(140),
        container(one_line(text(conn).size(12).style(th::t_dim), 120.0)).width(120),
        container(one_line(went.size(11.5), 130.0)).width(130),
        container(what).width(Fill).clip(true),
    ]
    .spacing(12)
    .align_y(Center);
    button(line).on_press(Msg::History(HistoryMsg::Click(i))).padding([4, 8]).width(Fill).style(th::ghost).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_inserted_statement_stays_one_of_its_own() {
        for (before, after, sql, want) in [
            ("", "", true, "NEW"),
            ("SELECT 1", "", true, ";\nNEW"),
            ("SELECT 1;", "", true, "\nNEW"),
            ("SELECT 1; -- done", "", true, "\nNEW"),
            ("SELECT 1 -- one", "", true, "\n;\nNEW"), // not into the comment
            ("", "SELECT 2", true, "NEW;\n"),
            ("SELECT 1;\n", "\nSELECT 2", true, "NEW;"),
            ("SELECT * FROM (", ")", true, "\nNEW"),
        ] {
            assert_eq!(between(before, after, "NEW", sql), want, "{before:?} | {after:?}");
        }
        // What is inserted may end in a comment itself, which must not swallow what comes behind it.
        assert_eq!(between("", "SELECT 2", "NEW -- one", true), "NEW -- one\n;\n");
        assert_eq!(between("SELECT * FROM (", ")", "NEW -- one", true), "\nNEW -- one\n");
        for (before, after, sql, want) in [
            ("GET a", "", false, "\nNEW"),
            ("GET a\n", "GET b", false, "NEW\n"),
        ] {
            assert_eq!(between(before, after, "NEW", sql), want, "{before:?} | {after:?}");
        }
    }

    #[test]
    fn a_row_is_one_short_line() {
        assert_eq!(preview("SELECT a,\n\t b\r\nFROM t"), "SELECT a, b FROM t");
        assert_eq!(preview(&"\u{e9}".repeat(PREVIEW * 2)).chars().count(), PREVIEW);
        assert_eq!(when(1_000).len(), "1970-01-01 00:00:01".len());
        assert_eq!(when(u64::MAX), "", "a damaged time does not crash");
    }
}

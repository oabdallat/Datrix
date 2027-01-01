//! Streaming a result from its worker thread into the tab.

use crate::widgets::count_of;
use crate::app::{App, Msg};
use crate::editor::{EditorMsg, sqlsplit};
use crate::results::grid;
use crate::sessions::{Held, Stop, take_in_tx};
use crate::tabs::model::Load;
use datrix_application::commands::transaction;
use datrix_application::queries::fetch_more;
use datrix_core::{Batch, ResultSet, StreamEnd};
use iced::Task;
use std::sync::{Arc, Mutex, Weak};

/// Rows one query run reads before it offers "Fetch more".
pub(crate) const ROW_LIMIT: usize = 100_000;

/// "Fetch more" and scrolling through a table stop here so they cannot exhaust memory.
pub(crate) const MAX_ROWS: usize = 1_000_000;

/// What the query worker thread sends back while a result streams in.
#[derive(Debug, Clone)]
pub(crate) enum StreamEvent {
    Batch(Batch),
    End(Result<StreamEnd, String>, TxAfter),
}

/// What a statement that ended did to the manual transaction it was to run in.
#[derive(Debug, Clone, Default)]
pub(crate) enum TxAfter {
    #[default]
    Same,
    /// None is open on this connection (any more): it was rolled back, or BEGIN was never reached.
    Gone(Weak<Mutex<Held>>),
    /// Open, but the database takes nothing but ROLLBACK.
    Broken(Weak<Mutex<Held>>),
}

impl App {
    pub(super) fn stream_event(&mut self, id: u64, run: u64, ev: StreamEvent) -> Task<Msg> {
        // First, as it is about the connection: the tab may be gone.
        let note = match &ev {
            StreamEvent::End(r, tx) => self.tx_note(r.is_err(), tx),
            StreamEvent::Batch(_) => "",
        };
        if self.tab(id).is_none_or(|t| t.run != run) {
            if !note.is_empty() {
                match self.tab(id).filter(|t| t.running) {
                    Some(t) => t.said = Some(note.into()), // shown when the run that replaced this one ends
                    None => self.status = note.into(),
                }
            }
            return Task::none();
        }
        match ev {
            StreamEvent::Batch(b) => {
                self.rows_arrived(id, b);
                Task::none()
            }
            StreamEvent::End(r, _) => {
                let next = self.run_ended(id, r);
                if !note.is_empty() {
                    self.status = format!("{} \u{b7} {note}", self.status);
                }
                next
            }
        }
    }

    /// Takes in what a run did to the manual transaction, and says what the user must know of it.
    fn tx_note(&mut self, failed: bool, tx: &TxAfter) -> &'static str {
        let (TxAfter::Gone(c) | TxAfter::Broken(c)) = tx else { return "" };
        let Some(s) = self.sessions.iter_mut().find(|s| std::ptr::addr_eq(Arc::as_ptr(&s.conn), c.as_ptr())) else { return "" };
        if matches!(tx, TxAfter::Broken(_)) {
            return "the open transaction can only be rolled back now";
        }
        // (It went well: that was a COMMIT or ROLLBACK the user typed.)
        if std::mem::take(&mut s.pending) && failed { "no transaction is open now: uncommitted changes were rolled back" } else { "" }
    }

    fn rows_arrived(&mut self, id: u64, mut b: Batch) {
        let Some(t) = self.tab(id) else { return };
        if let Load::Replace { rows, .. } = &mut t.load {
            if rows.columns.is_empty() {
                rows.columns = b.columns;
            }
            rows.rows.append(&mut b.rows);
            self.status = format!("Loading... {} rows", rows.rows.len());
            return;
        }
        if !matches!(t.result, Some(Ok(_))) {
            t.result = Some(Ok(Arc::new(ResultSet { columns: b.columns, ..Default::default() })));
            t.scroll_y = 0.0;
        }
        if let Some(Ok(rs)) = t.result.as_mut() {
            let rs = Arc::make_mut(rs);
            rs.rows.extend(b.rows);
            // Not while appending: the columns would jump under the user, or lose a width they set.
            if rs.rows.len() <= 600 && matches!(t.load, Load::Fresh) {
                t.widths = grid::widths(rs);
            }
            self.status = format!("Loading... {} rows", rs.rows.len());
        }
    }

    fn run_ended(&mut self, id: u64, r: Result<StreamEnd, String>) -> Task<Msg> {
        let Some(t) = self.tab(id) else { return Task::none() };
        let cancelled = t.stop.as_ref().is_some_and(|s| s.pressed());
        t.running = false;
        t.stop = None;
        t.hold = cancelled || r.is_err();
        let said = t.said.take();
        let start = match std::mem::take(&mut t.load) {
            Load::Fresh => None,
            Load::Append(start) => Some(start),
            Load::Replace { rows, keep_selection } => {
                let kept = match &r {
                    _ if cancelled => Some("Cancelled".to_string()),
                    Err(e) => Some(format!("Could not load the rows: {e}")),
                    // Edits made meanwhile belong to the rows on screen, by position.
                    Ok(_) if !t.pending.is_empty() || t.editing.is_some() => Some("Kept the rows on screen: they have unsaved changes".to_string()),
                    Ok(_) => None,
                };
                if let Some(why) = kept {
                    self.status = said.map_or(why.clone(), |s| format!("{s} \u{b7} {why}"));
                    return Task::none();
                }
                t.swap_rows(rows, keep_selection);
                Some(0)
            }
        };
        let unkept = self.remember_run(id, &r, cancelled);
        let next = match r {
            Ok(end) => self.run_succeeded(id, end, start, cancelled),
            Err(e) => {
                self.run_failed(id, e, cancelled);
                Task::none()
            }
        };
        if let Some(s) = said {
            self.status = format!("{s} \u{b7} {}", self.status);
        }
        if let Some(why) = unkept {
            self.status = format!("{} \u{b7} {why}", self.status);
        }
        next
    }

    /// Puts the statement that ended into the history, if the user ran it. Returns why it could not be kept.
    fn remember_run(&mut self, id: u64, r: &Result<StreamEnd, String>, cancelled: bool) -> Option<String> {
        let t = self.tab(id)?;
        let (conn, started) = t.user_run.take()?;
        let (sql, n) = (t.sql.clone(), t.row_count() as u64);
        let stopped = || "Cancelled".to_string();
        let (ms, outcome) = match r {
            // A change that was done before Stop reached it stays done.
            Ok(end) => (end.elapsed_ms as u64, (Some(end.affected.unwrap_or(n)), (cancelled && end.affected.is_none()).then(stopped))),
            Err(e) => (started.elapsed().as_millis() as u64, (None, Some(if cancelled { stopped() } else { e.clone() }))),
        };
        self.remember(conn, sql, started, ms, outcome)
    }

    /// `start`: how many rows were there before this run, when it added to or replaced them.
    fn run_succeeded(&mut self, id: u64, end: StreamEnd, start: Option<usize>, cancelled: bool) -> Task<Msg> {
        let lang = self.tabs.iter().find(|t| t.id == id).map_or("SQL", |t| self.lang(t.session.as_deref()));
        let d = self.tabs.iter().find(|t| t.id == id).and_then(|t| t.session.as_deref()).map(|s| self.dialect(s)).unwrap_or_default();
        let Some(t) = self.tab(id) else { return Task::none() };
        let n = t.row_count();
        // A page is cut by the LIMIT in its SQL, so a full page means "maybe more".
        let paged = t.table.is_some() || start.is_some();
        let truncated = end.truncated || (paged && n.saturating_sub(start.unwrap_or(0)) >= t.asked);
        if let Some(Ok(rs)) = t.result.as_mut() {
            let rs = Arc::make_mut(rs);
            (rs.affected, rs.elapsed_ms, rs.truncated) = (end.affected, end.elapsed_ms, truncated);
        }
        // (A SELECT that changed something would do it again.)
        t.can_more = n < MAX_ROWS
            && if t.table.is_some() { truncated || cancelled } else { truncated && !cancelled && end.affected.is_none() && lang == "SQL" && fetch_more::pageable(&t.sql) };
        let more = match (truncated, t.can_more) {
            (false, _) => String::new(),
            _ if n >= MAX_ROWS => format!(" \u{b7} stopped at {MAX_ROWS} rows"),
            (true, true) => " \u{b7} more rows available".to_string(),
            (true, false) => format!(" \u{b7} stopped at {n} rows"),
        };
        let mut status = match end.affected {
            Some(k) => format!("{} affected \u{b7} {} ms{more}", count_of(k, "row"), end.elapsed_ms),
            None if cancelled => format!("Cancelled \u{b7} {} loaded", count_of(n as u64, "row")),
            None => format!("{} \u{b7} {} ms{more}", count_of(n as u64, "row"), end.elapsed_ms),
        };
        // Only a schema change needs the (expensive) metadata crawl; plain DML does not.
        let changed = t.session.clone().filter(|_| (end.affected.is_some() || matches!(lang, "CMD" | "JSON")) && sqlsplit::changes_schema(&t.sql, lang));
        // After USE and the like the open tables are others, of the same name: they show those before anybody edits them.
        let moved = t.session.clone().filter(|_| end.affected.is_some() && sqlsplit::moves(&t.sql, lang, d));
        // The next statement of a running script: (its number, how many there are, its text).
        let mut next = None;
        if cancelled {
            t.end_script();
        } else if let Some((done, total)) = t.script {
            match t.queue.pop_front() {
                Some(sql) => {
                    t.script = Some((done + 1, total));
                    next = Some((done + 2, total, sql));
                }
                None => {
                    t.script = None;
                    status = format!("Script finished \u{b7} {total} statements \u{b7} {status}");
                }
            }
        }
        self.status = status;
        let refreshed = Task::batch([changed.or_else(|| moved.clone()).map_or_else(Task::none, |s| self.refresh(&s)), moved.map_or_else(Task::none, |s| self.reload_tables(&s))]);
        let Some((k, total, sql)) = next else { return refreshed };
        let run = self.run_for_user(id, sql);
        self.status = format!("Script: running statement {k} of {total}...");
        Task::batch([refreshed, run])
    }

    fn run_failed(&mut self, id: u64, e: String, cancelled: bool) {
        let Some(t) = self.tab(id) else { return };
        let n = t.row_count();
        let script = t.script;
        t.end_script();
        let (status, shown) = match script {
            _ if cancelled => (format!("Cancelled \u{b7} {} loaded", count_of(n as u64, "row")), (n == 0).then(|| "Cancelled".to_string())),
            Some((done, total)) => (format!("Script stopped at statement {} of {total}: {e}", done + 1), Some(e)),
            None if n == 0 => ("Error".to_string(), Some(e)),
            None => (format!("Stopped after {n} rows: {e}"), None),
        };
        if let Some(e) = shown {
            t.result = Some(Err(e));
        }
        self.status = status;
    }

    /// Streams `run_sql`, which asks for up to `asked` rows, into the tab. `shown_sql` is what the user ran
    /// (kept for paging); `load` says where the rows go.
    pub(crate) fn start_stream(&mut self, tab_id: u64, shown_sql: String, run_sql: String, load: Load, asked: usize) -> Task<Msg> {
        let sql = run_sql;
        let sess = self.tab(tab_id).and_then(|t| t.session.clone());
        let Some((sess, conn)) = sess.as_deref().and_then(|n| self.session(n)).map(|s| (s.name.clone(), s.conn.clone())) else {
            self.status = self.not_connected(sess.as_deref());
            let why = self.status.clone();
            if let Some(t) = self.tab(tab_id) {
                t.running = false;
                t.end_script();
                // More rows for the ones on screen: those stay.
                if matches!(load, Load::Fresh) {
                    t.result = Some(Err(why));
                }
            }
            return Task::none();
        };
        // Manual commit: open the transaction before the first statement after a Commit / Rollback.
        // Not for rows read because the user scrolled: that must not leave a transaction open behind their back.
        let scrolled = self.tab(tab_id).is_some_and(|t| t.table.is_some()) && matches!(load, Load::Append(_) | Load::Replace { keep_selection: true, .. });
        let (begin, in_tx) = if scrolled { (None, false) } else { self.enter_tx(&sess) };
        let d = self.dialect(&sess);
        // Still running here, on a connection that was closed: its end will find another run in this tab.
        if let Some(t) = self.tab(tab_id).filter(|t| t.running)
            && let Some((conn, started)) = t.user_run.take()
        {
            let old = t.sql.clone();
            self.remember(conn, old, started, started.elapsed().as_millis() as u64, (None, Some("Another statement was run in its tab before it ended".into())));
        }
        let mut stop = Arc::new(Stop::default());
        let mut run = 0;
        self.status = if matches!(load, Load::Fresh) { "Running..." } else { "Loading rows..." }.into();
        if let Some(t) = self.tab(tab_id) {
            stop = t.new_run(&conn);
            run = t.run;
            t.reading_columns = false;
            if matches!(load, Load::Fresh) {
                t.can_more = false;
                t.result = None;
                t.selected = None;
                t.pending.clear();
            }
            t.load = load;
            t.asked = asked;
            t.hold = false;
            t.sql = shown_sql;
        }
        // Rows travel worker -> UI in batches over a small bounded channel: a slow UI slows the
        // driver down instead of buffering the whole result.
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        std::thread::spawn(move || {
            let mut tx_after = TxAfter::Same;
            let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut g = take_in_tx(&conn, begin, in_tx, &stop).inspect_err(|_| {
                    // (Busy: then the next statement finds out, see `Held`.)
                    if in_tx && conn.try_lock().is_ok_and(|mut g| !g.still_in_tx()) {
                        tx_after = TxAfter::Gone(Arc::downgrade(&conn));
                    }
                })?;
                // Also for rows that are not read for the transaction: they are read inside it all the same.
                let had_tx = g.tx;
                let r = g.stream(&sql, asked, &mut |b| {
                    if stop.pressed() || tx.blocking_send(StreamEvent::Batch(b)).is_err() {
                        std::ops::ControlFlow::Break(())
                    } else {
                        std::ops::ControlFlow::Continue(())
                    }
                });
                stop.done();
                if r.is_ok() {
                    g.ran(&sql);
                }
                if had_tx && !g.still_in_tx() {
                    tx_after = TxAfter::Gone(Arc::downgrade(&conn));
                } else if had_tx && (r.is_err() || stop.pressed()) && transaction::broken(g.as_mut(), d) {
                    tx_after = TxAfter::Broken(Arc::downgrade(&conn));
                }
                r.map_err(|e| e.to_string())
            }))
            .unwrap_or_else(|_| Err("driver crashed".to_string()));
            stop.done();
            let _ = tx.blocking_send(StreamEvent::End(out, tx_after));
        });
        let events = iced::futures::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|e| (e, rx)) });
        Task::run(events, move |ev| Msg::Editor(EditorMsg::Stream(tab_id, run, ev)))
    }
}

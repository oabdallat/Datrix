//! Streaming a result from its worker thread into the tab.

use crate::app::{App, Msg};
use crate::editor::{EditorMsg, sqlsplit};
use crate::results::grid;
use crate::sessions::{not_connected, take_in_tx};
use crate::tabs::model::Load;
use datrix_application::queries::fetch_more;
use datrix_core::{Batch, ResultSet, StreamEnd};
use iced::Task;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Rows one query run reads before it offers "Fetch more".
pub(crate) const ROW_LIMIT: usize = 100_000;

/// "Fetch more" and scrolling through a table stop here so they cannot exhaust memory.
pub(crate) const MAX_ROWS: usize = 1_000_000;

/// What the query worker thread sends back while a result streams in.
#[derive(Debug, Clone)]
pub(crate) enum StreamEvent {
    Batch(Batch),
    End(Result<StreamEnd, String>),
}

impl App {
    pub(super) fn stream_event(&mut self, id: u64, run: u64, ev: StreamEvent) -> Task<Msg> {
        if self.tab(id).is_none_or(|t| t.run != run) {
            return Task::none();
        }
        match ev {
            StreamEvent::Batch(b) => {
                self.rows_arrived(id, b);
                Task::none()
            }
            StreamEvent::End(r) => self.run_ended(id, r),
        }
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
        let cancelled = t.stop.as_ref().is_some_and(|f| f.load(Ordering::Relaxed));
        t.running = false;
        t.stop = None;
        t.hold = cancelled || r.is_err();
        let lost_tx = std::mem::take(&mut t.lost_tx);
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
        if cancelled && lost_tx {
            self.status.push_str(" \u{b7} the open transaction was rolled back");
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
        let Some(t) = self.tab(id) else { return Task::none() };
        let n = t.row_count();
        // A page is cut by the LIMIT in its SQL, so a full page means "maybe more".
        let paged = t.table.is_some() || start.is_some();
        let truncated = end.truncated || (paged && n.saturating_sub(start.unwrap_or(0)) >= t.asked);
        if let Some(Ok(rs)) = t.result.as_mut() {
            let rs = Arc::make_mut(rs);
            (rs.affected, rs.elapsed_ms, rs.truncated) = (end.affected, end.elapsed_ms, truncated);
        }
        t.can_more = n < MAX_ROWS
            && if t.table.is_some() { truncated || cancelled } else { truncated && !cancelled && lang == "SQL" && fetch_more::pageable(&t.sql) };
        let more = match (truncated, t.can_more) {
            (false, _) => String::new(),
            _ if n >= MAX_ROWS => format!(" \u{b7} stopped at {MAX_ROWS} rows"),
            (true, true) => " \u{b7} more rows available".to_string(),
            (true, false) => format!(" \u{b7} stopped at {n} rows"),
        };
        let mut status = match end.affected {
            Some(k) => format!("{k} row(s) affected \u{b7} {} ms", end.elapsed_ms),
            None if cancelled => format!("Cancelled \u{b7} {n} row(s) loaded"),
            None => format!("{n} row(s) \u{b7} {} ms{more}", end.elapsed_ms),
        };
        // Only a schema change needs the (expensive) metadata crawl; plain DML does not.
        let changed = t.session.clone().filter(|_| (end.affected.is_some() || lang == "CMD") && sqlsplit::changes_schema(&t.sql, lang));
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
        let refreshed = changed.map_or_else(Task::none, |s| self.refresh(&s));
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
            _ if cancelled => (format!("Cancelled \u{b7} {n} row(s) loaded"), (n == 0).then(|| "Cancelled".to_string())),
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
            self.status = not_connected(sess.as_deref());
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
        let stop = Arc::new(AtomicBool::new(false));
        let mut run = 0;
        self.status = if matches!(load, Load::Fresh) { "Running..." } else { "Loading rows..." }.into();
        if let Some(t) = self.tab(tab_id) {
            t.run += 1;
            run = t.run;
            t.running = true;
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
            t.stop = Some(stop.clone());
            t.ran_on = Arc::downgrade(&conn);
        }
        // Rows travel worker -> UI in batches over a small bounded channel: a slow UI slows the
        // driver down instead of buffering the whole result.
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        std::thread::spawn(move || {
            let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut g = take_in_tx(&conn, begin, in_tx, &stop)?;
                g.stream(&sql, asked, &mut |b| {
                    if stop.load(Ordering::Relaxed) || tx.blocking_send(StreamEvent::Batch(b)).is_err() {
                        std::ops::ControlFlow::Break(())
                    } else {
                        std::ops::ControlFlow::Continue(())
                    }
                })
                .map_err(|e| e.to_string())
            }))
            .unwrap_or_else(|_| Err("driver crashed".to_string()));
            let _ = tx.blocking_send(StreamEvent::End(out));
        });
        let events = iced::futures::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|e| (e, rx)) });
        Task::run(events, move |ev| Msg::Editor(EditorMsg::Stream(tab_id, run, ev)))
    }
}

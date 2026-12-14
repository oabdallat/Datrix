//! Streaming a result from its worker thread into the tab.

use crate::app::{App, Msg};
use crate::editor::{EditorMsg, sqlsplit};
use crate::results::grid;
use crate::sessions::transactions::begin_sql;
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
        let lang = self.tabs.iter().find(|t| t.id == id).map_or("SQL", |t| self.lang(t.session.as_deref()));
        let Some(t) = self.tab(id) else { return Task::none() };
        if t.run != run {
            return Task::none();
        }
        let cancelled = t.stop.as_ref().is_some_and(|f| f.load(Ordering::Relaxed));
        let mut refresh = None;
        let mut status: Option<String> = None;
        let mut next: Option<String> = None;
        let mut script_done: Option<usize> = None;
        match ev {
            StreamEvent::Batch(mut b) => {
                if let Load::Replace { rows, .. } = &mut t.load {
                    if rows.columns.is_empty() {
                        rows.columns = b.columns;
                    }
                    rows.rows.append(&mut b.rows);
                    self.status = format!("Loading... {} rows", rows.rows.len());
                    return Task::none();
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
                    status = Some(format!("Loading... {} rows", rs.rows.len()));
                }
            }
            StreamEvent::End(r) => {
                t.running = false;
                t.stop = None;
                t.hold = cancelled || r.is_err();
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
                            self.status = why;
                            return Task::none();
                        }
                        t.swap_rows(rows, keep_selection);
                        Some(0)
                    }
                };
                let n = match &t.result {
                    Some(Ok(rs)) => rs.rows.len(),
                    _ => 0,
                };
                match r {
                    Ok(end) => {
                        // A page is cut by the LIMIT in its SQL, so a full page means "maybe more".
                        let paged = t.table.is_some() || start.is_some();
                        let truncated = end.truncated || (paged && n.saturating_sub(start.unwrap_or(0)) >= t.asked);
                        if let Some(Ok(rs)) = t.result.as_mut() {
                            let rs = Arc::make_mut(rs);
                            (rs.affected, rs.elapsed_ms, rs.truncated) = (end.affected, end.elapsed_ms, truncated);
                        }
                        t.can_more = n < MAX_ROWS
                            && if t.table.is_some() { truncated || cancelled } else { truncated && !cancelled && lang == "SQL" && fetch_more::pageable(&t.sql) };
                        // Only a schema change needs the (expensive) metadata crawl; plain DML does not.
                        if end.affected.is_some() && sqlsplit::changes_schema(&t.sql, lang) {
                            refresh = t.session.clone();
                        }
                        if let Some((done, total)) = t.script {
                            if cancelled {
                                t.queue.clear();
                                t.script = None;
                            } else if let Some(n) = t.queue.pop_front() {
                                t.script = Some((done + 1, total));
                                next = Some(format!("{}\u{0}{}", done + 2, n));
                            } else {
                                t.script = None;
                                script_done = Some(total);
                            }
                        }
                        status = Some(match end.affected {
                            Some(k) => format!("{k} row(s) affected \u{b7} {} ms", end.elapsed_ms),
                            None if cancelled => format!("Cancelled \u{b7} {n} row(s) loaded"),
                            None => format!(
                                "{n} row(s) \u{b7} {} ms{}",
                                end.elapsed_ms,
                                if !truncated {
                                    String::new()
                                } else if n >= MAX_ROWS {
                                    format!(" \u{b7} stopped at {MAX_ROWS} rows")
                                } else if t.can_more {
                                    " \u{b7} more rows available".to_string()
                                } else {
                                    format!(" \u{b7} stopped at {n} rows")
                                }
                            ),
                        });
                    }
                    Err(e) if cancelled => {
                        t.queue.clear();
                        t.script = None;
                        status = Some(format!("Cancelled \u{b7} {n} row(s) loaded"));
                        if n == 0 {
                            t.result = Some(Err("Cancelled".into()));
                        }
                        let _ = e;
                    }
                    Err(e) => {
                        if let Some((done, total)) = t.script.take() {
                            t.queue.clear();
                            status = Some(format!("Script stopped at statement {} of {total}: {e}", done + 1));
                            t.result = Some(Err(e));
                            self.status = status.take().unwrap_or_default();
                            return Task::none();
                        }
                        status = Some("Error".to_string());
                        if n == 0 {
                            t.result = Some(Err(e));
                        } else {
                            status = Some(format!("Stopped after {n} rows: {e}"));
                        }
                    }
                }
            }
        }
        if let Some(s) = status {
            self.status = match script_done {
                Some(total) => format!("Script finished \u{b7} {total} statements \u{b7} {s}"),
                None => s,
            };
        }
        let refreshed = refresh.map_or_else(Task::none, |s| self.refresh(&s));
        match next {
            Some(packed) => {
                let (k, sql) = packed.split_once('\u{0}').map(|(k, q)| (k.to_string(), q.to_string())).unwrap_or_default();
                let total = self.tabs.iter().find(|t| t.id == id).and_then(|t| t.script).map_or(0, |s| s.1);
                let run = self.run_in_tab(id, sql);
                self.status = format!("Script: running statement {k} of {total}...");
                Task::batch([refreshed, run])
            }
            None => refreshed,
        }
    }

    /// Streams `run_sql`, which asks for up to `asked` rows, into the tab. `shown_sql` is what the user ran
    /// (kept for paging); `load` says where the rows go.
    pub(crate) fn start_stream(&mut self, tab_id: u64, shown_sql: String, run_sql: String, load: Load, asked: usize) -> Task<Msg> {
        let sql = run_sql;
        let Some(sess) = self.tab(tab_id).and_then(|t| t.session.clone()) else {
            if let Some(t) = self.tab(tab_id) {
                t.running = false;
                t.result = Some(Err("Not connected. Click a connection in the sidebar first.".into()));
            }
            return Task::none();
        };
        let Some(conn) = self.session(&sess).map(|s| s.conn.clone()) else { return Task::none() };
        // Manual commit: open the transaction before the first statement after a Commit / Rollback.
        // Not for rows read because the user scrolled: that must not leave a transaction open behind their back.
        let scrolled = self.tab(tab_id).is_some_and(|t| t.table.is_some()) && matches!(load, Load::Append(_) | Load::Replace { keep_selection: true, .. });
        let begin = match self.session(&sess) {
            _ if scrolled => None,
            Some(s) if s.manual && !s.pending => begin_sql(self.dialect(&sess)),
            _ => None,
        };
        if let Some(s) = self.sessions.iter_mut().find(|s| s.name == sess && !scrolled) {
            s.pending = s.manual;
        }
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
        }
        // Rows travel worker -> UI in batches over a small bounded channel: a slow UI slows the
        // driver down instead of buffering the whole result.
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        std::thread::spawn(move || {
            let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut g = conn.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(b) = begin {
                    g.execute(b, 1).map_err(|e| e.to_string())?;
                }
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

//! Importing a CSV file into a table.

use crate::app::{App, Msg};
use crate::results::transfer::TransferMsg;
use crate::sessions::{blocking, with_conn};
use datrix_application::commands::import_csv;
use iced::Task;
use std::sync::Arc;

impl App {
    pub(super) fn pick_import(&mut self) -> Task<Msg> {
        let id = self.active;
        let t = self.active_tab();
        let (Some(table), Some(s)) = (t.table.clone(), t.session.as_deref().and_then(|s| self.session(s))) else { return Task::none() };
        let (conn, known) = (s.conn.clone(), s.cols.get(&table).cloned());
        Task::perform(
            async move {
                let Some(f) = rfd::AsyncFileDialog::new().add_filter("CSV", &["csv", "tsv", "txt"]).pick_file().await else {
                    return Ok(None);
                };
                let path = f.path().to_path_buf();
                blocking(move || {
                    let len = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
                    if len > import_csv::MAX_FILE {
                        return Err(format!("file is larger than {} MB", import_csv::MAX_FILE >> 20));
                    }
                    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e} (UTF-8 expected)", path.display()))?;
                    let cols = match known {
                        Some(c) => c,
                        None => with_conn(&conn, |c| c.columns(&table))?,
                    };
                    let names: Vec<String> = cols.into_iter().map(|c| c.name).collect();
                    import_csv::parse_for_table(&text, &names).map(|p| Some(Arc::new(p)))
                })
                .await
            },
            move |r| Msg::Transfer(TransferMsg::ImportParsed(id, r)),
        )
    }

    pub(super) fn import_parsed(&mut self, id: u64, r: Result<Option<Arc<import_csv::Parsed>>, String>) -> Task<Msg> {
        match r {
            Ok(Some(p)) => {
                if let Some(t) = self.tab(id) {
                    t.import = Some(p);
                }
            }
            Ok(None) => {}
            Err(e) => self.status = format!("Import: {e}"),
        }
        Task::none()
    }

    pub(super) fn run_import(&mut self) -> Task<Msg> {
        let id = self.active;
        let t = self.active_tab();
        let (Some(table), Some(p), Some(sess)) = (t.table.clone(), t.import.clone(), t.session.clone()) else {
            return Task::none();
        };
        let Some(conn) = self.session(&sess).map(|s| s.conn.clone()) else { return Task::none() };
        let bs = self.dialect(&sess);
        // Manual-commit mode with work already pending: the import uses a savepoint inside it.
        let in_tx = self.session(&sess).is_some_and(|s| s.pending);
        self.status = format!("Importing {} rows...", p.rows.len());
        Task::perform(
            blocking(move || {
                let mut g = conn.lock().unwrap_or_else(|e| e.into_inner());
                import_csv::run(g.as_mut(), &table, &p, bs, in_tx)
            }),
            move |r| Msg::Transfer(TransferMsg::ImportDone(id, r)),
        )
    }

    pub(super) fn import_done(&mut self, id: u64, r: Result<(usize, bool), String>) -> Task<Msg> {
        let Some(t) = self.tab(id) else { return Task::none() };
        t.import = None;
        match r {
            Ok((n, atomic)) => {
                self.status = format!("Imported {n} rows{}", if atomic { "" } else { " (this driver has no transactions)" });
                self.rerun(id)
            }
            Err(e) => {
                self.status = format!("Import failed: {e}");
                Task::none()
            }
        }
    }
}

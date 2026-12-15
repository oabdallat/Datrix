//! Importing a CSV file into a table.

use crate::app::{App, Msg};
use crate::results::transfer::TransferMsg;
use crate::sessions::{blocking, take_in_tx, with_conn};
use crate::theme as th;
use crate::theme::txt as text;
use crate::widgets::{El, btn};
use datrix_application::commands::import_csv;
use datrix_core::TableRef;
use iced::widget::{container, row};
use iced::{Center, Fill, Task};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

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
        // Manual commit: the import is a savepoint inside the user's transaction.
        if self.refuse_busy(&sess) {
            return Task::none();
        }
        let (begin, in_tx) = self.enter_tx(&sess);
        self.status = format!("Importing {} rows...", p.rows.len());
        Task::perform(
            blocking(move || {
                let mut g = take_in_tx(&conn, begin, in_tx, &AtomicBool::new(false))?;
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
                let said = format!("Imported {n} rows{}", if atomic { "" } else { " (this driver has no transactions)" });
                t.said = Some(said.clone());
                self.status = said;
                self.rerun(id)
            }
            Err(e) => {
                self.status = format!("Import failed: {e}");
                Task::none()
            }
        }
    }
}

/// Asks before a parsed CSV file is written.
pub(crate) fn import_bar<'a>(p: &'a import_csv::Parsed, table: &'a TableRef) -> El<'a> {
    container(
        row![
            text(format!("Import {} rows into {table} ({})? Empty fields become NULL.", p.rows.len(), p.columns.join(", "))).size(12.5).width(Fill),
            btn("Import", Some(Msg::Transfer(TransferMsg::DoImport)), th::primary),
            btn("Cancel", Some(Msg::Transfer(TransferMsg::CancelImport)), th::subtle),
        ]
        .spacing(8)
        .align_y(Center),
    )
    .padding(10)
    .style(th::chrome)
    .into()
}

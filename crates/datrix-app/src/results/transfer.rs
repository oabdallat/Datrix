//! Exporting rows to a file.

use crate::app::{App, Msg};
use crate::editor::stream::MAX_ROWS;
use crate::sessions::{Conn, blocking};
use datrix_application::commands::import_csv;
use datrix_application::queries::data_tools::CopyFmt;
use datrix_application::queries::{browse_table, data_tools, export_result};
use datrix_core::{Dialect, ResultSet};
use iced::Task;
use std::sync::Arc;

/// Every row of a table view, read at export time: (connection, table, filter, sort).
type AllRows = (Conn, String, String, Vec<(String, bool)>);

#[derive(Debug, Clone)]
pub(crate) enum TransferMsg {
    StartImport,
    /// Sidebar: opens the table, then asks for the file.
    ImportTable(String, String),
    ImportParsed(u64, Result<Option<Arc<import_csv::Parsed>>, String>),
    DoImport,
    CancelImport,
    ImportDone(u64, Result<(usize, bool), String>),
    Export(Fmt),
    /// Export every row the table's filter selects, not just the page on screen.
    ExportAll(Fmt),
    /// Sidebar: export every row of a table without opening it.
    ExportTable(String, String, Fmt),
    Exported(Result<Option<String>, String>),
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Fmt {
    Csv,
    Json,
    Tsv,
    Sql,
    Markdown,
}

impl App {
    pub(crate) fn update_transfer(&mut self, msg: TransferMsg) -> Task<Msg> {
        match msg {
            TransferMsg::ImportTable(sess, table) => {
                let load = self.open_table(&sess, &table, "");
                Task::batch([load, self.update(Msg::Transfer(TransferMsg::StartImport))])
            }
            TransferMsg::StartImport => self.pick_import(),
            TransferMsg::ImportParsed(id, r) => self.import_parsed(id, r),
            TransferMsg::CancelImport => {
                let id = self.active;
                if let Some(t) = self.tab(id) {
                    t.import = None;
                }
                Task::none()
            }
            TransferMsg::DoImport => self.run_import(),
            TransferMsg::ImportDone(id, r) => self.import_done(id, r),
            TransferMsg::Export(fmt) => self.export(fmt, false),
            TransferMsg::ExportAll(fmt) => self.export(fmt, true),
            TransferMsg::ExportTable(sess, table, fmt) => {
                let Some(conn) = self.session(&sess).map(|s| s.conn.clone()) else { return Task::none() };
                let d = self.dialect(&sess);
                self.save_rows(fmt, table.clone(), table.clone(), d, Err((conn, table, String::new(), vec![])))
            }
            TransferMsg::Exported(r) => {
                match r {
                    Ok(Some(m)) => self.status = m,
                    Ok(None) => self.status = "Export cancelled".into(),
                    Err(e) => self.status = format!("Export failed: {e}"),
                }
                Task::none()
            }
        }
    }

    /// Saves the active result to a file. With `all`, a table tab runs its filter again without the page limit.
    fn export(&mut self, fmt: Fmt, all: bool) -> Task<Msg> {
        let t = self.active_tab();
        let Some(Ok(shown)) = t.result.clone() else { return Task::none() };
        let d = t.session.as_deref().map(|s| self.dialect(s)).unwrap_or_default();
        // The whole table, in the sort the user chose: asked of the database again, in the background.
        let source = match (all, &t.table, t.session.as_deref().and_then(|s| self.session(s))) {
            (true, Some(tb), Some(s)) => Err((s.conn.clone(), tb.clone(), t.browse.filter.clone(), t.order.as_slice().to_vec())),
            _ => Ok(shown),
        };
        let table = t.table.clone().unwrap_or_else(|| "results".to_string());
        self.save_rows(fmt, table, "results".into(), d, source)
    }

    /// Asks where, then writes rows to a file: a loaded result, or every row of a table view (read only after the
    /// file is chosen): (connection, table, filter, sort). `table` names the target of INSERT statements, `stem` the suggested file.
    fn save_rows(&mut self, fmt: Fmt, table: String, stem: String, d: Dialect, source: Result<Arc<ResultSet>, AllRows>) -> Task<Msg> {
        let ext = match fmt {
            Fmt::Csv => "csv",
            Fmt::Json => "json",
            Fmt::Tsv => "tsv",
            Fmt::Sql => "sql",
            Fmt::Markdown => "md",
        };
        let name = format!("{}.{ext}", stem.replace(['/', '\\', ':'], "_"));
        self.status = if source.is_err() { "Exporting every row...".into() } else { "Exporting...".into() };
        Task::perform(
            async move {
                let Some(f) = rfd::AsyncFileDialog::new().set_file_name(name).add_filter(ext, &[ext]).save_file().await else {
                    return Ok(None);
                };
                let path = f.path().to_path_buf();
                blocking(move || {
                    let (rs, capped) = match source {
                        Err((conn, tb, filter, order)) => {
                            let mut g = conn.lock().unwrap_or_else(|e| e.into_inner());
                            let rs = browse_table::read_all(g.as_mut(), &tb, d, &filter, &order, MAX_ROWS).map_err(|e| e.to_string())?;
                            let capped = rs.truncated;
                            (rs, capped)
                        }
                        Ok(shown) => ((*shown).clone(), false),
                    };
                    let text = |f: CopyFmt| {
                        let (rows, cols): (Vec<usize>, Vec<usize>) = ((0..rs.rows.len()).collect(), (0..rs.columns.len()).collect());
                        data_tools::copy_text(&rs, &rows, &cols, f, true, Some((&table, d)))
                    };
                    let data = match fmt {
                        Fmt::Csv => export_result::csv(&rs),
                        Fmt::Json => export_result::json(&rs),
                        Fmt::Tsv => text(CopyFmt::Tsv),
                        Fmt::Sql => text(CopyFmt::Insert) + "\n",
                        Fmt::Markdown => text(CopyFmt::Markdown) + "\n",
                    };
                    std::fs::write(&path, data).map_err(|e| format!("{}: {e}", path.display()))?;
                    let note = if capped { format!(" (stopped at the {MAX_ROWS} row limit)") } else { String::new() };
                    Ok(Some(format!("Exported {} row(s) to {}{note}", rs.rows.len(), path.display())))
                })
                .await
            },
            |v| Msg::Transfer(TransferMsg::Exported(v)),
        )
    }
}

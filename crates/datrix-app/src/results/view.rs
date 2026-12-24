//! View of the results: grid, strip, action bar and table structure.

use crate::app::{App, Msg};
use crate::editor::EditorMsg;
use crate::editor::stream::ROW_LIMIT;
use crate::icons::{Ico, Tone, icon};
use crate::menu::{MenuMsg, Target};
use crate::results::edits::EditsMsg;
use crate::results::transfer::TransferMsg;
use crate::results::{ResTab, ResultsMsg, grid};
use crate::tabs::model::Tab;
use crate::theme as th;
use crate::theme::txt as text;
use crate::widgets::{El, READ_ONLY, count_of, empty, sbtn, section, small, small_btn, tip};
use datrix_application::queries::data_tools;
use datrix_core::{ColumnInfo, ResultSet};
use iced::widget::text::{self};
use iced::widget::{Column, Row, Space, button, column, container, row, scrollable};
use iced::{Center, Fill, Length, Padding};

/// What a multi-cell selection holds, spreadsheet style: the numbers add up in the status bar.
pub(crate) fn sel_info(tab: &Tab, rs: &ResultSet) -> Option<String> {
    let (r0, c0, r1, c1) = tab.span().filter(|&(r0, c0, r1, c1)| (r0, c0) != (r1, c1))?;
    let cells = (r1 - r0 + 1) * (c1 - c0 + 1);
    if cells > 200_000 {
        return Some(format!("{cells} cells"));
    }
    let last = r1.min(rs.rows.len().saturating_sub(1));
    let st = data_tools::stats(rs.rows.get(r0..=last).unwrap_or_default().iter().flat_map(|row| row.get(c0..=c1.min(row.len().saturating_sub(1))).unwrap_or_default().iter()));
    Some(if st.numbers > 0 {
        format!(
            "{cells} cells \u{b7} sum {} \u{b7} avg {} \u{b7} min {} \u{b7} max {}",
            data_tools::fmt_num(st.sum),
            data_tools::fmt_num(st.avg().unwrap_or(0.0)),
            data_tools::fmt_num(st.min),
            data_tools::fmt_num(st.max)
        )
    } else {
        format!("{cells} cells")
    })
}

impl App {
    /// The rows of the tab, or why there are none.
    pub(crate) fn result_pane<'a>(&'a self, tab: &'a Tab) -> El<'a> {
        let on_input: &dyn Fn(String) -> Msg = &|s| Msg::Edits(EditsMsg::EditText(s));
        let known = tab.table.as_ref().zip(tab.session.as_deref().and_then(|s| self.session(s))).and_then(|(tb, s)| s.cols.get(tb));
        let cols: Vec<Option<&ColumnInfo>> = match (known, &tab.result) {
            (Some(known), Some(Ok(rs))) => rs.columns.iter().map(|c| known.iter().find(|x| &x.name == c)).collect(),
            _ => vec![],
        };
        let types: Vec<String> = cols.iter().map(|c| c.map(|c| c.data_type.clone()).unwrap_or_default()).collect();
        let pks: Vec<bool> = cols.iter().map(|c| c.is_some_and(|c| c.primary_key)).collect();
        match &tab.result {
            None if tab.running => empty("Running...", "Rows appear as they arrive."),
            None if tab.session.is_none() => empty("Not connected", "Pick a connection in the sidebar, or create one with New connection."),
            None if tab.session.as_deref().is_some_and(|s| self.session(s).is_none()) => empty("Not connected", "This tab belongs to a connection that is not open. Connect to run it."),
            None => empty("Ready", match self.lang(tab.session.as_deref()) {
                "CMD" => "Write a command and press Ctrl + Enter, or click a key in the sidebar.",
                "JSON" => "Write a command like {\"find\": \"users\"} and press Ctrl + Enter, or click a collection in the sidebar.",
                _ => "Write a query and press Ctrl + Enter, or right-click a table in the sidebar.",
            }),
            Some(Err(e)) => container(scrollable(container(text(e.clone()).size(12.5)).padding([8, 12]).width(Fill).style(th::banner(false))).style(th::scroll)).padding(12).into(),
            Some(Ok(rs)) if rs.columns.is_empty() => empty("Statement executed", "It returned no rows."),
            Some(Ok(rs)) => {
                let edit = tab.editing.map(|(r, c)| grid::Edit { row: r, col: c, value: &tab.edit, on_input, submit: Msg::Edits(EditsMsg::Apply(false)) });
                let gutter: &dyn Fn(usize) -> Msg = &|v| Msg::Results(ResultsMsg::SelectRow(v));
                let ctx: &dyn Fn(usize, usize) -> Msg = &|a, b| Msg::Results(ResultsMsg::CellMenu(a, b));
                let sort: &dyn Fn(usize) -> Msg = &|v| Msg::Results(ResultsMsg::SortCycle(v));
                let hooks = grid::Hooks {
                    span: tab.span(),
                    on_gutter: gutter,
                    on_ctx: Some(ctx),
                    on_sort: tab.table.is_some().then_some(sort),
                    order: tab.order.as_ref().map(|(c, d)| (c.as_str(), *d)),
                };
                // Reading cells (select, copy, record view, value panel) works on any result; editing needs a table.
                let cb: &dyn Fn(usize, usize) -> Msg = &|a, b| Msg::Results(ResultsMsg::SelectCell(a, b));
                let main: El = if tab.record {
                    self.record_view(tab, rs, &types, &pks)
                } else {
                    grid::view(rs, &tab.widths, tab.scroll_y, tab.view_h, |v| Msg::Results(ResultsMsg::Scrolled(v)), Some(cb), tab.selected, edit, &types, &pks, &tab.pending, &|v| Msg::Results(ResultsMsg::ColStart(v)), &|v| Msg::Results(ResultsMsg::ColMenu(v)), hooks)
                };
                let main: El = match tab.no_rows() {
                    Some(why) => iced::widget::stack![main, empty("No rows", why)].into(),
                    None => main,
                };
                if tab.panel {
                    row![container(main).width(Fill).height(Fill), th::vline(), self.value_panel(tab, rs, &types)].into()
                } else {
                    main
                }
            }
        }
    }

    /// The tab shows its rows, not its structure, the messages or the history: the tools for rows apply.
    fn rows_page(&self, tab: &Tab) -> bool {
        self.results.tab == ResTab::Results && !tab.shows_structure()
    }

    /// The Messages page: what the last run said.
    pub(crate) fn messages_view<'a>(&'a self, tab: &'a Tab) -> El<'a> {
        let mut lines = Column::new().spacing(4).padding(12);
        match &tab.result {
            Some(Err(e)) => lines = lines.push(text(e.clone()).size(12).font(th::mono()).style(th::t_danger)),
            Some(Ok(rs)) => lines = lines.push(text(format!("{} rows returned in {} ms.", rs.rows.len(), rs.elapsed_ms)).size(12).font(th::mono()).style(th::t_dim)),
            None => {}
        }
        lines = lines.push(text(self.status.clone()).size(12).font(th::mono()).style(th::t_faint));
        scrollable(lines).style(th::scroll).width(Fill).height(Fill).into()
    }

    /// Results strip (32px): tabs on the left, status and export on the right.
    pub(crate) fn results_strip<'a>(&'a self, tab: &'a Tab) -> El<'a> {
        let rtab = |t: ResTab, name: &'static str| -> El<'_> {
            let on = self.results.tab == t;
            let inner = container(button(container(text(name).size(12.5)).height(30).align_y(Center)).on_press(Msg::Results(ResultsMsg::ResTab(t))).padding([0, 12]).style(th::utab(on))).style(th::strip);
            container(inner).padding(Padding { top: 0.0, right: 0.0, bottom: 2.0, left: 0.0 }).style(th::accent_band(on)).into()
        };
        let mut strip = row![rtab(ResTab::Results, "Results"), rtab(ResTab::Messages, "Messages"), rtab(ResTab::History, "History"), Space::new().width(Fill)].spacing(0).align_y(Center);
        if self.rows_page(tab) && let Some(Ok(rs)) = &tab.result && !rs.columns.is_empty() {
            let rows_txt = match tab.total {
                Some(n) if n as usize > rs.rows.len() => format!("{} of {n} rows in {} ms", rs.rows.len(), rs.elapsed_ms),
                _ if tab.table.is_some() && tab.can_more => format!("{}+ rows in {} ms", rs.rows.len(), rs.elapsed_ms),
                _ => format!("{} in {} ms", count_of(rs.rows.len() as u64, "row"), rs.elapsed_ms),
            };
            // The smallest windows need the room for the other buttons; the status bar has the number of rows too.
            let roomy = self.window.size.width - self.sidebar.width > 480.0;
            if roomy {
                strip = strip.push(container(Space::new()).width(7).height(7).style(th::dot(true))).push(Space::new().width(6)).push(text(rows_txt).size(11.5).style(th::t_dim).wrapping(text::Wrapping::None)).push(Space::new().width(10));
            }
            if roomy && tab.table.is_some() && tab.total.is_none() && tab.can_more {
                strip = strip.push(tip(sbtn(Ico::Hash, Tone::Ink, "Count", Some(Msg::Results(ResultsMsg::CountRows)), th::subtle), "Count every row the table (with its filter) holds")).push(Space::new().width(6));
            }
            // A table tab loads on scroll; it only needs the button after that failed or was stopped.
            if tab.can_more && !tab.running && (tab.table.is_none() || tab.hold) {
                let label = if tab.table.is_some() { "Load more".to_string() } else { format!("Fetch more (+{ROW_LIMIT})") };
                strip = strip.push(sbtn(Ico::Download, Tone::Ink, label, Some(Msg::Editor(EditorMsg::FetchMore)), th::subtle)).push(Space::new().width(6));
            }
            let menu = self.menu.is_some();
            strip = if self.narrow_page() {
                // 22px icon buttons: a snapped half-screen window has no room for the labelled ones.
                strip
                    .push(small(Ico::Eye, "Show the selected cell's whole value \u{b7} F7", Msg::Results(ResultsMsg::TogglePanel), false))
                    .push(small(Ico::Layers, "Show one row as a form", Msg::Results(ResultsMsg::ToggleRecord), false))
                    .push(export_button(small_btn(Ico::Export, Msg::Menu(MenuMsg::Open(Target::Export)), false), menu))
            } else {
                strip
                    .push(tip(sbtn(Ico::Eye, Tone::Ink, "Value", Some(Msg::Results(ResultsMsg::TogglePanel)), if tab.panel { th::primary } else { th::subtle }), "Show the selected cell's whole value \u{b7} F7"))
                    .push(Space::new().width(6))
                    .push(tip(sbtn(Ico::Layers, Tone::Ink, "Record", Some(Msg::Results(ResultsMsg::ToggleRecord)), if tab.record { th::primary } else { th::subtle }), "Show one row as a form"))
                    .push(Space::new().width(6))
                    .push(export_button(sbtn(Ico::Export, Tone::Ink, "Export", Some(Msg::Menu(MenuMsg::Open(Target::Export))), th::subtle), menu))
            };
        }
        column![container(strip).height(32).padding(Padding { top: 0.0, right: 8.0, bottom: 0.0, left: 0.0 }).width(Fill).align_y(Center).style(th::strip), th::hline()].into()
    }

    /// Action bar (36px): the staged edits while there are any, else what can be done to a table's rows.
    pub(crate) fn action_bar<'a>(&self, tab: &'a Tab) -> El<'a> {
        let editing_col = match (tab.editing, &tab.result) {
            (Some((_, c)), Some(Ok(rs))) => rs.columns.get(c).map(String::as_str),
            _ => None,
        };
        let typed = tab.editing.is_some_and(|(r, c)| tab.edit != tab.current(r, c) && !tab.pending.contains_key(&(r, c)));
        let staged = tab.pending.len() + usize::from(typed);
        let bar = if editing_col.is_some() || staged > 0 {
            edits_bar(editing_col, staged)
        } else if tab.table.is_some() && self.rows_page(tab) {
            rows_bar(tab, self.read_only(tab.session.as_deref()))
        } else if let Some((_, id)) = self.doc_source(tab) {
            docs_bar(tab, self.read_only(tab.session.as_deref()), id.is_some())
        } else {
            return Space::new().height(0).into();
        };
        column![container(bar).height(36).padding([0, 10]).width(Fill).align_y(Center).style(th::chrome), th::hline()].into()
    }

    /// Structure of a table tab: its columns with type, nullability and key.
    pub(crate) fn structure_view<'a>(&'a self, tab: &'a Tab) -> El<'a> {
        let cols = tab.session.as_deref().and_then(|s| self.session(s)).and_then(|s| tab.table.as_ref().and_then(|t| s.cols.get(t)));
        let Some(cols) = cols else { return empty("Loading columns...", "") };
        let line = |a: El<'a>, b: El<'a>, c: El<'a>, d: El<'a>| -> El<'a> {
            row![container(a).width(Length::FillPortion(3)), container(b).width(Length::FillPortion(3)), container(c).width(90), container(d).width(90)].spacing(12).align_y(Center).into()
        };
        let mut col = Column::new().push(container(line(section("Column").into(), section("Type").into(), section("Null").into(), section("Key").into())).height(28).padding([0, 14]).align_y(Center).style(th::strip)).push(th::hline());
        for c in cols {
            col = col.push(
                container(line(
                    text(c.name.clone()).size(12.5).font(th::medium()).into(),
                    text(c.data_type.clone()).size(11.5).font(th::mono()).style(th::t_dim).into(),
                    text(if c.nullable { "yes" } else { "no" }).size(12).style(th::t_dim).into(),
                    if c.primary_key { text("PK").size(10).font(th::semibold()).style(th::t_warn).into() } else { Space::new().into() },
                ))
                .height(th::ROW)
                .padding([0, 14])
                .align_y(Center),
            );
            col = col.push(container(Space::new()).width(Fill).height(1).style(th::divider_grid));
        }
        scrollable(col).style(th::scroll).width(Fill).height(Fill).into()
    }
}

/// Without its hint while a menu is open: that would cover the first items.
fn export_button<'a>(b: button::Button<'a, Msg>, menu_open: bool) -> El<'a> {
    if menu_open { b.into() } else { tip(b, "Save the rows as CSV, JSON, TSV, SQL or Markdown") }
}

/// The cell being edited and the buttons for staged edits.
fn edits_bar<'a>(editing_col: Option<&str>, staged: usize) -> Row<'a, Msg> {
    let mut bar = row![].spacing(8).align_y(Center);
    if let Some(col) = editing_col {
        bar = bar.push(icon(Ico::Edit, 14.0, Tone::Accent)).push(text(format!("Editing {col}")).size(12.5).font(th::medium()));
        bar = bar.push(sbtn(Ico::Trash, Tone::Ink, "Set NULL", Some(Msg::Edits(EditsMsg::Apply(true))), th::subtle));
        if staged == 0 {
            bar = bar.push(text("Enter keeps the change, Esc undoes it").size(11.5).style(th::t_faint));
        }
    }
    if staged > 0 {
        bar = bar.push(text(format!("{staged} unsaved {}", if staged == 1 { "change" } else { "changes" })).size(12).font(th::medium()).style(th::t_warn));
        bar = bar.push(sbtn(Ico::Check, Tone::OnAccent, "Save", Some(Msg::Edits(EditsMsg::SaveEdits)), th::primary));
        bar = bar.push(tip(sbtn(Ico::Script, Tone::Ink, "Preview SQL", Some(Msg::Edits(EditsMsg::PreviewEdits)), th::subtle), "Open the UPDATE statements these edits will run, without running them"));
        bar = bar.push(sbtn(Ico::Close, Tone::Ink, "Cancel", Some(Msg::Edits(EditsMsg::DiscardEdits)), th::subtle));
    }
    bar
}

/// A new document, and editing or deleting the selected ones, for the documents of a MongoDB `find`. `keyed`: the rows
/// have their `_id`, which every write names its document by.
fn docs_bar(tab: &Tab, locked: bool, keyed: bool) -> Row<'_, Msg> {
    let on = |m: Msg| (!locked).then_some(m);
    let why = |b: button::Button<'static, Msg>| -> El<'static> { if locked { tip(b, READ_ONLY) } else { b.into() } };
    let mut bar = row![].spacing(8).align_y(Center);
    bar = bar.push(why(sbtn(Ico::AddRow, Tone::Ink, "Document", on(Msg::Edits(EditsMsg::NewDocument)), th::subtle)));
    if tab.selected.is_some() && keyed {
        let n = tab.span().map_or(1, |(r0, _, r1, _)| r1 - r0 + 1);
        if n == 1 {
            bar = bar.push(why(sbtn(Ico::Edit, Tone::Ink, "Edit document", on(Msg::Edits(EditsMsg::EditDocument)), th::subtle)));
        }
        let what = if n > 1 { format!("{n} documents") } else { "document".to_string() };
        bar = bar.push(why(sbtn(Ico::Trash, Tone::OnAccent, if tab.confirm_delete { format!("Click again to delete {what}") } else { format!("Delete {what}") }, on(Msg::Edits(EditsMsg::DeleteRow)), th::danger)));
    } else if !keyed {
        bar = bar.push(text("Without the _id column the documents cannot be edited").size(11.5).style(th::t_faint));
    }
    bar
}

/// Inserting, importing and deleting rows, and the SQL behind the table while the editor is hidden.
fn rows_bar(tab: &Tab, locked: bool) -> Row<'_, Msg> {
    let on = |m: Msg| (!locked).then_some(m);
    let why = |b: button::Button<'static, Msg>| -> El<'static> { if locked { tip(b, READ_ONLY) } else { b.into() } };
    let mut bar = row![].spacing(8).align_y(Center);
    bar = bar
        .push(why(sbtn(Ico::AddRow, Tone::Ink, "Row", on(Msg::Edits(EditsMsg::StartInsert)), th::subtle)))
        .push(why(sbtn(Ico::Upload, Tone::Ink, "Import CSV", on(Msg::Transfer(TransferMsg::StartImport)), th::subtle)));
    if tab.selected.is_some() {
        let n = tab.span().map_or(1, |(r0, _, r1, _)| r1 - r0 + 1);
        let what = if n > 1 { format!("{n} rows") } else { "row".to_string() };
        bar = bar.push(why(sbtn(Ico::Trash, Tone::OnAccent, if tab.confirm_delete { format!("Click again to delete {what}") } else { format!("Delete {what}") }, on(Msg::Edits(EditsMsg::DeleteRow)), th::danger)));
    }
    if !tab.show_sql {
        let one_line: String = tab.sql.split_whitespace().collect::<Vec<_>>().join(" ");
        let preview: String = if one_line.chars().count() > 90 { format!("{}...", one_line.chars().take(90).collect::<String>()) } else { one_line };
        bar = bar.push(container(tip(
            button(text(preview).size(11.5).font(th::mono()).wrapping(text::Wrapping::None).style(th::t_faint)).on_press(Msg::Editor(EditorMsg::ToggleSql)).padding([3, 8]).style(th::ghost),
            "Show the SQL behind this view",
        ))
        .width(Fill)
        .clip(true));
    }
    if tab.show_sql {
        bar = bar.push(Space::new().width(Fill));
    }
    bar
}

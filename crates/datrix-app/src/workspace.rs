//! The page of a query or table tab: toolbar, SQL editor and results.

use crate::app::{App, Msg};
use crate::editor::EditorMsg;
use crate::editor::stream::ROW_LIMIT;
use crate::editor::view::{EDITOR_ID, EDITOR_LH, focused, hint_key};
use crate::icons::{Ico, Tone, icon};
use crate::menu::{MenuMsg, Target};
use crate::results::edits::EditsMsg;
use crate::results::transfer::TransferMsg;
use crate::results::{ResTab, ResultsMsg, TableView, grid};
use crate::theme as th;
use crate::theme::txt as text;
use crate::widgets::{El, btn, empty, input, one_line, sbtn, segmented, small, tip};
use iced::keyboard::key::Named;
use iced::widget::text::{self};
use iced::widget::{Column, Space, button, column, container, mouse_area, row, scrollable, text_editor};
use iced::{Center, Fill, Padding, keyboard};

impl App {
    pub(crate) fn workspace(&self) -> El<'_> {
        if self.home {
            return self.home_view();
        }
        let tab = self.active_tab();
        let has_sel = tab.editor.selection().is_some_and(|s| !s.trim().is_empty());
        // A half-screen window (Snap) leaves too little room for every toolbar label.
        let narrow = self.window.size.width - self.sidebar.width < 640.0;

        // --- toolbar (36px): run buttons for queries, Data / Structure and the WHERE filter for tables
        let sql_toggle = tip(
            button(row![icon(if tab.show_sql { Ico::Down } else { Ico::Right }, 12.0, Tone::Dim), text(self.lang(tab.session.as_deref())).size(12)].spacing(5).align_y(Center))
                .on_press(Msg::Editor(EditorMsg::ToggleSql))
                .padding([4, 10])
                .style(th::ghost),
            if tab.show_sql { "Hide the SQL editor to give the results more room" } else { "Show the SQL editor" },
        );
        let toolbar: El = if tab.table.is_some() {
            let filter = input("WHERE  e.g. total > 100", &tab.filter).font(th::mono()).on_input(|s| Msg::Results(ResultsMsg::TableFilter(s))).on_submit(Msg::Results(ResultsMsg::ApplyFilter)).width(Fill);
            let mut t = row![segmented(&[(TableView::Data, "Data"), (TableView::Structure, "Structure")], tab.view, |v| Msg::Results(ResultsMsg::TableView(v)))].spacing(8).align_y(Center);
            if tab.view == TableView::Data {
                t = t
                    // Portion 4 against the spacer's 1, so the filter takes the room before the spacer does.
                    .push(container(filter).max_width(420).width(iced::Length::FillPortion(4)))
                    .push(if tab.running { small(Ico::Stop, "Stop loading", Msg::Editor(EditorMsg::CancelRun), false) } else { small(Ico::Refresh, "Refresh", Msg::Results(ResultsMsg::Refresh), false) });
                if !narrow {
                    t = t.push(tip(container(input("Find in rows", &tab.find).on_input(|s| Msg::Results(ResultsMsg::FindText(s))).on_submit(Msg::Results(ResultsMsg::FindNext))).width(150), "Enter jumps to the next cell containing this text (loaded rows)"));
                }
            }
            let t = t.push(Space::new().width(Fill)).push(sql_toggle);
            column![container(t).height(36).padding([0, 10]).width(Fill).align_y(Center).style(th::chrome), th::hline()].into()
        } else {
            let mut t = row![].spacing(6).align_y(Center);
            if tab.running {
                t = t.push(tip(sbtn(Ico::Stop, Tone::OnAccent, "Stop", Some(Msg::Editor(EditorMsg::CancelRun)), th::danger), "Stop the running statement"));
            } else {
                t = t
                    .push(tip(
                        sbtn(Ico::Play, Tone::OnAccent, if has_sel { "Run selection" } else { "Run" }, Some(Msg::Editor(EditorMsg::Run)), th::primary),
                        "Run the selection, or the statement under the cursor \u{b7} Ctrl+Enter",
                    ))
                    .push(tip(sbtn(Ico::Script, Tone::Ink, if narrow { "" } else { "Run script" }, Some(Msg::Editor(EditorMsg::RunScript)), th::subtle), "Run every statement, in order \u{b7} Alt+X"));
                // Only where Datrix can ask for a plan (not on a Redis console, ODBC, JDBC...).
                if self.explain_prefix(tab.session.as_deref()).is_some() || tab.session.is_none() {
                    t = t.push(tip(sbtn(Ico::Eye, Tone::Ink, if narrow { "" } else { "Explain" }, Some(Msg::Editor(EditorMsg::Explain)), th::subtle), "Show the query plan"));
                }
            }
            let who: El = match tab.session.as_deref() {
                Some(s) => row![container(Space::new()).width(7).height(7).style(th::dot(true)), one_line(text(s).size(12).style(th::t_dim), if narrow { 120.0 } else { 200.0 })].spacing(6).align_y(Center).into(),
                None => text("Not connected").size(12).style(th::t_faint).into(),
            };
            t = t.push(container(Space::new()).width(1).height(16).style(th::divider)).push(who);
            t = t.push(Space::new().width(Fill)).push(sql_toggle);
            column![container(t).height(36).padding([0, 10]).width(Fill).align_y(Center).style(th::chrome), th::hline()].into()
        };

        // --- results
        let has_rows = matches!(&tab.result, Some(Ok(rs)) if !rs.columns.is_empty());
        let on_input: &dyn Fn(String) -> Msg = &|s| Msg::Edits(EditsMsg::EditText(s));
        let types: Vec<String> = match (&tab.table, &tab.result, tab.session.as_deref().and_then(|s| self.session(s))) {
            (Some(tb), Some(Ok(rs)), Some(s)) => rs.columns.iter().map(|c| s.cols.get(tb).and_then(|v| v.iter().find(|x| &x.name == c)).map(|x| x.data_type.clone()).unwrap_or_default()).collect(),
            _ => vec![],
        };
        let pks: Vec<bool> = match (&tab.table, &tab.result, tab.session.as_deref().and_then(|s| self.session(s))) {
            (Some(tb), Some(Ok(rs)), Some(s)) => rs.columns.iter().map(|c| s.cols.get(tb).and_then(|v| v.iter().find(|x| &x.name == c)).is_some_and(|x| x.primary_key)).collect(),
            _ => vec![],
        };
        let results: El = match &tab.result {
            None if tab.running => empty("Running...", "Rows appear as they arrive."),
            None if tab.session.is_none() => empty("Not connected", "Pick a connection in the sidebar, or create one with New connection."),
            None => empty("Ready", "Write a query and press Ctrl + Enter, or right-click a table in the sidebar."),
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
                if tab.panel {
                    row![container(main).width(Fill).height(Fill), th::vline(), self.value_panel(tab, rs, &types)].into()
                } else {
                    main
                }
            }
        };
        // Structure lists columns, not rows: the row actions (count, export, + Row...) are hidden there.
        let structure = tab.table.is_some() && tab.view == TableView::Structure;
        let results: El = match self.results.tab {
            ResTab::Results if structure => self.structure_view(tab),
            ResTab::Results => results,
            ResTab::Messages => {
                let mut lines = Column::new().spacing(4).padding(12);
                match &tab.result {
                    Some(Err(e)) => lines = lines.push(text(e.clone()).size(12).font(th::mono()).style(th::t_danger)),
                    Some(Ok(rs)) => lines = lines.push(text(format!("{} rows returned in {} ms.", rs.rows.len(), rs.elapsed_ms)).size(12).font(th::mono()).style(th::t_dim)),
                    None => {}
                }
                lines = lines.push(text(self.status.clone()).size(12).font(th::mono()).style(th::t_faint));
                scrollable(lines).style(th::scroll).width(Fill).height(Fill).into()
            }
        };

        // --- results strip (32px): tabs on the left, status and export on the right
        let rtab = |t: ResTab, name: &'static str| -> El<'_> {
            let on = self.results.tab == t;
            let inner = container(button(container(text(name).size(12.5)).height(30).align_y(Center)).on_press(Msg::Results(ResultsMsg::ResTab(t))).padding([0, 12]).style(th::utab(on))).style(th::strip);
            container(inner).padding(Padding { top: 0.0, right: 0.0, bottom: 2.0, left: 0.0 }).style(th::accent_band(on)).into()
        };
        let mut strip = row![rtab(ResTab::Results, "Results"), rtab(ResTab::Messages, "Messages"), Space::new().width(Fill)].spacing(0).align_y(Center);
        if has_rows && !structure && let Some(Ok(rs)) = &tab.result {
            let rows_txt = match tab.total {
                Some(n) if n as usize > rs.rows.len() => format!("{} of {n} rows in {} ms", rs.rows.len(), rs.elapsed_ms),
                _ if tab.table.is_some() && tab.can_more => format!("{}+ rows in {} ms", rs.rows.len(), rs.elapsed_ms),
                _ => format!("{} {} in {} ms", rs.rows.len(), if rs.rows.len() == 1 { "row" } else { "rows" }, rs.elapsed_ms),
            };
            strip = strip.push(container(Space::new()).width(7).height(7).style(th::dot(true))).push(Space::new().width(6)).push(text(rows_txt).size(11.5).style(th::t_dim)).push(Space::new().width(10));
            if tab.table.is_some() && tab.total.is_none() && tab.can_more {
                strip = strip.push(tip(sbtn(Ico::Hash, Tone::Ink, "Count", Some(Msg::Results(ResultsMsg::CountRows)), th::subtle), "Count every row the table (with its filter) holds")).push(Space::new().width(6));
            }
            // A table tab loads on scroll; it only needs the button after that failed or was stopped.
            if tab.can_more && !tab.running && (tab.table.is_none() || tab.hold) {
                let label = if tab.table.is_some() { "Load more".to_string() } else { format!("Fetch more (+{ROW_LIMIT})") };
                strip = strip.push(sbtn(Ico::Download, Tone::Ink, label, Some(Msg::Editor(EditorMsg::FetchMore)), th::subtle)).push(Space::new().width(6));
            }
            strip = if narrow {
                // 22px icon buttons: a snapped half-screen window has no room for the labelled ones.
                strip
                    .push(small(Ico::Eye, "Show the selected cell's whole value \u{b7} F7", Msg::Results(ResultsMsg::TogglePanel), false))
                    .push(small(Ico::Layers, "Show one row as a form", Msg::Results(ResultsMsg::ToggleRecord), false))
                    .push(small(Ico::Export, "Save the rows as CSV, JSON, TSV, SQL or Markdown", Msg::Menu(MenuMsg::Open(Target::Export)), false))
            } else {
                strip
                    .push(tip(sbtn(Ico::Eye, Tone::Ink, "Value", Some(Msg::Results(ResultsMsg::TogglePanel)), if tab.panel { th::primary } else { th::subtle }), "Show the selected cell's whole value \u{b7} F7"))
                    .push(Space::new().width(6))
                    .push(tip(sbtn(Ico::Layers, Tone::Ink, "Record", Some(Msg::Results(ResultsMsg::ToggleRecord)), if tab.record { th::primary } else { th::subtle }), "Show one row as a form"))
                    .push(Space::new().width(6))
                    .push(tip(sbtn(Ico::Export, Tone::Ink, "Export", Some(Msg::Menu(MenuMsg::Open(Target::Export))), th::subtle), "Save the rows as CSV, JSON, TSV, SQL or Markdown"))
            };
        }
        let strip = column![container(strip).height(32).padding(Padding { top: 0.0, right: 8.0, bottom: 0.0, left: 0.0 }).width(Fill).align_y(Center).style(th::strip), th::hline()];

        // --- action bar for table tabs / cell editing
        let mut bar = row![].spacing(8).align_y(Center);
        let editing_col = match (tab.editing, &tab.result) {
            (Some((_, c)), Some(Ok(rs))) => rs.columns.get(c).cloned(),
            _ => None,
        };
        let mut show_bar = false;
        let staged = tab.pending.len() + usize::from(tab.editing.is_some_and(|(r, c)| tab.edit != tab.current(r, c) && !tab.pending.contains_key(&(r, c))));
        if editing_col.is_some() || staged > 0 {
            show_bar = true;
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
        } else if tab.table.is_some() && !structure {
            show_bar = true;
            bar = bar.push(sbtn(Ico::AddRow, Tone::Ink, "Row", Some(Msg::Edits(EditsMsg::StartInsert)), th::subtle)).push(sbtn(Ico::Upload, Tone::Ink, "Import CSV", Some(Msg::Transfer(TransferMsg::StartImport)), th::subtle));
            if tab.selected.is_some() {
                let n = tab.span().map_or(1, |(r0, _, r1, _)| r1 - r0 + 1);
                let what = if n > 1 { format!("{n} rows") } else { "row".to_string() };
                bar = bar.push(sbtn(Ico::Trash, Tone::OnAccent, if tab.confirm_delete { format!("Click again to delete {what}") } else { format!("Delete {what}") }, Some(Msg::Edits(EditsMsg::DeleteRow)), th::danger));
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
        }
        let bar: El = if show_bar { column![container(bar).height(36).padding([0, 10]).width(Fill).align_y(Center).style(th::chrome), th::hline()].into() } else { Space::new().height(0).into() };

        let mut body = Column::new();
        body = body.push(toolbar);
        if tab.show_sql {
            let lines = tab.editor.line_count().max(1);
            let cur = tab.editor.cursor().position.line;
            let visible = ((self.editor.height - 8.0) / EDITOR_LH).floor().max(1.0) as usize;
            let mut nums = Column::new().padding(Padding { top: 8.0, right: 0.0, bottom: 0.0, left: 0.0 });
            for n in 0..lines.max(visible).min(visible + 1) {
                let real = n < lines;
                nums = nums.push(
                    container(text(if real { (n + 1).to_string() } else { String::new() }).size(11.5).font(th::mono()).style(if n == cur { th::t_dim } else { th::t_faint }))
                        .width(48)
                        .height(EDITOR_LH)
                        .padding(Padding { top: 0.0, right: 16.0, bottom: 0.0, left: 0.0 })
                        .align_x(iced::alignment::Horizontal::Right)
                        .align_y(Center),
                );
            }
            let hl = column![Space::new().height(8.0 + cur as f32 * EDITOR_LH), container(Space::new()).width(Fill).height(EDITOR_LH).style(th::cur_line)];
            let listing = self.hints_open();
            let editor = text_editor(&tab.editor)
                .id(EDITOR_ID)
                .on_action(|v| Msg::Editor(EditorMsg::Edit(v)))
                .font(th::mono())
                .size(12)
                .line_height(iced::widget::text::LineHeight::Absolute(EDITOR_LH.into()))
                .padding(Padding { top: 8.0, right: 12.0, bottom: 8.0, left: 0.0 })
                .style(th::editor)
                .highlight("sql", if self.settings.dark { iced::highlighter::Theme::Base16Ocean } else { iced::highlighter::Theme::InspiredGitHub })
                .key_binding(move |kp| match kp.key.as_ref() {
                    keyboard::Key::Named(Named::Enter) if kp.modifiers.command() => Some(text_editor::Binding::Custom(Msg::Editor(EditorMsg::Run))),
                    keyboard::Key::Character(c) if kp.modifiers.alt() && c == "x" => Some(text_editor::Binding::Custom(Msg::Editor(EditorMsg::RunScript))),
                    keyboard::Key::Named(Named::Space) | keyboard::Key::Character(" ") if focused(&kp) && kp.modifiers.control() => Some(text_editor::Binding::Custom(Msg::Editor(EditorMsg::Suggest))),
                    keyboard::Key::Named(k) if focused(&kp) && kp.modifiers.is_empty() && hint_key(k, listing).is_some() => hint_key(k, listing).map(text_editor::Binding::Custom),
                    _ => text_editor::Binding::from_key_press(kp),
                })
                .height(Fill);
            let stack = iced::widget::stack![row![nums, self.watch_caret(editor)], hl];
            body = body.push(container(stack).height(self.editor.height).width(Fill).clip(true).style(th::canvas));
            // 4px splitter: drag it to resize the editor.
            body = body.push(
                mouse_area(container(column![container(Space::new()).width(Fill).height(1).style(th::divider), Space::new().height(2), container(Space::new()).width(Fill).height(1).style(th::divider)]).height(4).width(Fill).style(th::chrome))
                    .on_press(Msg::Editor(EditorMsg::SplitStart))
                    .interaction(iced::mouse::Interaction::ResizingVertically),
            );
        }
        body = body.push(strip).push(bar);
        if let (Some(p), Some(table)) = (&tab.import, &tab.table) {
            body = body.push(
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
                .style(th::chrome),
            );
        }
        body = body.push(container(results).style(th::canvas).width(Fill).height(Fill).clip(true));
        container(body).width(Fill).height(Fill).style(th::canvas).into()
    }
}

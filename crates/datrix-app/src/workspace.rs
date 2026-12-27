//! The page of a query or table tab: toolbar, SQL editor and results.

use crate::app::{App, Msg};
use crate::editor::EditorMsg;
use crate::icons::{Ico, Tone, icon};
use crate::results::import::import_bar;
use crate::results::{ResTab, ResultsMsg, TableView};
use crate::sessions::SessionsMsg;
use crate::tabs::model::Tab;
use crate::theme as th;
use crate::theme::txt as text;
use crate::widgets::{El, input, one_line, sbtn, segmented, small, tip};
use iced::widget::{Column, Space, button, column, container, row};
use iced::{Center, Fill};

impl App {
    pub(crate) fn workspace(&self) -> El<'_> {
        if self.home {
            return self.home_view();
        }
        let tab = self.active_tab();
        let toolbar = if tab.table.is_some() { self.table_toolbar(tab) } else { self.query_toolbar(tab) };
        let mut body = Column::new().push(toolbar);
        if tab.show_sql {
            body = body.push(self.editor_pane(tab)).push(self.editor_splitter());
        }
        body = body.push(self.results_strip(tab)).push(self.action_bar(tab));
        if let (Some(p), Some(table)) = (&tab.import, &tab.table) {
            body = body.push(import_bar(p, table));
        }
        let results = match self.results.tab {
            ResTab::Results if tab.shows_structure() => self.structure_view(tab),
            ResTab::Results => self.result_pane(tab),
            ResTab::Messages => self.messages_view(tab),
            ResTab::History => self.history_view(),
        };
        body = body.push(container(results).style(th::canvas).width(Fill).height(Fill).clip(true));
        container(body).width(Fill).height(Fill).style(th::canvas).into()
    }

    /// A half-screen window (Snap) leaves too little room for every toolbar label.
    pub(crate) fn narrow_page(&self) -> bool {
        self.window.size.width - self.sidebar.width < 640.0
    }

    /// Shows or hides the SQL editor.
    fn sql_toggle(&self, tab: &Tab) -> El<'_> {
        tip(
            button(row![icon(if tab.show_sql { Ico::Down } else { Ico::Right }, 12.0, Tone::Dim), text(self.lang(tab.session.as_deref())).size(12)].spacing(5).align_y(Center))
                .on_press(Msg::Editor(EditorMsg::ToggleSql))
                .padding([4, 10])
                .style(th::ghost),
            if tab.show_sql { "Hide the SQL editor to give the results more room" } else { "Show the SQL editor" },
        )
    }

    /// Toolbar of a table tab: Data / Structure and the WHERE filter.
    fn table_toolbar<'a>(&'a self, tab: &'a Tab) -> El<'a> {
        let filter = input("WHERE  e.g. total > 100", &tab.filter).font(th::mono()).on_input(|s| Msg::Results(ResultsMsg::TableFilter(s))).on_submit(Msg::Results(ResultsMsg::ApplyFilter)).width(Fill);
        let mut t = row![segmented(&[(TableView::Data, "Data"), (TableView::Structure, "Structure")], tab.view, |v| Msg::Results(ResultsMsg::TableView(v)))].spacing(8).align_y(Center);
        if tab.view == TableView::Data {
            t = t
                // Portion 4 against the spacer's 1, so the filter takes the room before the spacer does.
                .push(container(filter).max_width(420).width(iced::Length::FillPortion(4)))
                .push(if tab.running { small(Ico::Stop, "Stop loading", Msg::Editor(EditorMsg::CancelRun), false) } else { small(Ico::Refresh, "Refresh", Msg::Results(ResultsMsg::Refresh), false) });
            if !self.narrow_page() {
                t = t.push(tip(container(input("Find in rows", &tab.find).on_input(|s| Msg::Results(ResultsMsg::FindText(s))).on_submit(Msg::Results(ResultsMsg::FindNext))).width(150), "Enter jumps to the next cell containing this text (loaded rows)"));
            }
        }
        if let Some(s) = tab.session.as_deref().filter(|s| self.session(s).is_none()) {
            t = t.push(self.connect_button(s));
        }
        let t = t.push(Space::new().width(Fill)).push(self.sql_toggle(tab));
        column![container(t).height(36).padding([0, 10]).width(Fill).align_y(Center).style(th::chrome), th::hline()].into()
    }

    /// Opens the closed connection `s` of a tab.
    fn connect_button<'a>(&self, s: &str) -> El<'a> {
        let busy = self.connecting.contains(s);
        sbtn(Ico::Plug, Tone::Ink, if busy { "Connecting..." } else { "Connect" }, (!busy).then(|| Msg::Sessions(SessionsMsg::Connect(s.to_string()))), th::subtle).into()
    }

    /// Toolbar of a query tab: the run buttons and the connection they use.
    fn query_toolbar<'a>(&'a self, tab: &'a Tab) -> El<'a> {
        let narrow = self.narrow_page();
        let has_sel = tab.editor.selection().is_some_and(|s| !s.trim().is_empty());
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
            Some(s) => {
                let open = self.session(s).is_some();
                let name = one_line(text(self.conn_title(s)).size(12).style(th::t_dim), if narrow { 120.0 } else { 200.0 });
                let who = tip(row![container(Space::new()).width(7).height(7).style(th::dot(open)), name].spacing(6).align_y(Center), "The connection this tab belongs to");
                if open {
                    who
                } else {
                    row![who, self.connect_button(s)].spacing(6).align_y(Center).into()
                }
            }
            None => text("Not connected").size(12).style(th::t_faint).into(),
        };
        t = t.push(container(Space::new()).width(1).height(16).style(th::divider)).push(who);
        t = t.push(Space::new().width(Fill)).push(self.sql_toggle(tab));
        column![container(t).height(36).padding([0, 10]).width(Fill).align_y(Center).style(th::chrome), th::hline()].into()
    }
}

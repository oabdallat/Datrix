//! The results of a tab: the grid and the panes around it.

mod browse;
mod documents;
pub(crate) mod edits;
pub(crate) mod grid;
pub(crate) mod import;
mod panels;
mod rows;
mod select;
pub(crate) mod transfer;
pub(crate) mod view;

use crate::app::{App, Msg};
use crate::menu::{MenuMsg, Target};
use crate::platform::cursor_now;
use datrix_application::queries::data_tools::{CopyFmt, Op};
use datrix_core::TableRef;
use iced::Task;
use iced::widget::scrollable;

#[derive(Debug, Clone)]
pub(crate) enum ResultsMsg {
    TableView(TableView),
    TableFilter(String),
    ApplyFilter,
    Refresh,
    ResTab(ResTab),
    ColStart(usize),
    ColMenu(usize),
    OrderBy(String, Option<bool>),
    Scrolled(scrollable::Viewport),
    OpenTable(String, TableRef),
    /// A table tab on its Structure page.
    OpenStructure(String, TableRef),
    SelectCell(usize, usize),
    /// Click on a row number: select the whole row (Shift extends).
    SelectRow(usize),
    SelectAll,
    /// Arrow / Page / Home / End keys: (rows, columns, extend). Big steps are +-1000.
    MoveSel(i32, i32, bool),
    /// Copy the selection (format, with column names).
    CopySel(CopyFmt, bool),
    /// Right click on a cell.
    CellMenu(usize, usize),
    /// Filter the table by a cell (row, column, comparison).
    FilterBy(usize, usize, Op),
    TogglePanel,
    ToggleRecord,
    CountRows,
    Counted(u64, u32, Result<u64, String>),
    /// Header click: none -> ascending -> descending -> none.
    SortCycle(usize),
    FindText(String),
    FindNext,
    /// Open the row a foreign key cell points at (row, column).
    FollowFk(usize, usize),
    /// Open a child table filtered to the rows that reference this one (row, fk index into the session list).
    FollowRef(usize, usize),
}

/// What a table tab shows.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub(crate) enum TableView {
    #[default]
    Data,
    Structure,
}

/// Tabs under the query results.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub(crate) enum ResTab {
    #[default]
    Results,
    Messages,
    History,
}

/// What the result panes of all tabs share.
#[derive(Default)]
pub(crate) struct State {
    pub(crate) tab: ResTab,
    /// Grid column being resized: (column, cursor x, width) at grab time.
    pub(crate) col_drag: Option<(usize, f32, f32)>,
}

impl App {
    pub(crate) fn update_results(&mut self, msg: ResultsMsg) -> Task<Msg> {
        match msg {
            ResultsMsg::TableView(v) => {
                let id = self.active;
                if let Some(t) = self.tab(id) {
                    t.view = v;
                }
                Task::none()
            }
            ResultsMsg::TableFilter(f) => {
                let id = self.active;
                if let Some(t) = self.tab(id) {
                    t.filter = f;
                }
                Task::none()
            }
            ResultsMsg::ApplyFilter => self.apply_filter(),
            ResultsMsg::Refresh => {
                let id = self.active;
                self.rerun(id)
            }
            ResultsMsg::ResTab(t) => {
                self.results.tab = t;
                if t == ResTab::History {
                    self.load_history();
                }
                Task::none()
            }
            ResultsMsg::ColStart(c) => {
                let id = self.active;
                let w = self.tab(id).and_then(|t| t.widths.get(c).copied()).unwrap_or(100.0);
                self.window.cursor = cursor_now();
                self.results.col_drag = Some((c, self.window.cursor.x, w));
                Task::none()
            }
            ResultsMsg::ColMenu(c) => self.column_menu(c),
            ResultsMsg::OrderBy(col, dir) => {
                let id = self.active;
                if let Some(t) = self.tab(id) {
                    t.order = dir.map(|d| (col, d));
                }
                self.update(Msg::Results(ResultsMsg::ApplyFilter))
            }
            ResultsMsg::Scrolled(vp) => self.grid_scrolled(vp),
            ResultsMsg::OpenTable(sess, table) => self.open_table(&sess, &table, ""),
            ResultsMsg::OpenStructure(sess, table) => {
                let load = self.open_table(&sess, &table, "");
                Task::batch([load, self.update(Msg::Results(ResultsMsg::TableView(TableView::Structure)))])
            }
            ResultsMsg::SelectCell(r, c) => self.select_cell(r, c),
            ResultsMsg::SelectRow(r) => self.select_row(r),
            ResultsMsg::SelectAll => self.select_all(),
            ResultsMsg::MoveSel(dr, dc, ext) => self.move_sel(dr, dc, ext),
            ResultsMsg::CopySel(fmt, headers) => self.copy_sel(fmt, headers),
            ResultsMsg::CellMenu(r, c) => self.open_cell_menu(r, c),
            ResultsMsg::FilterBy(r, c, op) => self.filter_by(r, c, op),
            ResultsMsg::TogglePanel => self.toggle_panel(),
            ResultsMsg::ToggleRecord => self.toggle_record(),
            ResultsMsg::CountRows => self.count_rows(),
            ResultsMsg::Counted(id, cg, r) => self.counted(id, cg, r),
            ResultsMsg::SortCycle(c) => self.sort_cycle(c),
            ResultsMsg::FindText(s) => {
                let id = self.active;
                if let Some(t) = self.tab(id) {
                    t.find = s;
                }
                Task::none()
            }
            ResultsMsg::FindNext => self.find_next(),
            ResultsMsg::FollowFk(r, c) => self.follow_fk(r, c),
            ResultsMsg::FollowRef(r, k) => self.follow_ref(r, k),
        }
    }

    fn column_menu(&mut self, c: usize) -> Task<Msg> {
        let name = match &self.active_tab().result {
            Some(Ok(rs)) => rs.columns.get(c).cloned(),
            _ => None,
        };
        match name {
            Some(n) => self.update(Msg::Menu(MenuMsg::Open(Target::Column(n)))),
            None => Task::none(),
        }
    }

    fn grid_scrolled(&mut self, vp: scrollable::Viewport) -> Task<Msg> {
        let id = self.active;
        if let Some(t) = self.tab(id) {
            t.scroll_y = vp.absolute_offset().y;
            t.view_h = vp.bounds().height;
        }
        let header = iced::widget::operation::scroll_to(grid::HEADER_ID, scrollable::AbsoluteOffset { x: Some(vp.absolute_offset().x), y: None });
        let t = self.active_tab();
        if t.near_end() && !t.hold { Task::batch([header, self.load_more(id)]) } else { header }
    }

    /// Right click on a cell.
    fn open_cell_menu(&mut self, r: usize, c: usize) -> Task<Msg> {
        let id = self.active;
        if let Some(t) = self.tab(id) {
            let inside = t.span().is_some_and(|(r0, c0, r1, c1)| (r0..=r1).contains(&r) && (c0..=c1).contains(&c));
            if !inside {
                t.stage();
                t.editing = None;
                t.anchor = None;
                t.selected = Some((r, c));
                t.edit = t.current(r, c);
            }
        }
        self.update(Msg::Menu(MenuMsg::Open(Target::Cell(r, c))))
    }

    fn toggle_panel(&mut self) -> Task<Msg> {
        if self.grid_ready() {
            let id = self.active;
            if let Some(t) = self.tab(id) {
                t.panel = !t.panel;
            }
        }
        Task::none()
    }

    fn toggle_record(&mut self) -> Task<Msg> {
        let id = self.active;
        if let Some(t) = self.tab(id) {
            t.record = !t.record;
            if t.record && t.selected.is_none() {
                t.selected = Some((0, 0));
            }
        }
        Task::none()
    }

    /// True when keys and clipboard shortcuts belong to the data grid: no dialog, menu or other page on top.
    pub(crate) fn grid_ready(&self) -> bool {
        self.er.is_none() && !self.drivers.open && !self.home && self.form.is_none() && !self.settings.open && self.menu.is_none() && self.confirm.is_none() && self.backup.dialog.is_none()
    }

    /// The rows of the active tab are on screen (perhaps behind a dialog).
    pub(crate) fn grid_shown(&self) -> bool {
        let t = self.active_tab();
        self.er.is_none() && !self.drivers.open && !self.home && self.results.tab == ResTab::Results && !t.shows_structure() && !t.record
    }

    /// A dialog or menu covers the page.
    pub(crate) fn dialog_open(&self) -> bool {
        let inserting = self.er.is_none() && !self.drivers.open && !self.home && self.active_tab().inserting.is_some();
        self.form.is_some() || self.settings.open || self.menu.is_some() || self.confirm.is_some() || self.backup.dialog.is_some() || inserting
    }
}

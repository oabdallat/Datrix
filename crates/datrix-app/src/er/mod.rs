//! The ER diagram page.

mod diagram;

use crate::app::{App, Msg};
use crate::sessions::{blocking, take};
use crate::sidebar::tree;
use crate::theme as th;
use crate::theme::txt as text;
use crate::widgets::{El, btn, count_of, heading, notice, tip};
use datrix_application::queries::schema_snapshot;
use datrix_core::TableRef;
use iced::widget::{Column, Space, container, responsive, row, stack};
use iced::{Center, Fill, Size, Task, Vector};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub(crate) enum ErMsg {
    Show(String),
    Loaded(String, Result<ErBox, String>),
    /// Move or zoom the diagram; None fits it to the page.
    Look(Option<diagram::Camera>),
    Close,
}

#[derive(Clone)]
pub(crate) struct ErBox(pub(crate) Arc<diagram::Er>);

impl std::fmt::Debug for ErBox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Er")
    }
}

pub(crate) struct ErState {
    pub(crate) session: String,
    pub(crate) data: Option<Result<ErBox, String>>,
    /// None: all of it, whatever the size of the page.
    pub(crate) camera: Option<diagram::Camera>,
    pub(crate) cache: iced::widget::canvas::Cache,
}

impl App {
    pub(crate) fn update_er(&mut self, msg: ErMsg) -> Task<Msg> {
        match msg {
            ErMsg::Show(name) => self.show_er(name),
            ErMsg::Loaded(name, r) => {
                if let Some(e) = self.er.as_mut().filter(|e| e.session == name) {
                    e.cache.clear();
                    e.data = Some(r);
                }
                Task::none()
            }
            ErMsg::Look(to) => {
                if let Some(e) = &mut self.er {
                    e.camera = to;
                    e.cache.clear();
                }
                Task::none()
            }
            ErMsg::Close => {
                self.er = None;
                Task::none()
            }
        }
    }

    fn show_er(&mut self, name: String) -> Task<Msg> {
        let Some(s) = self.session(&name) else { return Task::none() };
        let conn = s.conn.clone();
        let tables: Vec<TableRef> = tree::user_tables(&s.tables, &s.objects).filter(|t| !t.is_view).map(|t| t.name.clone()).collect();
        self.drivers.open = false;
        self.form = None;
        self.er = Some(ErState { session: name.clone(), data: None, camera: None, cache: Default::default() });
        Task::perform(
            blocking(move || {
                let mut g = take(&conn)?;
                let snap = schema_snapshot::load(g.as_mut(), &tables, diagram::MAX_TABLES).map_err(|e| e.to_string())?;
                let skipped = snap.skipped;
                let mut e = diagram::build(snap.tables, snap.fks);
                e.skipped = skipped;
                Ok(ErBox(Arc::new(e)))
            }),
            move |r| Msg::Er(ErMsg::Loaded(name.clone(), r)),
        )
    }

    pub(crate) fn er_view<'a>(&'a self, e: &'a ErState) -> El<'a> {
        let mut col = Column::new().spacing(10).padding(16);
        col = col.push(row![heading(format!("ER diagram \u{b7} {}", self.conn_title(&e.session))), Space::new().width(Fill), btn("Close", Some(Msg::Er(ErMsg::Close)), th::subtle)].align_y(Center));
        let body: El = match &e.data {
            None => text("Reading schema...").size(12.5).style(th::t_dim).into(),
            Some(Err(m)) => notice(m.clone(), false),
            Some(Ok(d)) => {
                let d = &d.0;
                let note = if d.nodes.is_empty() {
                    "No tables.".to_string()
                } else if d.fks.is_empty() {
                    "No foreign keys found (ODBC drivers cannot report them).".to_string()
                } else {
                    format!("{}, {}. Drag to move, wheel to zoom. Round end = foreign key column, square end = referenced column.", count_of(d.nodes.len() as u64, "table"), count_of(d.fks.len() as u64, "relationship"))
                };
                let mut c = Column::new().spacing(10).push(text(note).size(12).style(th::t_dim));
                if d.skipped > 0 {
                    c = c.push(text(format!("{} more tables not shown (limit {}).", d.skipped, diagram::MAX_TABLES)).size(12).style(th::t_danger));
                }
                let zooming = self.window.mods.command();
                c.push(container(responsive(move |pane| er_pane(e, d, pane, zooming))).style(th::panel).padding(1).height(Fill)).into()
            }
        };
        container(col.push(body)).style(th::canvas).width(Fill).height(Fill).into()
    }
}

/// The diagram with its zoom buttons, on a page of this size.
fn er_pane<'a>(e: &'a ErState, er: &'a diagram::Er, pane: Size, zooming: bool) -> El<'a> {
    let cam = e.camera.unwrap_or_else(|| er.fit(pane));
    let look = |to| Some(Msg::Er(ErMsg::Look(to)));
    let buttons = row![
        tip(btn("\u{2212}", look(Some(er.zoom(cam, 1.0 / diagram::STEP, Vector::ZERO))), th::ghost), "Zoom out \u{b7} Ctrl+-"),
        tip(btn(format!("{:.0}%", cam.zoom * 100.0), look(Some(er.zoom(cam, 1.0 / cam.zoom, Vector::ZERO))), th::ghost), "Actual size \u{b7} Ctrl+0"),
        tip(btn("+", look(Some(er.zoom(cam, diagram::STEP, Vector::ZERO))), th::ghost), "Zoom in \u{b7} Ctrl++"),
        tip(btn("Fit", look(None), th::ghost), "Show the whole diagram"),
    ]
    .align_y(Center);
    let canvas = iced::widget::canvas(diagram::View { er, cache: &e.cache, cam, zooming }).width(Fill).height(Fill);
    stack![canvas, container(container(buttons).padding(2).style(th::menu_box)).padding(12).align_right(Fill).align_top(Fill)].into()
}

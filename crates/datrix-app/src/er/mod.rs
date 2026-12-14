//! The ER diagram page.

mod diagram;

use crate::app::{App, Msg};
use crate::sessions::blocking;
use crate::sidebar::tree;
use crate::theme as th;
use crate::theme::txt as text;
use crate::widgets::{El, btn, heading, notice};
use datrix_application::queries::schema_snapshot;
use iced::widget::{Column, Space, container, row, scrollable};
use iced::{Center, Fill, Task};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub(crate) enum ErMsg {
    Show(String),
    Loaded(String, Result<ErBox, String>),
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
            ErMsg::Close => {
                self.er = None;
                Task::none()
            }
        }
    }

    fn show_er(&mut self, name: String) -> Task<Msg> {
        let Some(s) = self.session(&name) else { return Task::none() };
        let conn = s.conn.clone();
        let tables: Vec<String> = tree::user_tables(&s.tables, &s.objects).filter(|t| !t.is_view).map(|t| t.name.clone()).collect();
        self.drivers.open = false;
        self.form = None;
        self.er = Some(ErState { session: name.clone(), data: None, cache: Default::default() });
        Task::perform(
            blocking(move || {
                let mut g = conn.lock().unwrap_or_else(|e| e.into_inner());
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
        col = col.push(row![heading(format!("ER diagram \u{b7} {}", e.session)), Space::new().width(Fill), btn("Close", Some(Msg::Er(ErMsg::Close)), th::subtle)].align_y(Center));
        let body: El = match &e.data {
            None => text("Reading schema...").size(12.5).style(th::t_dim).into(),
            Some(Err(m)) => notice(m.clone(), false),
            Some(Ok(d)) => {
                let d = &d.0;
                let note = if d.nodes.is_empty() {
                    "No tables.".to_string()
                } else if d.fks.is_empty() {
                    "No foreign keys found (some drivers, like ODBC and JDBC, cannot report them).".to_string()
                } else {
                    format!("{} tables, {} relationships. Round end = foreign key column, square end = referenced column.", d.nodes.len(), d.fks.len())
                };
                let mut c = Column::new().spacing(10).push(text(note).size(12).style(th::t_dim));
                if d.skipped > 0 {
                    c = c.push(text(format!("{} more tables not shown (limit {}).", d.skipped, diagram::MAX_TABLES)).size(12).style(th::t_danger));
                }
                let canvas = iced::widget::canvas(diagram::View { er: d, cache: &e.cache })
                    .width(iced::Length::Fixed(d.size.width))
                    .height(iced::Length::Fixed(d.size.height));
                c.push(
                    container(
                        scrollable(canvas)
                            .style(th::scroll)
                            .direction(scrollable::Direction::Both { vertical: Default::default(), horizontal: Default::default() })
                            .width(Fill)
                            .height(Fill),
                    )
                    .style(th::panel)
                    .height(Fill),
                )
                .into()
            }
        };
        container(col.push(body)).style(th::canvas).width(Fill).height(Fill).into()
    }
}

//! Side views of the grid: the value panel and the record (form) view.

use crate::app::{App, Msg};
use crate::icons::{Ico, Tone};
use crate::results::{ResultsMsg, grid};
use crate::tabs::model::Tab;
use crate::theme as th;
use crate::theme::txt as text;
use crate::widgets::{El, empty, sbtn, small};
use datrix_application::queries::data_tools::CopyFmt;
use datrix_application::queries::data_tools;
use datrix_core::{ResultSet, Value};
use iced::widget::text::{self};
use iced::widget::{Column, Space, button, column, container, row, scrollable};
use iced::{Center, Fill};

impl App {
    /// Right-hand panel with the whole value of the selected cell: JSON indented, long text readable, blobs as hex.
    pub(crate) fn value_panel<'a>(&'a self, tab: &'a Tab, rs: &'a ResultSet, types: &[String]) -> El<'a> {
        let head = |title: String, sub: String| -> El<'a> {
            row![
                column![text(title).size(12.5).font(th::semibold()).wrapping(text::Wrapping::None), text(sub).size(11).style(th::t_faint).wrapping(text::Wrapping::None)].spacing(1).width(Fill),
                small(Ico::Close, "Close \u{b7} F7", Msg::Results(ResultsMsg::TogglePanel), false)
            ]
            .align_y(Center)
            .padding([8, 10])
            .into()
        };
        let Some((r, c)) = tab.selected else {
            return container(column![head("Value".into(), "Select a cell".into())]).width(320).height(Fill).style(th::chrome).into();
        };
        let name = rs.columns.get(c).cloned().unwrap_or_default();
        let ty = types.get(c).map(|t| grid::short_type(t)).filter(|t| !t.is_empty());
        let v = match tab.pending.get(&(r, c)) {
            Some(Some(s)) => Value::Text(s.clone()),
            Some(None) => Value::Null,
            None => grid::shown(rs.rows.get(r).and_then(|x| x.get(c)).unwrap_or(&Value::Null), types.get(c).map_or("", String::as_str)),
        };
        let (body, note, is_null): (String, String, bool) = match &v {
            Value::Null => ("NULL".into(), "NULL".into(), true),
            Value::Blob(b) => {
                let hex: String = b.iter().take(4096).map(|x| format!("{x:02x} ")).collect();
                (hex, format!("{} bytes", b.len()), false)
            }
            v => {
                let raw = v.to_string();
                let n = raw.chars().count();
                match data_tools::pretty_json(&raw) {
                    Some(p) => (p, format!("JSON \u{b7} {n} chars"), false),
                    None => (raw, format!("{n} chars"), false),
                }
            }
        };
        let shown: El = if is_null {
            text(body).size(12).font(th::mono_italic()).style(th::t_faint).into()
        } else {
            text(body).size(12).font(th::mono()).into()
        };
        let sub = format!("{} row {}", ty.map(|t| format!("{t} \u{b7}")).unwrap_or_default(), r + 1);
        container(column![
            head(name, sub),
            th::hline(),
            scrollable(container(shown).padding(10).width(Fill)).style(th::scroll).height(Fill).width(Fill),
            th::hline(),
            container(row![text(note).size(11.5).style(th::t_dim), Space::new().width(Fill), sbtn(Ico::Copy, Tone::Ink, "Copy", Some(Msg::Results(ResultsMsg::CopySel(CopyFmt::Tsv, false))), th::subtle)].align_y(Center))
                .padding([6, 10])
                .height(36),
        ])
        .width(320)
        .height(Fill)
        .style(th::chrome)
        .into()
    }

    /// One row as a form: a line per column (name, type, value). Click a value to select it, arrows step rows.
    pub(crate) fn record_view<'a>(&'a self, tab: &'a Tab, rs: &'a ResultSet, types: &[String], pks: &[bool]) -> El<'a> {
        if rs.rows.is_empty() {
            return empty("No rows", "There is no row to show as a record.");
        }
        let r = tab.selected.map_or(0, |(r, _)| r).min(rs.rows.len() - 1);
        let sel_c = tab.selected.map(|(_, c)| c);
        let bar = row![
            small(Ico::Left, "Previous row \u{b7} Up", Msg::Results(ResultsMsg::MoveSel(-1, 0, false)), false),
            text(format!("Row {} of {}", r + 1, rs.rows.len())).size(12).font(th::medium()),
            small(Ico::Right, "Next row \u{b7} Down", Msg::Results(ResultsMsg::MoveSel(1, 0, false)), false),
        ]
        .spacing(8)
        .align_y(Center);
        let mut col = Column::new();
        for (i, name) in rs.columns.iter().enumerate() {
            let v = match tab.pending.get(&(r, i)) {
                Some(Some(s)) => Value::Text(s.clone()),
                Some(None) => Value::Null,
                None => grid::shown(rs.rows[r].get(i).unwrap_or(&Value::Null), types.get(i).map_or("", String::as_str)),
            };
            let val: El = match &v {
                Value::Null => text("NULL").size(12).font(th::mono_italic()).style(th::t_faint).into(),
                v => text(v.to_string()).size(12).font(th::mono()).into(),
            };
            let mut label = row![text(name.clone()).size(12).font(th::medium()).wrapping(text::Wrapping::None)].spacing(6).align_y(Center);
            if pks.get(i).copied().unwrap_or(false) {
                label = label.push(text("PK").size(10).font(th::semibold()).style(th::t_warn));
            }
            let ty = types.get(i).map(|t| grid::short_type(t)).filter(|t| !t.is_empty());
            let left = column![label, text(ty.unwrap_or_default()).size(10.5).font(th::mono()).style(th::t_faint)].spacing(1);
            col = col.push(
                button(row![container(left).width(240).clip(true), container(val).width(Fill).clip(true)].spacing(12).align_y(Center))
                    .on_press(Msg::Results(ResultsMsg::SelectCell(r, i)))
                    .width(Fill)
                    .padding([6, 12])
                    .style(th::cell(sel_c == Some(i))),
            );
            col = col.push(th::hline());
        }
        column![container(bar).padding([6, 12]).width(Fill).style(th::chrome), th::hline(), scrollable(col).style(th::scroll).width(Fill).height(Fill)].into()
    }
}

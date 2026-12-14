//! View of the results: grid, strip, action bar and table structure.

use crate::app::App;
use crate::tabs::model::Tab;
use crate::theme as th;
use crate::theme::txt as text;
use crate::widgets::{El, empty, section};
use datrix_application::queries::data_tools;
use datrix_core::ResultSet;
use iced::widget::{Column, Space, container, row, scrollable};
use iced::{Center, Fill, Length};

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

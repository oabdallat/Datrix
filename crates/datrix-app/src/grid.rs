//! Virtualized result grid: only the rows in (or near) the viewport become widgets, so a
//! 100k-row result costs the same to draw as a 50-row one.
//!
//! Look: 28px header on the sidebar tone (name, PK badge, type), 24px rows, a 48px row-number
//! gutter on the chrome tone, hairline cell lines, numbers right-aligned in the number colour.

use crate::theme as th;
use crate::theme::txt as text;
use datrix_core::ResultSet;
use datrix_core::Value;
use crate::icons::{icon, Ico, Tone};
use iced::widget::{button, column, container, mouse_area, row, scrollable, text_input, Space};
use iced::{Element, Fill, Length};

pub const ROW_H: f32 = th::ROW;
pub const HEAD_H: f32 = 28.0;
pub const GUTTER_W: f32 = 48.0;
pub const HEADER_ID: &str = "datrix-grid-header";
pub const EDIT_ID: &str = "datrix-cell-edit";
pub const BODY_ID: &str = "datrix-grid-body";
const OVERSCAN: usize = 6;

/// Column widths in px, from the header and the first rows.
pub fn widths(rs: &ResultSet) -> Vec<f32> {
    rs.columns
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let longest = rs
                .rows
                .iter()
                .take(200)
                .map(|r| r.get(i).map_or(0, |v| v.to_string().chars().count().min(60)))
                .max()
                .unwrap_or(0)
                // The header also holds the PK badge, the short type and the menu chevron (~11 chars).
                .max(name.chars().count() + 11);
            (longest as f32 * 7.0 + 26.0).clamp(88.0, 440.0)
        })
        .collect()
}

/// A cell shown as a text box instead of a button: Enter submits, Escape (handled by the app) cancels.
pub struct Edit<'a, M> {
    pub row: usize,
    pub col: usize,
    pub value: &'a str,
    pub on_input: &'a dyn Fn(String) -> M,
    pub submit: M,
}

fn vline<'a, M: 'a>(h: f32) -> Element<'a, M> {
    container(Space::new()).width(1).height(h).style(th::divider_grid).into()
}

fn hline<'a, M: 'a>() -> Element<'a, M> {
    container(Space::new()).width(Fill).height(1).style(th::divider_grid).into()
}

/// What the data grid may do beyond showing cells: block selection, row-number clicks, right click, sorting.
pub struct Hooks<'a, M> {
    /// Selected block (first row, first col, last row, last col).
    pub span: Option<(usize, usize, usize, usize)>,
    pub on_gutter: &'a dyn Fn(usize) -> M,
    pub on_ctx: Option<&'a dyn Fn(usize, usize) -> M>,
    /// Header click; `None` for a result that is not a table (nothing to ORDER BY).
    pub on_sort: Option<&'a dyn Fn(usize) -> M>,
    /// Active sort (column, descending).
    pub order: Option<(&'a str, bool)>,
    /// Rows before the first one shown (a later page of a table): row numbers continue from here.
    pub row_base: usize,
}

/// A loaded value as the grid shows it: PostgreSQL sends booleans as t / f, which read as true / false.
pub fn shown(v: &Value, ty: &str) -> Value {
    match v {
        Value::Text(t) if ty.to_ascii_lowercase().starts_with("bool") && t == "t" => Value::Text("true".into()),
        Value::Text(t) if ty.to_ascii_lowercase().starts_with("bool") && t == "f" => Value::Text("false".into()),
        v => v.clone(),
    }
}

/// Header spelling of a column type: the long standard names would not fit above a 90px column.
pub fn short_type(t: &str) -> String {
    let l = t.to_ascii_lowercase();
    for (long, short) in [
        ("timestamp with time zone", "timestamptz"),
        ("timestamp without time zone", "timestamp"),
        ("time with time zone", "timetz"),
        ("time without time zone", "time"),
        ("character varying", "varchar"),
        ("double precision", "float8"),
        ("character", "char"),
        ("boolean", "bool"),
        ("integer", "int"),
    ] {
        if let Some(rest) = l.strip_prefix(long) {
            return format!("{short}{rest}");
        }
    }
    t.to_string()
}

#[allow(clippy::too_many_arguments)]
pub fn view<'a, M: Clone + 'static>(
    rs: &'a ResultSet,
    widths: &'a [f32],
    offset_y: f32,
    viewport_h: f32,
    on_scroll: impl Fn(scrollable::Viewport) -> M + 'a,
    // Cell clicks (row, col); `None` makes the grid read-only.
    on_cell: Option<&dyn Fn(usize, usize) -> M>,
    selected: Option<(usize, usize)>,
    edit: Option<Edit<'a, M>>,
    // Column types and primary-key flags (by column index) when the result is a table; may be empty.
    types: &[String],
    pks: &[bool],
    // Staged edits (row, col) -> new value; shown instead of the loaded value and tinted.
    pending: &std::collections::BTreeMap<(usize, usize), Option<String>>,
    // Grab a column's right edge to resize it / open the column menu.
    on_resize: &dyn Fn(usize) -> M,
    on_head: &dyn Fn(usize) -> M,
    hooks: Hooks<'a, M>,
) -> Element<'a, M> {
    let first = ((offset_y / ROW_H) as usize).saturating_sub(OVERSCAN);
    let visible = (viewport_h / ROW_H) as usize + 2 * OVERSCAN + 2;
    let last = (first + visible).min(rs.rows.len());
    let total_w: f32 = widths.iter().sum::<f32>() + GUTTER_W + widths.len() as f32;

    let mut head = row![container(Space::new()).width(GUTTER_W).height(HEAD_H)];
    for (i, (c, w)) in rs.columns.iter().zip(widths).enumerate() {
        let mut r = row![text(c.as_str()).size(12).font(th::medium()).wrapping(iced::widget::text::Wrapping::None)].spacing(6).align_y(iced::Center);
        if pks.get(i).copied().unwrap_or(false) {
            r = r.push(text("PK").size(10).font(th::semibold()).style(th::t_warn));
        }
        if let Some((_, desc)) = hooks.order.filter(|(o, _)| *o == c.as_str()) {
            r = r.push(text(if desc { "\u{2193}" } else { "\u{2191}" }).size(12).font(th::semibold()).style(th::t_accent));
        }
        if let Some(t) = types.get(i).filter(|t| !t.is_empty()) {
            r = r.push(text(short_type(t)).size(10.5).font(th::mono()).style(th::t_faint).wrapping(iced::widget::text::Wrapping::None));
        }
        let name = row![container(r).clip(true).width(Fill), button(icon(Ico::Down, 10.0, Tone::Faint)).on_press(on_head(i)).padding([2, 3]).style(th::ghost)].spacing(2).align_y(iced::Center);
        let cell = container(name).width(*w - 2.0).height(HEAD_H).padding(iced::Padding { top: 0.0, right: 2.0, bottom: 0.0, left: 10.0 }).align_y(iced::Center);
        // The 3px strip on the cell's right edge resizes it; its middle pixel is the column line.
        let grip = mouse_area(container(vline(HEAD_H)).width(3).height(HEAD_H).center_x(3)).on_press(on_resize(i)).interaction(iced::mouse::Interaction::ResizingHorizontally);
        let mut hc = mouse_area(cell).on_right_press(on_head(i));
        if let Some(sort) = hooks.on_sort {
            hc = hc.on_press(sort(i)).interaction(iced::mouse::Interaction::Pointer);
        }
        head = head.push(hc).push(grip);
    }

    let multi = hooks.span.is_some_and(|(r0, c0, r1, c1)| (r0, c0) != (r1, c1));
    let mut body = column![].width(total_w.max(1.0));
    body = body.push(Space::new().height(Length::Fixed(first as f32 * ROW_H)));
    for (n, r) in rs.rows[first.min(last)..last].iter().enumerate() {
        let idx = first + n;
        let in_span = |c: usize| hooks.span.is_some_and(|(r0, c0, r1, c1)| (r0..=r1).contains(&idx) && (c0..=c1).contains(&c));
        let gutter = container(text((hooks.row_base + idx + 1).to_string()).size(11).font(th::mono()).style(th::t_faint))
            .width(GUTTER_W)
            .height(ROW_H - 1.0)
            .padding([0, 8])
            .align_x(iced::alignment::Horizontal::Right)
            .align_y(iced::Center)
            .style(th::gutter);
        let mut cells = row![mouse_area(gutter).on_press((hooks.on_gutter)(idx)).interaction(iced::mouse::Interaction::Pointer)];
        for (ci, (v, w)) in r.iter().zip(widths).enumerate() {
            let cell: Element<'a, M> = if let Some(e) = edit.as_ref().filter(|e| (e.row, e.col) == (idx, ci)) {
                let f = e.on_input;
                container(text_input("", e.value).id(EDIT_ID).on_input(f).on_submit(e.submit.clone()).size(11.5).font(th::mono()).padding([2, 8]).style(th::input))
                    .width(*w)
                    .height(ROW_H - 1.0)
                    .into()
            } else {
                let staged = pending.get(&(idx, ci));
                let shown = match staged {
                    Some(Some(s)) => Value::Text(s.clone()),
                    Some(None) => Value::Null,
                    None => shown(v, types.get(ci).map_or("", String::as_str)),
                };
                let v = &shown;
                let num = matches!(v, Value::Int(_) | Value::Float(_));
                let t = match v {
                    Value::Null => text("NULL").size(11.5).font(th::mono_italic()).style(th::t_faint),
                    v if num => text(v.to_string()).size(11.5).font(th::mono()).wrapping(iced::widget::text::Wrapping::None).style(th::t_num),
                    v => text(v.to_string()).size(11.5).font(th::mono()).wrapping(iced::widget::text::Wrapping::None),
                };
                let t = container(t).width(Fill).align_x(if num { iced::alignment::Horizontal::Right } else { iced::alignment::Horizontal::Left });
                let cell: Element<'a, M> = match on_cell {
                    None => container(t).width(*w).height(ROW_H - 1.0).padding([0, 10]).align_y(iced::Center).clip(true).into(),
                    Some(f) => button(container(t).clip(true).height(Fill).align_y(iced::Center))
                        .width(*w)
                        .height(ROW_H - 1.0)
                        .padding([0, 10])
                        .style(th::cell(selected == Some((idx, ci))))
                        .on_press(f(idx, ci))
                        .into(),
                };
                let cell: Element<'a, M> = if staged.is_some() { container(cell).style(th::cell_pending).into() } else { cell };
                let cell: Element<'a, M> = match hooks.on_ctx {
                    Some(f) => mouse_area(cell).on_right_press(f(idx, ci)).into(),
                    None => cell,
                };
                // Cells of a multi-cell block are tinted; a single cell tints its whole row (below).
                if multi && in_span(ci) { container(cell).style(th::cell_bg(th::CellState::Row)).into() } else { cell }
            };
            cells = cells.push(cell).push(vline(ROW_H - 1.0));
        }
        let state = if !multi && selected.is_some_and(|(r, _)| r == idx) { th::CellState::Row } else { th::CellState::Plain };
        body = body.push(column![container(cells).style(th::cell_bg(state)), hline()]);
    }
    let after = rs.rows.len().saturating_sub(last);
    body = body.push(Space::new().height(Length::Fixed(after as f32 * ROW_H)));

    // The header lives outside the vertical scroll; the app keeps its x offset in step with the body.
    let hidden = || scrollable::Scrollbar::new().width(0).scroller_width(0);
    let header = container(scrollable(head).id(HEADER_ID).direction(scrollable::Direction::Horizontal(hidden())).width(Fill)).style(th::head);
    let body = scrollable(body)
        .id(BODY_ID)
        .style(th::scroll)
        .direction(scrollable::Direction::Both { vertical: Default::default(), horizontal: Default::default() })
        .on_scroll(on_scroll)
        .width(Fill)
        .height(Fill);
    column![header, hline(), body].into()
}

//! Selecting, copying and finding cells.

use crate::widgets::count_of;
use crate::app::{App, Msg};
use crate::results::grid;
use datrix_application::queries::data_tools::CopyFmt;
use datrix_application::queries::data_tools;
use datrix_core::Value;
use iced::Task;
use iced::widget::scrollable;
use std::time::{Duration, Instant};

impl App {
    pub(super) fn select_cell(&mut self, r: usize, c: usize) -> Task<Msg> {
        let (id, shift) = (self.active, self.window.mods.shift());
        let locked = self.read_only(self.active_tab().session.as_deref());
        let Some(t) = self.tab(id) else { return Task::none() };
        // Shift+click extends the selection to a block.
        if shift && t.selected.is_some() && t.editing.is_none() {
            if t.anchor.is_none() {
                t.anchor = t.selected;
            }
            t.selected = Some((r, c));
            t.last_click = None;
            return Task::none();
        }
        t.anchor = None;
        // Clicking elsewhere stages the open edit; nothing is written until Save.
        if t.editing != Some((r, c)) {
            t.stage();
        }
        // A second click on the same cell within 350 ms edits it in place.
        let now = Instant::now();
        let double = t.last_click.is_some_and(|(lr, lc, at)| (lr, lc) == (r, c) && now.duration_since(at) < Duration::from_millis(350));
        t.last_click = Some((r, c, now));
        t.selected = Some((r, c));
        t.confirm_delete = false;
        if t.editing != Some((r, c)) {
            t.edit = t.current(r, c);
        }
        if double && !locked && t.table.is_some() && !t.refreshing() {
            t.editing = Some((r, c));
            return Task::batch([iced::widget::operation::focus(grid::EDIT_ID), iced::widget::operation::select_all(grid::EDIT_ID)]);
        }
        t.editing = None;
        Task::none()
    }

    /// Click on a row number: select the whole row (Shift extends).
    pub(super) fn select_row(&mut self, r: usize) -> Task<Msg> {
        let (shift, id) = (self.window.mods.shift(), self.active);
        let Some(t) = self.tab(id) else { return Task::none() };
        let ncols = match &t.result {
            Some(Ok(rs)) => rs.columns.len(),
            _ => 0,
        };
        if ncols == 0 {
            return Task::none();
        }
        t.stage();
        let from = if shift { t.anchor.or(t.selected).map_or(r, |(ar, _)| ar) } else { r };
        t.anchor = Some((from, 0));
        t.selected = Some((r, ncols - 1));
        t.confirm_delete = false;
        Task::none()
    }

    pub(crate) fn select_all(&mut self) -> Task<Msg> {
        if !self.grid_ready() {
            return Task::none();
        }
        let id = self.active;
        let Some(t) = self.tab(id) else { return Task::none() };
        if let Some(Ok(rs)) = &t.result
            && !rs.rows.is_empty()
            && !rs.columns.is_empty()
        {
            let (r, c) = (rs.rows.len() - 1, rs.columns.len() - 1);
            t.anchor = Some((0, 0));
            t.selected = Some((r, c));
        }
        Task::none()
    }

    /// Arrow / Page / Home / End keys: (rows, columns, extend). Big steps are +-1000.
    pub(super) fn move_sel(&mut self, dr: i32, dc: i32, ext: bool) -> Task<Msg> {
        if !self.grid_ready() {
            return Task::none();
        }
        let id = self.active;
        let Some(t) = self.tab(id) else { return Task::none() };
        if t.editing.is_some() || t.inserting.is_some() || t.import.is_some() {
            return Task::none();
        }
        let (nr, nc) = match &t.result {
            Some(Ok(rs)) if !rs.rows.is_empty() => (rs.rows.len(), rs.columns.len()),
            _ => return Task::none(),
        };
        let (r, c) = t.selected.unwrap_or((0, 0));
        let r2 = (r as i64 + i64::from(dr)).clamp(0, nr as i64 - 1) as usize;
        let c2 = (c as i64 + i64::from(dc)).clamp(0, nc as i64 - 1) as usize;
        if !ext {
            t.anchor = None;
        } else if t.anchor.is_none() {
            t.anchor = Some((r, c));
        }
        t.selected = Some((r2, c2));
        t.edit = t.current(r2, c2);
        t.confirm_delete = false;
        // Keep the cursor row inside the viewport.
        let (top, sy, vh) = (r2 as f32 * grid::ROW_H, t.scroll_y, t.view_h);
        let y = if top < sy {
            Some(top)
        } else if vh > 0.0 && top + grid::ROW_H > sy + vh {
            Some(top + grid::ROW_H - vh)
        } else {
            None
        };
        let scroll = match y {
            Some(y) => iced::widget::operation::scroll_to(grid::BODY_ID, scrollable::AbsoluteOffset { x: None, y: Some(y.max(0.0)) }),
            None => Task::none(),
        };
        // The record view has no grid to scroll, so the cursor nearing the last row loads more too.
        if r2 + 20 >= nr && dr > 0 && !t.hold { Task::batch([scroll, self.load_more(id)]) } else { scroll }
    }

    /// Copy the selection (format, with column names).
    pub(super) fn copy_sel(&mut self, fmt: CopyFmt, headers: bool) -> Task<Msg> {
        if !self.grid_ready() {
            return Task::none();
        }
        let t = self.active_tab();
        let (Some((r0, c0, r1, c1)), Some(Ok(rs))) = (t.span(), &t.result) else { return Task::none() };
        let (rows, cols): (Vec<usize>, Vec<usize>) = ((r0..=r1).collect(), (c0..=c1).collect());
        let d = t.session.as_deref().map(|s| self.dialect(s)).unwrap_or_default();
        let txt = data_tools::copy_text(rs, &rows, &cols, fmt, headers, t.table.as_ref().map(|tb| (tb, d)));
        self.status = format!("Copied {} as {}", count_of((rows.len() * cols.len()) as u64, "cell"), fmt.label());
        iced::clipboard::write(txt)
    }

    pub(super) fn find_next(&mut self) -> Task<Msg> {
        let id = self.active;
        let Some(t) = self.tab(id) else { return Task::none() };
        let needle = t.find.to_lowercase();
        let Some(Ok(rs)) = t.result.clone() else { return Task::none() };
        if needle.is_empty() || rs.rows.is_empty() || rs.columns.is_empty() {
            return Task::none();
        }
        let nc = rs.columns.len();
        let total = rs.rows.len() * nc;
        let start = t.selected.map_or(0, |(r, c)| r * nc + c + 1);
        let hit = (0..total).map(|i| (start + i) % total).find(|&i| match &rs.rows[i / nc][i % nc] {
            Value::Null => "null".contains(&needle),
            Value::Blob(_) => false,
            v => v.to_string().to_lowercase().contains(&needle),
        });
        match hit {
            Some(i) => {
                let (r, c) = (i / nc, i % nc);
                t.anchor = None;
                t.selected = Some((r, c));
                t.edit = t.current(r, c);
                let (top, sy, vh) = (r as f32 * grid::ROW_H, t.scroll_y, t.view_h);
                self.status = format!("Found in row {}", r + 1);
                if top < sy || (vh > 0.0 && top + grid::ROW_H > sy + vh) {
                    iced::widget::operation::scroll_to(grid::BODY_ID, scrollable::AbsoluteOffset { x: None, y: Some((top - vh / 3.0).max(0.0)) })
                } else {
                    Task::none()
                }
            }
            None => {
                self.status = format!("\"{}\" is not in the loaded rows", t.find);
                Task::none()
            }
        }
    }
}

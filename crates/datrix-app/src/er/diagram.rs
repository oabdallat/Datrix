//! Entity-relationship diagram: tables as boxes, foreign keys as lines from the FK column to the
//! referenced column. Layout is computed once on load; drawing is cached on a canvas.

use datrix_core::{ColumnInfo, ForeignKey, TableRef};
use crate::app::Msg;
use crate::er::ErMsg;
use iced::{keyboard, mouse, window};
use iced::widget::canvas::{self, Cache, Frame, Geometry, Path, Stroke, Text};
use iced::{Color, Event, Pixels, Point, Rectangle, Renderer, Size, Theme, Vector};

pub const MAX_TABLES: usize = 80;
const ROW_H: f32 = 20.0;
const HEAD_H: f32 = 30.0;
const CHAR_W: f32 = 7.2;
const GAP_X: f32 = 90.0;
const GAP_Y: f32 = 50.0;
const PAD: f32 = 30.0;
/// How far from the tables the middle of the lines in a gap runs.
const LANE_X: f32 = 20.0;
const LANE_Y: f32 = 15.0;

/// One click of the zoom buttons or turn of the wheel.
pub const STEP: f32 = 1.2;
const ZOOM_MIN: f32 = 0.05;
const ZOOM_MAX: f32 = 3.0;
/// Smaller than this on screen, text cannot be read and is not drawn.
const TEXT_MIN: f32 = 4.0;

/// What part of the diagram shows: the point of it in the middle of the page, and px of screen per px of diagram.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera {
    pub center: Point,
    pub zoom: f32,
}

pub struct Node {
    pub name: TableRef,
    pub cols: Vec<ColumnInfo>,
    pub pos: Point,
    pub size: Size,
    /// Where lines pass the table: x in the gap right of its column of tables, and left of it, and y below its row.
    right: f32,
    left: f32,
    below: f32,
}

pub struct Er {
    pub nodes: Vec<Node>,
    pub fks: Vec<ForeignKey>,
    pub size: Size,
    /// Tables left out because of [`MAX_TABLES`].
    pub skipped: usize,
}

fn box_size(name: &TableRef, cols: &[ColumnInfo]) -> Size {
    let line = |c: &ColumnInfo| c.name.chars().count() + c.data_type.chars().count() + 4;
    let longest = cols.iter().map(line).max().unwrap_or(0).max(name.to_string().chars().count() + 2);
    Size::new((longest as f32 * CHAR_W + 24.0).max(140.0), HEAD_H + cols.len().max(1) as f32 * ROW_H + 6.0)
}

/// Related tables end up next to each other: walk the FK graph from the best-connected table.
fn order(names: &[TableRef], fks: &[ForeignKey]) -> Vec<usize> {
    let idx = |n: &TableRef| names.iter().position(|x| x == n);
    let mut adj = vec![vec![]; names.len()];
    for k in fks {
        if let (Some(a), Some(b)) = (idx(&k.table), idx(&k.ref_table))
            && a != b {
                adj[a].push(b);
                adj[b].push(a);
            }
    }
    let mut by_degree: Vec<usize> = (0..names.len()).collect();
    by_degree.sort_by_key(|i| std::cmp::Reverse(adj[*i].len()));
    let (mut seen, mut out) = (vec![false; names.len()], vec![]);
    for start in by_degree {
        let mut queue = std::collections::VecDeque::from([start]);
        while let Some(i) = queue.pop_front() {
            if std::mem::replace(&mut seen[i], true) {
                continue;
            }
            out.push(i);
            let mut next = adj[i].clone();
            next.sort_by_key(|j| std::cmp::Reverse(adj[*j].len()));
            queue.extend(next);
        }
    }
    out
}

pub fn build(tables: Vec<(TableRef, Vec<ColumnInfo>)>, fks: Vec<ForeignKey>) -> Er {
    let skipped = tables.len().saturating_sub(MAX_TABLES);
    let tables: Vec<_> = tables.into_iter().take(MAX_TABLES).collect();
    let names: Vec<TableRef> = tables.iter().map(|t| t.0.clone()).collect();
    let fks: Vec<ForeignKey> = fks.into_iter().filter(|k| names.contains(&k.table) && names.contains(&k.ref_table)).collect();
    let sizes: Vec<Size> = tables.iter().map(|(n, c)| box_size(n, c)).collect();
    let ord = order(&names, &fks);
    let per_row = ((names.len() as f32).sqrt().ceil() as usize).max(1);

    // Grid in walk order; column widths and row heights are the maxima so nothing overlaps.
    let cells: Vec<(usize, usize, usize)> = ord.iter().enumerate().map(|(n, &i)| (i, n % per_row, n / per_row)).collect();
    let rows = cells.iter().map(|c| c.2).max().map_or(0, |r| r + 1);
    let mut col_w = vec![0f32; per_row];
    let mut row_h = vec![0f32; rows];
    for &(i, c, r) in &cells {
        col_w[c] = col_w[c].max(sizes[i].width);
        row_h[r] = row_h[r].max(sizes[i].height);
    }
    let x_of = |c: usize| PAD + col_w[..c].iter().map(|w| w + GAP_X).sum::<f32>();
    let y_of = |r: usize| PAD + row_h[..r].iter().map(|h| h + GAP_Y).sum::<f32>();
    let mut pos = vec![Point::ORIGIN; names.len()];
    let mut gaps = vec![(0.0, 0.0, 0.0); names.len()];
    for &(i, c, r) in &cells {
        pos[i] = Point::new(x_of(c), y_of(r));
        gaps[i] = (x_of(c) + col_w[c] + LANE_X, x_of(c) - GAP_X + LANE_X, y_of(r) + row_h[r] + LANE_Y);
    }
    let size = Size::new(x_of(per_row) - GAP_X + PAD, y_of(rows) - GAP_Y + PAD);
    let nodes = tables
        .into_iter()
        .zip(pos.into_iter().zip(sizes))
        .zip(gaps)
        .map(|(((name, cols), (pos, size)), (right, left, below))| Node { name, cols, pos, size, right, left, below })
        .collect();
    Er { nodes, fks, size: Size::new(size.width.max(400.0), size.height.max(300.0)), skipped }
}

impl Er {
    /// All of it, but not larger than life.
    pub fn fit(&self, pane: Size) -> Camera {
        let zoom = (pane.width / self.size.width).min(pane.height / self.size.height);
        Camera { center: Point::new(self.size.width / 2.0, self.size.height / 2.0), zoom: zoom.clamp(ZOOM_MIN, 1.0) }
    }

    /// Moves the diagram by `by` px of screen. The middle of the page stays on it, so it cannot get lost.
    fn pan(&self, cam: Camera, by: Vector) -> Camera {
        let to = cam.center - by * (1.0 / cam.zoom);
        Camera { center: Point::new(to.x.clamp(0.0, self.size.width), to.y.clamp(0.0, self.size.height)), ..cam }
    }

    /// Zooms around the place `at`, given from the middle of the page.
    pub fn zoom(&self, cam: Camera, factor: f32, at: Vector) -> Camera {
        let zoom = (cam.zoom * factor).clamp(ZOOM_MIN, ZOOM_MAX);
        let center = cam.center + at * (1.0 / cam.zoom) - at * (1.0 / zoom);
        self.pan(Camera { center, zoom }, Vector::ZERO)
    }

    fn node(&self, name: &TableRef) -> Option<&Node> {
        self.nodes.iter().find(|n| n.name == *name)
    }

    /// Corners of the line of foreign key `i`, from its column to the referenced one. It only runs in the gaps between
    /// the tables, so it never crosses one.
    fn route(&self, i: usize) -> Option<Vec<Point>> {
        let k = &self.fks[i];
        let (a, b) = (self.node(&k.table)?, self.node(&k.ref_table)?);
        let row_y = |n: &Node, col: Option<&String>| {
            let i = col.and_then(|c| n.cols.iter().position(|x| &x.name == c)).unwrap_or(0);
            n.pos.y + HEAD_H + i as f32 * ROW_H + ROW_H / 2.0
        };
        let (ay, by) = (row_y(a, k.columns.first()), row_y(b, k.ref_columns.first()));
        let aside = (i % 5) as f32 * 4.0 - 8.0; // lines in the same gap lie beside each other
        // Out of the side that faces the other table (tables in one column: both on the right).
        let (sx, g1) = if b.pos.x >= a.pos.x { (a.pos.x + a.size.width, a.right) } else { (a.pos.x, a.left) };
        let (ex, g2) = if b.pos.x > a.pos.x { (b.pos.x, b.left) } else { (b.pos.x + b.size.width, b.right) };
        let g2 = if (g1 - g2).abs() < 1.0 { g1 } else { g2 }; // the same gap, up to rounding
        let mut v = vec![Point::new(sx, ay), Point::new(g1 + aside, ay)];
        if g1 != g2 {
            let y = a.below.min(b.below) + aside;
            v.extend([Point::new(g1 + aside, y), Point::new(g2 + aside, y)]);
        }
        v.extend([Point::new(g2 + aside, by), Point::new(ex, by)]);
        Some(v)
    }
}

pub struct View<'a> {
    pub er: &'a Er,
    pub cache: &'a Cache,
    pub cam: Camera,
    /// Ctrl is held: a touchpad zooms too.
    pub zooming: bool,
}

#[derive(Default)]
pub struct Hand {
    /// A drag in progress: where the pointer was last.
    grab: Option<Point>,
    /// Where this frame's events moved the camera so far; the app hears of it only after the last of them.
    cam: Option<Camera>,
}

impl canvas::Program<Msg> for View<'_> {
    type State = Hand;

    fn update(&self, hand: &mut Hand, event: &Event, bounds: Rectangle, cursor: mouse::Cursor) -> Option<canvas::Action<Msg>> {
        let cam = hand.cam.unwrap_or(self.cam);
        let to = match event {
            Event::Window(window::Event::RedrawRequested(_)) => {
                hand.cam = None;
                return None;
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left | mouse::Button::Middle)) => {
                hand.grab = cursor.position_over(bounds);
                return hand.grab.map(|_| canvas::Action::capture());
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left | mouse::Button::Middle)) => return hand.grab.take().map(|_| canvas::Action::request_redraw()),
            // Also outside the page, until the button is let go.
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                let from = std::mem::replace(hand.grab.as_mut()?, *position);
                self.er.pan(cam, *position - from)
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                let at = cursor.position_over(bounds)? - bounds.center();
                match *delta {
                    // A touchpad moves in both directions, as it does everywhere else.
                    mouse::ScrollDelta::Pixels { x, y } if !self.zooming => self.er.pan(cam, Vector::new(x, y)),
                    mouse::ScrollDelta::Pixels { y, .. } => self.er.zoom(cam, STEP.powf(y / 60.0), at),
                    mouse::ScrollDelta::Lines { y, .. } => self.er.zoom(cam, STEP.powf(y), at),
                }
            }
            Event::Keyboard(keyboard::Event::KeyPressed { key: keyboard::Key::Character(c), modifiers, .. }) if modifiers.command() && cursor.is_over(bounds) => match c.as_str() {
                "+" | "=" => self.er.zoom(cam, STEP, Vector::ZERO),
                "-" => self.er.zoom(cam, 1.0 / STEP, Vector::ZERO),
                "0" => self.er.zoom(cam, 1.0 / cam.zoom, Vector::ZERO),
                _ => return None,
            },
            _ => return None,
        };
        hand.cam = Some(to);
        Some(canvas::Action::publish(Msg::Er(ErMsg::Look(Some(to)))).and_capture())
    }

    fn mouse_interaction(&self, hand: &Hand, bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Interaction {
        match hand.grab {
            Some(_) => mouse::Interaction::Grabbing,
            None if cursor.is_over(bounds) => mouse::Interaction::Grab,
            None => mouse::Interaction::default(),
        }
    }

    fn draw(&self, _: &Hand, renderer: &Renderer, theme: &Theme, bounds: Rectangle, _: mouse::Cursor) -> Vec<Geometry> {
        let k = crate::theme::tok(theme);
        let (text_c, dim_c, line_c, fill_c, head_c, accent) = (k.ink, k.line, k.accent, k.panel, k.side, k.accent);
        let g = self.cache.draw(renderer, bounds.size(), |f: &mut Frame| {
            let Camera { center, zoom } = self.cam;
            f.translate(Vector::new(bounds.width / 2.0, bounds.height / 2.0));
            f.scale(zoom);
            f.translate(Vector::new(-center.x, -center.y));
            // (Line widths are px of screen at any zoom.)
            let half = Size::new(bounds.width / zoom / 2.0, bounds.height / zoom / 2.0);
            let shown = Rectangle::new(Point::new(center.x - half.width, center.y - half.height), half * 2.0);
            // Relationships under the boxes.
            for pts in (0..self.er.fks.len()).filter_map(|i| self.er.route(i)) {
                let (first, last) = (pts[0], pts[pts.len() - 1]);
                let path = Path::new(|pb| {
                    pb.move_to(first);
                    for w in pts.windows(2).skip(1) {
                        pb.arc_to(w[0], w[1], 6.0);
                    }
                    pb.line_to(last);
                });
                f.stroke(&path, Stroke::default().with_color(line_c).with_width((1.6 * zoom).clamp(0.7, 2.5)));
                f.fill(&Path::circle(first, 3.5), line_c); // many side
                f.fill(&Path::rectangle(Point::new(last.x - 3.5, last.y - 3.5), Size::new(7.0, 7.0)), line_c); // one side
            }
            for n in self.er.nodes.iter().filter(|n| Rectangle::new(n.pos, n.size).intersects(&shown)) {
                let shape = Path::rounded_rectangle(n.pos, n.size, 6.0.into());
                f.fill(&shape, fill_c);
                f.stroke(&shape, Stroke::default().with_color(dim_c).with_width(1.0));
                f.fill(&Path::rounded_rectangle(n.pos, Size::new(n.size.width, HEAD_H), 6.0.into()), head_c);
                let t = |content: String, x: f32, y: f32, size: f32, color: Color| Text {
                    content,
                    position: Point::new(x, y),
                    color,
                    size: Pixels(size),
                    font: crate::theme::ui(),
                    ..Text::default()
                };
                if 15.0 * zoom < TEXT_MIN {
                    continue;
                }
                f.fill_text(t(n.name.to_string(), n.pos.x + 10.0, n.pos.y + 7.0, 15.0, text_c));
                for (i, c) in n.cols.iter().enumerate().filter(|_| 13.0 * zoom >= TEXT_MIN) {
                    let y = n.pos.y + HEAD_H + i as f32 * ROW_H + 3.0;
                    let name = if c.primary_key { format!("{}  PK", c.name) } else { c.name.clone() };
                    f.fill_text(t(name, n.pos.x + 10.0, y, 13.0, if c.primary_key { accent } else { text_c }));
                    let w = c.data_type.chars().count() as f32 * 6.4;
                    f.fill_text(t(c.data_type.clone(), n.pos.x + n.size.width - w - 10.0, y + 1.0, 11.0, text_c.scale_alpha(0.6)));
                }
            }
        });
        vec![g]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn col(n: &str) -> ColumnInfo {
        ColumnInfo { name: n.into(), data_type: "int".into(), nullable: false, primary_key: n == "id" }
    }
    fn fk(a: &str, b: &str) -> ForeignKey {
        ForeignKey { table: a.into(), columns: vec!["id".into()], ref_table: b.into(), ref_columns: vec!["id".into()] }
    }

    #[test]
    fn layout_places_everything_without_overlap() {
        let names = ["a", "b", "c", "d", "e", "f", "g"];
        let cols = |n: usize| (0..n).map(|i| col(if i == 0 { "id" } else { "some_longer_column_name" })).collect::<Vec<_>>();
        let tables = names.iter().enumerate().map(|(i, n)| ((*n).into(), cols(1 + i * 2))).collect();
        let er = build(tables, vec![fk("a", "b"), fk("b", "c"), fk("d", "e"), fk("e", "f"), fk("f", "g"), fk("zzz", "a")]);
        assert_eq!(er.nodes.len(), 7);
        assert_eq!(er.fks.len(), 5, "FKs to unknown tables are dropped");
        for (i, a) in er.nodes.iter().enumerate() {
            assert!(a.pos.x + a.size.width <= er.size.width && a.pos.y + a.size.height <= er.size.height);
            for b in &er.nodes[i + 1..] {
                let apart = a.pos.x + a.size.width <= b.pos.x
                    || b.pos.x + b.size.width <= a.pos.x
                    || a.pos.y + a.size.height <= b.pos.y
                    || b.pos.y + b.size.height <= a.pos.y;
                assert!(apart, "{} overlaps {}", a.name, b.name);
            }
        }
    }

    #[test]
    fn lines_never_cross_a_table() {
        let names: Vec<String> = (0..12).map(|i| format!("t{i}")).collect();
        let tables = names.iter().enumerate().map(|(i, n)| (n.as_str().into(), (0..1 + i % 5).map(|c| col(if c == 0 { "id" } else { "another_column" })).collect())).collect();
        let all = names.iter().flat_map(|a| names.iter().map(|b| fk(a, b))).collect();
        let er = build(tables, all);
        assert_eq!(er.fks.len(), 144);
        for i in 0..er.fks.len() {
            let pts = er.route(i).unwrap();
            for w in pts.windows(2) {
                assert!(w[0].x == w[1].x || w[0].y == w[1].y, "lines run straight");
                let (x0, x1, y0, y1) = (w[0].x.min(w[1].x), w[0].x.max(w[1].x), w[0].y.min(w[1].y), w[0].y.max(w[1].y));
                assert!(x0 > 0.0 && y0 > 0.0 && x1 < er.size.width && y1 < er.size.height, "{pts:?}");
                for n in &er.nodes {
                    let apart = x1 <= n.pos.x || x0 >= n.pos.x + n.size.width || y1 <= n.pos.y || y0 >= n.pos.y + n.size.height;
                    assert!(apart, "{:?} crosses {}", er.fks[i], n.name);
                }
            }
        }
    }

    #[test]
    fn the_camera_fits_moves_and_zooms() {
        let er = build((0..30).map(|i| (format!("t{i}").into(), vec![col("id")])).collect(), vec![]);
        let pane = Size::new(400.0, 300.0);
        let all = er.fit(pane);
        assert!(all.zoom < 1.0 && er.size.width * all.zoom <= 400.1 && er.size.height * all.zoom <= 300.1);
        assert_eq!(er.fit(Size::new(9000.0, 9000.0)).zoom, 1.0);
        // What is under the pointer stays there.
        let (at, under) = (Vector::new(50.0, -20.0), |c: Camera| c.center + Vector::new(50.0, -20.0) * (1.0 / c.zoom));
        let near = er.zoom(all, 2.0, at);
        assert!((near.zoom / all.zoom - 2.0).abs() < 0.001 && under(near).distance(under(all)) < 0.01);
        // The diagram follows the pointer, and stays in reach.
        assert!((er.pan(near, Vector::new(10.0, 0.0)).center.x - (near.center.x - 10.0 / near.zoom)).abs() < 0.01);
        assert_eq!(er.pan(near, Vector::new(1e6, 1e6)).center, Point::ORIGIN);
        assert_eq!((er.zoom(all, 1e6, Vector::ZERO).zoom, er.zoom(all, 1e-6, Vector::ZERO).zoom), (ZOOM_MAX, ZOOM_MIN));
    }

    #[test]
    fn related_tables_are_adjacent_in_the_walk() {
        let names = ["x1", "y1", "x2", "y2", "x3"].map(TableRef::from);
        let ord = order(&names, &[fk("x1", "x2"), fk("x2", "x3"), fk("y1", "y2")]);
        let by_name: Vec<&str> = ord.iter().map(|i| names[*i].name.as_str()).collect();
        assert_eq!(by_name.len(), 5);
        let at = |n: &str| by_name.iter().position(|x| *x == n).unwrap();
        // the x-chain is visited as one run, then the y pair
        assert!(at("x1").abs_diff(at("x2")) <= 2 && at("x2").abs_diff(at("x3")) <= 2);
        assert_eq!(at("y1").abs_diff(at("y2")), 1);
    }

    #[test]
    fn caps_table_count() {
        let tables = (0..MAX_TABLES + 5).map(|i| (format!("t{i}").into(), vec![col("id")])).collect();
        let er = build(tables, vec![]);
        assert_eq!((er.nodes.len(), er.skipped), (MAX_TABLES, 5));
        assert_eq!(build(vec![], vec![]).nodes.len(), 0);
    }
}

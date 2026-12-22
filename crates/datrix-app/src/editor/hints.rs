//! The suggestion list of the SQL editor: its state, its keys and its popup at the caret.
//! What to suggest is decided in `datrix_application::queries::autocomplete`.

use crate::app::{App, Msg};
use crate::editor::view::EDITOR_LH;
use crate::editor::{EditorMsg, sqlsplit};
use crate::icons::{Ico, Tone, icon};
use crate::sessions::{RETRY, blocking, with_conn};
use crate::sidebar::tree;
use crate::tabs::model::{Tab, typed_char};
use crate::theme as th;
use crate::theme::txt as text;
use crate::widgets::El;
use datrix_application::queries::autocomplete::{self, Completion, Kind};
use datrix_core::{TableInfo, TableRef};
use iced::advanced::widget::{Operation, Tree};
use iced::advanced::{Clipboard, Layout as Lay, Shell, Widget, input_method::InputMethod, layout, mouse, overlay, renderer};
use iced::widget::text_editor::{Action, Cursor, Edit, Position};
use iced::widget::{Column, Space, button, column, container, mouse_area, row, scrollable};
use iced::{Center, Element, Event, Fill, Length, Padding, Point, Rectangle, Size, Task, Theme, Vector};
use std::collections::BTreeMap;
use std::sync::Arc;

const W: f32 = 520.0;
const ROW_H: f32 = 24.0;
const ROWS: usize = 10;
const LIST_ID: &str = "datrix-hints";

/// An open suggestion list.
pub(crate) struct Hints {
    tab: u64,
    c: Completion,
    /// The highlighted row; None while Enter should still start a new line.
    sel: Option<usize>,
    /// The user moved to that row, so it stays chosen when the list is refilled.
    moved: bool,
    /// First row in view.
    top: usize,
    /// Where the replaced word begins on screen. Unknown until the editor has drawn the new text.
    at: Option<Point>,
    /// Opened with Ctrl+Space.
    asked: bool,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum HintKey {
    Tab,
    Enter,
    Up,
    Down,
    PageUp,
    PageDown,
}

impl App {
    pub(crate) fn hints_open(&self) -> bool {
        self.editor.hints.as_ref().is_some_and(|h| h.tab == self.active && !h.c.items.is_empty())
    }

    /// An action of the SQL editor: typing opens or narrows the list, everything else closes it.
    pub(crate) fn edit_sql(&mut self, a: Action) -> Task<Msg> {
        let typed = typed_char(&a);
        let narrow = matches!(a, Action::Edit(Edit::Backspace | Edit::Delete)) && self.hints_open();
        let (id, text_height) = (self.active, self.editor.height - 16.0);
        if let Some(t) = self.tab(id) {
            // The wheel also turns the text of an editor without the focus, which draws no caret to tell the place.
            if let Action::Scroll { lines } = a {
                let last = t.editor.line_count() as f32 * EDITOR_LH - text_height;
                t.top = (t.top + lines as f32 * EDITOR_LH).min(last).max(0.0);
            }
            t.perform(a);
        }
        if narrow || typed.is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | ' ' | '(' | '"' | '`' | '[' | ':' | '$' | '#')) {
            let asked = narrow && self.editor.hints.as_ref().is_some_and(|h| h.asked);
            self.suggest(asked)
        } else {
            self.editor.hints = None;
            Task::none()
        }
    }

    /// Fills the list for the cursor's place. `asked` (Ctrl+Space) shows it where typing alone would not.
    pub(crate) fn suggest(&mut self, asked: bool) -> Task<Msg> {
        let t = self.active_tab();
        let cur = t.editor.cursor();
        let lang = self.lang(t.session.as_deref());
        let text = t.editor.text();
        // Redis and MongoDB consoles take commands, not SQL; an Elasticsearch console takes both.
        if cur.selection.is_some() || t.table.is_some() || !t.show_sql || matches!(lang, "CMD" | "JSON") || (lang == "REST" && !sqlsplit::requests(&text).is_empty()) {
            self.editor.hints = None;
            return Task::none();
        }
        let sess = t.session.as_deref().and_then(|n| self.session(n));
        let empty = BTreeMap::new();
        let mut tables: Vec<(&TableInfo, bool)> = vec![];
        if let Some(s) = sess {
            let own: std::collections::HashSet<&TableRef> = tree::user_tables(&s.tables, &s.objects).map(|t| &t.name).collect();
            tables = s.tables.iter().map(|t| (t, !own.contains(&t.name))).collect();
        }
        let schema = autocomplete::Schema {
            dialect: t.session.as_deref().map(|s| self.dialect(s)).unwrap_or_default(),
            tables,
            columns: sess.map_or(&empty, |s| &s.cols),
            fks: sess.and_then(|s| s.fks.as_deref()).unwrap_or_default(),
            objects: sess.map_or(&[], |s| &s.objects),
        };
        let off = sqlsplit::offset(&text, cur.position.line, cur.position.column);
        let c = autocomplete::complete(&text, off, &schema);
        let (id, name) = (t.id, t.session.clone());
        let load = name.map_or_else(Task::none, |n| self.load_hints(&n, &c));
        // Kept even without items while columns are on their way: the list appears when they arrive.
        if !(asked || c.auto || c.start < off) || (c.items.is_empty() && c.missing.is_empty() && !c.wants_fks) {
            self.editor.hints = None;
            return load;
        }
        // The word that was being typed keeps the list where it is.
        let old = self.editor.hints.take().filter(|h| h.tab == id && h.c.start == c.start);
        // Ctrl+Space changes no text, so the caret is where the editor last drew it.
        let at = old.as_ref().and_then(|h| h.at).or_else(|| asked.then(|| self.word_start(&text, c.start, off)).flatten());
        let sel = (asked || c.preselect).then_some(0);
        self.editor.hints = Some(Hints { tab: id, c, sel, moved: false, top: 0, at, asked });
        Task::batch([load, scroll_to(0)])
    }

    /// Screen position of byte `start`, from the caret at byte `off` behind it on the same line.
    fn word_start(&self, text: &str, start: usize, off: usize) -> Option<Point> {
        let back = text.get(start..off).map_or(0, |w| w.chars().count());
        self.editor.caret.map(|p| Point::new(p.x - back as f32 * CHAR_W, p.y))
    }

    /// Reads the columns (and foreign keys) the suggestions lack, once each, in the background. A read that failed is tried again after [`RETRY`].
    fn load_hints(&mut self, sess: &str, c: &Completion) -> Task<Msg> {
        let fks = c.wants_fks && self.caps(sess).foreign_keys;
        let Some(s) = self.sessions.iter_mut().find(|s| s.name == sess) else { return Task::none() };
        let mut tasks = vec![];
        for table in &c.missing {
            if s.cols_asked.get(table).is_none_or(|failed| failed.is_some_and(|t| t.elapsed() >= RETRY)) {
                s.cols_asked.insert(table.clone(), None);
                let (conn, t, sess, table) = (s.conn.clone(), table.clone(), sess.to_string(), table.clone());
                tasks.push(Task::perform(blocking(move || with_conn(&conn, |c| c.columns(&t))), move |r| Msg::Editor(EditorMsg::HintCols(sess.clone(), table.clone(), r))));
            }
        }
        if fks {
            tasks.push(self.ask_fks(sess));
        }
        Task::batch(tasks)
    }

    /// Columns or foreign keys arrived: refill an open list that can use them.
    pub(crate) fn hints_loaded(&mut self, sess: &str) -> Task<Msg> {
        let Some(h) = self.editor.hints.as_ref().filter(|h| h.tab == self.active) else { return Task::none() };
        if self.active_tab().session.as_deref() != Some(sess) {
            return Task::none();
        }
        let (asked, chosen) = (h.asked, h.sel.filter(|_| h.moved).and_then(|i| h.c.items.get(i)).cloned());
        let t = self.suggest(asked);
        if let (Some(h), Some(c)) = (&mut self.editor.hints, chosen)
            && let Some(i) = h.c.items.iter().position(|i| *i == c)
        {
            (h.sel, h.moved) = (Some(i), true);
            h.top = i.saturating_sub(ROWS - 1);
            return Task::batch([t, scroll_to(h.top)]);
        }
        t
    }

    /// The editor drew its caret at `p`, or has no focus (None).
    pub(crate) fn caret_moved(&mut self, p: Option<Point>) {
        self.editor.caret = p;
        if p.is_none() {
            self.editor.hints = None;
            return;
        }
        let Some(h) = self.editor.hints.as_ref().filter(|h| h.at.is_none() && h.tab == self.active) else { return };
        let t = self.active_tab();
        let (text, cur) = (t.editor.text(), t.editor.cursor().position);
        let at = self.word_start(&text, h.c.start, sqlsplit::offset(&text, cur.line, cur.column));
        if let Some(h) = &mut self.editor.hints {
            h.at = at;
        }
    }

    pub(crate) fn hint_key(&mut self, k: HintKey) -> Task<Msg> {
        let open = self.hints_open();
        let Some(h) = self.editor.hints.as_mut().filter(|_| open) else {
            let edit = match k {
                HintKey::Tab => Edit::Indent,
                HintKey::Enter => Edit::Enter,
                _ => return Task::none(),
            };
            return self.edit_sql(Action::Edit(edit));
        };
        let n = h.c.items.len();
        let to = match (k, h.sel) {
            (HintKey::Tab, sel) => return self.accept(sel.unwrap_or(0)),
            (HintKey::Enter, Some(i)) => {
                // A word typed in full needs no completing: the key does what it says.
                let t = self.active_tab();
                let h = self.editor.hints.as_ref().filter(|h| t.editor.text().get(h.c.start..h.c.end).is_some_and(|w| h.c.items[i].insert.eq_ignore_ascii_case(w)));
                return if h.is_some() { self.edit_sql(Action::Edit(Edit::Enter)) } else { self.accept(i) };
            }
            (HintKey::Enter, None) => return self.edit_sql(Action::Edit(Edit::Enter)),
            (HintKey::Down, None) => 0,
            (HintKey::Up, None) => n - 1,
            (HintKey::Down, Some(i)) => (i + 1) % n,
            (HintKey::Up, Some(i)) => (i + n - 1) % n,
            (HintKey::PageDown, i) => (i.unwrap_or(0) + ROWS).min(n - 1),
            (HintKey::PageUp, i) => i.unwrap_or(0).saturating_sub(ROWS),
        };
        (h.sel, h.moved) = (Some(to), true);
        h.top = h.top.clamp((to + 1).saturating_sub(ROWS), to);
        scroll_to(h.top)
    }

    /// Writes suggestion `i` over the typed word.
    pub(crate) fn accept(&mut self, i: usize) -> Task<Msg> {
        let id = self.active;
        let Some(h) = self.editor.hints.take().filter(|h| h.tab == id) else { return Task::none() };
        let Some(item) = h.c.items.get(i) else { return Task::none() };
        let Some(t) = self.tab(id) else { return Task::none() };
        let text = t.editor.text();
        let pos = |off: usize| {
            let head = text.get(..off).unwrap_or(&text);
            Position { line: head.matches('\n').count(), column: head.len() - head.rfind('\n').map_or(0, |n| n + 1) }
        };
        if h.c.start < h.c.end {
            t.editor.move_to(Cursor { position: pos(h.c.end), selection: Some(pos(h.c.start)) });
        }
        t.perform(Action::Edit(Edit::Paste(Arc::new(item.insert.clone()))));
        // `schema.` and `count(` lead straight to the next choice.
        if item.insert.ends_with(['.', '(']) { self.suggest(false) } else { Task::none() }
    }

    pub(crate) fn hints_layer(&self) -> Option<El<'_>> {
        let h = self.editor.hints.as_ref().filter(|_| self.hints_open() && self.menu.is_none() && self.confirm.is_none() && self.form.is_none() && !self.settings.open)?;
        let at = h.at?;
        let mut list = Column::new();
        for (i, it) in h.c.items.iter().enumerate() {
            let on = h.sel == Some(i);
            let (ico, tone) = match it.kind {
                Kind::Join => (Ico::Er, Tone::Accent),
                Kind::Column => (if it.detail.contains("PK") { Ico::Key } else { Ico::Right }, if it.detail.contains("PK") { Tone::Warn } else { Tone::Dim }),
                Kind::Alias => (Ico::Layers, Tone::Accent),
                Kind::Table => (Ico::Table, Tone::Accent),
                Kind::View => (Ico::Eye, Tone::Accent),
                Kind::Schema => (Ico::Folder, Tone::Dim),
                Kind::Routine | Kind::Function => (Ico::Func, Tone::Ok),
                Kind::Object => (Ico::Database, Tone::Dim),
                Kind::Type => (Ico::Hash, Tone::Dim),
                Kind::Keyword => (Ico::Script, Tone::Faint),
            };
            // A join or a long name may use the whole row; its description gives way.
            let room = ((W - 64.0) / CHAR_W) as usize;
            let shown = it.label.chars().count();
            let mut line = row![icon(ico, 13.0, tone), text(clip(&it.label, room)).size(12).font(th::mono()).wrapping(iced::widget::text::Wrapping::None)].spacing(8).align_y(Center).height(Fill);
            let left = room.saturating_sub(shown + 2);
            if left > 6 && !it.detail.is_empty() {
                line = line.push(Space::new().width(Fill)).push(text(clip(&it.detail, left)).size(11).style(th::t_faint).wrapping(iced::widget::text::Wrapping::None));
            }
            list = list.push(button(line).on_press(Msg::Editor(EditorMsg::Accept(i))).padding([0, 8]).width(Fill).height(ROW_H).style(th::nav_btn(on)));
        }
        let rows = h.c.items.len().min(ROWS) as f32 * ROW_H;
        let keys = if h.sel.is_some() { "Tab or Enter inserts" } else { "Tab inserts the first \u{b7} \u{2193} to choose" };
        let foot = row![text(keys).size(10.5).style(th::t_faint), Space::new().width(Fill), text("Ctrl+Space opens \u{b7} Esc closes").size(10.5).style(th::t_faint)];
        let panel = container(column![scrollable(list).id(LIST_ID).style(th::scroll).height(rows), th::hline(), container(foot).padding([0, 8]).height(20).align_y(Center)]).padding(4).width(W).style(th::menu_box);
        let height = rows + 21.0 + 8.0;
        // Below the line, or above it where the window ends.
        let below = at.y + EDITOR_LH + 2.0;
        let y = if below + height > self.window.size.height - 4.0 && at.y - height > 4.0 { at.y - height - 2.0 } else { below };
        let x = (at.x - 34.0).min(self.window.size.width - W - 8.0).max(8.0);
        // The press ends here: it must reach neither the editor nor the rows behind the list.
        let panel = mouse_area(panel).on_press(Msg::Noop);
        Some(container(panel).padding(Padding { top: y, right: 0.0, bottom: 0.0, left: x }).width(Fill).height(Fill).into())
    }

    /// Wraps the SQL editor so the app learns where its caret is.
    pub(crate) fn watch_caret<'a>(&self, tab: &Tab, editor: impl Into<El<'a>>) -> El<'a> {
        Element::new(Watch { editor: editor.into(), line: caret_line(&tab.editor), top: tab.top, known: self.editor.caret, wanted: self.editor.hints.as_ref().is_some_and(|h| h.at.is_none()) })
    }
}

/// The line whose position the editor reports: the caret's, or the first one with selected text on it.
fn caret_line(c: &iced::widget::text_editor::Content) -> Option<usize> {
    let cur = c.cursor();
    let Some(other) = cur.selection else { return Some(cur.position.line) };
    let key = |p: &Position| (p.line, p.column);
    let (a, b) = if key(&cur.position) <= key(&other) { (cur.position, other) } else { (other, cur.position) };
    (a.line..=b.line).find(|&l| {
        let from = if l == a.line { a.column } else { 0 };
        let to = if l == b.line { b.column } else { c.line(l).map_or(0, |l| l.text.len()) };
        to > from
    })
}

/// Width of one character of the editor's 12px monospace font.
const CHAR_W: f32 = 7.2;

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { format!("{}...", s.chars().take(n.saturating_sub(3)).collect::<String>()) }
}

fn scroll_to(row: usize) -> Task<Msg> {
    iced::widget::operation::scroll_to(LIST_ID, scrollable::AbsoluteOffset { x: None, y: Some(row as f32 * ROW_H) })
}

/// The text editor keeps its caret's position to itself, except that it tells the input method (so a candidate
/// window opens there). This passes everything on to the editor and reads that.
struct Watch<'a> {
    editor: El<'a>,
    /// The line the reported position is on, and how far the app thinks the text is scrolled.
    line: Option<usize>,
    top: f32,
    known: Option<Point>,
    /// The app waits for a position, changed or not.
    wanted: bool,
}

impl Widget<Msg, Theme, iced::Renderer> for Watch<'_> {
    fn size(&self) -> Size<Length> {
        self.editor.as_widget().size()
    }
    fn layout(&mut self, tree: &mut Tree, renderer: &iced::Renderer, limits: &layout::Limits) -> layout::Node {
        self.editor.as_widget_mut().layout(tree, renderer, limits)
    }
    fn draw(&self, tree: &Tree, r: &mut iced::Renderer, theme: &Theme, style: &renderer::Style, layout: Lay<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
        self.editor.as_widget().draw(tree, r, theme, style, layout, cursor, viewport);
    }
    fn tag(&self) -> iced::advanced::widget::tree::Tag {
        self.editor.as_widget().tag()
    }
    fn state(&self) -> iced::advanced::widget::tree::State {
        self.editor.as_widget().state()
    }
    fn children(&self) -> Vec<Tree> {
        self.editor.as_widget().children()
    }
    fn diff(&self, tree: &mut Tree) {
        self.editor.as_widget().diff(tree);
    }
    fn operate(&mut self, tree: &mut Tree, layout: Lay<'_>, renderer: &iced::Renderer, operation: &mut dyn Operation) {
        self.editor.as_widget_mut().operate(tree, layout, renderer, operation);
    }
    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Lay<'_>, cursor: mouse::Cursor, renderer: &iced::Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Msg>, viewport: &Rectangle) {
        let before = std::mem::replace(shell.input_method_mut(), InputMethod::Disabled);
        self.editor.as_widget_mut().update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
        if matches!(event, Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)))
            && let Some(p) = cursor.position_in(layout.bounds())
        {
            shell.publish(Msg::Editor(EditorMsg::RightClick(p - Vector::new(0.0, 8.0)))); // the editor's top padding
            shell.capture_event();
        }
        if matches!(event, Event::Window(iced::window::Event::RedrawRequested(_))) {
            let caret = match shell.input_method() {
                InputMethod::Enabled { cursor, .. } => Some(cursor.position()),
                InputMethod::Disabled => None,
            };
            // shortcut: a line too long for the editor counts as one, so numbers are off behind it; count the wrapped
            // rows when iced tells them.
            let top = caret.zip(self.line).map(|(p, l)| (l as f32 * EDITOR_LH - (p.y - layout.bounds().y - 8.0)).max(0.0)).filter(|t| (t - self.top).abs() > 0.5);
            if caret != self.known || top.is_some() || (self.wanted && caret.is_some()) {
                shell.publish(Msg::Editor(EditorMsg::Caret(caret, top)));
            }
        }
        if before.is_enabled() {
            *shell.input_method_mut() = before; // another text box asked first
        }
    }
    fn mouse_interaction(&self, tree: &Tree, layout: Lay<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &iced::Renderer) -> mouse::Interaction {
        self.editor.as_widget().mouse_interaction(tree, layout, cursor, viewport, renderer)
    }
    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Lay<'b>, renderer: &iced::Renderer, viewport: &Rectangle, translation: Vector) -> Option<overlay::Element<'b, Msg, Theme, iced::Renderer>> {
        self.editor.as_widget_mut().overlay(tree, layout, renderer, viewport, translation)
    }
}

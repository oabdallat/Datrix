//! The window itself: size and place, quitting, and the mouse and keys that belong to no widget.

use crate::app::{App, Msg};
use crate::connections::{ConnectionsMsg, Step};
use crate::editor::view::EDITOR_ID;
use crate::menu::MenuMsg;
use crate::platform::{on_screen, set_big_icon};
use crate::results::edits::EditsMsg;
use crate::sessions::{Conn, SessionsMsg, blocking, wait_free};
use crate::sidebar::{SIDEBAR_MAX, SIDEBAR_MIN, SidebarMsg};
use crate::widgets::DIALOG_ID;
use iced::advanced::widget::operation::{self, Operation, Outcome};
use iced::advanced::widget::Id;
use iced::{Point, Rectangle, Size, Task, keyboard};

#[derive(Debug, Clone)]
pub(crate) enum WindowMsg {
    Close,
    Monitor(Option<Size>),
    Cursor(Point),
    Resized(Size),
    GlobalUp,
    Escape,
    /// Quit without asking.
    CloseNow,
    /// The window moved: its new spot is the one to reopen at (unless it moved because it was maximized).
    Moved,
    /// Window position for a size taken at that moment (`true`: then save and close).
    Placed(Option<Point>, Size, bool),
    /// ...and whether it is maximized.
    Track(Option<Point>, Size, bool, bool),
    /// Shift / Ctrl state, for clicks that extend a selection.
    Mods(keyboard::Modifiers),
    /// Enter outside text boxes: continues the wizard's driver step, else edits the selected cell.
    EnterKey,
    /// Tab / Shift+Tab outside the SQL editor: next / previous text box (dialogs, wizard, filters).
    FocusNext(bool),
}

/// The window and the mouse in it.
pub(crate) struct State {
    pub(crate) size: Size,
    pub(crate) cursor: Point,
    pub(crate) mods: keyboard::Modifiers,
    /// The first window size arrived and was checked against the screen.
    pub(crate) fitted: bool,
    /// The window's normal rectangle (screen points) and maximized flag, saved on close.
    pub(crate) placement: Option<datrix_store::WindowState>,
}

/// Moves the focus to the next (or previous) text box of the open dialog, round and round. The first pass finds the
/// box that has it, the second one gives it to the one at `to`.
struct FocusIn {
    back: bool,
    /// The last container was the dialog, so what comes next is its content.
    entering: bool,
    inside: bool,
    /// Boxes of the dialog seen in this pass, and the one among them that has the focus.
    count: usize,
    at: Option<usize>,
    to: Option<usize>,
}

impl FocusIn {
    fn new(back: bool) -> Self {
        Self { back, entering: false, inside: false, count: 0, at: None, to: None }
    }
}

impl Operation for FocusIn {
    fn container(&mut self, id: Option<&Id>, _: Rectangle) {
        self.entering = id == Some(&Id::new(DIALOG_ID));
    }

    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        let outside = self.inside;
        self.inside |= std::mem::take(&mut self.entering);
        operate(self);
        self.inside = outside;
    }

    fn focusable(&mut self, _: Option<&Id>, _: Rectangle, state: &mut dyn operation::Focusable) {
        let here = self.inside.then_some(self.count);
        self.count += usize::from(self.inside);
        match self.to {
            None if here.is_some() && state.is_focused() => self.at = here,
            None => {}
            Some(to) if here == Some(to) => state.focus(),
            Some(_) => state.unfocus(),
        }
    }

    fn finish(&self) -> Outcome<()> {
        if self.to.is_some() || self.count == 0 {
            return Outcome::None;
        }
        let to = match (self.at, self.back) {
            (None, false) => 0,
            (None, true) => self.count - 1,
            (Some(i), false) => (i + 1) % self.count,
            (Some(i), true) => (i + self.count - 1) % self.count,
        };
        Outcome::Chain(Box::new(Self { to: Some(to), ..Self::new(self.back) }))
    }
}

impl App {
    pub(crate) fn update_window(&mut self, msg: WindowMsg) -> Task<Msg> {
        match msg {
            WindowMsg::Close => {
                self.updates.restarting = false; // a restart that was asked for and cancelled
                self.ask_quit()
            }
            WindowMsg::Moved => {
                let s = self.window.size;
                iced::window::oldest().and_then(iced::window::position).map(move |p| Msg::Window(WindowMsg::Placed(p, s, false)))
            }
            // Close: the window's rectangle and state as it is now, then save and close.
            WindowMsg::CloseNow => {
                // Again, before anything is stopped: a window may have been opened while this one asked.
                if self.restart_blocked() {
                    return Task::none();
                }
                if let Some(j) = &self.backup.job {
                    j.ctl.stop();
                }
                let s = self.window.size;
                let place = move || iced::window::oldest().and_then(iced::window::position).map(move |p| Msg::Window(WindowMsg::Placed(p, s, true)));
                let stopped = self.stop_all();
                let job = self.backup.job.as_ref().map(|j| std::sync::Arc::downgrade(&j.ctl));
                if stopped.is_empty() && job.is_none() {
                    return place();
                }
                self.status = if self.backup.job.as_ref().is_some_and(|j| j.ctl.must_end()) { "Datrix closes when the schema is there again..." } else { "Stopping what still runs..." }.into();
                let wait = move || {
                    wait_free(&stopped);
                    if let Some(j) = job {
                        crate::backup::wait_cleaned(&j, std::time::Duration::from_secs(20));
                    }
                    Ok(())
                };
                Task::perform(blocking(wait), |_| ()).then(move |()| place())
            }
            // Asked in this order (size when the event fired, then position, then maximized), a maximize at
            // any point in between shows up in the last answer and the rectangle is not taken.
            WindowMsg::Placed(p, s, closing) => iced::window::oldest().and_then(iced::window::is_maximized).map(move |m| Msg::Window(WindowMsg::Track(p, s, m, closing))),
            WindowMsg::Track(p, s, maxed, closing) => self.track_window(p, s, maxed, closing),
            WindowMsg::Cursor(p) => self.cursor_moved(p),
            WindowMsg::Resized(s) => self.window_resized(s),
            WindowMsg::Monitor(m) => match m {
                // Both sizes are in UI units; 48 leaves room for a taskbar.
                Some(m) if self.window.size.width > m.width || self.window.size.height > m.height - 48.0 => iced::window::oldest().and_then(|id| iced::window::maximize(id, true)),
                _ => Task::none(),
            },
            WindowMsg::Escape if self.hints_open() => {
                self.editor.hints = None;
                Task::none()
            }
            WindowMsg::Escape => self.escape(),
            WindowMsg::GlobalUp => self.mouse_up(),
            // Enter takes the safe answer of a question only; Ctrl+Enter held down (Run) does not answer what it caused.
            WindowMsg::EnterKey if self.confirm.is_some() => {
                if self.confirm.as_ref().is_some_and(|c| !c.danger) && !self.window.mods.command() { self.update(Msg::Menu(MenuMsg::ConfirmYes)) } else { Task::none() }
            }
            // Step 2 of the wizard has no text box: Enter (not F2) means Continue.
            WindowMsg::EnterKey if self.form.as_ref().is_some_and(|f| f.step == Step::Driver) => self.update(Msg::Connections(ConnectionsMsg::ConfirmDriver)),
            WindowMsg::EnterKey if self.form.as_ref().is_some_and(|f| f.step == Step::Pick) => self.update(Msg::Connections(ConnectionsMsg::ContinueDriver)),
            WindowMsg::EnterKey => self.update(Msg::Edits(EditsMsg::EditKey)),
            // iced's own order is the whole window, also what is behind a dialog.
            WindowMsg::FocusNext(back) if self.form.is_some() || self.dialog_open() => iced_runtime::task::effect(iced_runtime::Action::widget(FocusIn::new(back))),
            WindowMsg::FocusNext(back) => if back { iced::widget::operation::focus_previous() } else { iced::widget::operation::focus_next() },
            WindowMsg::Mods(m) => {
                self.window.mods = m;
                Task::none()
            }
        }
    }

    /// Stops the statements that still run, and returns their connections.
    fn stop_all(&mut self) -> Vec<Conn> {
        let running: Vec<u64> = self.tabs.iter().filter(|t| t.running).map(|t| t.id).collect();
        running.into_iter().filter_map(|id| self.stop_tab(id)).collect()
    }

    pub(crate) fn ask_quit(&mut self) -> Task<Msg> {
        let pending: Vec<String> = self.sessions.iter().filter(|s| s.pending).map(|s| self.conn_title(&s.name)).collect();
        let mut text = vec![];
        if !pending.is_empty() {
            text.push(format!("{} has uncommitted changes. Quitting rolls them back. Cancel, then use Commit in the toolbar to keep them.", pending.join(", ")));
        }
        let list = |names: Vec<String>| {
            let more = if names.len() > 5 { format!(" and {} more", names.len() - 5) } else { String::new() };
            format!("{}{more}.", names[..names.len().min(5)].join(", "))
        };
        // Rows of a table tab are only being read: nothing to ask about.
        let mut running: Vec<String> = self.tabs.iter().filter(|t| t.running && t.table.is_none()).map(|t| format!("'{}'", t.title)).collect();
        running.extend(self.backup.job.as_ref().map(|j| j.what.clone()));
        if !running.is_empty() {
            text.push(format!("Still running, and stopped when you quit: {}", list(running)));
        }
        let unsaved: Vec<String> = self.tabs.iter().filter_map(|t| Some(format!("'{}' ({})", t.title, t.unsaved()?))).collect();
        if !unsaved.is_empty() {
            text.push(format!("Not saved anywhere, and lost when you quit: {}", list(unsaved)));
        }
        if text.is_empty() {
            return self.update(Msg::Window(WindowMsg::CloseNow));
        }
        let ok = if pending.is_empty() { "Quit" } else { "Roll back and quit" };
        self.update(Msg::Menu(MenuMsg::Ask(text.join("\n\n"), ok, Box::new(Msg::Window(WindowMsg::CloseNow)))))
    }

    /// ...and whether it is maximized.
    fn track_window(&mut self, p: Option<Point>, s: Size, maxed: bool, closing: bool) -> Task<Msg> {
        if maxed {
            // Keep the normal rectangle from before maximizing (centered default if never seen).
            let d = Size::new(1180.0 * self.settings.scale, 720.0 * self.settings.scale);
            self.window.placement.get_or_insert(datrix_store::WindowState { x: None, y: None, width: d.width, height: d.height, maximized: true }).maximized = true;
        } else if let Some(p) = p.filter(|p| p.x > -10_000.0 && s.width >= 1.0) {
            // (A minimized window reports 0x0 at (-32000, -32000): not a place to come back to.)
            self.window.placement = Some(datrix_store::WindowState { x: Some(p.x), y: Some(p.y), width: s.width * self.settings.scale, height: s.height * self.settings.scale, maximized: false });
        }
        if !closing {
            return Task::none();
        }
        self.save_ui();
        let mut tabs = std::mem::take(&mut self.tabs);
        for t in &mut tabs {
            self.remember_unfinished(t, "Datrix was closed while it ran");
        }
        self.tabs = tabs;
        let restarting = self.updates.restarting;
        if !self.start_new_version() {
            return Task::none();
        }
        if restarting {
            // Everything is saved. Work in the background, such as connecting to a server that does not answer, must not
            // keep this process around without a window: the Windows setup waits for its end.
            std::thread::spawn(|| {
                std::thread::sleep(std::time::Duration::from_secs(3));
                std::process::exit(0);
            });
        }
        if let Some(p) = &self.updates.progress {
            p.cancel(); // the process ends only when the download does
        }
        iced::window::oldest().and_then(iced::window::close)
    }

    fn cursor_moved(&mut self, p: Point) -> Task<Msg> {
        self.window.cursor = p;
        if let Some((y0, h0)) = self.editor.split {
            self.editor.height = (h0 + p.y - y0).clamp(80.0, (self.window.size.height - 260.0).max(120.0));
        }
        if let Some((x0, w0)) = self.sidebar.resize {
            self.sidebar.width = (w0 + p.x - x0).clamp(SIDEBAR_MIN, SIDEBAR_MAX);
        }
        if let Some((c, x0, w0)) = self.results.col_drag {
            let id = self.active;
            if let Some(w) = self.tab(id).and_then(|t| t.widths.get_mut(c)) {
                *w = (w0 + p.x - x0).clamp(48.0, 900.0);
            }
        }
        if let Some(d) = self.sidebar.drag.as_mut().filter(|d| !d.live)
            && (p.x - d.start.x).hypot(p.y - d.start.y) > 6.0
        {
            d.live = true;
        }
        Task::none()
    }

    fn window_resized(&mut self, s: Size) -> Task<Msg> {
        self.window.size = s;
        // Every resize while not maximized updates the rectangle to reopen at.
        let track = iced::window::oldest().and_then(iced::window::position).map(move |p| Msg::Window(WindowMsg::Placed(p, s, false)));
        if std::mem::replace(&mut self.window.fitted, true) {
            return track;
        }
        let icon = iced::window::oldest().and_then(|id| iced::window::run(id, set_big_icon)).discard();
        // A saved spot on a monitor that is gone would open the window out of sight.
        let rescue = iced::window::oldest().and_then(|id| iced::window::run(id, on_screen).then(move |on| if on { Task::none() } else { iced::window::move_to(id, Point::new(40.0, 40.0)) }));
        // The default (first run, Medium / Large) or a saved size can outgrow this screen.
        let fit = iced::window::oldest().and_then(iced::window::monitor_size).map(|v| Msg::Window(WindowMsg::Monitor(v)));
        Task::batch([track, icon, rescue, fit])
    }

    fn escape(&mut self) -> Task<Msg> {
        if self.menu.is_none() && self.confirm.is_none() {
            // Esc closes the topmost dialog.
            if self.settings.open {
                self.settings.open = false;
            } else if self.form.is_some() {
                self.form = None;
            } else {
                self.backup.close();
            }
        }
        (self.menu, self.sidebar.drag) = (None, None);
        // It belongs to the question, not to the cell edit or new row behind it.
        if self.confirm.is_some() {
            return self.close_confirm();
        }
        let id = self.active;
        if let Some(t) = self.tab(id) {
            t.editing = None;
            t.inserting = None;
            t.confirm_delete = false;
        }
        Task::none()
    }

    fn mouse_up(&mut self) -> Task<Msg> {
        if self.sidebar.resize.is_some() {
            self.save_ui(); // its new width
        }
        (self.editor.split, self.sidebar.resize, self.results.col_drag) = (None, None, None);
        if std::mem::take(&mut self.editor.refocus) {
            return iced::widget::operation::focus(EDITOR_ID);
        }
        let Some(d) = self.sidebar.drag.take() else { return Task::none() };
        let over = self.sidebar.hover.clone();
        if d.live {
            self.drop_row(&d.key, over.as_deref());
            self.sidebar.hover = None;
            Task::none()
        } else if over.as_deref() == Some(d.key.as_str()) {
            self.sidebar.picked = Some(d.key.clone());
            match d.key.split_once(':') {
                Some(("c", name)) => {
                    // A live connection's row also folds / unfolds its tables.
                    if self.session(name).is_some() && !self.sidebar.shut_conns.remove(name) {
                        self.sidebar.shut_conns.insert(name.to_string());
                    }
                    self.update(Msg::Sessions(SessionsMsg::Connect(name.to_string())))
                }
                Some(("f", path)) => self.update(Msg::Sidebar(SidebarMsg::ToggleFolder(path.to_string()))),
                _ => Task::none(),
            }
        } else {
            Task::none()
        }
    }
}

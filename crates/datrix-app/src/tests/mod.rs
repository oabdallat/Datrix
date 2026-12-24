//! Tests that drive the whole app: messages in, the real view drawn in a window that is never shown.

mod backup;
mod browsing;
mod dialogs;
mod documents;
mod editing;
mod history;
pub(crate) mod keys;
mod polish;
mod read_only;
mod safety;
mod scripts;
mod stopping;
mod suggestions;
mod tab_strip;
mod updates;

use crate::app::{App, Msg};
use crate::results::ResultsMsg;
use crate::sessions::Session;
use crate::window::WindowMsg;
use datrix_core::Dialect;
use iced::keyboard::key::Named;
use iced::{Point, Size, Task, keyboard};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// An app with one open table tab over an in-memory SQLite database set up by `sql`. No store: nothing of the user's is touched.
pub(super) fn browsing(sql: &[&str], table: &str) -> App {
    let cfg = datrix_core::ConnectionConfig { name: "m".into(), driver: "sqlite".into(), options: [("path".to_string(), ":memory:".to_string())].into() };
    let mut conn = datrix_core::Driver::connect(&datrix_sqlite::SqliteDriver, &cfg).unwrap();
    for q in sql {
        conn.execute(q, 1).unwrap();
    }
    let mut app = App::with_store(Err(datrix_store::StoreError::Io("test".into())));
    app.sessions.push(Session {
        name: "m".into(),
        conn: Arc::new(Mutex::new(crate::sessions::Held::new(conn))),
        dialect: Some(Dialect::Ansi),
        _tunnel: Default::default(),
        tables: vec![],
        objects: vec![],
        nodes: Default::default(),
        open: Default::default(),
        cols: Default::default(),
        cols_asked: Default::default(),
        fks: Some(vec![]),
        fks_failed: None,
        cancel: None,
        manual: false,
        pending: false,
    });
    send(&mut app, Msg::Results(ResultsMsg::OpenTable("m".into(), table.into())));
    app
}

pub(super) type Ops = Vec<Box<dyn iced_runtime::core::widget::Operation>>;

/// Handles `msg` and everything that follows from it, as the runtime would; returns the widget operations asked for.
pub(super) fn send(app: &mut App, msg: Msg) -> Ops {
    let task = app.update(msg);
    finish(app, task)
}

pub(super) fn finish(app: &mut App, task: Task<Msg>) -> Ops {
    use iced::futures::StreamExt;
    let Some(stream) = iced_runtime::task::into_stream(task) else { return vec![] };
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let mut ops = vec![];
    for a in rt.block_on(stream.collect::<Vec<_>>()) {
        match a {
            iced_runtime::Action::Output(m) => ops.extend(send(app, m)),
            iced_runtime::Action::Widget(op) => ops.push(op),
            _ => {}
        }
    }
    ops
}

/// The real view in a window that is never shown.
pub(super) struct Window {
    pub(super) cache: iced_runtime::user_interface::Cache,
    pub(super) renderer: iced::Renderer,
    pub(super) mouse: Point,
}

impl Window {
    pub(super) fn open() -> Self {
        use iced_runtime::core::renderer::Headless;
        let renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(Default::default(), 14.0.into(), Some("tiny-skia"))).unwrap();
        Self { cache: Default::default(), renderer, mouse: Point::new(700.0, 400.0) } // over the grid
    }

    /// Draws frames until nothing happens any more, the first one with the wheel turned by `lines`.
    pub(super) fn frames(&mut self, app: &mut App, lines: f32, ops: Ops) {
        use iced::{mouse, Event};
        self.run(app, vec![Event::Mouse(mouse::Event::WheelScrolled { delta: mouse::ScrollDelta::Lines { x: 0.0, y: -lines } })], ops);
    }

    /// Like [`Self::frames`], with these events in the first one. Escape also reaches the app, as its subscription does.
    pub(super) fn run(&mut self, app: &mut App, mut events: Vec<iced::Event>, mut ops: Ops) {
        use iced::Event;
        let escape = events.iter().any(|e| matches!(e, Event::Keyboard(keyboard::Event::KeyPressed { key: keyboard::Key::Named(Named::Escape), .. })));
        if escape {
            // The widgets see the key first.
            self.run_frames(app, &mut events, &mut ops);
            ops.extend(send(app, Msg::Window(WindowMsg::Escape)));
        }
        self.run_frames(app, &mut events, &mut ops);
    }

    pub(super) fn run_frames(&mut self, app: &mut App, events: &mut Vec<iced::Event>, ops: &mut Ops) {
        use iced::{mouse, window, Event};
        for _ in 0..50 {
            events.push(Event::Window(window::Event::RedrawRequested(Instant::now())));
            let mut msgs = vec![];
            let mut ui = iced_runtime::UserInterface::build(app.view(), Size::new(1180.0, 720.0), std::mem::take(&mut self.cache), &mut self.renderer);
            for mut op in ops.drain(..) {
                // An operation may ask for a second one, as the runtime allows.
                loop {
                    ui.operate(&self.renderer, op.as_mut());
                    let iced::advanced::widget::operation::Outcome::Chain(next) = op.finish() else { break };
                    op = next;
                }
            }
            let at = mouse::Cursor::Available(self.mouse);
            let _ = ui.update(events, at, &mut self.renderer, &mut iced_runtime::core::clipboard::Null, &mut msgs);
            self.cache = ui.into_cache();
            events.clear();
            if msgs.is_empty() {
                return;
            }
            for m in msgs {
                ops.extend(send(app, m));
            }
        }
        panic!("the view never came to rest: {} rows", rows(app).len());
    }
}

pub(super) fn rows(app: &App) -> Vec<String> {
    match &app.active_tab().result {
        Some(Ok(rs)) => rs.rows.iter().map(|r| r[0].to_string()).collect(),
        other => panic!("no rows: {other:?} ({})", app.status),
    }
}

pub(super) const BIG: [&str; 2] = [
    "CREATE TABLE big(id INTEGER PRIMARY KEY, grp INT)",
    "INSERT INTO big WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 450) SELECT i, i % 3 FROM n",
];

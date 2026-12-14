//! Update half of the Elm loop: every message becomes state changes plus background tasks.

use crate::*;
use iced::advanced::widget::{operation::{self, Operation, Outcome}, Id};
use iced::{Rectangle, Vector};

/// Scrolls the tab strip just far enough to show the highlighted tab.
#[derive(Default)]
struct RevealTab {
    /// The strip's bounds, content width and current offset.
    strip: Option<(Rectangle, f32, f32)>,
    tab: Option<Rectangle>,
}

impl Operation for RevealTab {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn scrollable(&mut self, id: Option<&Id>, bounds: Rectangle, content: Rectangle, offset: Vector, _: &mut dyn operation::Scrollable) {
        if id == Some(&Id::new(crate::view::TABS_ID)) {
            self.strip = Some((bounds, content.width, offset.x));
        }
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        if id == Some(&Id::new(crate::view::TAB_ON_ID)) {
            self.tab = Some(bounds);
        }
    }

    fn finish(&self) -> Outcome<()> {
        const ROOM: f32 = 37.0; // keeps the "+" after the last tab, or a bit of the neighbour, in view
        let (Some((strip, content, x)), Some(tab)) = (self.strip, self.tab) else { return Outcome::None };
        let left = tab.x - strip.x;
        let x = x.max(left + tab.width + ROOM - strip.width).min(left - ROOM).min(content - strip.width).max(0.0);
        Outcome::Chain(Box::new(operation::scrollable::scroll_to(Id::new(crate::view::TABS_ID), scrollable::AbsoluteOffset { x: Some(x), y: None })))
    }
}

impl App {
    fn save_ui(&mut self) {
        let s = datrix_store::UiSettings { dark: self.dark, mode: self.mode.key().into(), look: self.accent.key().into(), scale: self.scale, window: self.placement };
        if let Some(Err(e)) = self.store.as_ref().map(|st| st.save_ui_settings(&s)) {
            self.status = format!("Could not save the appearance: {e}");
        }
    }

    fn apply_dark(&mut self, dark: bool) {
        self.dark = dark;
        theme::set_fonts(dark);
    }

    /// What decides where the highlighted tab is: the page or tab shown, and the strip's width.
    fn strip_key(&self) -> (bool, bool, Option<u64>, f32, f32) {
        let (er, plugins) = (self.er.is_some(), self.plugins.open);
        (er, plugins, (!er && !plugins).then_some(self.active), self.win.width, self.side_w)
    }

    pub(crate) fn update(&mut self, msg: Msg) -> Task<Msg> {
        let before = self.active;
        let strip_before = self.strip_key();
        let streamed = if let Msg::Stream(id, ..) = &msg { Some(*id) } else { None };
        let mut t = self.update_inner(msg);
        if let Some(id) = streamed {
            // The end may have been reached while rows were loading; iced sends no second scroll event for that.
            let due = self.active == id && self.tab(id).is_some_and(|t| t.near_end() && !t.hold);
            let more = if due { self.load_more(id) } else { Task::none() };
            t = Task::batch([t, more, self.load_fks(id)]);
        }
        if self.active != before {
            // Every tab's grid is the same widget to iced: without this a tab takes over the last one's scroll
            // offset, and a table tab would load rows until it got there.
            let y = self.active_tab().scroll_y;
            t = Task::batch([t, iced::widget::operation::scroll_to(grid::BODY_ID, scrollable::AbsoluteOffset { x: None, y: Some(y) })]);
        }
        if self.strip_key() != strip_before {
            t = Task::batch([t, iced_runtime::task::effect(iced_runtime::Action::widget(RevealTab::default()))]);
        }
        crate::set_dragging(self.split.is_some() || self.side_drag.is_some() || self.col_drag.is_some() || self.drag.is_some());
        t
    }

    fn update_inner(&mut self, msg: Msg) -> Task<Msg> {
        if matches!(msg, Msg::EditKey | Msg::StartEdit | Msg::Apply(true) | Msg::NullSel | Msg::Paste) && self.active_tab().refreshing() {
            self.status = "Refreshing the rows; edit them in a moment".into();
            return Task::none();
        }
        if matches!(
            msg,
            Msg::ShowPlugins | Msg::NewConn | Msg::EditConn(_) | Msg::Connect(_) | Msg::OpenTable(..) | Msg::SelectTab(_) | Msg::NewTab
        ) {
            self.er = None;
            self.settings = false;
        }
        if matches!(msg, Msg::SelectTab(_) | Msg::OpenTable(..) | Msg::NewTab | Msg::Connect(_)) {
            self.plugins.open = false;
        }
        match msg {
            Msg::Filter(s) => {
                self.filter = s;
                Task::none()
            }
            Msg::TableView(v) => {
                let id = self.active;
                if let Some(t) = self.tab(id) {
                    t.view = v;
                }
                Task::none()
            }
            Msg::TableFilter(f) => {
                let id = self.active;
                if let Some(t) = self.tab(id) {
                    t.filter = f;
                }
                Task::none()
            }
            Msg::ApplyFilter => {
                let id = self.active;
                let Some(t) = self.tab(id).filter(|t| t.table.is_some() && t.session.is_some()) else { return Task::none() };
                t.total = None;
                t.count_gen += 1;
                if t.awaits_columns() {
                    t.result = None;
                    return Task::none(); // the first load picks the filter up
                }
                self.load_table(id, false)
            }
            Msg::Refresh => {
                let id = self.active;
                self.rerun(id)
            }
            Msg::WinClose => {
                let pending: Vec<String> = self.sessions.iter().filter(|s| s.pending).map(|s| s.name.clone()).collect();
                if pending.is_empty() {
                    return self.update(Msg::WinCloseNow);
                }
                self.update(Msg::Ask(
                    format!("{} has uncommitted changes. Quitting rolls them back. Cancel, then use Commit in the toolbar to keep them.", pending.join(", ")),
                    "Roll back and quit",
                    Box::new(Msg::WinCloseNow),
                ))
            }
            Msg::WinMoved => {
                let s = self.win;
                iced::window::oldest().and_then(iced::window::position).map(move |p| Msg::Placed(p, s, false))
            }
            // Close: the window's rectangle and state as it is now, then save and close.
            Msg::WinCloseNow => {
                let s = self.win;
                iced::window::oldest().and_then(iced::window::position).map(move |p| Msg::Placed(p, s, true))
            }
            // Asked in this order (size when the event fired, then position, then maximized), a maximize at
            // any point in between shows up in the last answer and the rectangle is not taken.
            Msg::Placed(p, s, closing) => iced::window::oldest().and_then(iced::window::is_maximized).map(move |m| Msg::Track(p, s, m, closing)),
            Msg::Track(p, s, maxed, closing) => {
                if maxed {
                    // Keep the normal rectangle from before maximizing (centered default if never seen).
                    let d = Size::new(1180.0 * self.scale, 720.0 * self.scale);
                    self.placement.get_or_insert(datrix_store::WindowState { x: None, y: None, width: d.width, height: d.height, maximized: true }).maximized = true;
                } else if let Some(p) = p.filter(|p| p.x > -10_000.0 && s.width >= 1.0) {
                    // (A minimized window reports 0x0 at (-32000, -32000): not a place to come back to.)
                    self.placement = Some(datrix_store::WindowState { x: Some(p.x), y: Some(p.y), width: s.width * self.scale, height: s.height * self.scale, maximized: false });
                }
                if !closing {
                    return Task::none();
                }
                self.save_ui();
                iced::window::oldest().and_then(iced::window::close)
            }
            Msg::SplitStart => {
                self.cursor = crate::cursor_now();
                self.split = Some((self.cursor.y, self.editor_h));
                Task::none()
            }
            Msg::ResTab(t) => {
                self.res_tab = t;
                Task::none()
            }
            Msg::FormTab(t) => {
                if let Some(f) = &mut self.form {
                    f.ui.tab = t;
                }
                Task::none()
            }
            Msg::DriverSearch(s) => {
                if let Some(f) = &mut self.form {
                    f.ui.search = s;
                }
                Task::none()
            }
            Msg::DriverKind(k) => {
                if let Some(f) = &mut self.form {
                    f.ui.kind = k;
                }
                Task::none()
            }
            Msg::SelectDriver(id) => {
                let now = std::time::Instant::now();
                let twice = self.form.as_ref().and_then(|f| f.ui.last.as_ref()).is_some_and(|(l, at)| *l == id && now.duration_since(*at).as_millis() < 450);
                if let Some(f) = &mut self.form {
                    f.ui.sel = Some(id.clone());
                    f.ui.last = Some((id.clone(), now));
                }
                if twice { self.update(Msg::PickDriver(id)) } else { Task::none() }
            }
            // The picked tile if the search still shows it, else the first match.
            Msg::ContinueDriver => match self.form.as_ref().and_then(|f| {
                let shown = self.pick_shown(f);
                f.ui.sel.clone().filter(|s| shown.iter().any(|o| &o.0 == s)).or_else(|| shown.into_iter().next().map(|o| o.0))
            }) {
                Some(id) => self.update(Msg::PickDriver(id)),
                None => Task::none(),
            },
            Msg::DrvFilter(f) => {
                self.drv_filter = f;
                Task::none()
            }
            Msg::DrvSearch(s) => {
                self.drv_search = s;
                Task::none()
            }
            Msg::FormSaveConnect => {
                let name = self.form_config().map(|c| c.name).unwrap_or_default();
                let t = self.update(Msg::FormSave);
                if self.form.is_none() && !name.is_empty() { Task::batch([t, self.update(Msg::Connect(name))]) } else { t }
            }
            Msg::ToggleTheme => self.update(Msg::SetMode(if self.dark { ThemeMode::Light } else { ThemeMode::Dark })),
            Msg::SetMode(m) => {
                self.mode = m;
                let t = match m {
                    ThemeMode::System => iced::system::theme().map(Msg::SystemTheme),
                    ThemeMode::Dark => {
                        self.apply_dark(true);
                        Task::none()
                    }
                    ThemeMode::Light => {
                        self.apply_dark(false);
                        Task::none()
                    }
                };
                self.save_ui();
                t
            }
            Msg::SystemTheme(m) => {
                if self.mode == ThemeMode::System && m != iced::theme::Mode::None {
                    self.apply_dark(m == iced::theme::Mode::Dark);
                    self.save_ui();
                }
                Task::none()
            }
            Msg::SetScale(z) => {
                // No Resized event follows a scale change: the same window now holds fewer (or more) UI units.
                self.win = self.win * (self.scale / z);
                self.scale = z;
                self.save_ui();
                Task::none()
            }
            Msg::SetAccent(l) => {
                self.accent = l;
                self.save_ui();
                Task::none()
            }
            Msg::ShowSettings => {
                self.form = None;
                self.settings = true;
                Task::none()
            }
            Msg::CloseSettings => {
                self.settings = false;
                Task::none()
            }
            Msg::Hover(h) => {
                self.hover = Some(h);
                Task::none()
            }
            // Only clears its own row: moving up a list, the next row's enter arrives before this exit.
            Msg::HoverOff(h) => {
                if self.hover.as_deref() == Some(h.as_str()) {
                    self.hover = None;
                }
                Task::none()
            }
            Msg::Noop => Task::none(),
            Msg::Cursor(p) => {
                self.cursor = p;
                if let Some((y0, h0)) = self.split {
                    self.editor_h = (h0 + p.y - y0).clamp(80.0, (self.win.height - 260.0).max(120.0));
                }
                if let Some((x0, w0)) = self.side_drag {
                    self.side_w = (w0 + p.x - x0).clamp(SIDEBAR_MIN, SIDEBAR_MAX);
                }
                if let Some((c, x0, w0)) = self.col_drag {
                    let id = self.active;
                    if let Some(w) = self.tab(id).and_then(|t| t.widths.get_mut(c)) {
                        *w = (w0 + p.x - x0).clamp(48.0, 900.0);
                    }
                }
                if let Some(d) = self.drag.as_mut().filter(|d| !d.live)
                    && (p.x - d.start.x).hypot(p.y - d.start.y) > 6.0
                {
                    d.live = true;
                }
                Task::none()
            }
            Msg::Resized(s) => {
                self.win = s;
                // Every resize while not maximized updates the rectangle to reopen at.
                let track = iced::window::oldest().and_then(iced::window::position).map(move |p| Msg::Placed(p, s, false));
                if std::mem::replace(&mut self.fitted, true) {
                    return track;
                }
                let icon = iced::window::oldest().and_then(|id| iced::window::run(id, crate::set_big_icon)).discard();
                // A saved spot on a monitor that is gone would open the window out of sight.
                let rescue = iced::window::oldest().and_then(|id| iced::window::run(id, crate::on_screen).then(move |on| if on { Task::none() } else { iced::window::move_to(id, Point::new(40.0, 40.0)) }));
                // The default (first run, Medium / Large) or a saved size can outgrow this screen.
                let fit = iced::window::oldest().and_then(iced::window::monitor_size).map(Msg::Monitor);
                Task::batch([track, icon, rescue, fit])
            }
            Msg::Monitor(m) => match m {
                // Both sizes are in UI units; 48 leaves room for a taskbar.
                Some(m) if self.win.width > m.width || self.win.height > m.height - 48.0 => iced::window::oldest().and_then(|id| iced::window::maximize(id, true)),
                _ => Task::none(),
            },
            Msg::Escape if self.hints_open() => {
                self.hints = None;
                Task::none()
            }
            Msg::Escape => {
                if self.menu.is_none() && self.confirm.is_none() {
                    // Esc closes the topmost dialog.
                    if self.settings {
                        self.settings = false;
                    } else if self.form.is_some() {
                        self.form = None;
                    }
                }
                (self.menu, self.drag, self.confirm) = (None, None, None);
                let id = self.active;
                if let Some(t) = self.tab(id) {
                    t.editing = None;
                    t.inserting = None;
                }
                Task::none()
            }
            Msg::RowDown(key) => {
                self.menu = None;
                self.cursor = crate::cursor_now();
                self.drag = Some(Drag { key, start: self.cursor, live: false });
                Task::none()
            }
            Msg::GlobalUp => {
                (self.split, self.side_drag, self.col_drag) = (None, None, None);
                let Some(d) = self.drag.take() else { return Task::none() };
                let over = self.hover.clone();
                if d.live {
                    self.drop_row(&d.key, over.as_deref());
                    self.hover = None;
                    Task::none()
                } else if over.as_deref() == Some(d.key.as_str()) {
                    self.picked = Some(d.key.clone());
                    match d.key.split_once(':') {
                        Some(("c", name)) => {
                            // A live connection's row also folds / unfolds its tables.
                            if self.session(name).is_some() && !self.shut_conns.remove(name) {
                                self.shut_conns.insert(name.to_string());
                            }
                            self.update(Msg::Connect(name.to_string()))
                        }
                        Some(("f", path)) => self.update(Msg::ToggleFolder(path.to_string())),
                        _ => Task::none(),
                    }
                } else {
                    Task::none()
                }
            }
            Msg::MenuOpen(t) => {
                self.drag = None;
                self.cursor = crate::cursor_now();
                self.menu = Some(Menu { target: t, at: self.cursor, sub: None, row: self.hover.clone() });
                Task::none()
            }
            Msg::MenuPick(m) => {
                self.menu = None;
                self.update(*m)
            }
            Msg::MenuSub(i) => {
                if let Some(m) = &mut self.menu {
                    m.sub = i;
                }
                Task::none()
            }
            Msg::Ask(mut text, ok, then) => {
                if let Msg::DeleteConn(n) = &*then
                    && !self.pending_sessions(n).is_empty()
                {
                    text.push_str(" It has uncommitted changes, which will be rolled back.");
                }
                self.menu = None;
                self.confirm = Some(Confirm { text, ok, then: *then });
                Task::none()
            }
            Msg::ConfirmYes => match self.confirm.take() {
                Some(c) => self.update(c.then),
                None => Task::none(),
            },
            Msg::ConfirmNo => {
                self.confirm = None;
                Task::none()
            }
            Msg::CopyText(s) => iced::clipboard::write(s),
            Msg::NewScript(sess) => {
                let n = self.tabs.len() + 1;
                self.add_tab(format!("Query {n}"), "", Some(sess));
                Task::none()
            }
            Msg::RefreshConn(name) => self.refresh(&name),
            Msg::Script(sess, title, text) => {
                self.add_tab(title, &text, Some(sess));
                self.status = "Nothing has run yet: review the text, then press Ctrl+Enter".into();
                Task::none()
            }
            Msg::KeyRun(sess, cmd) => {
                let Some(conn) = self.session(&sess).map(|s| s.conn.clone()) else { return Task::none() };
                self.status = format!("Running {cmd}...");
                Task::perform(
                    blocking(move || {
                        let rs = with_conn(&conn, |c| c.execute(&cmd, 1))?;
                        Ok(match rs.affected {
                            Some(n) => format!("{cmd}: {n} key(s) changed"),
                            None => format!("{cmd}: done"),
                        })
                    }),
                    move |r| Msg::KeyDone(sess.clone(), r),
                )
            }
            Msg::KeyDone(sess, r) => match r {
                Ok(m) => {
                    self.status = m;
                    self.refresh(&sess)
                }
                Err(e) => {
                    self.status = e;
                    Task::none()
                }
            },
            Msg::CountKeys(sess, prefix) => {
                let Some(conn) = self.session(&sess).map(|s| s.conn.clone()) else { return Task::none() };
                self.menu = None;
                self.status = format!("Counting keys under {prefix}...");
                let p = prefix.clone();
                Task::perform(
                    blocking(move || {
                        let mut g = conn.lock().unwrap_or_else(|e| e.into_inner());
                        delete_keys::matching(g.as_mut(), &p).map_err(|e| e.to_string())
                    }),
                    move |r| Msg::KeysCounted(sess.clone(), prefix.clone(), r),
                )
            }
            Msg::KeysCounted(sess, prefix, r) => match r {
                Ok(keys) if keys.is_empty() => {
                    self.status = format!("No keys start with {prefix}");
                    Task::none()
                }
                Ok(keys) => {
                    self.status.clear();
                    let n = keys.len();
                    self.update(Msg::Ask(
                        format!("Delete all {n} key(s) that start with '{prefix}'? This cannot be undone."),
                        "Delete keys",
                        Box::new(Msg::DeleteKeys(sess, keys)),
                    ))
                }
                Err(e) => {
                    self.status = format!("Could not list the keys: {e}");
                    Task::none()
                }
            },
            Msg::DeleteKeys(sess, keys) => {
                let Some(conn) = self.session(&sess).map(|s| s.conn.clone()) else { return Task::none() };
                self.status = format!("Deleting {} key(s)...", keys.len());
                Task::perform(
                    blocking(move || {
                        let mut g = conn.lock().unwrap_or_else(|e| e.into_inner());
                        delete_keys::execute(g.as_mut(), &keys).map(|n| format!("Deleted {n} key(s)")).map_err(|e| e.to_string())
                    }),
                    move |r| Msg::KeyDone(sess.clone(), r),
                )
            }
            Msg::RunConfirmed(id, sql) => {
                if let Some(t) = self.tab(id) {
                    t.queue.clear();
                    t.script = None;
                    // Typed SQL is no longer the table browse: editing keys would come from the wrong table.
                    t.table = None;
                    t.editing = None;
                    t.inserting = None;
                    // Typed SQL is not the table's pages: its row count must not carry over.
                    t.total = None;
                    t.count_gen += 1;
                }
                self.run_in_tab(id, sql)
            }
            Msg::RunScriptConfirmed => {
                self.script_confirmed = true;
                self.update(Msg::RunScript)
            }
            Msg::ToggleSystem => {
                self.show_system = !self.show_system;
                Task::none()
            }
            Msg::ClickTable(sess, table) => {
                self.picked = Some(format!("t:{sess}/{table}"));
                self.update(Msg::ToggleTable(sess, table))
            }
            Msg::GenSql(sess, table, kind) => {
                use generate_sql::Kind;
                let Some(s) = self.session(&sess) else { return Task::none() };
                match s.cols.get(&table) {
                    Some(c) => {
                        let c = c.clone();
                        self.update(Msg::SqlReady(sess, table, kind, Ok(c)))
                    }
                    None if matches!(kind, Kind::Select | Kind::Count) => self.update(Msg::SqlReady(sess, table, kind, Ok(vec![]))),
                    None => {
                        let conn = s.conn.clone();
                        let t = table.clone();
                        Task::perform(blocking(move || with_conn(&conn, |c| c.columns(&t))), move |r| {
                            Msg::SqlReady(sess.clone(), table.clone(), kind, r)
                        })
                    }
                }
            }
            Msg::ShowDdl(sess, table, view) => {
                let Some(sql) = admin_sql::source_query(self.flavor(&sess), self.dialect(&sess), &admin_sql::relation(&table, view)) else {
                    return self.update(Msg::GenSql(sess, table, generate_sql::Kind::Ddl));
                };
                let Some(conn) = self.session(&sess).map(|s| s.conn.clone()) else { return Task::none() };
                let name = table.clone();
                let end = if self.dialect(&sess) == Dialect::Fetch { "\n" } else { ";\n" }; // Oracle and Db2 reject a final `;`
                Task::perform(
                    blocking(move || {
                        let rs = with_conn(&conn, |c| c.execute(&sql, 1000))?;
                        // MySQL answers in a "Create Table" / "Create View" column among others.
                        let only = rs.columns.iter().position(|c| c.starts_with("Create "));
                        let row = |r: &Vec<Value>| -> String {
                            r.iter().enumerate().filter(|(i, _)| only.is_none_or(|o| o == *i)).filter_map(|(_, v)| if let Value::Text(t) = v { Some(t.as_str()) } else { None }).collect()
                        };
                        let parts: Vec<String> = rs.rows.iter().map(|r| row(r).trim().trim_end_matches(';').to_string()).filter(|t| !t.is_empty()).collect();
                        if parts.is_empty() {
                            return Err(format!("the database returned no definition for {name} (a privilege may be missing)"));
                        }
                        Ok(format!("{}{end}", parts.join(";\n\n")))
                    }),
                    move |r| Msg::DdlReady(sess.clone(), table.clone(), r),
                )
            }
            Msg::DdlReady(sess, table, r) => {
                match r {
                    Ok(text) => {
                        self.add_tab(format!("DDL {table}"), &text, Some(sess));
                    }
                    Err(e) => self.status = format!("Could not read the definition: {e}"),
                }
                Task::none()
            }
            Msg::SqlReady(sess, table, kind, r) => {
                match r {
                    Ok(cols) => {
                        let sql = generate_sql::sql(kind, &table, &cols, self.dialect(&sess));
                        if let Some(s) = self.sessions.iter_mut().find(|s| s.name == sess)
                            && !cols.is_empty()
                        {
                            s.cols.entry(table.clone()).or_insert(cols);
                        }
                        self.add_tab(table, &sql, Some(sess));
                    }
                    Err(e) => self.status = format!("Could not read columns: {e}"),
                }
                Task::none()
            }
            Msg::ShowPlugins => {
                self.form = None;
                self.plugins.open = true;
                self.plugins.note = None;
                self.reload_registry();
                self.load_catalog()
            }
            Msg::ClosePlugins => {
                self.plugins.open = false;
                Task::none()
            }
            Msg::CatalogLoaded(r) => {
                self.plugins.catalog = Some(r);
                self.plugins.catalog_loading = false;
                Task::none()
            }
            Msg::RetryCatalog => self.load_catalog(),
            Msg::InstallPlugin(entry) => {
                let Some(dir) = plugins::plugins_dir() else { return Task::none() };
                let prog = self.start_job(entry.id.clone());
                Task::perform(blocking(move || plugins::install(&dir, &entry, &prog)), Msg::PluginInstalled)
            }
            Msg::PluginInstalled(r) => {
                self.plugins.busy = None;
                self.plugins.progress = None;
                let mut next = None;
                self.plugins.note = Some(match r {
                    Ok(m) => {
                        self.reload_registry();
                        next = self.driver_ready(&m.id);
                        Ok(format!("Installed {} {}", m.name, m.version))
                    }
                    Err(e) => Err(e),
                });
                match next {
                    Some(m) => self.update(m),
                    None => Task::none(),
                }
            }
            Msg::InstallJdbc(def, plugin, java) => {
                let Some(dir) = plugins::jdbc::jdbc_dir() else { return Task::none() };
                let (pdir, jdir) = (plugins::plugins_dir(), plugins::java::java_dir());
                let prog = self.start_job(format!("jdbc:{}", def.id));
                Task::perform(
                    blocking(move || {
                        if let (Some(j), Some(jd)) = (&java, &jdir) {
                            plugins::java::install_java(jd, j, &prog)?; // Java runtime, when the computer has none
                        }
                        if let (Some(entry), Some(pd)) = (&plugin, &pdir) {
                            plugins::install(pd, entry, &prog)?; // the generic JDBC plugin itself
                        }
                        plugins::jdbc::install_jdbc(&dir, &def, "", &prog)?; // jar urls were resolved when the catalog loaded
                        Ok(format!("{} {}", def.name, def.version))
                    }),
                    Msg::JdbcInstalled,
                )
            }
            Msg::JdbcInstalled(r) => {
                self.plugins.busy = None;
                self.plugins.progress = None;
                self.reload_registry();
                let next = if r.is_ok() { self.driver_ready("jdbc") } else { None };
                self.plugins.note = Some(r.map(|n| format!("Installed {n}")));
                match next {
                    Some(m) => self.update(m),
                    None => Task::none(),
                }
            }
            Msg::InstallJava(def) => {
                let Some(dir) = plugins::java::java_dir() else { return Task::none() };
                let prog = self.start_job("java".into());
                Task::perform(blocking(move || plugins::java::install_java(&dir, &def, &prog).map(|_| format!("Java runtime {}", def.version))), Msg::JdbcInstalled)
            }
            Msg::RemoveJava => {
                if let Some(dir) = plugins::java::java_dir() {
                    self.plugins.note = Some(plugins::java::uninstall_java(&dir).map(|_| "Removed the Java runtime".to_string()));
                    self.refresh_java();
                }
                Task::none()
            }
            Msg::CancelInstall => {
                if let Some(p) = &self.plugins.progress {
                    p.cancel();
                }
                Task::none()
            }
            Msg::Tick => {
                self.spin = (self.spin + 0.9) % std::f32::consts::TAU;
                Task::none()
            }
            Msg::SideStart => {
                self.cursor = crate::cursor_now();
                self.side_drag = Some((self.cursor.x, self.side_w));
                Task::none()
            }
            Msg::ColStart(c) => {
                let id = self.active;
                let w = self.tab(id).and_then(|t| t.widths.get(c).copied()).unwrap_or(100.0);
                self.cursor = crate::cursor_now();
                self.col_drag = Some((c, self.cursor.x, w));
                Task::none()
            }
            Msg::ColMenu(c) => {
                let name = match &self.active_tab().result {
                    Some(Ok(rs)) => rs.columns.get(c).cloned(),
                    _ => None,
                };
                match name {
                    Some(n) => self.update(Msg::MenuOpen(Target::Column(n))),
                    None => Task::none(),
                }
            }
            Msg::OrderBy(col, dir) => {
                let id = self.active;
                if let Some(t) = self.tab(id) {
                    t.order = dir.map(|d| (col, d));
                }
                self.update(Msg::ApplyFilter)
            }
            Msg::RemoveJdbc(id) => {
                if let Some(dir) = plugins::jdbc::jdbc_dir() {
                    self.plugins.note = Some(plugins::jdbc::uninstall_jdbc(&dir, &id).map(|_| format!("Removed {id}")));
                    self.reload_registry();
                }
                Task::none()
            }
            Msg::RemovePlugin(id) => {
                if let Some(dir) = plugins::plugins_dir() {
                    self.plugins.note = Some(match plugins::uninstall(&dir, &id) {
                        Ok(()) => {
                            self.reload_registry();
                            Ok(format!("Removed {id}"))
                        }
                        Err(e) => Err(e),
                    });
                }
                Task::none()
            }
            Msg::Edit(a) => self.edit_sql(a),
            Msg::Run | Msg::Explain => {
                self.hints = None;
                let id = self.active;
                let explain = matches!(msg, Msg::Explain);
                let lang = self.lang(self.active_tab().session.as_deref());
                let Some(t) = self.tab(id) else { return Task::none() };
                // The selection if there is one, else the statement under the cursor (its line, on a command console;
                // its request, on a REST console, where text without request lines is SQL).
                let text = t.editor.text();
                let cur = t.editor.cursor().position;
                let rest = if lang == "REST" { sqlsplit::request_at(&text, cur.line) } else { None };
                let mut sql = match t.editor.selection().filter(|s| !s.trim().is_empty()) {
                    Some(sel) => sel,
                    None if rest.is_some() => rest.unwrap_or_default(),
                    None if lang == "CMD" => text.split('\n').nth(cur.line).unwrap_or_default().trim().to_string(),
                    None => sqlsplit::at(&text, sqlsplit::offset(&text, cur.line, cur.column)).unwrap_or_default().to_string(),
                };
                if sql.trim().is_empty() {
                    return Task::none();
                }
                if explain {
                    let Some(prefix) = self.explain_prefix(self.active_tab().session.as_deref()) else {
                        self.status = "Explain plan is available for SQLite, PostgreSQL and MySQL connections".into();
                        return Task::none();
                    };
                    sql = format!("{prefix}{}", sql.trim());
                }
                // Asked before the tab changes, so Cancel leaves it as it was.
                if let Some(what) = sqlsplit::destructive(&sql, lang) {
                    return self.update(Msg::Ask(format!("{what} Run it?"), "Run", Box::new(Msg::RunConfirmed(id, sql))));
                }
                self.update(Msg::RunConfirmed(id, sql))
            }
            Msg::RunScript => {
                self.hints = None;
                let id = self.active;
                let lang = self.lang(self.active_tab().session.as_deref());
                let confirmed = std::mem::take(&mut self.script_confirmed);
                let Some(t) = self.tab(id) else { return Task::none() };
                let text = t.editor.selection().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| t.editor.text());
                if let Some(what) = sqlsplit::destructive(&text, lang)
                    && !confirmed
                {
                    return self.update(Msg::Ask(format!("{what} Run the script?"), "Run", Box::new(Msg::RunScriptConfirmed)));
                }
                let Some(t) = self.tab(id) else { return Task::none() };
                let rest = if lang == "REST" { sqlsplit::requests(&text) } else { vec![] };
                // A command console runs line by line, a REST console request by request; SQL statement by statement.
                let mut list: std::collections::VecDeque<String> = if lang == "CMD" {
                    sqlsplit::commands(&text).into_iter().map(str::to_string).collect()
                } else if !rest.is_empty() {
                    rest.into_iter().map(|(_, r)| r).collect()
                } else {
                    sqlsplit::statements(&text).into_iter().map(|(a, b)| text[a..b].to_string()).collect()
                };
                let Some(first) = list.pop_front() else { return Task::none() };
                t.table = None;
                t.editing = None;
                t.inserting = None;
                t.total = None;
                t.count_gen += 1;
                t.script = (!list.is_empty()).then_some((0, list.len() + 1));
                t.queue = list;
                self.run_in_tab(id, first)
            }
            Msg::ToggleSql => {
                let id = self.active;
                if let Some(t) = self.tab(id) {
                    t.show_sql = !t.show_sql;
                }
                Task::none()
            }
            // Step 2 of the wizard has no text box: Enter (not F2) means Continue.
            Msg::EnterKey if self.form.as_ref().is_some_and(|f| f.step == Step::Driver) => self.update(Msg::ConfirmDriver),
            Msg::EnterKey => self.update(Msg::EditKey),
            // ponytail: iced's focus order is the whole widget tree, so Tab past a dialog's last box can reach
            // one behind it; scope it to the top layer if that bites.
            Msg::FocusNext(back) => if back { iced::widget::operation::focus_previous() } else { iced::widget::operation::focus_next() },
            Msg::EditKey if !self.grid_ready() => Task::none(),
            Msg::EditKey | Msg::StartEdit => {
                let id = self.active;
                let Some(t) = self.tab(id) else { return Task::none() };
                match (t.selected, &t.table) {
                    (Some((r, c)), Some(_)) => {
                        t.editing = Some((r, c));
                        Task::batch([iced::widget::operation::focus(grid::EDIT_ID), iced::widget::operation::select_all(grid::EDIT_ID)])
                    }
                    _ => Task::none(),
                }
            }
            Msg::CloseActive => {
                let id = self.active;
                self.update(Msg::CloseTab(id))
            }
            Msg::Stream(id, run, ev) => {
                let lang = self.tabs.iter().find(|t| t.id == id).map_or("SQL", |t| self.lang(t.session.as_deref()));
                let Some(t) = self.tab(id) else { return Task::none() };
                if t.run != run {
                    return Task::none();
                }
                let cancelled = t.stop.as_ref().is_some_and(|f| f.load(Ordering::Relaxed));
                let mut refresh = None;
                let mut status: Option<String> = None;
                let mut next: Option<String> = None;
                let mut script_done: Option<usize> = None;
                match ev {
                    StreamEvent::Batch(mut b) => {
                        if let Load::Replace { rows, .. } = &mut t.load {
                            if rows.columns.is_empty() {
                                rows.columns = b.columns;
                            }
                            rows.rows.append(&mut b.rows);
                            self.status = format!("Loading... {} rows", rows.rows.len());
                            return Task::none();
                        }
                        if !matches!(t.result, Some(Ok(_))) {
                            t.result = Some(Ok(Arc::new(ResultSet { columns: b.columns, ..Default::default() })));
                            t.scroll_y = 0.0;
                        }
                        if let Some(Ok(rs)) = t.result.as_mut() {
                            let rs = Arc::make_mut(rs);
                            rs.rows.extend(b.rows);
                            // Not while appending: the columns would jump under the user, or lose a width they set.
                            if rs.rows.len() <= 600 && matches!(t.load, Load::Fresh) {
                                t.widths = grid::widths(rs);
                            }
                            status = Some(format!("Loading... {} rows", rs.rows.len()));
                        }
                    }
                    StreamEvent::End(r) => {
                        t.running = false;
                        t.stop = None;
                        t.hold = cancelled || r.is_err();
                        let start = match std::mem::take(&mut t.load) {
                            Load::Fresh => None,
                            Load::Append(start) => Some(start),
                            Load::Replace { rows, keep_selection } => {
                                let kept = match &r {
                                    _ if cancelled => Some("Cancelled".to_string()),
                                    Err(e) => Some(format!("Could not load the rows: {e}")),
                                    // Edits made meanwhile belong to the rows on screen, by position.
                                    Ok(_) if !t.pending.is_empty() || t.editing.is_some() => Some("Kept the rows on screen: they have unsaved changes".to_string()),
                                    Ok(_) => None,
                                };
                                if let Some(why) = kept {
                                    self.status = why;
                                    return Task::none();
                                }
                                t.swap_rows(rows, keep_selection);
                                Some(0)
                            }
                        };
                        let n = match &t.result {
                            Some(Ok(rs)) => rs.rows.len(),
                            _ => 0,
                        };
                        match r {
                            Ok(end) => {
                                // A page is cut by the LIMIT in its SQL, so a full page means "maybe more".
                                let paged = t.table.is_some() || start.is_some();
                                let truncated = end.truncated || (paged && n.saturating_sub(start.unwrap_or(0)) >= t.asked);
                                if let Some(Ok(rs)) = t.result.as_mut() {
                                    let rs = Arc::make_mut(rs);
                                    (rs.affected, rs.elapsed_ms, rs.truncated) = (end.affected, end.elapsed_ms, truncated);
                                }
                                t.can_more = n < MAX_ROWS
                                    && if t.table.is_some() { truncated || cancelled } else { truncated && !cancelled && lang == "SQL" && fetch_more::pageable(&t.sql) };
                                // Only a schema change needs the (expensive) metadata crawl; plain DML does not.
                                if end.affected.is_some() && sqlsplit::changes_schema(&t.sql, lang) {
                                    refresh = t.session.clone();
                                }
                                if let Some((done, total)) = t.script {
                                    if cancelled {
                                        t.queue.clear();
                                        t.script = None;
                                    } else if let Some(n) = t.queue.pop_front() {
                                        t.script = Some((done + 1, total));
                                        next = Some(format!("{}\u{0}{}", done + 2, n));
                                    } else {
                                        t.script = None;
                                        script_done = Some(total);
                                    }
                                }
                                status = Some(match end.affected {
                                    Some(k) => format!("{k} row(s) affected \u{b7} {} ms", end.elapsed_ms),
                                    None if cancelled => format!("Cancelled \u{b7} {n} row(s) loaded"),
                                    None => format!(
                                        "{n} row(s) \u{b7} {} ms{}",
                                        end.elapsed_ms,
                                        if !truncated {
                                            String::new()
                                        } else if n >= MAX_ROWS {
                                            format!(" \u{b7} stopped at {MAX_ROWS} rows")
                                        } else if t.can_more {
                                            " \u{b7} more rows available".to_string()
                                        } else {
                                            format!(" \u{b7} stopped at {n} rows")
                                        }
                                    ),
                                });
                            }
                            Err(e) if cancelled => {
                                t.queue.clear();
                                t.script = None;
                                status = Some(format!("Cancelled \u{b7} {n} row(s) loaded"));
                                if n == 0 {
                                    t.result = Some(Err("Cancelled".into()));
                                }
                                let _ = e;
                            }
                            Err(e) => {
                                if let Some((done, total)) = t.script.take() {
                                    t.queue.clear();
                                    status = Some(format!("Script stopped at statement {} of {total}: {e}", done + 1));
                                    t.result = Some(Err(e));
                                    self.status = status.take().unwrap_or_default();
                                    return Task::none();
                                }
                                status = Some("Error".to_string());
                                if n == 0 {
                                    t.result = Some(Err(e));
                                } else {
                                    status = Some(format!("Stopped after {n} rows: {e}"));
                                }
                            }
                        }
                    }
                }
                if let Some(s) = status {
                    self.status = match script_done {
                        Some(total) => format!("Script finished \u{b7} {total} statements \u{b7} {s}"),
                        None => s,
                    };
                }
                let refreshed = refresh.map_or_else(Task::none, |s| self.refresh(&s));
                match next {
                    Some(packed) => {
                        let (k, sql) = packed.split_once('\u{0}').map(|(k, q)| (k.to_string(), q.to_string())).unwrap_or_default();
                        let total = self.tabs.iter().find(|t| t.id == id).and_then(|t| t.script).map_or(0, |s| s.1);
                        let run = self.run_in_tab(id, sql);
                        self.status = format!("Script: running statement {k} of {total}...");
                        Task::batch([refreshed, run])
                    }
                    None => refreshed,
                }
            }
            Msg::FetchMore => {
                let id = self.active;
                let t = self.active_tab();
                if t.table.is_some() {
                    return self.load_more(id);
                }
                let Some(Ok(rs)) = &t.result else { return Task::none() };
                let (have, base, sess) = (rs.rows.len(), t.sql.clone(), t.session.clone());
                let d = sess.as_deref().map_or_else(Default::default, |s| self.dialect(s));
                let Some(page) = fetch_more::sql(&base, have, ROW_LIMIT, d) else { return Task::none() };
                self.start_stream(id, base, page, Load::Append(have), ROW_LIMIT)
            }
            Msg::CancelRun => {
                let id = self.active;
                if let Some(t) = self.tab(id).filter(|t| t.awaits_columns()) {
                    t.running = false; // ColumnsLoaded then leaves the tab alone
                    if t.result.is_none() {
                        t.result = Some(Err("Cancelled".into()));
                    }
                }
                let t = self.active_tab();
                if let Some(f) = &t.stop {
                    f.store(true, Ordering::Relaxed);
                }
                // Stops a statement that is still thinking (no rows yet); network I/O, so off-thread.
                if let Some(c) = t.session.as_deref().and_then(|n| self.session(n)).and_then(|s| s.cancel.clone()) {
                    std::thread::spawn(move || c());
                }
                self.status = "Cancelling...".into();
                Task::none()
            }
            Msg::TxMode(sess, manual) => {
                let driver = self.saved_of(&sess).map(|c| c.driver.clone()).unwrap_or_default();
                if manual && self.registry.get(&driver).is_some_and(|d| !d.capabilities().transactions) {
                    self.status = format!("{sess} has no transactions: every command takes effect at once");
                    return Task::none();
                }
                let Some(s) = self.sessions.iter_mut().find(|s| s.name == sess) else { return Task::none() };
                s.manual = manual;
                if !manual && s.pending {
                    return self.update(Msg::Commit(sess)); // leaving manual mode commits, like DBeaver
                }
                self.status = format!("{sess}: {} commit", if manual { "manual" } else { "auto" });
                Task::none()
            }
            Msg::Commit(sess) | Msg::Rollback(sess) if self.session(&sess).is_none_or(|s| !s.pending) => Task::none(),
            m @ (Msg::Commit(_) | Msg::Rollback(_)) => {
                let (sess, what, sql) = match m {
                    Msg::Commit(s) => (s, "Committed", "COMMIT"),
                    Msg::Rollback(s) => (s, "Rolled back", "ROLLBACK"),
                    _ => unreachable!(),
                };
                let Some(conn) = self.session(&sess).map(|s| s.conn.clone()) else { return Task::none() };
                Task::perform(blocking(move || with_conn(&conn, |c| c.execute(sql, 1).map(|_| ()))), move |r| Msg::TxDone(sess.clone(), what, r))
            }
            Msg::TxDone(sess, what, r) => {
                match r {
                    Ok(()) => {
                        if let Some(s) = self.sessions.iter_mut().find(|s| s.name == sess) {
                            s.pending = false;
                        }
                        self.status = format!("{what} ({sess})");
                    }
                    Err(e) => self.status = format!("{what} failed: {e}"),
                }
                Task::none()
            }
            Msg::NewTab if !self.can_new_query() => Task::none(),
            Msg::NewTab => {
                let wanted = self.wanted.take().filter(|s| self.session(s).is_some());
                if wanted.is_some() {
                    self.status.clear(); // the "a new tab uses ..." hint is done
                }
                let sess = wanted.or_else(|| self.active_tab().session.clone());
                let n = if self.home { 1 } else { self.tabs.len() + 1 };
                self.add_tab(format!("Query {n}"), "", sess);
                iced::widget::operation::focus(crate::view::EDITOR_ID)
            }
            Msg::CloseTab(id) => {
                let Some(pos) = self.tabs.iter().position(|t| t.id == id) else { return Task::none() };
                if self.home {
                    return Task::none(); // only the hidden placeholder is left
                }
                let gone = self.tabs.remove(pos);
                if let Some(f) = &gone.stop {
                    f.store(true, Ordering::Relaxed); // a query still streaming into a closed tab stops
                }
                if self.tabs.is_empty() {
                    // Closing the last tab is allowed: show the empty state, keeping the connection for "New query".
                    // That placeholder is not meant to be seen, so a page drawn over the tabs stays.
                    let (er, plugins) = (self.er.take(), self.plugins.open);
                    self.add_tab("Query 1".into(), "", gone.session.clone());
                    (self.er, self.plugins.open, self.home) = (er, plugins, true);
                } else if self.active == id {
                    self.active = self.tabs[pos.min(self.tabs.len() - 1)].id;
                }
                Task::none()
            }
            Msg::SelectTab(id) => {
                self.active = id;
                Task::none()
            }
            Msg::TabWheel(delta) => {
                let x = match delta {
                    iced::mouse::ScrollDelta::Lines { x, y } => (x + y) * 60.0, // iced's own wheel step
                    iced::mouse::ScrollDelta::Pixels { x, y } => x + y,
                };
                iced::widget::operation::scroll_by(crate::view::TABS_ID, scrollable::AbsoluteOffset { x: -x, y: 0.0 })
            }
            Msg::Scrolled(vp) => {
                let id = self.active;
                if let Some(t) = self.tab(id) {
                    t.scroll_y = vp.absolute_offset().y;
                    t.view_h = vp.bounds().height;
                }
                let header = iced::widget::operation::scroll_to(grid::HEADER_ID, scrollable::AbsoluteOffset { x: Some(vp.absolute_offset().x), y: None });
                let t = self.active_tab();
                if t.near_end() && !t.hold { Task::batch([header, self.load_more(id)]) } else { header }
            }
            Msg::Connect(name) => {
                if self.session(&name).is_some() {
                    let id = self.active;
                    self.bind_session(id, &name);
                    return Task::none();
                }
                let Some(mut cfg) = self.saved_of(&name).cloned() else { return Task::none() };
                // `connection / database`: the saved connection, pointed at another database (this session only).
                let other_db = name.strip_prefix(&format!("{} / ", cfg.name)).map(str::to_string);
                if let Some(db) = &other_db {
                    cfg.options.insert("database".into(), db.clone());
                }
                if self.driver_missing(&cfg.driver, &cfg.options) {
                    let t = self.update(Msg::EditConn(name));
                    if let Some(f) = &mut self.form {
                        f.after = Some(After::Connect);
                    }
                    return t;
                }
                let fields = self.fields_for(&cfg.driver, &cfg.options);
                let full = match self.store.as_ref().map(|s| s.resolve(&cfg, &fields)) {
                    Some(Ok(c)) => c,
                    Some(Err(e)) => {
                        self.status = format!("Cannot read saved password: {e}");
                        return Task::none();
                    }
                    None => cfg,
                };
                if !self.connecting.insert(name.clone()) {
                    return Task::none();
                }
                self.connect_tab.insert(name.clone(), self.active);
                self.status = format!("Connecting to {name}...");
                let reg = self.registry.clone();
                Task::perform(
                    blocking(move || {
                        let mut full = full;
                        let t = tunnel::apply(&mut full.options)?;
                        plugins::jdbc::prepare(&mut full.options)?; // after the tunnel: it may have moved host/port
                        let mut c = reg.connect(&full).map_err(|e| e.to_string())?;
                        let cancel = c.canceller();
                        let tables = c.tables().map_err(|e| e.to_string())?;
                        let objects = objects_or_note(c.as_mut());
                        let generic = full.driver == "odbc" || (full.driver == "jdbc" && jdbc_preset("jdbc", &full.options).is_none());
                        let dialect = if generic { probe_dialect(c.as_mut()) } else { None };
                        Ok((ConnBox(Arc::new(Mutex::new(c)), cancel), tables, objects, Hold(t.map(Arc::new)), dialect))
                    }),
                    move |r| Msg::Connected(name.clone(), r),
                )
            }
            Msg::Connected(name, r) => {
                self.connecting.remove(&name);
                let asker = self.connect_tab.remove(&name);
                match r {
                    Ok((c, tables, (objects, objects_note), tunnel, dialect)) => {
                        let (n, what) = tree::summary(&tables, &objects, self.show_system);
                        let what = if n == 1 { what.strip_suffix("ices").map_or_else(|| what.trim_end_matches('s').to_string(), |w| format!("{w}ex")) } else { what.to_string() };
                        self.status = format!("Connected to {name} · {n} {what}");
                        if let Some(n) = objects_note {
                            self.status.push_str(&format!(" · {n}"));
                        }
                        self.shut_conns.remove(&name);
                        if let Some(p) = objects.iter().find(|o| o.kind == "product").map(|o| o.name.clone())
                            && self.products.get(&name) != Some(&p)
                        {
                            self.products.insert(name.clone(), p);
                            if let Some(st) = &self.store {
                                let _ = st.save_products(&self.products);
                            }
                        }
                        self.sessions.push(Session {
                            name: name.clone(),
                            dialect,
                            conn: c.0,
                            cancel: c.1,
                            _tunnel: tunnel,
                            nodes: tree::default_open(&tables, &objects),
                            tables,
                            objects,
                            open: Default::default(),
                            cols: Default::default(),
                            cols_asked: Default::default(),
                            fks: None,
                            fks_failed: None,
                            manual: false,
                            pending: false,
                        });
                        if let Some(id) = asker {
                            self.bind_session(id, &name);
                        }
                    }
                    Err(e) => self.status = format!("Connection to {name} failed: {e}"),
                }
                Task::none()
            }
            Msg::Disconnect(name) => {
                if self.pending_sessions(&name).is_empty() {
                    return self.update(Msg::DisconnectNow(name));
                }
                self.update(Msg::Ask(
                    format!("{name} has uncommitted changes. Disconnecting rolls them back. Cancel, then use Commit in the toolbar to keep them."),
                    "Roll back and disconnect",
                    Box::new(Msg::DisconnectNow(name)),
                ))
            }
            Msg::DisconnectNow(name) => {
                let nested = format!("{name} / ");
                let gone: Vec<String> = self.sessions.iter().filter(|s| s.name == name || s.name.starts_with(&nested)).map(|s| s.name.clone()).collect();
                self.sessions.retain(|s| !gone.contains(&s.name));
                for t in &mut self.tabs {
                    if t.session.as_ref().is_some_and(|x| gone.contains(x)) {
                        t.running &= !t.awaits_columns(); // the column list will not come any more
                        t.session = None;
                    }
                }
                self.shut_conns.remove(&name);
                for t in &mut self.tabs {
                    if t.session.as_deref() == Some(&name) {
                        t.session = None;
                    }
                }
                self.status = format!("Disconnected from {name}");
                Task::none()
            }
            Msg::Refreshed(name, Err(e)) => {
                self.status = format!("Could not refresh {name}: {e}");
                Task::none()
            }
            Msg::Refreshed(name, r) => {
                if let (Ok((tables, objects, note)), Some(s)) = (r, self.sessions.iter_mut().find(|s| s.name == name)) {
                    if let Some(n) = note {
                        self.status = n;
                    }
                    s.tables = tables;
                    s.objects = objects;
                    s.cols.clear();
                    s.cols_asked.clear();
                    s.fks_failed = None;
                    let had_fks = s.fks.take().is_some();
                    // Unfolded tables show their columns: read those again, and forget tables that are gone.
                    let tables = &s.tables;
                    s.open.retain(|t| tables.iter().any(|x| &x.name == t));
                    let open = s.open.clone();
                    let conn = s.conn.clone();
                    // Open table tabs use the foreign keys (go to referenced row); a JOIN asks for them itself.
                    let in_use = had_fks && self.tabs.iter().any(|t| t.table.is_some() && t.session.as_deref() == Some(&name));
                    let fks = if in_use { self.ask_fks(&name) } else { Task::none() };
                    let cols = open.into_iter().map(|table| {
                        let (conn, t, sess) = (conn.clone(), table.clone(), name.clone());
                        Task::perform(blocking(move || with_conn(&conn, |c| c.columns(&t))), move |r| Msg::ColumnsLoaded(sess.clone(), table.clone(), r))
                    });
                    return Task::batch(cols.chain([fks]));
                }
                Task::none()
            }
            Msg::ToggleNode(sess, key) => {
                if let Some(s) = self.sessions.iter_mut().find(|s| s.name == sess)
                    && !s.nodes.remove(&key)
                {
                    s.nodes.insert(key);
                }
                Task::none()
            }
            Msg::OpenObject(sess, idx) => {
                let Some(o) = self.session(&sess).and_then(|s| s.objects.get(idx)).cloned() else { return Task::none() };
                self.picked = Some(format!("o:{sess}/{idx}"));
                if o.kind == "database" {
                    // The database you are in folds in place; another one opens as its own session
                    // (same server, this connection's credentials) and shows under its row.
                    let Some(base) = self.saved_of(&sess).map(|c| c.name.clone()) else { return Task::none() };
                    let name = format!("{base} / {}", o.name);
                    if o.detail.contains("current") {
                        if let Some(s) = self.sessions.iter_mut().find(|s| s.name == sess) {
                            let key = format!("d:{}", o.name);
                            if !s.nodes.remove(&key) {
                                s.nodes.insert(key);
                            }
                        }
                        return Task::none();
                    }
                    if self.session(&name).is_some() {
                        if !self.shut_conns.remove(&name) {
                            self.shut_conns.insert(name);
                        }
                        return Task::none();
                    }
                    self.shut_conns.remove(&name);
                    return self.update(Msg::Connect(name));
                }
                if o.ddl.is_empty() {
                    self.status = format!("{} {}: no definition available", o.kind, o.name);
                    return Task::none();
                }
                let id = self.add_tab(o.name.clone(), &o.ddl, Some(sess));
                self.active = id;
                // Tools and catalog entries are queries: show their result straight away.
                if runs_on_open(&o.kind) {
                    return self.run_in_tab(id, o.ddl.clone());
                }
                Task::none()
            }
            Msg::ToggleTable(sess, table) => {
                let Some(s) = self.sessions.iter_mut().find(|s| s.name == sess) else { return Task::none() };
                if !s.open.remove(&table) {
                    s.open.insert(table.clone());
                    if !s.cols.contains_key(&table) {
                        let conn = s.conn.clone();
                        let t = table.clone();
                        return Task::perform(blocking(move || with_conn(&conn, |c| c.columns(&t))), move |r| {
                            Msg::ColumnsLoaded(sess.clone(), table.clone(), r)
                        });
                    }
                }
                Task::none()
            }
            Msg::ColumnsLoaded(sess, table, r) => {
                let Some(s) = self.sessions.iter_mut().find(|s| s.name == sess) else { return Task::none() };
                let waits = |t: &&Tab| t.awaits_columns() && t.session.as_deref() == Some(&sess) && t.table.as_deref() == Some(&table);
                let waiting: Vec<(u64, bool)> = self.tabs.iter().filter(waits).map(|t| (t.id, matches!(t.result, Some(Ok(_))))).collect();
                match r {
                    Ok(c) => {
                        s.cols.insert(table, c);
                    }
                    Err(e) => self.status = format!("Could not read columns: {e}"),
                }
                // Without the columns (an error) a table still loads, as one without a key.
                Task::batch(waiting.into_iter().map(|(id, keep)| self.read_table(id, keep)).collect::<Vec<_>>())
            }
            Msg::OpenTable(sess, table) => self.open_table(&sess, &table, ""),
            Msg::OpenStructure(sess, table) => {
                let load = self.open_table(&sess, &table, "");
                Task::batch([load, self.update(Msg::TableView(TableView::Structure))])
            }
            Msg::NewConn => {
                self.plugins.open = false;
                self.form = Some(Form {
                    original: None,
                    name: String::new(),
                    values: BTreeMap::new(),
                    driver: String::new(),
                    note: None,
                    busy: false,
                    folder: String::new(),
                    step: Step::Pick,
                    need_install: false,
                    after: None,
                    ssh_on: false,
                    ui: FormUi::default(),
                    pw_note: None,
                    clear_pw: false,
                });
                Task::batch([iced::widget::operation::focus(crate::view::DRIVER_SEARCH), self.ensure_catalog()])
            }
            Msg::NewConnIn(folder) => {
                let t = self.update(Msg::NewConn);
                if let Some(f) = &mut self.form {
                    f.folder = folder;
                }
                t
            }
            Msg::NewFolder(parent) => {
                self.folder_edit = Some(FolderEdit { target: None, parent, name: String::new() });
                iced::widget::operation::focus(FOLDER_INPUT)
            }
            Msg::RenameFolder(path) => {
                let name = path.rsplit('/').next().unwrap_or_default().to_string();
                self.folder_edit = Some(FolderEdit { target: Some(path), parent: String::new(), name });
                Task::batch([iced::widget::operation::focus(FOLDER_INPUT), iced::widget::operation::select_all(FOLDER_INPUT)])
            }
            Msg::FolderName(n) => {
                if let Some(e) = &mut self.folder_edit {
                    e.name = n;
                }
                Task::none()
            }
            Msg::FolderCancel => {
                self.folder_edit = None;
                Task::none()
            }
            Msg::FolderOk => {
                let Some(e) = self.folder_edit.take() else { return Task::none() };
                let r = match &e.target {
                    None => self.layout.add(&e.parent, &e.name),
                    Some(p) => self.layout.rename(p, &e.name),
                };
                match r {
                    Ok(path) => {
                        self.collapsed.remove(&e.parent);
                        if e.target.is_some() {
                            // keep collapse state on the renamed folder
                            self.collapsed = self.collapsed.iter().map(|c| if Some(c) == e.target.as_ref() { path.clone() } else { c.clone() }).collect();
                        }
                        self.save_layout();
                    }
                    Err(msg) => {
                        self.status = msg;
                        self.folder_edit = Some(e); // keep the box open so the name can be fixed
                    }
                }
                Task::none()
            }
            Msg::DeleteFolder(path) => {
                self.layout.delete(&path);
                self.collapsed.remove(&path);
                self.save_layout();
                Task::none()
            }
            Msg::ToggleFolder(path) => {
                if !self.collapsed.remove(&path) {
                    self.collapsed.insert(path);
                }
                Task::none()
            }
            Msg::FormFolder(o) => {
                if let Some(f) = &mut self.form {
                    f.folder = o.0;
                }
                Task::none()
            }
            Msg::EditConn(name) => {
                let Some(cfg) = self.saved.iter().find(|c| c.name == name).cloned() else { return Task::none() };
                let fields = self.fields_for(&cfg.driver, &cfg.options);
                // A missing driver still opens the form: it shows the install prompt, and the
                // fields (and saved password) fill in once the driver is installed.
                let (full, pw_note) = match self.store.as_ref().map(|s| s.resolve(&cfg, &fields)) {
                    Some(Ok(c)) => (c, None),
                    Some(Err(e)) => (cfg.clone(), Some(format!("Saved password unavailable ({e}). Leave it blank to keep it."))),
                    None => (cfg.clone(), None),
                };
                self.plugins.open = false;
                let need_install = self.driver_missing(&cfg.driver, &cfg.options);
                let ssh_on = full.options.get("ssh_host").is_some_and(|h| !h.trim().is_empty());
                self.form = Some(Form {
                    folder: self.layout.folder_of(&name).to_string(),
                    original: Some(name.clone()),
                    name,
                    driver: cfg.driver,
                    values: full.options,
                    note: None,
                    busy: false,
                    step: Step::Fields,
                    need_install,
                    after: None,
                    ssh_on,
                    ui: FormUi::default(),
                    pw_note,
                    clear_pw: false,
                });
                Task::batch([iced::widget::operation::focus(CONN_NAME), self.ensure_catalog()])
            }
            Msg::DeleteConn(name) => {
                if let (Some(store), Some(cfg)) = (&self.store, self.saved.iter().find(|c| c.name == name)) {
                    let fields = self.fields_for(&cfg.driver, &cfg.options);
                    if let Err(e) = store.delete(&name, &fields) {
                        self.status = format!("Delete failed: {e}");
                        return Task::none();
                    }
                }
                self.saved.retain(|c| c.name != name);
                self.layout.forget_conn(&name);
                self.save_layout();
                self.update(Msg::DisconnectNow(name))
            }
            Msg::FormName(n) => {
                if let Some(f) = &mut self.form {
                    f.name = n;
                }
                Task::none()
            }
            Msg::PickDriver(id) => {
                let several = crate::providers::PROVIDERS.iter().any(|p| p.id == id);
                let id = crate::providers::default_pick(&id);
                let (driver, defaults) = self.pick_defaults(&id);
                let missing = self.driver_missing(&driver, &defaults);
                if let Some(f) = &mut self.form {
                    f.driver = driver;
                    f.note = None;
                    f.values = defaults;
                    f.step = if several { Step::Driver } else { Step::Fields };
                    f.need_install = false;
                    f.after = None;
                }
                Task::batch([iced::widget::operation::focus(CONN_NAME), if missing { self.ensure_catalog() } else { Task::none() }])
            }
            Msg::SetVariant(pick) => {
                let Some(f) = &self.form else { return Task::none() };
                let (old_driver, old_values) = (f.driver.clone(), f.values.clone());
                let old_defaults = self.pick_defaults(&crate::providers::pick_of(&old_driver, &old_values)).1;
                let (driver, mut values) = self.pick_defaults(&pick);
                // Keep what was typed: connection details carry over, a port still at its default follows the driver.
                for k in ["host", "database", "user", "password", "ssh_host", "ssh_port", "ssh_user", "ssh_key"] {
                    if let Some(v) = old_values.get(k).filter(|v| !v.is_empty()) {
                        values.insert(k.into(), v.clone());
                    }
                }
                if old_values.get("port") != old_defaults.get("port")
                    && let Some(p) = old_values.get("port")
                {
                    values.insert("port".into(), p.clone());
                }
                // Into a provider's ODBC variant: the typed server details go into its connection string.
                if let (Some(p), Some(d)) = (values.get("odbc_provider").cloned(), values.get("odbc_provider").and_then(|p| crate::providers::odbc_driver(p)))
                    && let Some(host) = old_values.get("host").filter(|h| !h.is_empty())
                {
                    let (def_port, def_db) = crate::providers::odbc_defaults(&p);
                    let get = |k: &str, def: &str| old_values.get(k).filter(|v| !v.is_empty()).cloned().unwrap_or_else(|| def.to_string());
                    values.insert("connection_string".into(), crate::providers::odbc_conn_string(&p, d, host, &get("port", def_port), &get("database", def_db)));
                }
                let missing = self.driver_missing(&driver, &values);
                if let Some(f) = &mut self.form {
                    f.driver = driver;
                    f.values = values;
                    f.note = None;
                    f.need_install = false;
                    f.after = None;
                    f.ui.tab = FormTab::General;
                }
                if missing { self.ensure_catalog() } else { Task::none() }
            }
            Msg::ConfirmDriver => {
                if let Some(f) = &mut self.form {
                    f.step = Step::Fields;
                }
                iced::widget::operation::focus(CONN_NAME)
            }
            Msg::FormBack => {
                if let Some(f) = &mut self.form {
                    let pick = crate::providers::pick_of(&f.driver, &f.values);
                    let several = crate::providers::provider_of(&pick).is_some();
                    f.step = if f.step == Step::Fields && several { Step::Driver } else { Step::Pick };
                    f.note = None;
                    f.need_install = false;
                    f.after = None;
                }
                Task::none()
            }
            Msg::FormSsh(on) => {
                if let Some(f) = &mut self.form {
                    f.ssh_on = on;
                }
                Task::none()
            }
            Msg::FormToggle(k, on) => {
                if let Some(f) = &mut self.form {
                    f.values.insert(k, if on { "on" } else { "off" }.to_string());
                }
                Task::none()
            }
            Msg::FormField(k, v) => {
                if let Some(f) = &mut self.form {
                    if !v.is_empty() {
                        f.clear_pw = false; // typing a new password replaces the clear request
                    }
                    f.values.insert(k, v);
                }
                Task::none()
            }
            Msg::FormTest => {
                let Some(mut cfg) = self.form_config() else { return Task::none() };
                if self.driver_missing(&cfg.driver, &cfg.options) {
                    return self.need_driver(After::Test);
                }
                if let Some(f) = &mut self.form {
                    f.busy = true;
                    f.note = None;
                }
                let reg = self.registry.clone();
                Task::perform(
                    blocking(move || {
                        let _tunnel = tunnel::apply(&mut cfg.options)?; // closed when this returns
                        plugins::jdbc::prepare(&mut cfg.options)?;
                        reg.connect(&cfg).map(|_| ()).map_err(|e| e.to_string())
                    }),
                    Msg::TestDone,
                )
            }
            Msg::TestDone(r) => {
                if let Some(f) = &mut self.form {
                    f.busy = false;
                    f.note = Some(r.map(|_| "Connection successful".to_string()));
                }
                Task::none()
            }
            Msg::FormSave => {
                let Some(cfg) = self.form_config() else { return Task::none() };
                if self.driver_missing(&cfg.driver, &cfg.options) {
                    return self.need_driver(After::Save);
                }
                let original = self.form.as_ref().and_then(|f| f.original.clone());
                let fields = self.fields_for(&cfg.driver, &cfg.options);
                let clear_pw = self.form.as_ref().is_some_and(|f| f.clear_pw);
                let mut cfg = cfg;
                // A rename stores the secret under the new name: carry the old one over when the
                // password field was left blank, or the delete of the old entry would destroy it.
                let mut carry_err = None;
                if let (Some(o), Some(s)) = (original.as_deref().filter(|o| *o != cfg.name), &self.store)
                    && !clear_pw
                    && let Some(old) = self.saved.iter().find(|c| c.name == o)
                {
                    match s.resolve(old, &fields) {
                        Ok(full) => {
                            for f in fields.iter().filter(|f| f.kind == FieldKind::Password) {
                                if cfg.options.get(f.key).is_none_or(|v| v.is_empty())
                                    && let Some(v) = full.options.get(f.key)
                                {
                                    cfg.options.insert(f.key.to_string(), v.clone());
                                }
                            }
                            // A password written inside the connection string / URL lives in the keyring under the
                            // old name: put the real text back so saving stores it under the new one.
                            for key in datrix_store::EMBEDDED_KEYS {
                                if cfg.options.get(key).is_some_and(|v| v.contains(datrix_store::PLACEHOLDER))
                                    && let Some(v) = full.options.get(key)
                                {
                                    cfg.options.insert(key.to_string(), v.clone());
                                }
                            }
                        }
                        Err(e) => {
                            let blank = fields.iter().any(|f| f.kind == FieldKind::Password && cfg.options.get(f.key).is_none_or(|v| v.is_empty()))
                                || datrix_store::EMBEDDED_KEYS.iter().any(|k| cfg.options.get(*k).is_some_and(|v| v.contains(datrix_store::PLACEHOLDER)));
                            if blank {
                                carry_err = Some(format!("Cannot read the saved password to move it to the new name: {e}. Type the password again or rename later."));
                            }
                        }
                    }
                }
                let renaming_pending = original.as_deref().filter(|o| *o != cfg.name).is_some_and(|o| !self.pending_sessions(o).is_empty());
                let err = if let Some(e) = carry_err {
                    Some(e)
                } else if renaming_pending {
                    Some("This connection has uncommitted changes: commit or roll them back before renaming it".to_string())
                } else if cfg.name.is_empty() {
                    Some("Give the connection a name".to_string())
                } else if original.as_deref() != Some(&cfg.name) && self.saved.iter().any(|c| c.name == cfg.name) {
                    Some("A connection with that name already exists".to_string())
                } else {
                    match &self.store {
                        None => Some("Saved connections are unavailable on this system".to_string()),
                        Some(s) => s
                            .save(&cfg, &fields)
                            .and_then(|_| if clear_pw { s.clear_secrets(&cfg.name, &fields) } else { Ok(()) })
                            .and_then(|_| match &original {
                                Some(o) if *o != cfg.name => s.delete(o, &fields),
                                _ => Ok(()),
                            })
                            .and_then(|_| s.list().map(|l| self.saved = l))
                            .err()
                            .map(|e| e.to_string()),
                    }
                };
                match err {
                    Some(e) => {
                        if let Some(f) = &mut self.form {
                            f.note = Some(Err(e));
                        }
                    }
                    None => {
                        if let Some(o) = original.filter(|o| *o != cfg.name) {
                            self.layout.rename_conn(&o, &cfg.name);
                            let _ = self.update(Msg::DisconnectNow(o));
                        }
                        if let Some(f) = self.form.take() {
                            self.layout.place(&cfg.name, &f.folder);
                        }
                        self.save_layout();
                        self.status = format!("Saved {}", cfg.name);
                    }
                }
                Task::none()
            }
            Msg::FormClearPw => {
                let keys: Vec<String> = match self.form.as_ref() {
                    Some(f) => self.fields_for(&f.driver, &f.values).iter().filter(|s| s.kind == FieldKind::Password).map(|s| s.key.to_string()).collect(),
                    None => vec![],
                };
                if let Some(f) = &mut self.form {
                    for k in keys {
                        f.values.remove(&k);
                    }
                    f.clear_pw = true;
                    f.pw_note = None;
                }
                Task::none()
            }
            Msg::FormCancel => {
                self.form = None;
                Task::none()
            }
            Msg::SelectCell(r, c) => {
                let (id, shift) = (self.active, self.mods.shift());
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
                let now = std::time::Instant::now();
                let double = t.last_click.is_some_and(|(lr, lc, at)| (lr, lc) == (r, c) && now.duration_since(at) < std::time::Duration::from_millis(350));
                t.last_click = Some((r, c, now));
                t.selected = Some((r, c));
                t.confirm_delete = false;
                if t.editing != Some((r, c)) {
                    t.edit = t.current(r, c);
                }
                if double && t.table.is_some() && !t.refreshing() {
                    t.editing = Some((r, c));
                    return Task::batch([iced::widget::operation::focus(grid::EDIT_ID), iced::widget::operation::select_all(grid::EDIT_ID)]);
                }
                t.editing = None;
                Task::none()
            }
            Msg::EditText(s) => {
                let id = self.active;
                if let Some(t) = self.tab(id) {
                    t.edit = s;
                }
                Task::none()
            }
            // Enter: stage the text box. Set NULL: stage NULL. Nothing is written until SaveEdits.
            Msg::Apply(null) => {
                let id = self.active;
                let Some(t) = self.tab(id) else { return Task::none() };
                if null {
                    if let Some((r, c)) = t.editing.or(t.selected) {
                        t.editing = None;
                        if t.original_is_null(r, c) {
                            t.pending.remove(&(r, c));
                        } else {
                            t.pending.insert((r, c), None);
                        }
                        t.edit = t.current(r, c);
                    }
                } else {
                    t.stage();
                }
                Task::none()
            }
            Msg::DiscardEdits => {
                let id = self.active;
                if let Some(t) = self.tab(id) {
                    t.editing = None;
                    t.pending.clear();
                    if let Some((r, c)) = t.selected {
                        t.edit = t.current(r, c);
                    }
                }
                Task::none()
            }
            Msg::SaveEdits => {
                let id = self.active;
                if let Some(t) = self.tab(id) {
                    t.stage();
                }
                let t = self.active_tab();
                let (Some(table), Some(Ok(rs)), Some(sess)) = (&t.table, &t.result, &t.session) else { return Task::none() };
                if t.pending.is_empty() {
                    return Task::none();
                }
                let Some(s) = self.session(sess) else { return Task::none() };
                let pks: Vec<String> =
                    s.cols.get(table).into_iter().flatten().filter(|c| c.primary_key).map(|c| c.name.clone()).collect();
                // Key columns last, so a row's other cells are still found by its old key.
                let mut edits: Vec<(usize, usize, Option<String>)> = t.pending.iter().map(|(&(r, c), v)| (r, c, v.clone())).collect();
                edits.sort_by_key(|&(_, c, _)| rs.columns.get(c).is_some_and(|n| pks.contains(n)));
                let (d, table, rs) = (self.dialect(sess), table.clone(), rs.clone());
                self.exec_one(id, s.conn.clone(), false, move |conn| {
                    let pks: Vec<&str> = pks.iter().map(String::as_str).collect();
                    let total = edits.len();
                    for (done, (r, c, new)) in edits.into_iter().enumerate() {
                        edit_cell::execute(conn, d, &EditCell { table: &table, rows: &rs, pks: &pks, row: r, col: c, new: new.as_deref() })
                            .map_err(|e| format!("{e} ({done} of {total} edits were already written; the rest are still staged)"))?;
                    }
                    Ok(())
                })
            }
            Msg::PreviewEdits => {
                let id = self.active;
                if let Some(t) = self.tab(id) {
                    t.stage();
                }
                let t = self.active_tab();
                let (Some(table), Some(Ok(rs)), Some(sess)) = (&t.table, &t.result, &t.session) else { return Task::none() };
                let Some(s) = self.session(sess) else { return Task::none() };
                let pks: Vec<String> = s.cols.get(table).into_iter().flatten().filter(|c| c.primary_key).map(|c| c.name.clone()).collect();
                let pk_refs: Vec<&str> = pks.iter().map(String::as_str).collect();
                let d = self.dialect(sess);
                let mut edits: Vec<(usize, usize, Option<String>)> = t.pending.iter().map(|(&(r, c), v)| (r, c, v.clone())).collect();
                edits.sort_by_key(|&(_, c, _)| rs.columns.get(c).is_some_and(|n| pks.contains(n)));
                let mut lines = vec![];
                for (r, c, new) in &edits {
                    match edit_cell::sql(&EditCell { table, rows: rs, pks: &pk_refs, row: *r, col: *c, new: new.as_deref() }, d) {
                        Ok(q) => lines.push(format!("{q};")),
                        Err(e) => lines.push(format!("-- row {}, column {}: {e}", r + 1, rs.columns.get(*c).map_or("?", String::as_str))),
                    }
                }
                let (sess, title, text) = (sess.clone(), format!("Changes to {table}"), lines.join("\n"));
                let tab = self.add_tab(title, &text, Some(sess));
                self.active = tab;
                Task::none()
            }
            Msg::Applied(id, clear, r) => match r {
                Ok(()) => {
                    let Some(t) = self.tab(id) else { return Task::none() };
                    let n = t.pending.len();
                    t.confirm_delete = false;
                    t.inserting = None;
                    t.editing = None;
                    t.pending.clear();
                    if clear {
                        t.selected = None;
                    }
                    let done = t.changed.take();
                    self.status = match done {
                        Some(m) => m,
                        None if n > 1 => format!("{n} cells changed"),
                        None => "1 row changed".into(),
                    };
                    self.rerun(id)
                }
                Err(e) => {
                    if let Some(t) = self.tab(id) {
                        t.changed = None;
                    }
                    self.status = format!("Change failed: {e}");
                    Task::none()
                }
            },
            Msg::StartInsert => {
                let id = self.active;
                let t = self.active_tab();
                let names: Vec<String> = match (&t.table, &t.session) {
                    (Some(tb), Some(se)) => self
                        .session(se)
                        .and_then(|s| s.cols.get(tb))
                        .map(|c| c.iter().map(|c| c.name.clone()).collect())
                        .unwrap_or_default(),
                    _ => vec![],
                };
                if names.is_empty() {
                    self.status = "Column list not loaded yet".into();
                } else if let Some(t) = self.tab(id) {
                    t.inserting = Some(names.into_iter().map(|n| (n, String::new())).collect());
                    return iced::widget::operation::focus(crate::view::INSERT_FIRST);
                }
                Task::none()
            }
            Msg::CancelInsert => {
                let id = self.active;
                if let Some(t) = self.tab(id) {
                    t.inserting = None;
                }
                Task::none()
            }
            Msg::InsertField(k, v) => {
                let id = self.active;
                if let Some(m) = self.tab(id).and_then(|t| t.inserting.as_mut()) {
                    m.insert(k, v);
                }
                Task::none()
            }
            Msg::DoInsert => {
                let id = self.active;
                let t = self.active_tab();
                let (Some(table), Some(vals), Some(sess)) = (&t.table, &t.inserting, &t.session) else { return Task::none() };
                let Some(s) = self.session(sess) else { return Task::none() };
                let (d, table, vals) = (self.dialect(sess), table.clone(), vals.clone());
                self.exec_one(id, s.conn.clone(), false, move |conn| insert_row::execute(conn, d, &table, &vals))
            }
            Msg::DeleteRow => {
                if !self.grid_ready() {
                    return Task::none();
                }
                let id = self.active;
                let t = self.active_tab();
                let (Some(table), Some((r, _)), Some(Ok(rs)), Some(sess)) = (&t.table, t.selected, &t.result, &t.session) else {
                    return Task::none();
                };
                // Every row the selection touches goes (a block of cells deletes its rows).
                let (first, last) = t.span().map_or((r, r), |(r0, _, r1, _)| (r0, r1));
                if !t.confirm_delete {
                    if let Some(t) = self.tab(id) {
                        t.confirm_delete = true;
                    }
                    return Task::none();
                }
                let Some(s) = self.session(sess) else { return Task::none() };
                let pks: Vec<String> =
                    s.cols.get(table).into_iter().flatten().filter(|c| c.primary_key).map(|c| c.name.clone()).collect();
                let (d, table, rs) = (self.dialect(sess), table.clone(), rs.clone());
                // A block of rows is all-or-nothing, unless the session already holds a manual transaction
                // (the user's Commit/Rollback decides) or the database has no explicit BEGIN (Oracle, Db2).
                let own_tx = if last > first && !s.manual { begin_sql(d) } else { None };
                let conn = s.conn.clone();
                let count = last - first + 1;
                if let Some(t) = self.tab(id) {
                    t.changed = Some(if count == 1 { "1 row deleted".into() } else { format!("{count} rows deleted") });
                }
                self.exec_one(id, conn, true, move |conn| {
                    let pks: Vec<&str> = pks.iter().map(String::as_str).collect();
                    // A database without transactions (ClickHouse...) refuses BEGIN: then the rows go one by one.
                    let tx = own_tx.is_some_and(|b| conn.execute(b, 1).is_ok());
                    for row in first..=last {
                        if let Err(e) = delete_row::execute(conn, d, &table, &rs, &pks, row) {
                            let kept = if tx {
                                let _ = conn.execute("ROLLBACK", 1);
                                "none were deleted".to_string()
                            } else {
                                format!("{} before it were deleted", row - first)
                            };
                            return Err(format!("{e} (row {}; {kept})", row + 1).into());
                        }
                    }
                    if tx && let Err(e) = conn.execute("COMMIT", 1) {
                        let _ = conn.execute("ROLLBACK", 1); // never leave the transaction open
                        return Err(format!("{e} (commit failed; none were deleted)").into());
                    }
                    Ok(())
                })
            }
            Msg::ImportTable(sess, table) => {
                let load = self.open_table(&sess, &table, "");
                Task::batch([load, self.update(Msg::StartImport)])
            }
            Msg::StartImport => {
                let id = self.active;
                let t = self.active_tab();
                let (Some(table), Some(s)) = (t.table.clone(), t.session.as_deref().and_then(|s| self.session(s))) else { return Task::none() };
                let (conn, known) = (s.conn.clone(), s.cols.get(&table).cloned());
                Task::perform(
                    async move {
                        let Some(f) = rfd::AsyncFileDialog::new().add_filter("CSV", &["csv", "tsv", "txt"]).pick_file().await else {
                            return Ok(None);
                        };
                        let path = f.path().to_path_buf();
                        blocking(move || {
                            let len = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
                            if len > import_csv::MAX_FILE {
                                return Err(format!("file is larger than {} MB", import_csv::MAX_FILE >> 20));
                            }
                            let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e} (UTF-8 expected)", path.display()))?;
                            let cols = match known {
                                Some(c) => c,
                                None => with_conn(&conn, |c| c.columns(&table))?,
                            };
                            let names: Vec<String> = cols.into_iter().map(|c| c.name).collect();
                            import_csv::parse_for_table(&text, &names).map(|p| Some(Arc::new(p)))
                        })
                        .await
                    },
                    move |r| Msg::ImportParsed(id, r),
                )
            }
            Msg::ImportParsed(id, r) => {
                match r {
                    Ok(Some(p)) => {
                        if let Some(t) = self.tab(id) {
                            t.import = Some(p);
                        }
                    }
                    Ok(None) => {}
                    Err(e) => self.status = format!("Import: {e}"),
                }
                Task::none()
            }
            Msg::CancelImport => {
                let id = self.active;
                if let Some(t) = self.tab(id) {
                    t.import = None;
                }
                Task::none()
            }
            Msg::DoImport => {
                let id = self.active;
                let t = self.active_tab();
                let (Some(table), Some(p), Some(sess)) = (t.table.clone(), t.import.clone(), t.session.clone()) else {
                    return Task::none();
                };
                let Some(conn) = self.session(&sess).map(|s| s.conn.clone()) else { return Task::none() };
                let bs = self.dialect(&sess);
                // Manual-commit mode with work already pending: the import uses a savepoint inside it.
                let in_tx = self.session(&sess).is_some_and(|s| s.pending);
                self.status = format!("Importing {} rows...", p.rows.len());
                Task::perform(
                    blocking(move || {
                        let mut g = conn.lock().unwrap_or_else(|e| e.into_inner());
                        import_csv::run(g.as_mut(), &table, &p, bs, in_tx)
                    }),
                    move |r| Msg::ImportDone(id, r),
                )
            }
            Msg::ImportDone(id, r) => {
                let Some(t) = self.tab(id) else { return Task::none() };
                t.import = None;
                match r {
                    Ok((n, atomic)) => {
                        self.status = format!("Imported {n} rows{}", if atomic { "" } else { " (this driver has no transactions)" });
                        self.rerun(id)
                    }
                    Err(e) => {
                        self.status = format!("Import failed: {e}");
                        Task::none()
                    }
                }
            }
            Msg::ShowEr(name) => {
                let Some(s) = self.session(&name) else { return Task::none() };
                let conn = s.conn.clone();
                let tables: Vec<String> = tree::user_tables(&s.tables, &s.objects).filter(|t| !t.is_view).map(|t| t.name.clone()).collect();
                self.plugins.open = false;
                self.form = None;
                self.er = Some(ErState { session: name.clone(), data: None, cache: Default::default() });
                Task::perform(
                    blocking(move || {
                        let mut g = conn.lock().unwrap_or_else(|e| e.into_inner());
                        let snap = schema_snapshot::load(g.as_mut(), &tables, er::MAX_TABLES).map_err(|e| e.to_string())?;
                        let skipped = snap.skipped;
                        let mut e = er::build(snap.tables, snap.fks);
                        e.skipped = skipped;
                        Ok(ErBox(Arc::new(e)))
                    }),
                    move |r| Msg::ErLoaded(name.clone(), r),
                )
            }
            Msg::ErLoaded(name, r) => {
                if let Some(e) = self.er.as_mut().filter(|e| e.session == name) {
                    e.cache.clear();
                    e.data = Some(r);
                }
                Task::none()
            }
            Msg::CloseEr => {
                self.er = None;
                Task::none()
            }
            Msg::Accept(i) => self.accept(i),
            Msg::HintKey(k) => self.hint_key(k),
            Msg::Suggest => self.suggest(true),
            Msg::HintCols(sess, table, r) => {
                let Some(s) = self.sessions.iter_mut().find(|s| s.name == sess) else { return Task::none() };
                // A table that cannot be read only has no suggestions: no reason to interrupt with an error.
                match r {
                    Ok(c) => drop(s.cols.entry(table).or_insert(c)),
                    Err(_) => {
                        s.cols_asked.insert(table, Some(Instant::now()));
                        return Task::none();
                    }
                }
                self.hints_loaded(&sess)
            }
            Msg::Caret(p) => {
                self.caret_moved(p);
                Task::none()
            }
            Msg::Browse(key) => Task::perform(
                async { rfd::AsyncFileDialog::new().pick_file().await.map(|f| f.path().to_string_lossy().to_string()) },
                move |p| p.map_or(Msg::FormCancelBrowse, |p| Msg::FormField(key.clone(), p)),
            ),
            Msg::Export(fmt) => self.export(fmt, false),
            Msg::ExportAll(fmt) => self.export(fmt, true),
            Msg::ExportTable(sess, table, fmt) => {
                let Some(conn) = self.session(&sess).map(|s| s.conn.clone()) else { return Task::none() };
                let d = self.dialect(&sess);
                let sql = browse_table::sql_all(&table, d, "", &[]);
                self.save_rows(fmt, table.clone(), table, d, Err((conn, sql)))
            }
            Msg::Exported(r) => {
                match r {
                    Ok(Some(m)) => self.status = m,
                    Ok(None) => self.status = "Export cancelled".into(),
                    Err(e) => self.status = format!("Export failed: {e}"),
                }
                Task::none()
            }
            Msg::Mods(m) => {
                self.mods = m;
                Task::none()
            }
            Msg::SelectRow(r) => {
                let (shift, id) = (self.mods.shift(), self.active);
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
            Msg::SelectAll => {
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
            Msg::MoveSel(dr, dc, ext) => {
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
            Msg::CopySel(fmt, headers) => {
                if !self.grid_ready() {
                    return Task::none();
                }
                let t = self.active_tab();
                let (Some((r0, c0, r1, c1)), Some(Ok(rs))) = (t.span(), &t.result) else { return Task::none() };
                let (rows, cols): (Vec<usize>, Vec<usize>) = ((r0..=r1).collect(), (c0..=c1).collect());
                let d = t.session.as_deref().map(|s| self.dialect(s)).unwrap_or_default();
                let txt = data_tools::copy_text(rs, &rows, &cols, fmt, headers, t.table.as_deref().map(|tb| (tb, d)));
                self.status = format!("Copied {} cell(s) as {}", rows.len() * cols.len(), fmt.label());
                iced::clipboard::write(txt)
            }
            Msg::CellMenu(r, c) => {
                let id = self.active;
                if let Some(t) = self.tab(id) {
                    let inside = t.span().is_some_and(|(r0, c0, r1, c1)| (r0..=r1).contains(&r) && (c0..=c1).contains(&c));
                    if !inside {
                        t.stage();
                        t.editing = None;
                        t.anchor = None;
                        t.selected = Some((r, c));
                        t.edit = t.current(r, c);
                    }
                }
                self.update(Msg::MenuOpen(Target::Cell(r, c)))
            }
            Msg::FilterBy(r, c, op) => {
                let id = self.active;
                let t = self.active_tab();
                let (Some(Ok(rs)), Some(sess), Some(_)) = (&t.result, &t.session, &t.table) else { return Task::none() };
                let (Some(col), Some(v)) = (rs.columns.get(c), rs.rows.get(r).and_then(|row| row.get(c))) else { return Task::none() };
                let Some(cond) = data_tools::condition(col, v, op, self.dialect(sess)) else {
                    self.status = "A binary value cannot be used in a filter".into();
                    return Task::none();
                };
                let f = data_tools::and_filter(&t.filter, &cond);
                if let Some(t) = self.tab(id) {
                    t.filter = f;
                }
                self.update(Msg::ApplyFilter)
            }
            Msg::NullSel => {
                if !self.grid_ready() {
                    return Task::none();
                }
                let id = self.active;
                let Some(t) = self.tab(id) else { return Task::none() };
                let (Some((r0, c0, r1, c1)), Some(_)) = (t.span(), &t.table) else { return Task::none() };
                if t.editing.is_some() || t.inserting.is_some() || (r1 - r0 + 1) * (c1 - c0 + 1) > 10_000 {
                    return Task::none();
                }
                for r in r0..=r1 {
                    for c in c0..=c1 {
                        if t.original_is_null(r, c) {
                            t.pending.remove(&(r, c));
                        } else {
                            t.pending.insert((r, c), None);
                        }
                    }
                }
                Task::none()
            }
            Msg::TogglePanel => {
                if self.grid_ready() {
                    let id = self.active;
                    if let Some(t) = self.tab(id) {
                        t.panel = !t.panel;
                    }
                }
                Task::none()
            }
            Msg::ToggleRecord => {
                let id = self.active;
                if let Some(t) = self.tab(id) {
                    t.record = !t.record;
                    if t.record && t.selected.is_none() {
                        t.selected = Some((0, 0));
                    }
                }
                Task::none()
            }
            Msg::CountRows => {
                let id = self.active;
                let t = self.active_tab();
                let (Some(sess), Some(table)) = (&t.session, &t.table) else { return Task::none() };
                let Some(s) = self.session(sess) else { return Task::none() };
                let sql = browse_table::count_sql(table, self.dialect(sess), &t.browse.filter);
                let conn = s.conn.clone();
                let cg = t.count_gen;
                self.status = "Counting rows...".into();
                Task::perform(
                    blocking(move || {
                        with_conn(&conn, |c| c.execute(&sql, 1)).and_then(|rs| match rs.rows.first().and_then(|r| r.first()) {
                            Some(Value::Int(n)) => Ok(*n as u64),
                            Some(Value::Float(x)) => Ok(*x as u64),
                            Some(Value::Text(s)) => s.trim().parse().map_err(|_| format!("unexpected count: {s}")),
                            _ => Err("the database returned no count".to_string()),
                        })
                    }),
                    move |r| Msg::Counted(id, cg, r),
                )
            }
            Msg::Counted(id, cg, r) => {
                if self.tab(id).is_none_or(|t| t.count_gen != cg) {
                    return Task::none(); // the filter or query changed while counting
                }
                match r {
                    Ok(n) => {
                        self.status = format!("{n} rows match");
                        if let Some(t) = self.tab(id) {
                            t.total = Some(n);
                        }
                    }
                    Err(e) => self.status = format!("Count failed: {e}"),
                }
                Task::none()
            }
            Msg::SortCycle(c) => {
                let t = self.active_tab();
                let Some(Ok(rs)) = &t.result else { return Task::none() };
                let (Some(col), true) = (rs.columns.get(c).cloned(), t.table.is_some()) else { return Task::none() };
                let next = match t.order.as_ref().filter(|(o, _)| *o == col).map(|(_, d)| *d) {
                    None => Some(false),
                    Some(false) => Some(true),
                    Some(true) => None,
                };
                self.update(Msg::OrderBy(col, next))
            }
            Msg::FindText(s) => {
                let id = self.active;
                if let Some(t) = self.tab(id) {
                    t.find = s;
                }
                Task::none()
            }
            Msg::FindNext => {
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
            Msg::FksLoaded(sess, r) => {
                let Some(s) = self.sessions.iter_mut().find(|s| s.name == sess) else { return Task::none() };
                s.fks_failed = r.is_err().then(Instant::now);
                s.fks = r.ok();
                self.hints_loaded(&sess)
            }
            Msg::FollowFk(r, c) => {
                let t = self.active_tab();
                let (Some(sess), Some(table), Some(Ok(rs))) = (t.session.clone(), t.table.clone(), &t.result) else { return Task::none() };
                let Some(col) = rs.columns.get(c).cloned() else { return Task::none() };
                let Some(fk) = self.session(&sess).and_then(|s| s.fks.as_ref()).and_then(|f| f.iter().find(|k| k.table == table && k.columns.contains(&col))).cloned() else {
                    return Task::none();
                };
                let d = self.dialect(&sess);
                let mut conds = vec![];
                for (from, to) in fk.columns.iter().zip(&fk.ref_columns) {
                    let v = rs.columns.iter().position(|n| n == from).and_then(|i| rs.rows.get(r).and_then(|row| row.get(i)));
                    match v {
                        Some(Value::Null) | None => {
                            self.status = format!("{from} is NULL: nothing to follow");
                            return Task::none();
                        }
                        Some(v) => match data_tools::condition(to, v, Op::Eq, d) {
                            Some(cnd) => conds.push(cnd),
                            None => return Task::none(),
                        },
                    }
                }
                self.open_table(&sess, &fk.ref_table, &conds.join(" AND "))
            }
            Msg::FollowRef(r, k) => {
                let t = self.active_tab();
                let (Some(sess), Some(Ok(rs))) = (t.session.clone(), &t.result) else { return Task::none() };
                let Some(fk) = self.session(&sess).and_then(|s| s.fks.as_ref()).and_then(|f| f.get(k)).cloned() else { return Task::none() };
                let d = self.dialect(&sess);
                let mut conds = vec![];
                for (child, parent) in fk.columns.iter().zip(&fk.ref_columns) {
                    let v = rs.columns.iter().position(|n| n == parent).and_then(|i| rs.rows.get(r).and_then(|row| row.get(i)));
                    match v.and_then(|v| data_tools::condition(child, v, Op::Eq, d)) {
                        Some(cnd) => conds.push(cnd),
                        None => return Task::none(),
                    }
                }
                self.open_table(&sess, &fk.table, &conds.join(" AND "))
            }
            Msg::Paste => {
                if !self.grid_ready() || self.active_tab().table.is_none() {
                    return Task::none();
                }
                iced::clipboard::read().map(Msg::PasteText)
            }
            Msg::PasteText(text) => {
                let Some(text) = text.filter(|t| !t.is_empty()) else { return Task::none() };
                if !self.grid_ready() {
                    return Task::none();
                }
                let id = self.active;
                let Some(t) = self.tab(id) else { return Task::none() };
                let (Some((r0, c0, r1, c1)), Some(_), Some(Ok(rs))) = (t.span(), &t.table, &t.result) else { return Task::none() };
                if t.editing.is_some() || t.inserting.is_some() {
                    return Task::none();
                }
                let (nrows, ncols) = (rs.rows.len(), rs.columns.len());
                let grid = data_tools::parse_tsv(&text);
                let Some(first) = grid.first() else { return Task::none() };
                // One value into a block fills the block; a block of values lands at the top-left cell.
                let single = grid.len() == 1 && first.len() == 1;
                let (h, w) = if single { (r1 - r0 + 1, c1 - c0 + 1) } else { (grid.len(), grid.iter().map(Vec::len).max().unwrap_or(0)) };
                let mut n = 0;
                for dr in 0..h {
                    for dc in 0..w {
                        let (r, c) = (r0 + dr, c0 + dc);
                        if r >= nrows || c >= ncols || n >= 10_000 {
                            continue;
                        }
                        let src = if single { Some(&first[0]) } else { grid.get(dr).and_then(|row| row.get(dc)) };
                        let Some(src) = src else { continue };
                        // Text is text: a pasted "NULL" is the four letters (Delete / Set NULL stage a real NULL).
                        let new = Some(src.clone());
                        let same = match &new {
                            None => t.original_is_null(r, c),
                            Some(s) => !t.original_is_null(r, c) && t.original(r, c) == *s,
                        };
                        if same {
                            t.pending.remove(&(r, c));
                        } else {
                            t.pending.insert((r, c), new);
                        }
                        n += 1;
                    }
                }
                self.status = format!("Pasted {n} cell(s); Save writes them, Cancel drops them");
                Task::none()
            }
            Msg::DuplicateRow => {
                let id = self.active;
                let t = self.active_tab();
                let (Some(tb), Some(se), Some((r, _)), Some(Ok(rs))) = (&t.table, &t.session, t.selected, &t.result) else { return Task::none() };
                let Some(cols) = self.session(se).and_then(|s| s.cols.get(tb)) else {
                    self.status = "Column list not loaded yet".into();
                    return Task::none();
                };
                // Key columns stay empty so the database hands out a new key; NULL cells stay empty (column default).
                let vals: BTreeMap<String, String> = cols
                    .iter()
                    .map(|c| {
                        let v = rs.columns.iter().position(|n| *n == c.name).and_then(|i| rs.rows.get(r).and_then(|row| row.get(i)));
                        (c.name.clone(), if c.primary_key { String::new() } else { v.filter(|v| !matches!(v, Value::Null | Value::Blob(_))).map(|v| v.to_string()).unwrap_or_default() })
                    })
                    .collect();
                if let Some(t) = self.tab(id) {
                    t.inserting = Some(vals);
                }
                Task::none()
            }
            Msg::FormCancelBrowse => Task::none(),
        }
    }
}

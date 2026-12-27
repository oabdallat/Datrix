//! The frame around the page: window title, main toolbar, status bar and the empty state.

use crate::app::{App, Msg};
use crate::connections::ConnectionsMsg;
use crate::drivers::DriversMsg;
use crate::er::ErMsg;
use crate::icons::{Ico, Tone, icon};
use crate::results::view::sel_info;
use crate::sessions::SessionsMsg;
use crate::settings::SettingsMsg;
use crate::tabs::TabsMsg;
use crate::theme as th;
use crate::theme::txt as text;
use crate::widgets::{El, count_of, ibtn, one_line, sbtn, segmented, small, tip};
use datrix_core::Dialect;
use iced::widget::{Space, column, container, row};
use iced::{Center, Fill};

impl App {
    /// Window title: the active connection and table with its host, for the OS title bar.
    pub(crate) fn title(&self) -> String {
        let t = self.active_tab();
        let Some(s) = (if self.home { None } else { t.session.as_deref() }) else { return "Datrix".into() };
        let mut title = self.conn_title(s);
        if let Some(tb) = &t.table {
            title = format!("{tb} \u{b7} {title}");
        }
        if let Some(c) = self.saved_of(s) {
            match (c.options.get("host"), c.options.get("port")) {
                (Some(h), Some(p)) if !h.is_empty() && !p.is_empty() => title.push_str(&format!(" ({h}:{p})")),
                (Some(h), _) if !h.is_empty() => title.push_str(&format!(" ({h})")),
                _ => {}
            }
        }
        format!("{title} \u{2014} Datrix")
    }

    /// DBeaver-style main toolbar: connection and script actions, transaction control, the active connection.
    pub(crate) fn toolbar(&self) -> El<'_> {
        let sess = self.active_tab().session.clone().filter(|s| self.session(s).is_some());
        let live = sess.as_ref().and_then(|s| self.session(s));
        let (manual, pending) = live.map_or((false, false), |s| (s.manual, s.pending));
        let div = || container(Space::new()).width(1).height(16).style(th::divider);
        // A half-screen window (Snap): icon-only buttons (the tooltips still name them).
        let narrow = self.window.size.width < 900.0;
        let label = |l: &'static str| if narrow { "" } else { l };
        let mut t = row![
            tip(sbtn(Ico::Plus, Tone::Ink, label("Connection"), Some(Msg::Connections(ConnectionsMsg::NewConn)), th::ghost), "New connection"),
            tip(sbtn(Ico::Script, Tone::Ink, label("SQL"), self.can_new_query().then_some(Msg::Tabs(TabsMsg::NewTab)), th::ghost), "New SQL script \u{b7} Ctrl+T"),
            div(),
        ]
        .spacing(4)
        .align_y(Center);
        if let Some(s) = &sess {
            t = t
                .push(container(Space::new()).width(7).height(7).style(th::dot(true)))
                .push(one_line(text(self.conn_title(s)).size(12).style(th::t_dim), if narrow { 120.0 } else { 200.0 }))
                .push(small(Ico::Refresh, "Refresh the schema", Msg::Sessions(SessionsMsg::RefreshConn(s.clone())), false))
                .push(small(Ico::Unplug, "Disconnect", Msg::Sessions(SessionsMsg::Disconnect(s.clone())), true));
            if !self.console(s) {
                t = t.push(small(Ico::Er, "ER diagram", Msg::Er(ErMsg::Show(s.clone())), false));
            }
            // Last, so that nothing moves when they come and go with the tab or a transaction opens.
            // ClickHouse and Redis have no transactions: Commit / Rollback / Manual would only fail there.
            if self.dialect(s) != Dialect::ClickHouse && self.caps(s).transactions {
                t = t
                    .push(div())
                    .push(tip(sbtn(Ico::Check, Tone::Ok, label("Commit"), pending.then(|| Msg::Sessions(SessionsMsg::Commit(s.clone()))), th::ghost), "Commit the open transaction"))
                    .push(tip(sbtn(Ico::Undo, Tone::Warn, label("Rollback"), pending.then(|| Msg::Sessions(SessionsMsg::Rollback(s.clone()))), th::ghost), "Roll back the open transaction"))
                    .push(tip(
                        segmented(&[(false, "Auto"), (true, "Manual")], manual, {
                            let s = s.clone();
                            move |m| Msg::Sessions(SessionsMsg::TxMode(s.clone(), m))
                        }),
                        "Auto: every statement commits. Manual: statements stay in a transaction until Commit or Rollback",
                    ));
                if pending {
                    t = t.push(text("Transaction open").size(11.5).style(th::t_warn));
                }
            }
        } else {
            t = t.push(text("Not connected").size(12).style(th::t_faint));
        }
        t = t
            .push(Space::new().width(Fill))
            .push(self.update_button(narrow))
            .push(small(Ico::Plugins, "Drivers & plugins", Msg::Drivers(DriversMsg::Show), false))
            .push(small(Ico::Sliders, "Settings", Msg::Settings(SettingsMsg::Show), false));
        column![container(t).height(36).padding([0, 10]).width(Fill).align_y(Center).style(th::chrome), th::hline()].into()
    }

    /// Status bar (24px): connection state on the left, cursor / row info on the right.
    pub(crate) fn statusbar(&self) -> El<'_> {
        let t = self.active_tab();
        let sess = if self.home { None } else { t.session.as_deref() };
        let mut left = row![].spacing(8).align_y(Center);
        if let Some(s) = sess {
            left = left.push(container(Space::new()).width(7).height(7).style(th::dot(self.session(s).is_some()))).push(text(self.conn_title(s)).size(11.5).style(th::t_dim));
            if let Some(c) = self.saved_of(s) {
                let name = datrix_core::KNOWN_DRIVERS.iter().find(|k| k.id == c.driver).map(|k| k.name.to_string()).unwrap_or_else(|| c.driver.clone());
                left = left.push(text(name).size(11.5).style(th::t_faint));
            }
        }
        let ready = self.status == "Ready";
        left = left.push(text(&self.status).size(11.5).style(if ready { th::t_ok } else { th::t_dim }));
        let right: El = if self.home || self.drivers.open || self.er.is_some() {
            Space::new().into()
        } else if t.show_sql {
            let c = t.editor.cursor().position;
            text(format!("Ln {}, Col {}", c.line + 1, c.column + 1)).size(11.5).style(th::t_dim).into()
        } else if let Some(Ok(rs)) = &t.result {
            let rows = text(count_of(rs.rows.len() as u64, "row")).size(11.5).style(th::t_dim);
            match sel_info(t, rs) {
                Some(info) => row![text(info).size(11.5).style(th::t_accent), Space::new().width(16), rows].into(),
                None => rows.into(),
            }
        } else {
            Space::new().into()
        };
        let job = self.backup.job.as_ref().map(|j| container(j.view()).padding([0, 16]));
        column![th::hline(), container(row![left, Space::new().width(Fill), job, right].align_y(Center)).height(th::STATUS_H - 1.0).padding([0, 12]).width(Fill).align_y(Center).style(th::chrome)].into()
    }

    /// Shown when every tab has been closed.
    pub(crate) fn home_view(&self) -> El<'_> {
        let can_new = self.can_new_query();
        // A console (Redis, Elasticsearch, MongoDB) has no tables to open.
        let consoles = self.next_session().is_some_and(|s| !self.caps(s).tables);
        let key = |k: &'static str, what: &'static str| row![container(text(k).size(11).font(th::mono())).padding([2, 7]).style(th::chip(th::dim)), text(what).size(12.5).style(th::t_dim)].spacing(10).align_y(Center);
        container(
            column![
                icon(Ico::Script, 32.0, Tone::Faint),
                Space::new().height(4),
                text("No query open").size(15).font(th::semibold()),
                text(if consoles { "Start a new query, or open something from the sidebar." } else if can_new { "Start a new query, or open a table from the sidebar." } else { "Connect to a database from the sidebar to start." }).size(12.5).style(th::t_dim),
                Space::new().height(8),
                if can_new { ibtn(Ico::Plus, Tone::OnAccent, "New query", Some(Msg::Tabs(TabsMsg::NewTab)), th::primary).into() } else { El::from(Space::new()) },
                Space::new().height(14),
                if can_new { key("Ctrl + T", "New query").into() } else { El::from(Space::new()) },
                key("Ctrl + W", "Close the current tab"),
                key("Ctrl + Enter", "Run the statement under the cursor"),
                key("Alt + X", "Run the whole script"),
            ]
            .spacing(8)
            .align_x(Center),
        )
        .center(Fill)
        .style(th::canvas)
        .into()
    }
}

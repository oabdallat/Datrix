//! Views of the new-connection steps and the driver install prompts.

use crate::app::{App, Msg};
use crate::connections::{ConnectionsMsg, DriverKind, Form, providers};
use crate::drivers::{DriversMsg, jdbc_preset};
use crate::icons::logo;
use crate::theme as th;
use crate::theme::txt as text;
use crate::widgets::{El, btn, dbtn, dialog, dinput, dlg_title, letters, mb, notice, segmented};
use datrix_plugins as plugins;
use iced::widget::text::{self};
use iced::widget::{Column, Space, button, column, container, row};
use iced::{Center, Fill};

/// Which filter chip of the driver picker a driver id falls under.
fn driver_kind(id: &str) -> DriverKind {
    if matches!(id, "jdbc" | "odbc" | "other") {
        return DriverKind::Generic;
    }
    let id = id.strip_prefix("jdbc:").unwrap_or(id);
    let analytic = ["clickhouse", "duckdb", "bigquery", "snowflake", "redshift", "trino", "presto", "databricks", "hive", "spark", "druid", "pinot", "vertica", "teradata"];
    if analytic.iter().any(|k| id.contains(k)) { DriverKind::Analytics } else { DriverKind::Relational }
}

pub(super) const DRIVER_SEARCH: &str = "driver-search";

impl App {
    /// The step-1 tiles after the search box and kind filter: (id, name, installed, status line).
    pub(super) fn pick_shown(&self, f: &Form) -> Vec<(String, String, bool, String)> {
        let catalog = self.drivers.catalog.as_ref().and_then(|c| c.as_ref().ok());
        // (id, name, installed, status line): one tile per database; its drivers are chosen on the next step.
        let mut opts: Vec<(String, String, bool, String)> = providers::PROVIDERS
            .iter()
            .map(|p| {
                let ready = providers::visible(p, "").any(|v| !self.pick_missing(v.pick));
                let status = if ready { "Ready".to_string() } else { providers::visible(p, "").map(|v| v.label).collect::<Vec<_>>().join(" \u{b7} ") };
                (p.id.to_string(), p.name.to_string(), ready, status)
            })
            .collect();
        // Anything else installed or in the catalog (a plugin or JDBC driver this build does not know by name).
        for id in self.registry.ids() {
            if providers::provider_of(id).is_none()
                && let Some(d) = self.registry.get(id)
            {
                opts.push((id.to_string(), d.display_name().to_string(), true, "Ready".into()));
            }
        }
        for e in catalog.into_iter().flat_map(|c| &c.plugins) {
            if providers::provider_of(&e.id).is_none() && !opts.iter().any(|o| o.0 == e.id) {
                opts.push((e.id.clone(), e.name.clone(), false, "Downloads on first use".into()));
            }
        }
        let listed: Vec<&plugins::JdbcDef> = catalog.map(|c| c.jdbc.iter().collect()).unwrap_or_default();
        for d in listed.iter().copied().chain(self.drivers.jdbc.iter().filter(|i| !listed.iter().any(|d| d.id == i.id))) {
            let pick = format!("jdbc:{}", d.id);
            if providers::provider_of(&pick).is_none() {
                let ready = !self.pick_missing(&pick);
                opts.push((pick, d.name.clone(), ready, if ready { "Ready".into() } else { format!("JDBC \u{b7} {}", mb(d.size())) }));
            }
        }
        let needle = f.ui.search.trim().to_lowercase();
        opts.retain(|o| (needle.is_empty() || o.1.to_lowercase().contains(&needle)) && (f.ui.kind == DriverKind::All || driver_kind(&o.0) == f.ui.kind));
        opts
    }

    /// Wizard step 1: choose the kind of database. Nothing is downloaded here.
    pub(super) fn pick_view<'a>(&'a self, f: &'a Form) -> El<'a> {
        let shown = self.pick_shown(f);

        let tile = |o: &(String, String, bool, String)| -> El<'a> {
            let on = f.ui.sel.as_deref() == Some(o.0.as_str());
            let big: El = match logo(&o.0, 20.0) {
                Some(l) => container(l).center(32).style(th::mono_tile).into(),
                None => container(text(letters(&o.0)).size(11).font(th::mono_bold())).center(32).style(th::mono_tile).into(),
            };
            let status = text(o.3.clone()).size(11).style(if o.2 { th::t_ok } else { th::t_faint }).wrapping(text::Wrapping::None);
            button(
                container(
                    row![big, column![container(text(o.1.clone()).size(12.5).font(th::medium()).wrapping(text::Wrapping::None)).width(Fill).clip(true), status].spacing(2).width(Fill)]
                        .spacing(10)
                        .align_y(Center),
                )
                .center_y(Fill),
            )
            .on_press(Msg::Connections(ConnectionsMsg::SelectDriver(o.0.clone())))
            .padding([0, 10])
            .height(58)
            .width(Fill)
            .style(th::choice(on))
            .into()
        };
        let mut grid = Column::new().spacing(8);
        for chunk in shown.chunks(3) {
            let mut r = iced::widget::Row::new().spacing(8);
            for o in chunk {
                r = r.push(tile(o));
            }
            for _ in chunk.len()..3 {
                r = r.push(Space::new().width(Fill));
            }
            grid = grid.push(r);
        }
        if shown.is_empty() {
            grid = grid.push(text("No driver matches.").size(12.5).style(th::t_faint));
        }
        let filters = segmented(
            &[(DriverKind::All, "All"), (DriverKind::Relational, "Relational"), (DriverKind::Analytics, "Analytics"), (DriverKind::Generic, "Generic")],
            f.ui.kind,
            |v| Msg::Connections(ConnectionsMsg::DriverKind(v)),
        );
        let body = column![
            row![
                dinput("Search drivers", &f.ui.search).id(DRIVER_SEARCH).on_input(|s| Msg::Connections(ConnectionsMsg::DriverSearch(s))).on_submit(Msg::Connections(ConnectionsMsg::ContinueDriver)).width(Fill),
                filters,
            ]
            .spacing(10)
            .align_y(Center),
            grid,
        ]
        .spacing(14);
        let foot = row![
            text("Not listed? Use ODBC, or point Datrix at a JDBC jar.").size(11.5).style(th::t_faint),
            Space::new().width(Fill),
            dbtn("Cancel", Some(Msg::Connections(ConnectionsMsg::FormCancel)), th::subtle),
            // With nothing picked, Continue (and Enter in the search box) takes the first match.
            dbtn("Continue", (!shown.is_empty()).then_some(Msg::Connections(ConnectionsMsg::ContinueDriver)), th::primary),
        ]
        .spacing(8)
        .align_y(Center);
        dialog(dlg_title("New connection", "Step 1 \u{b7} Choose a database", Msg::Connections(ConnectionsMsg::FormCancel)), None, body, foot, 720.0, self.window.size.height, 52.0)
    }

    /// Wizard step 2: how to reach the chosen database (native, JDBC, ODBC), with install state.
    pub(super) fn driver_view<'a>(&'a self, f: &'a Form) -> El<'a> {
        let cur_pick = providers::pick_of(&f.driver, &f.values);
        let Some(p) = providers::provider_of(&cur_pick) else { return self.pick_view(f) };
        let installed = !self.pick_missing(&cur_pick);
        let mut cards = Column::new().spacing(8);
        let vars: Vec<&providers::Variant> = providers::visible(p, &cur_pick).collect();
        let rec = providers::default_pick(p.id);
        for v in &vars {
            let on = v.pick == cur_pick;
            let ready = !self.pick_missing(v.pick);
            let mut title = row![text(v.label).size(13).font(th::semibold())].spacing(8).align_y(Center);
            if v.pick == rec && vars.len() > 1 {
                title = title.push(container(text("Recommended").size(10).font(th::semibold())).padding([1, 6]).style(th::chip(th::ok)));
            }
            let status = text(if ready { "Installed" } else { "Not installed" }).size(11.5).style(if ready { th::t_ok } else { th::t_faint });
            let card = row![column![title, text(v.note).size(12).style(th::t_dim)].spacing(3).width(Fill), status].spacing(10).align_y(Center);
            cards = cards.push(
                button(container(card).center_y(Fill))
                    .on_press(Msg::Connections(ConnectionsMsg::SetVariant(v.pick.to_string())))
                    .padding([0, 14])
                    .height(58)
                    .width(Fill)
                    .style(th::choice(on)),
            );
        }
        let mut body = Column::new().spacing(14).push(cards);
        if !installed {
            body = body.push(self.install_prompt(f));
        }
        let foot = row![
            dbtn("Back", Some(Msg::Connections(ConnectionsMsg::FormBack)), th::subtle),
            Space::new().width(Fill),
            dbtn("Cancel", Some(Msg::Connections(ConnectionsMsg::FormCancel)), th::subtle),
            dbtn("Continue", Some(Msg::Connections(ConnectionsMsg::ConfirmDriver)), th::primary),
        ]
        .spacing(8)
        .align_y(Center);
        dialog(dlg_title(format!("{} \u{b7} Choose a driver", p.name), "Step 2 of 3", Msg::Connections(ConnectionsMsg::FormCancel)), None, body, foot, 640.0, self.window.size.height, 52.0)
    }

    /// Shown above the buttons when Test or Save found the chosen driver missing.
    pub(super) fn install_prompt<'a>(&'a self, f: &'a Form) -> El<'a> {
        let p = &self.drivers;
        if let Some(id) = jdbc_preset(&f.driver, &f.values) {
            return self.jdbc_install_prompt(id);
        }
        let mut col = Column::new().spacing(10);
        match &p.catalog {
            None => col = col.push(text("Looking up the driver...").size(13).style(th::t_dim)),
            Some(Err(e)) => {
                col = col.push(notice(format!("Cannot look up drivers: {e}"), false));
                col = col.push(btn("Retry", Some(Msg::Drivers(DriversMsg::RetryCatalog)), th::subtle));
            }
            Some(Ok(cat)) => match cat.plugins.iter().find(|e| e.id == f.driver) {
                None => col = col.push(notice(format!("The '{}' driver is not available in the catalog for this platform.", f.driver), false)),
                Some(e) => {
                    let busy = p.busy.as_deref() == Some(&e.id);
                    col = col
                        .push(text(format!("{} is not installed yet", e.name)).size(16).font(th::semibold()))
                        .push(text(format!("{} Version {}.", e.description, e.version)).size(13).style(th::t_dim))
                        .push(
                            text("Downloaded from the signed driver catalog, checked against its pinned hash, and run as a separate process.")
                                .size(12)
                                .style(th::t_faint),
                        )
                        .push(if busy { self.progress_row() } else { btn("Install driver", p.busy.is_none().then(|| Msg::Drivers(DriversMsg::InstallPlugin(e.clone()))), th::primary).into() });
                }
            },
        }
        if let Some(Err(m)) = &p.note {
            col = col.push(notice(m.clone(), false));
        }
        col.into()
    }

    /// A download bar with Cancel; empty when nothing is installing.
    pub(crate) fn progress_row(&self) -> El<'_> {
        let Some(p) = &self.drivers.progress else { return Space::new().into() };
        let (done, total) = p.bytes();
        let status = if total > 0 { format!("Downloading {}: {} of {}", p.label(), mb(done), mb(total)) } else { format!("Installing {}: {}", p.label(), mb(done)) };
        let mut col = Column::new().spacing(6);
        if total > 0 {
            col = col.push(iced::widget::progress_bar(0.0..=1.0, (done as f32 / total as f32).min(1.0)).girth(6));
        }
        col.push(row![text(status).size(12).style(th::t_dim), Space::new().width(Fill), btn("Cancel", Some(Msg::Drivers(DriversMsg::CancelInstall)), th::subtle)].align_y(Center)).into()
    }

    /// Install prompt for a catalog JDBC driver: its jars, plus the generic JDBC plugin when that is missing too.
    fn jdbc_install_prompt<'a>(&'a self, id: &str) -> El<'a> {
        let p = &self.drivers;
        let mut col = Column::new().spacing(10);
        match &p.catalog {
            None => col = col.push(text("Looking up the driver...").size(13).style(th::t_dim)),
            Some(Err(e)) => {
                col = col.push(notice(format!("Cannot look up drivers: {e}"), false));
                col = col.push(btn("Retry", Some(Msg::Drivers(DriversMsg::RetryCatalog)), th::subtle));
            }
            Some(Ok(cat)) => match cat.jdbc.iter().find(|d| d.id == id) {
                None => col = col.push(notice(format!("The '{id}' JDBC driver is not in the catalog."), false)),
                Some(d) => {
                    let plugin = if self.registry.get("jdbc").is_none() { cat.plugins.iter().find(|e| e.id == "jdbc").cloned() } else { None };
                    if self.registry.get("jdbc").is_none() && plugin.is_none() {
                        col = col.push(notice("The generic JDBC plugin is not available in the catalog for this platform.", false));
                    } else {
                        let busy = p.busy.as_deref() == Some(&format!("jdbc:{}", d.id));
                        let host = d.jars.first().and_then(|j| j.url.split('/').nth(2)).unwrap_or("the catalog");
                        let java = self.java_needed();
                        let java_line = match (&java, p.system_java || p.java.is_some()) {
                            (Some(j), _) => format!("No Java found on this computer, so a Java {} runtime ({}) is downloaded too.", j.version.split('.').next().unwrap_or(""), mb(j.size)),
                            (None, true) => format!("Uses the Java already on this computer (Java {}+ required).", d.min_java.max(11)),
                            (None, false) => format!("Needs Java {}+ on this computer.", d.min_java.max(11)),
                        };
                        col = col
                            .push(text(format!("{} is not installed yet", d.name)).size(16).font(th::semibold()))
                            .push(text(format!("{} Version {} · {} download from {host}.", d.description, d.version, mb(d.size() + java.as_ref().map_or(0, |j| j.size)))).size(13).style(th::t_dim))
                            .push(
                                text(format!(
                                    "License: {}. Every file is checked against a hash pinned in the signed catalog. {java_line}",
                                    if d.license.is_empty() { "see the vendor" } else { &d.license },
                                ))
                                .size(12)
                                .style(th::t_faint),
                            );
                        col = if busy {
                            col.push(self.progress_row())
                        } else {
                            col.push(btn("Install driver", p.busy.is_none().then(|| Msg::Drivers(DriversMsg::InstallJdbc(Box::new(d.clone()), plugin, java.map(Box::new)))), th::primary))
                        };
                    }
                }
            },
        }
        if let Some(Err(m)) = &p.note {
            col = col.push(notice(m.clone(), false));
        }
        col.into()
    }
}

//! The Drivers page: every driver, runtime and JDBC jar set in one table.

use crate::app::{App, Msg};
use crate::connections::providers;
use crate::drivers::{DriversMsg, DrvFilter};
use crate::icons::spinner;
use crate::theme as th;
use crate::theme::txt as text;
use crate::widgets::{El, btn, heading, input, mb, monogram, notice, section};
use iced::widget::text::{self};
use iced::widget::{Column, Space, button, column, container, row, scrollable};
use iced::{Center, Fill, Length, Theme};
use std::collections::BTreeSet;

impl App {
    /// The Drivers page: one editor tab holding a table of every driver, runtime and JDBC jar set.
    pub(crate) fn plugins_view(&self) -> El<'_> {
        let p = &self.drivers;
        enum St {
            Installed,
            Update,
            Missing,
            NeedsJava,
        }
        struct DRow {
            id: String,
            name: String,
            desc: String,
            kind: &'static str,
            version: String,
            size: String,
            st: St,
            action: El<'static>,
        }
        let mut rows: Vec<DRow> = vec![];
        let mut listed = BTreeSet::new();
        if let Some(Ok(cat)) = &p.catalog {
            for e in &cat.plugins {
                listed.insert(e.id.clone());
                let have = p.installed.iter().find(|m| m.id == e.id);
                let (st, version, action): (St, String, El<'static>) = match have {
                    Some(m) if m.version == e.version => (St::Installed, m.version.clone(), btn("Remove", Some(Msg::Drivers(DriversMsg::RemovePlugin(e.id.clone()))), th::subtle).into()),
                    Some(m) => (St::Update, format!("{} \u{2192} {}", m.version, e.version), btn("Update", p.busy.is_none().then(|| Msg::Drivers(DriversMsg::InstallPlugin(e.clone()))), th::primary).into()),
                    None => (St::Missing, e.version.clone(), btn(if p.busy.as_deref() == Some(&e.id) { "Installing..." } else { "Install" }, p.busy.is_none().then(|| Msg::Drivers(DriversMsg::InstallPlugin(e.clone()))), th::subtle).into()),
                };
                rows.push(DRow { id: e.id.clone(), name: e.name.clone(), desc: e.description.clone(), kind: "Native", version, size: "\u{2014}".into(), st, action });
            }
            let plugin = if self.registry.get("jdbc").is_none() { cat.plugins.iter().find(|e| e.id == "jdbc").cloned() } else { None };
            let java = self.java_needed();
            if let Some(j) = cat.java.first() {
                let (st, version, action): (St, String, El<'static>) = match (&p.java, p.system_java) {
                    (Some(h), _) => (St::Installed, h.version.clone(), btn("Remove", p.busy.is_none().then_some(Msg::Drivers(DriversMsg::RemoveJava)), th::subtle).into()),
                    (None, true) => (St::Installed, "system".into(), Space::new().into()),
                    (None, false) => (St::Missing, j.version.clone(), btn("Install", p.busy.is_none().then(|| Msg::Drivers(DriversMsg::InstallJava(Box::new(j.clone())))), th::subtle).into()),
                };
                rows.push(DRow {
                    id: "java".into(),
                    name: "Java runtime".into(),
                    desc: format!("Eclipse Temurin {} JRE, used by JDBC drivers when the computer has no Java.", j.version),
                    kind: "Runtime",
                    version,
                    size: mb(j.size),
                    st,
                    action,
                });
            }
            for d in &cat.jdbc {
                let have = p.jdbc.iter().find(|i| i.id == d.id);
                let busy = p.busy.as_deref() == Some(&format!("jdbc:{}", d.id));
                let go = |label: &'static str, primary: bool| -> El<'static> {
                    let msg = p.busy.is_none().then(|| Msg::Drivers(DriversMsg::InstallJdbc(Box::new(d.clone()), plugin.clone(), java.clone().map(Box::new))));
                    btn(if busy { "Installing..." } else { label }, msg, if primary { th::primary } else { th::subtle }).into()
                };
                let (st, version, action): (St, String, El<'static>) = match have {
                    Some(h) if h.version == d.version => (St::Installed, h.version.clone(), btn("Remove", Some(Msg::Drivers(DriversMsg::RemoveJdbc(d.id.clone()))), th::subtle).into()),
                    Some(h) => (St::Update, format!("{} \u{2192} {}", h.version, d.version), go("Update", true)),
                    None if java.is_some() || !(p.system_java || p.java.is_some()) => (St::NeedsJava, d.version.clone(), go("Install", false)),
                    None => (St::Missing, d.version.clone(), go("Install", false)),
                };
                rows.push(DRow { id: format!("jdbc:{}", d.id), name: d.name.clone(), desc: format!("{} License: {}.", d.description, if d.license.is_empty() { "see the vendor" } else { &d.license }), kind: "JDBC", version, size: mb(d.size()), st, action });
            }
            for i in p.jdbc.iter().filter(|i| !cat.jdbc.iter().any(|d| d.id == i.id)) {
                rows.push(DRow { id: format!("jdbc:{}", i.id), name: i.name.clone(), desc: "Installed, but not in the current catalog.".into(), kind: "JDBC", version: i.version.clone(), size: "\u{2014}".into(), st: St::Installed, action: btn("Remove", Some(Msg::Drivers(DriversMsg::RemoveJdbc(i.id.clone()))), th::subtle).into() });
            }
        }
        for m in p.installed.iter().filter(|m| !listed.contains(&m.id)) {
            rows.push(DRow { id: m.id.clone(), name: m.name.clone(), desc: "Installed, but not in the current catalog.".into(), kind: "Native", version: m.version.clone(), size: "\u{2014}".into(), st: St::Installed, action: btn("Remove", Some(Msg::Drivers(DriversMsg::RemovePlugin(m.id.clone()))), th::subtle).into() });
        }
        let n_all = rows.len();
        let n_inst = rows.iter().filter(|r| matches!(r.st, St::Installed | St::Update)).count();
        let n_upd = rows.iter().filter(|r| matches!(r.st, St::Update)).count();
        let needle = self.drivers.search.trim().to_lowercase();
        rows.retain(|r| {
            (needle.is_empty() || r.name.to_lowercase().contains(&needle))
                && match self.drivers.filter {
                    DrvFilter::All => true,
                    DrvFilter::Installed => matches!(r.st, St::Installed | St::Update),
                    DrvFilter::Updates => matches!(r.st, St::Update),
                }
        });

        let seg = |f: DrvFilter, name: &'static str, n: usize, accent: bool| -> El<'_> {
            let on = self.drivers.filter == f;
            button(row![text(name).size(12), text(n.to_string()).size(12).style(if accent && n > 0 { th::t_accent } else { th::t_faint })].spacing(5))
                .on_press(Msg::Drivers(DriversMsg::Filter(f)))
                .padding([3, 10])
                .style(th::segment(on))
                .into()
        };
        let filters = container(row![seg(DrvFilter::All, "All", n_all, false), seg(DrvFilter::Installed, "Installed", n_inst, false), seg(DrvFilter::Updates, "Updates", n_upd, true)].spacing(1)).padding(1).style(th::segmented);
        let mut page = Column::new().spacing(12);
        page = page
            .push(column![heading("Drivers & plugins"), text("Drivers run as separate, isolated processes. Only the ones you install are loaded. SQLite is built in.").size(12).style(th::t_dim)].spacing(3))
            .push(row![filters, input("Filter drivers", &self.drivers.search).on_input(|s| Msg::Drivers(DriversMsg::Search(s))).width(260)].spacing(10).align_y(Center));
        if p.progress.is_some() {
            page = page.push(container(self.progress_row()).padding(12).width(Fill).style(th::panel));
        }
        if let Some(n) = &p.note {
            page = page.push(match n {
                Ok(m) => notice(m.as_str(), true),
                Err(m) => notice(m.as_str(), false),
            });
        }
        match &p.catalog {
            None => {
                page = page.push(container(row![spinner(14.0, self.spin), text("Loading the driver catalog...").size(12.5).style(th::t_dim)].spacing(8).align_y(Center)).padding([6, 0]))
            }
            Some(Err(e)) => page = page.push(notice(e.clone(), false)),
            Some(Ok(_)) => {}
        }
        // Table: 28px header, 44px rows, columns Driver | Kind | Version | Size | Status | action.
        let cols = |a: El<'static>, b: El<'static>, c: El<'static>, d: El<'static>, e: El<'static>, f: El<'static>| -> El<'static> {
            row![
                container(a).width(Length::FillPortion(5)),
                container(b).width(80),
                container(c).width(150),
                container(d).width(80),
                container(e).width(140),
                container(f).width(96).align_x(iced::alignment::Horizontal::Right),
            ]
            .spacing(12)
            .align_y(Center)
            .into()
        };
        let hd = |s: &'static str| -> El<'static> { section(s).into() };
        let mut table = Column::new().push(
            container(cols(hd("Driver"), hd("Kind"), hd("Version"), hd("Size"), hd("Status"), Space::new().into())).height(28).padding([0, 14]).align_y(Center).style(th::strip),
        );
        if rows.is_empty() && p.catalog.is_some() {
            table = table.push(container(text("No drivers match.").size(12.5).style(th::t_faint)).padding(14));
        }
        // One group per database (PostgreSQL: Native + JDBC), the Java runtime last.
        let group = |id: &str| -> usize {
            if id == "java" { usize::MAX - 1 } else { providers::PROVIDERS.iter().position(|p| p.variants.iter().any(|v| v.pick == id)).unwrap_or(usize::MAX) }
        };
        rows.sort_by_key(|r| group(&r.id));
        let mut prev = None;
        for r in rows {
            let g = group(&r.id);
            if prev != Some(g) && g != usize::MAX {
                let (hid, hname) = providers::PROVIDERS.get(g).map_or(("java", "Runtimes"), |p| (p.id, p.name));
                table = table.push(th::hline()).push(
                    container(row![monogram(hid, false), text(hname).size(12.5).font(th::semibold())].spacing(10).align_y(Center)).height(32).padding([0, 14]).align_y(Center).width(Fill).style(th::strip),
                );
            }
            prev = Some(g);
            let (dot, label, style): (El<'static>, &'static str, fn(&Theme) -> text::Style) = match r.st {
                St::Installed => (container(Space::new()).width(7).height(7).style(th::dot_of(th::ok)).into(), "Installed", th::t_ink),
                St::Update => (container(Space::new()).width(7).height(7).style(th::dot_of(th::accent)).into(), "Update ready", th::t_ink),
                St::Missing => (container(Space::new()).width(7).height(7).style(th::dot_hollow).into(), "Not installed", th::t_dim),
                St::NeedsJava => (container(Space::new()).width(7).height(7).style(th::dot_of(th::warn)).into(), "Needs Java 11+", th::t_warn),
            };
            let lead: El<'static> = if g == usize::MAX { monogram(&r.id, false) } else { Space::new().width(28).into() };
            let name: El<'static> = row![
                lead,
                column![text(r.name).size(12.5).font(th::medium()).wrapping(text::Wrapping::None), text(r.desc).size(11.5).style(th::t_faint).wrapping(text::Wrapping::None)].spacing(1).width(Fill),
            ]
            .spacing(10)
            .align_y(Center)
            .into();
            let line = cols(
                container(name).clip(true).into(),
                text(r.kind).size(12).style(th::t_dim).into(),
                text(r.version).size(11.5).font(th::mono()).style(th::t_dim).wrapping(text::Wrapping::None).into(),
                text(r.size).size(11.5).style(th::t_dim).into(),
                row![dot, text(label).size(12).style(style)].spacing(7).align_y(Center).into(),
                r.action,
            );
            table = table.push(th::hline()).push(container(line).height(44).padding([0, 14]).align_y(Center));
        }
        page = page.push(container(table).style(th::panel).clip(true));
        container(scrollable(container(page.max_width(1000)).padding(20).center_x(Fill)).style(th::scroll)).style(th::canvas).width(Fill).height(Fill).into()
    }
}

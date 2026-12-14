//! View of the connection fields.

use crate::app::{App, Msg};
use crate::connections::{CONN_NAME, ConnectionsMsg, FolderOpt, Form, FormTab, Step, providers};
use crate::drivers::{DriversMsg, jdbc_preset};
use crate::icons::Ico;
use crate::theme as th;
use crate::theme::txt as text;
use crate::widgets::{El, btn, dbtn, dialog, dinput, monogram, notice, pick, segmented, small, switch};
use datrix_core::FieldKind;
use datrix_plugins as plugins;
use iced::widget::text::{self};
use iced::widget::{Column, Space, button, container, row};
use iced::{Center, Fill, Padding};

impl App {
    pub(crate) fn form_view<'a>(&'a self, f: &'a Form) -> El<'a> {
        match f.step {
            Step::Pick => return self.pick_view(f),
            Step::Driver => return self.driver_view(f),
            Step::Fields => {}
        }
        let preset = jdbc_preset(&f.driver, &f.values);
        let cur_pick = providers::pick_of(&f.driver, &f.values);
        let provider = providers::provider_of(&cur_pick);
        let driver_name = provider
            .map(|p| p.name.to_string())
            .or_else(|| preset.and_then(|p| self.jdbc_def(p)).map(|d| d.name.clone()))
            .or_else(|| datrix_core::KNOWN_DRIVERS.iter().find(|k| k.id == f.driver).map(|k| k.name.to_string()))
            .or_else(|| self.registry.get(&f.driver).map(|d| d.display_name().to_string()))
            .or_else(|| {
                let cat = self.drivers.catalog.as_ref()?.as_ref().ok()?;
                cat.plugins.iter().find(|e| e.id == f.driver).map(|e| e.name.clone())
            })
            .unwrap_or_else(|| f.driver.clone());
        let installed = !self.driver_missing(&f.driver, &f.values);
        let folders: Vec<FolderOpt> = std::iter::once(String::new()).chain(self.sidebar.layout.folders.iter().cloned()).map(FolderOpt).collect();
        let specs = self.fields_for(&f.driver, &f.values);
        // Overrides of a catalog JDBC driver live under Advanced, not in the main list.
        let adv_text = |k: &str| preset.is_some() && matches!(k, "url" | "driver_class" | "jars" | "java");
        let has = |k: &str| specs.iter().any(|s| s.key == k);
        let server = has("host") && has("port");
        let is_toggle = |s: &datrix_core::FieldSpec| s.kind == FieldKind::Toggle || s.key == "tls";
        let toggles: Vec<&datrix_core::FieldSpec> = specs.iter().filter(|s| is_toggle(s)).collect();
        let tls_on = toggles.iter().any(|s| f.values.get(s.key).map_or(s.default == "on", |v| v == "on"));
        let has_adv = specs.iter().any(|s| adv_text(s.key));

        // Header and tabs.
        let mut head = row![].spacing(10).align_y(Center);
        if f.original.is_none() {
            head = head.push(small(Ico::Left, "Back", Msg::Connections(ConnectionsMsg::FormBack), false));
        }
        head = head
            .push(monogram(provider.map_or(f.driver.as_str(), |p| p.id), false))
            .push(text(format!("{driver_name} connection")).size(13).font(th::semibold()))
            .push(text(if f.original.is_some() { "Editing" } else if providers::provider_of(&cur_pick).is_some() { "Step 3 of 3" } else { "Step 2 of 2" }).size(11.5).style(th::t_faint))
            .push(Space::new().width(Fill))
            .push(small(Ico::Close, "Close \u{b7} Esc", Msg::Connections(ConnectionsMsg::FormCancel), false));
        let tab = |t: FormTab, name: &'static str, badge: Option<&'static str>| -> El<'a> {
            let on = f.ui.tab == t;
            let mut r = row![text(name).size(12.5)].spacing(6).align_y(Center);
            if let Some(b) = badge {
                r = r.push(container(text(b).size(10).font(th::semibold())).padding([1, 5]).style(th::chip(th::ok)));
            }
            let inner = container(button(container(r).height(30).align_y(Center)).on_press(Msg::Connections(ConnectionsMsg::FormTab(t))).padding([0, 12]).style(th::utab(on))).style(th::dialog_surface);
            container(inner).padding(Padding { top: 0.0, right: 0.0, bottom: 2.0, left: 0.0 }).style(th::accent_band(on)).into()
        };
        let mut tabs = row![tab(FormTab::General, "General", None)].align_y(Center);
        if server {
            tabs = tabs.push(tab(FormTab::Ssh, "SSH tunnel", f.ssh_on.then_some("on")));
        }
        if !toggles.is_empty() {
            tabs = tabs.push(tab(FormTab::Tls, "TLS", tls_on.then_some("on")));
        }
        if has_adv {
            tabs = tabs.push(tab(FormTab::Advanced, "Advanced", None));
        }
        let cur = match f.ui.tab {
            FormTab::Ssh if server => FormTab::Ssh,
            FormTab::Tls if !toggles.is_empty() => FormTab::Tls,
            FormTab::Advanced if has_adv => FormTab::Advanced,
            _ => FormTab::General,
        };

        // Fields: 96px right-aligned labels, 28px inputs.
        let frow = |name: &str, field: El<'a>| -> El<'a> {
            row![container(text(name.to_string()).size(12).style(th::t_dim)).width(96).align_x(iced::alignment::Horizontal::Right), field].spacing(14).align_y(Center).into()
        };
        let text_input_for = |key: &'static str, kind: FieldKind, secure: bool| -> El<'a> {
            let val = f.values.get(key).cloned().unwrap_or_default();
            let inp = dinput("", &val).secure(secure).on_input(move |v| Msg::Connections(ConnectionsMsg::FormField(key.to_string(), v))).width(Fill);
            if kind == FieldKind::File { row![inp, dbtn("Browse", Some(Msg::Connections(ConnectionsMsg::Browse(key.to_string()))), th::subtle)].spacing(6).into() } else { inp.into() }
        };
        let label_of = |key: &str| specs.iter().find(|s| s.key == key).map(|s| s.label).unwrap_or_default();
        let mut col = Column::new().spacing(10);
        match cur {
            FormTab::General => {
                col = col.push(frow("Name", dinput("e.g. Production DB", &f.name).id(CONN_NAME).on_input(|s| Msg::Connections(ConnectionsMsg::FormName(s))).width(Fill).into()));
                col = col.push(frow("Folder", pick(folders, FolderOpt(f.folder.clone()), |v| Msg::Connections(ConnectionsMsg::FormFolder(v)))));
                col = col.push(th::hline());
                if let Some(p) = provider.filter(|p| p.id != "sqlite" && f.original.is_some()) {
                    let vars: Vec<&providers::Variant> = providers::visible(p, &cur_pick).collect();
                    let cur = vars.iter().position(|v| v.pick == cur_pick).unwrap_or(0);
                    let rec = vars.len() > 1 && vars[cur].pick == providers::default_pick(p.id);
                    let note = format!("{}{} \u{b7} {}", if rec { "Recommended \u{b7} " } else { "" }, vars[cur].note, if installed { "installed" } else { "not installed" });
                    let note = text(note).size(11.5).style(if installed { th::t_ok } else { th::t_faint }).wrapping(text::Wrapping::None);
                    let picks: Vec<&'static str> = vars.iter().map(|v| v.pick).collect();
                    let choice: El = if picks.len() > 1 {
                        let items: Vec<(usize, &'static str)> = vars.iter().enumerate().map(|(i, v)| (i, v.label)).collect();
                        segmented(&items, cur, move |i| Msg::Connections(ConnectionsMsg::SetVariant(picks[i].to_string())))
                    } else {
                        text(vars[0].label).size(12.5).into()
                    };
                    col = col.push(frow("Driver", row![choice, note].spacing(10).align_y(Center).into()));
                }
                if preset.is_some() {
                    let p = &self.drivers;
                    let hint: El = if p.system_java || p.java.is_some() {
                        text("Runs through Java (found on this computer).").size(11.5).style(th::t_faint).into()
                    } else if p.busy.is_some() {
                        text("Installing the Java runtime...").size(11.5).style(th::t_dim).into()
                    } else {
                        let m = self.java_needed().map_or(Msg::Drivers(DriversMsg::Show), |j| Msg::Drivers(DriversMsg::InstallJava(Box::new(j))));
                        row![text("Needs Java 11 or newer, and none was found.").size(11.5).style(th::t_dim), btn("Install Java", Some(m), th::subtle)].spacing(8).align_y(Center).into()
                    };
                    col = col.push(frow("", hint));
                }
                if server {
                    let port = f.values.get("port").cloned().unwrap_or_default();
                    let host = f.values.get("host").cloned().unwrap_or_default();
                    col = col.push(frow(
                        label_of("host"),
                        row![
                            dinput("", &host).on_input(|v| Msg::Connections(ConnectionsMsg::FormField("host".into(), v))).width(Fill),
                            container(dinput("", &port).font(th::mono()).on_input(|v| Msg::Connections(ConnectionsMsg::FormField("port".into(), v)))).width(80),
                        ]
                        .spacing(8)
                        .into(),
                    ));
                }
                for spec in specs.iter().filter(|s| !is_toggle(s) && !adv_text(s.key) && !(server && (s.key == "host" || s.key == "port"))) {
                    let secure = spec.kind == FieldKind::Password;
                    let field = text_input_for(spec.key, spec.kind, secure);
                    let field: El = if secure {
                        let hint = match (&f.pw_note, f.clear_pw) {
                            (Some(n), _) => n.clone(),
                            (None, true) => "Password will be removed on Save".to_string(),
                            // Only a saved connection has a password to keep.
                            _ if f.original.is_some() => "Stored in the system keychain; blank keeps it".to_string(),
                            _ => "Stored in the system keychain".to_string(),
                        };
                        let mut r = row![field, text(hint).size(11.5).style(th::t_faint)].spacing(10).align_y(Center);
                        if f.original.is_some() && !f.clear_pw {
                            r = r.push(dbtn("Clear password", Some(Msg::Connections(ConnectionsMsg::FormClearPw)), th::subtle));
                        }
                        r.into()
                    } else {
                        field
                    };
                    col = col.push(frow(spec.label, field));
                }
                if server {
                    let g = |k: &str| f.values.get(k).cloned().unwrap_or_default();
                    let scheme = match f.driver.as_str() {
                        "postgres" => "postgresql",
                        d => d,
                    };
                    let user = g("user");
                    // A JDBC connection connects to its real JDBC URL: the Advanced override, else the driver's template.
                    let url = if f.driver == "jdbc" {
                        let preset = jdbc_preset(&f.driver, &f.values).and_then(|p| self.jdbc_def(p).map(|d| (p, d)));
                        Some(g("url").trim().to_string()).filter(|u| !u.is_empty()).or_else(|| {
                            let (id, d) = preset?;
                            let base = plugins::jdbc::expand_url(&d.url_template, g("host").trim(), g("port").trim(), g("database").trim()).ok()?;
                            let tls = if g("tls") == "off" { plugins::jdbc::tls_off_suffix(id) } else { plugins::jdbc::tls_on_suffix(id) };
                            Some(base + tls.unwrap_or_default())
                        })
                    } else {
                        Some(format!("{scheme}://{}{}:{}/{}", if user.is_empty() { String::new() } else { format!("{user}@") }, g("host"), g("port"), g("database")))
                    };
                    if let Some(url) = url {
                        col = col.push(frow("URL", text(url).size(11.5).font(th::mono()).style(th::t_faint).wrapping(text::Wrapping::None).into()));
                    }
                }
            }
            FormTab::Ssh => {
                col = col.push(frow(
                    "Tunnel",
                    row![switch(f.ssh_on, Msg::Connections(ConnectionsMsg::FormSsh(!f.ssh_on))), text("Connect through an SSH tunnel").size(12.5)].spacing(10).align_y(Center).into(),
                ));
                if f.ssh_on {
                    col = col
                        .push(frow("SSH host", row![text_input_for("ssh_host", FieldKind::Text, false), container(text_input_for("ssh_port", FieldKind::Number, false)).width(80)].spacing(8).into()))
                        .push(frow("SSH user", text_input_for("ssh_user", FieldKind::Text, false)))
                        .push(frow("Key file", text_input_for("ssh_key", FieldKind::File, false)))
                        .push(frow("", text("Uses your system ssh with a key or agent login. Host and port on General are as seen from the SSH server. The tunnel ends at 127.0.0.1, so switch TLS off if the last hop is private.").size(11.5).style(th::t_faint).into()));
                } else {
                    col = col.push(frow("", text("Uses your system ssh with a key or agent login.").size(11.5).style(th::t_faint).into()));
                }
            }
            FormTab::Tls => {
                for s in &toggles {
                    let key = s.key.to_string();
                    let on = f.values.get(s.key).map_or(s.default == "on", |v| v == "on");
                    col = col.push(frow(
                        "Encryption",
                        row![switch(on, Msg::Connections(ConnectionsMsg::FormToggle(key, !on))), text(s.label).size(12.5)].spacing(10).align_y(Center).into(),
                    ));
                }
                // A separate certificate switch (Elasticsearch) is the one to turn off for a self-signed certificate.
                let hint = if toggles.iter().any(|s| s.key == "verify") {
                    "Turn off verification for a self-signed certificate (Elasticsearch 8 makes one on first start)."
                } else {
                    "Turn off only for local or private servers that have no TLS."
                };
                col = col.push(frow("", text(hint).size(11.5).style(th::t_faint).into()));
            }
            FormTab::Advanced => {
                for spec in specs.iter().filter(|s| adv_text(s.key)) {
                    col = col.push(frow(spec.label, text_input_for(spec.key, spec.kind, false)));
                }
            }
        }
        // Test result and the install prompt sit under the fields, indented to the field column.
        let indent = |e: El<'a>| -> El<'a> { container(e).padding(Padding { top: 4.0, right: 0.0, bottom: 0.0, left: 110.0 }).into() };
        if !installed {
            col = col.push(indent(self.install_prompt(f)));
        }
        if let Some(n) = &f.note {
            col = col.push(indent(match n {
                Ok(m) => notice(m.as_str(), true),
                Err(m) => notice(m.as_str(), false),
            }));
        }

        let foot = row![
            dbtn(if f.busy { "Testing..." } else { "Test connection" }, (!f.busy).then_some(Msg::Connections(ConnectionsMsg::FormTest)), th::subtle),
            Space::new().width(Fill),
            dbtn("Cancel", Some(Msg::Connections(ConnectionsMsg::FormCancel)), th::subtle),
            if f.original.is_some() { dbtn("Save", Some(Msg::Connections(ConnectionsMsg::FormSave)), th::primary) } else { dbtn("Save and connect", Some(Msg::Connections(ConnectionsMsg::FormSaveConnect)), th::primary) },
        ]
        .spacing(8)
        .align_y(Center);
        dialog(head, Some(tabs.into()), col, foot, 640.0, self.window.size.height, 52.0)
    }
}

//! View of the connection fields.

use crate::app::{App, Msg};
use crate::connections::{CONN_NAME, ConnectionsMsg, FolderOpt, Form, FormTab, Step, providers};
use crate::drivers::{DriversMsg, jdbc_preset};
use crate::icons::Ico;
use crate::theme as th;
use crate::theme::txt as text;
use crate::widgets::{El, btn, dbtn, dialog, dinput, monogram, notice, pick, segmented, small, switch};
use datrix_core::{Environment, FieldKind, FieldSpec, OPT_ENVIRONMENT, OPT_READ_ONLY};
use datrix_plugins as plugins;
use iced::widget::text::{self};
use iced::widget::{Column, Row, Space, button, container, row};
use iced::{Center, Fill, Padding};

/// What the fields of this connection are made of, worked out once per frame.
struct Spec<'a> {
    fields: Vec<FieldSpec>,
    /// The catalog JDBC driver, if that is what connects.
    preset: Option<&'a str>,
    pick: String,
    provider: Option<&'static providers::Provider>,
    installed: bool,
}

impl Spec<'_> {
    /// Height of the General page, which the other pages keep so that the dialog does not jump.
    fn height(&self, f: &Form) -> f32 {
        let fields = self.fields.iter().filter(|s| !is_toggle(s) && !self.advanced(s)).count();
        // Name, folder, environment and access; host and port share a row, but there is a URL below.
        let rows = 4 + fields + usize::from(self.preset.is_some()) + usize::from(f.original.is_some() && self.provider.is_some_and(|p| p.id != "sqlite"));
        rows as f32 * 39.0
    }

    fn has(&self, key: &str) -> bool {
        self.fields.iter().any(|s| s.key == key)
    }

    /// Reached over the network: host and port share a row, and an SSH tunnel is possible.
    fn server(&self) -> bool {
        self.has("host") && self.has("port")
    }

    /// Overrides of a catalog JDBC driver live under Advanced, not in the main list.
    fn advanced(&self, s: &FieldSpec) -> bool {
        self.preset.is_some() && matches!(s.key, "url" | "driver_class" | "jars" | "java")
    }

    fn toggles(&self) -> impl Iterator<Item = &FieldSpec> {
        self.fields.iter().filter(|s| is_toggle(s))
    }

    fn label(&self, key: &str) -> &'static str {
        self.fields.iter().find(|s| s.key == key).map(|s| s.label).unwrap_or_default()
    }
}

fn is_toggle(s: &FieldSpec) -> bool {
    s.kind == FieldKind::Toggle || s.key == "tls"
}

fn is_on(f: &Form, s: &FieldSpec) -> bool {
    f.values.get(s.key).map_or(s.default == "on", |v| v == "on")
}

/// One field: a 96px right-aligned label and a 28px input.
fn frow<'a>(name: &str, field: El<'a>) -> El<'a> {
    row![container(text(name.to_string()).size(12).style(th::t_dim)).width(96).align_x(iced::alignment::Horizontal::Right), field].spacing(14).align_y(Center).into()
}

/// Enter in a text box does what the main button does.
fn submit(f: &Form) -> Msg {
    Msg::Connections(if f.original.is_some() { ConnectionsMsg::FormSave } else { ConnectionsMsg::FormSaveConnect })
}

fn hint<'a>(s: &'static str) -> El<'a> {
    text(s).size(11.5).style(th::t_faint).into()
}

fn field_input<'a>(f: &Form, key: &'static str, kind: FieldKind) -> El<'a> {
    let val = f.values.get(key).cloned().unwrap_or_default();
    let inp = dinput("", &val).secure(kind == FieldKind::Password).on_input(move |v| Msg::Connections(ConnectionsMsg::FormField(key.to_string(), v))).on_submit(submit(f)).width(Fill);
    if kind == FieldKind::File { row![inp, dbtn("Browse", Some(Msg::Connections(ConnectionsMsg::Browse(key.to_string()))), th::subtle)].spacing(6).into() } else { inp.into() }
}

fn password_input<'a>(f: &Form, key: &'static str) -> El<'a> {
    let hint = match (&f.pw_note, f.clear_pw) {
        (Some(n), _) => n.clone(),
        (None, true) => "Password will be removed on Save".to_string(),
        // Only a saved connection has a password to keep.
        _ if f.original.is_some() => "Stored in the system keychain; blank keeps it".to_string(),
        _ => "Stored in the system keychain".to_string(),
    };
    let mut r = row![field_input(f, key, FieldKind::Password), text(hint).size(11.5).style(th::t_faint)].spacing(10).align_y(Center);
    if f.original.is_some() && !f.clear_pw {
        r = r.push(dbtn("Clear password", Some(Msg::Connections(ConnectionsMsg::FormClearPw)), th::subtle));
    }
    r.into()
}

fn tab_button<'a>(f: &Form, t: FormTab, name: &'static str, badge: bool) -> El<'a> {
    let on = f.ui.tab == t;
    let mut r = row![text(name).size(12.5)].spacing(6).align_y(Center);
    if badge {
        r = r.push(container(text("on").size(10).font(th::semibold())).padding([1, 5]).style(th::chip(th::ok)));
    }
    let inner = container(button(container(r).height(30).align_y(Center)).on_press(Msg::Connections(ConnectionsMsg::FormTab(t))).padding([0, 12]).style(th::utab(on))).style(th::dialog_surface);
    container(inner).padding(Padding { top: 0.0, right: 0.0, bottom: 2.0, left: 0.0 }).style(th::accent_band(on)).into()
}

impl App {
    pub(crate) fn form_view<'a>(&'a self, f: &'a Form) -> El<'a> {
        match f.step {
            Step::Pick => return self.pick_view(f),
            Step::Driver => return self.driver_view(f),
            Step::Fields => {}
        }
        let pick = providers::pick_of(&f.driver, &f.values);
        let spec = Spec {
            fields: self.fields_for(&f.driver, &f.values),
            preset: jdbc_preset(&f.driver, &f.values),
            provider: providers::provider_of(&pick),
            pick,
            installed: !self.driver_missing(&f.driver, &f.values),
        };
        let (server, has_tls, has_adv) = (spec.server(), spec.toggles().next().is_some(), spec.fields.iter().any(|s| spec.advanced(s)));

        let mut tabs = row![tab_button(f, FormTab::General, "General", false)].align_y(Center);
        if server {
            tabs = tabs.push(tab_button(f, FormTab::Ssh, "SSH tunnel", f.ssh_on));
        }
        if has_tls {
            tabs = tabs.push(tab_button(f, FormTab::Tls, "TLS", spec.toggles().any(|s| is_on(f, s))));
        }
        if has_adv {
            tabs = tabs.push(tab_button(f, FormTab::Advanced, "Advanced", false));
        }
        let mut col = match f.ui.tab {
            FormTab::Ssh if server => ssh_fields(f),
            FormTab::Tls if has_tls => tls_fields(f, &spec),
            FormTab::Advanced if has_adv => {
                let rows = spec.fields.iter().filter(|s| spec.advanced(s)).map(|s| frow(s.label, field_input(f, s.key, s.kind)));
                Column::with_children(rows).spacing(10)
            }
            _ => self.general_fields(f, &spec),
        };
        col = Column::new().spacing(10).push(row![col.width(Fill), Space::new().height(spec.height(f))]);
        // Test result and the install prompt sit under the fields, indented to the field column.
        let indent = |e: El<'a>| -> El<'a> { container(e).padding(Padding { top: 4.0, right: 0.0, bottom: 0.0, left: 110.0 }).into() };
        if !spec.installed {
            col = col.push(indent(self.install_prompt(f)));
        }
        if let Some(n) = &f.note {
            col = col.push(indent(match n {
                Ok(m) => notice(m.as_str(), true),
                Err(m) => notice(m.as_str(), false),
            }));
        }

        let save = |primary: bool| dbtn("Save", Some(Msg::Connections(ConnectionsMsg::FormSave)), if primary { th::primary } else { th::subtle });
        let mut foot = row![
            dbtn(if f.busy { "Testing..." } else { "Test connection" }, (!f.busy).then_some(Msg::Connections(ConnectionsMsg::FormTest)), th::subtle),
            Space::new().width(Fill),
            dbtn("Cancel", Some(Msg::Connections(ConnectionsMsg::FormCancel)), th::subtle),
        ]
        .spacing(8)
        .align_y(Center);
        foot = match f.original {
            Some(_) => foot.push(save(true)),
            // Plain Save is for a server that cannot be reached right now.
            None => foot.push(save(false)).push(dbtn("Save and connect", (!f.busy).then_some(Msg::Connections(ConnectionsMsg::FormSaveConnect)), th::primary)),
        };
        dialog(self.form_head(f, &spec), Some(tabs.into()), col, foot, 640.0, self.window.size.height, 52.0)
    }

    fn form_head<'a>(&'a self, f: &'a Form, spec: &Spec) -> Row<'a, Msg> {
        let mut head = row![].spacing(10).align_y(Center);
        if f.original.is_none() {
            head = head.push(small(Ico::Left, "Back", Msg::Connections(ConnectionsMsg::FormBack), false));
        }
        head
            .push(monogram(spec.provider.map_or(f.driver.as_str(), |p| p.id), false))
            .push(text(format!("{} connection", self.driver_name(f, spec))).size(13).font(th::semibold()))
            .push(text(if f.original.is_some() { "Editing" } else if providers::several(&spec.pick) { "Step 3 of 3" } else { "Step 2 of 2" }).size(11.5).style(th::t_faint))
            .push(Space::new().width(Fill))
            .push(small(Ico::Close, "Close \u{b7} Esc", Msg::Connections(ConnectionsMsg::FormCancel), false))
    }

    fn driver_name(&self, f: &Form, spec: &Spec) -> String {
        spec.provider
            .map(|p| p.name.to_string())
            .or_else(|| spec.preset.and_then(|p| self.jdbc_def(p)).map(|d| d.name.clone()))
            .or_else(|| datrix_core::KNOWN_DRIVERS.iter().find(|k| k.id == f.driver).map(|k| k.name.to_string()))
            .or_else(|| self.registry.get(&f.driver).map(|d| d.display_name().to_string()))
            .or_else(|| {
                let cat = self.drivers.catalog.as_ref()?.as_ref().ok()?;
                cat.plugins.iter().find(|e| e.id == f.driver).map(|e| e.name.clone())
            })
            .unwrap_or_else(|| f.driver.clone())
    }

    fn general_fields<'a>(&'a self, f: &'a Form, spec: &Spec) -> Column<'a, Msg> {
        let folders: Vec<FolderOpt> = std::iter::once(String::new()).chain(self.sidebar.layout.folders.iter().cloned()).map(FolderOpt).collect();
        let server = spec.server();
        let mut col = Column::new()
            .spacing(10)
            .push(frow("Name", dinput("e.g. Production DB", &f.name).id(CONN_NAME).on_input(|s| Msg::Connections(ConnectionsMsg::FormName(s))).on_submit(submit(f)).width(Fill).into()))
            .push(frow("Folder", pick(folders, FolderOpt(f.folder.clone()), |v| Msg::Connections(ConnectionsMsg::FormFolder(v)))))
            .push(frow("Environment", environment_choice(f)))
            .push(frow("Access", read_only_switch(f)))
            .push(th::hline());
        if let Some(p) = spec.provider.filter(|p| p.id != "sqlite" && f.original.is_some()) {
            col = col.push(frow("Driver", variant_choice(p, spec)));
        }
        if spec.preset.is_some() {
            col = col.push(frow("", self.java_hint()));
        }
        if server {
            let port = f.values.get("port").cloned().unwrap_or_default();
            let host = f.values.get("host").cloned().unwrap_or_default();
            col = col.push(frow(
                spec.label("host"),
                row![
                    dinput("", &host).on_input(|v| Msg::Connections(ConnectionsMsg::FormField("host".into(), v))).on_submit(submit(f)).width(Fill),
                    container(dinput("", &port).font(th::mono()).on_input(|v| Msg::Connections(ConnectionsMsg::FormField("port".into(), v))).on_submit(submit(f))).width(80),
                ]
                .spacing(8)
                .into(),
            ));
        }
        for s in spec.fields.iter().filter(|s| !is_toggle(s) && !spec.advanced(s) && !(server && (s.key == "host" || s.key == "port"))) {
            col = col.push(frow(s.label, if s.kind == FieldKind::Password { password_input(f, s.key) } else { field_input(f, s.key, s.kind) }));
        }
        if server && let Some(url) = self.url_preview(f) {
            col = col.push(frow("URL", text(url).size(11.5).font(th::mono()).style(th::t_faint).wrapping(text::Wrapping::None).into()));
        }
        col
    }

    /// Whether Java was found for a JDBC driver, with a button to install it.
    fn java_hint<'a>(&self) -> El<'a> {
        let p = &self.drivers;
        if p.system_java || p.java.is_some() {
            text("Runs through Java (found on this computer).").size(11.5).style(th::t_faint).into()
        } else if p.busy.is_some() {
            text("Installing the Java runtime...").size(11.5).style(th::t_dim).into()
        } else {
            let m = self.java_needed().map_or(Msg::Drivers(DriversMsg::Show), |j| Msg::Drivers(DriversMsg::InstallJava(Box::new(j))));
            row![text("Needs Java 11 or newer, and none was found.").size(11.5).style(th::t_dim), btn("Install Java", Some(m), th::subtle)].spacing(8).align_y(Center).into()
        }
    }

    /// The address the connection will use.
    fn url_preview(&self, f: &Form) -> Option<String> {
        let g = |k: &str| f.values.get(k).cloned().unwrap_or_default();
        let scheme = match f.driver.as_str() {
            "postgres" => "postgresql",
            d => d,
        };
        let user = g("user");
        // A JDBC connection connects to its real JDBC URL: the Advanced override, else the driver's template.
        if f.driver == "jdbc" {
            let preset = jdbc_preset(&f.driver, &f.values).and_then(|p| self.jdbc_def(p).map(|d| (p, d)));
            Some(g("url").trim().to_string()).filter(|u| !u.is_empty()).or_else(|| {
                let (id, d) = preset?;
                let base = plugins::jdbc::expand_url(&d.url_template, g("host").trim(), g("port").trim(), g("database").trim()).ok()?;
                let tls = if g("tls") == "off" { plugins::jdbc::tls_off_suffix(id) } else { plugins::jdbc::tls_on_suffix(id) };
                Some(base + tls.unwrap_or_default())
            })
        } else {
            Some(format!("{scheme}://{}{}:{}/{}", if user.is_empty() { String::new() } else { format!("{user}@") }, g("host"), g("port"), g("database")))
        }
    }
}

/// Native, JDBC or ODBC for a saved connection, and whether that driver is installed.
fn variant_choice<'a>(p: &'static providers::Provider, spec: &Spec) -> El<'a> {
    let vars: Vec<&providers::Variant> = providers::visible(p, &spec.pick).collect();
    let cur = vars.iter().position(|v| v.pick == spec.pick).unwrap_or(0);
    let rec = vars.len() > 1 && vars[cur].pick == providers::default_pick(p.id);
    let note = format!("{}{} \u{b7} {}", if rec { "Recommended \u{b7} " } else { "" }, vars[cur].note, if spec.installed { "installed" } else { "not installed" });
    let note = text(note).size(11.5).style(if spec.installed { th::t_ok } else { th::t_faint }).wrapping(text::Wrapping::None);
    let picks: Vec<&'static str> = vars.iter().map(|v| v.pick).collect();
    let choice: El = if picks.len() > 1 {
        let items: Vec<(usize, &'static str)> = vars.iter().enumerate().map(|(i, v)| (i, v.label)).collect();
        segmented(&items, cur, move |i| Msg::Connections(ConnectionsMsg::SetVariant(picks[i].to_string())))
    } else {
        text(vars[0].label).size(12.5).into()
    };
    row![choice, note].spacing(10).align_y(Center).into()
}

fn environment_choice<'a>(f: &Form) -> El<'a> {
    let names = Environment::ALL.map(|e| (e, match e {
        Environment::None => "None",
        Environment::Dev => "Dev",
        Environment::Test => "Test",
        Environment::Prod => "Prod",
    }));
    let cur = f.values.get(OPT_ENVIRONMENT).map_or(Environment::None, |v| Environment::from_key(v));
    let choice = segmented(&names, cur, |e| Msg::Connections(ConnectionsMsg::FormField(OPT_ENVIRONMENT.into(), e.key().into())));
    row![choice, hint(if cur == Environment::Prod { "UPDATE, DELETE, DROP and TRUNCATE ask first" } else { "" })].spacing(10).align_y(Center).into()
}

fn read_only_switch<'a>(f: &Form) -> El<'a> {
    let on = f.values.get(OPT_READ_ONLY).is_some_and(|v| v == "on");
    row![switch(on, Msg::Connections(ConnectionsMsg::FormToggle(OPT_READ_ONLY.into(), !on))), text("Read-only").size(12.5), hint("Datrix refuses everything that is not a known read")].spacing(10).align_y(Center).into()
}

fn ssh_fields<'a>(f: &Form) -> Column<'a, Msg> {
    let mut col = Column::new().spacing(10);
    col = col.push(frow(
        "Tunnel",
        row![switch(f.ssh_on, Msg::Connections(ConnectionsMsg::FormSsh(!f.ssh_on))), text("Connect through an SSH tunnel").size(12.5)].spacing(10).align_y(Center).into(),
    ));
    if f.ssh_on {
        col = col
            .push(frow("SSH host", row![field_input(f, "ssh_host", FieldKind::Text), container(field_input(f, "ssh_port", FieldKind::Number)).width(80)].spacing(8).into()))
            .push(frow("SSH user", field_input(f, "ssh_user", FieldKind::Text)))
            .push(frow("Key file", field_input(f, "ssh_key", FieldKind::File)))
            .push(frow("", hint("Uses your system ssh with a key or agent login. Host and port on General are as seen from the SSH server. The tunnel ends at 127.0.0.1, so switch TLS off if the last hop is private.")));
    } else {
        col = col.push(frow("", hint("Uses your system ssh with a key or agent login.")));
    }
    col
}

fn tls_fields<'a>(f: &Form, spec: &Spec) -> Column<'a, Msg> {
    let mut col = Column::new().spacing(10);
    for s in spec.toggles() {
        let key = s.key.to_string();
        let on = is_on(f, s);
        col = col.push(frow(
            "Encryption",
            row![switch(on, Msg::Connections(ConnectionsMsg::FormToggle(key, !on))), text(s.label).size(12.5)].spacing(10).align_y(Center).into(),
        ));
    }
    // A separate certificate switch (Elasticsearch) is the one to turn off for a self-signed certificate.
    let note = if spec.has("verify") {
        "Turn off verification for a self-signed certificate (Elasticsearch 8 makes one on first start)."
    } else {
        "Turn off only for local or private servers that have no TLS."
    };
    col = col.push(frow("", hint(note)));
    col
}

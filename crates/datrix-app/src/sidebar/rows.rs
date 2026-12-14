//! View of one session's schema tree.

use crate::app::{App, Msg};
use crate::icons::{Ico, Tone, icon, spinner};
use crate::menu::{MenuMsg, Target};
use crate::objects::ObjectsMsg;
use crate::results::ResultsMsg;
use crate::sessions::Session;
use crate::sidebar::view::{tree_row, trow};
use crate::sidebar::{SidebarMsg, tree};
use crate::theme as th;
use crate::theme::txt as text;
use crate::widgets::{El, meta};
use iced::widget::text::{self};
use iced::widget::{Column, Space, container, mouse_area, row};
use iced::{Center, Fill};

/// Characters of a table's label in the tree (the schema is left off inside schema folders).
fn tab_label_len(name: &str, in_schema: bool) -> usize {
    if in_schema { name.split_once('.').map_or(name, |(_, n)| n).chars().count() } else { name.chars().count() }
}

/// "40K", "1.2M": bytes in the unit the sidebar can fit.
fn human_bytes(n: u64) -> String {
    const U: [&str; 5] = ["B", "K", "M", "G", "T"];
    let (mut v, mut i) = (n as f64, 0);
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 || v >= 10.0 { format!("{v:.0}{}", U[i]) } else { format!("{v:.1}{}", U[i]) }
}

/// A small bar (width relative to the biggest table) with the size beside it, like DBeaver's navigator.
pub(crate) fn size_bar<'a>(bytes: u64, biggest: u64, with_text: bool) -> El<'a> {
    // Narrow on purpose: the table name gets whatever the sidebar has left, so the bar must not eat it.
    let w = (24.0 * bytes as f32 / biggest as f32).clamp(2.0, 24.0);
    let bar = container(container(Space::new()).width(w).height(4).style(th::size_bar)).width(24).align_x(iced::Right);
    if !with_text {
        return bar.into();
    }
    row![bar, container(meta(human_bytes(bytes))).width(32).align_x(iced::Right)].spacing(3).align_y(Center).into()
}

impl App {
    /// Rows of one session's tree. `base` is the saved connection's name, `extra` indents a tree
    /// nested under a database row, and `body` leaves out the Databases list.
    pub(super) fn session_rows<'a>(&'a self, mut col: Column<'a, Msg>, s: &'a Session, base: &str, extra: u8, body: bool) -> Column<'a, Msg> {
        let live = self.sidebar.drag.as_ref().is_some_and(|d| d.live);
        let over = self.lit_row();
        let needle = self.sidebar.filter.trim().to_lowercase();
        let ind = |d: u8| 8.0 + f32::from(d + extra + 1) * 14.0;
        let click_menu = |m: Msg, key: String, b: El<'a>, active: bool, menu: Target| -> El<'a> {
            let hot = over == Some(key.as_str()) && !live;
            mouse_area(tree_row(b, active, hot, false))
                .on_press(m)
                .on_right_press(Msg::Menu(MenuMsg::Open(menu)))
                .on_enter(Msg::Sidebar(SidebarMsg::Hover(key.clone())))
                .on_exit(Msg::Sidebar(SidebarMsg::HoverOff(key)))
                .interaction(iced::mouse::Interaction::Pointer)
                .into()
        };
        // Table sizes the driver reported (kind "tablesize"), drawn as a bar relative to the biggest table.
        let sizes: std::collections::HashMap<&str, u64> =
            s.objects.iter().filter(|o| o.kind == "tablesize").filter_map(|o| Some((o.name.as_str(), o.detail.parse::<u64>().ok()?))).collect();
        let biggest = sizes.values().copied().max().unwrap_or(0).max(1);
        for r in tree::rows(&s.tables, &s.objects, &s.nodes, !body, self.sidebar.show_system) {
            // A key row is an object row shown under its own label (its name inside its `:` folder).
            let (r, key_label) = match r {
                tree::Row::Key { idx, depth, label } => (tree::Row::Item { idx, depth }, Some(label)),
                r => (r, None),
            };
            let (t, d) = match r {
                tree::Row::Key { .. } => continue, // turned into an Item above
                tree::Row::Table { idx, depth } => (&s.tables[idx], depth),
                tree::Row::Group { key, kind, label, count, depth, open } => {
                    let ico = match kind {
                        tree::Kind::Schema => Ico::Layers,
                        tree::Kind::Database => Ico::Database,
                        tree::Kind::Table => Ico::Table,
                        tree::Kind::View | tree::Kind::Matview => Ico::Eye,
                        tree::Kind::Sequence | tree::Kind::DataType => Ico::Hash,
                        tree::Kind::Synonym => Ico::Layers,
                        tree::Kind::ForeignTable | tree::Kind::ExternalTable | tree::Kind::Dictionary => Ico::Table,
                        tree::Kind::Aggregate | tree::Kind::Package => Ico::Func,
                        tree::Kind::DbTrigger => Ico::Zap,
                        tree::Kind::Login => Ico::Users,
                        tree::Kind::Security => Ico::Shield,
                        tree::Kind::Function => Ico::Func,
                        tree::Kind::Procedure | tree::Kind::Event => Ico::Script,
                        tree::Kind::Index => Ico::Index,
                        tree::Kind::Trigger => Ico::Zap,
                        tree::Kind::Role | tree::Kind::User => Ico::Users,
                        tree::Kind::Extension => Ico::Plug,
                        tree::Kind::EventTrigger => Ico::Zap,
                        tree::Kind::Publication => Ico::Upload,
                        tree::Kind::Subscription => Ico::Download,
                        tree::Kind::Storage => Ico::Drive,
                        tree::Kind::Job => Ico::Clock,
                        tree::Kind::Key => Ico::Key,
                        tree::Kind::DocIndex => Ico::Layers,
                        tree::Kind::Admin => Ico::Shield,
                        tree::Kind::SysInfo => Ico::Info,
                        tree::Kind::Sys => Ico::Folder,
                    };
                    let is_schema = kind == tree::Kind::Schema && count == 0; // a schema node, not the "Schemas" heading
                    let b = trow(
                        ind(depth),
                        Some(open),
                        icon(ico, 14.0, Tone::Dim).into(),
                        text(label.clone()).size(12.5).font(if is_schema { th::medium() } else { th::ui() }).style(if is_schema { th::t_ink } else { th::t_dim }).wrapping(text::Wrapping::None).into(),
                        (count > 0).then(|| meta(count.to_string())),
                    );
                    let menu = match tree::key_prefix(&key) {
                        Some(p) => Target::KeyGroup(s.name.clone(), p.to_string(), count),
                        None if is_schema => Target::Schema(s.name.clone(), label),
                        None => Target::Group(s.name.clone(), kind, tree::group_schema(&key).to_string()),
                    };
                    col = col.push(click_menu(Msg::Sidebar(SidebarMsg::ToggleNode(s.name.clone(), key.clone())), format!("g:{}/{key}", s.name), b, false, menu));
                    continue;
                }
                tree::Row::Item { idx, depth } if s.objects[idx].kind == "database" => {
                    let o = &s.objects[idx];
                    let cur = o.detail.contains("current");
                    let derived = format!("{base} / {}", o.name);
                    let nested = if cur { Some(s) } else { self.session(&derived) };
                    let unfolded = if cur { s.nodes.contains(&format!("d:{}", o.name)) } else { nested.is_some() && !self.sidebar.shut_conns.contains(&derived) };
                    let key = format!("o:{}/{idx}", s.name);
                    let b = trow(
                        ind(depth),
                        Some(unfolded),
                        icon(Ico::Database, 14.0, if nested.is_some() { Tone::Ink } else { Tone::Dim }).into(),
                        text(o.name.clone()).size(12.5).font(if cur { th::medium() } else { th::ui() }).wrapping(text::Wrapping::None).into(),
                        Some(if self.connecting.contains(&derived) { spinner(12.0, self.spin).into() } else { meta(o.detail.clone()) }),
                    );
                    col = col.push(click_menu(Msg::Objects(ObjectsMsg::OpenObject(s.name.clone(), idx)), key, b, false, Target::Object(s.name.clone(), o.clone())));
                    if unfolded && let Some(n) = nested {
                        // Schemas, sequences, roles... of that database, under its row.
                        col = self.session_rows(col, n, base, extra + 2, true);
                    }
                    continue;
                }
                tree::Row::Item { idx, depth } => {
                    let o = &s.objects[idx];
                    let key = format!("o:{}/{idx}", s.name);
                    let ico = match o.kind.as_str() {
                        "database" => Ico::Database,
                        "matview" => Ico::Eye,
                        "sequence" | "datatype" => Ico::Hash,
                        "function" => Ico::Func,
                        "procedure" | "event" => Ico::Script,
                        "index" => Ico::Index,
                        "trigger" => Ico::Zap,
                        "role" | "user" | "login" => Ico::Users,
                        "foreigntable" | "externaltable" | "dictionary" => Ico::Table,
                        "aggregate" | "package" => Ico::Func,
                        "dbtrigger" => Ico::Zap,
                        "extension" => Ico::Plug,
                        "eventtrigger" => Ico::Zap,
                        "publication" => Ico::Upload,
                        "subscription" => Ico::Download,
                        "tablespace" => Ico::Drive,
                        "job" => Ico::Clock,
                        "key" => Ico::Key,
                        "docindex" => Ico::Layers,
                        "keypage" => Ico::More,
                        "sys" => Ico::Hash,
                        "tool" => match o.name.as_str() {
                            n if n.contains("Lock") => Ico::Lock,
                            n if n.contains("Session") || n.contains("Process") => Ico::Activity,
                            _ => Ico::Sliders,
                        },
                        _ => Ico::Layers,
                    };
                    let name = key_label.unwrap_or_else(|| o.name.clone());
                    // The name comes first, as for tables: the detail drops its leading parts ("string · 42m" ->
                    // "42m"), then goes, when it would not fit beside the name.
                    let avail = self.sidebar.width - ind(depth) - 80.0;
                    let fits = |d: &str| (name.chars().count() as f32 * 6.8) + (d.chars().count() as f32 * 6.0) <= avail;
                    let tail = o.detail.rsplit(" \u{b7} ").next().unwrap_or_default();
                    let detail = if fits(&o.detail) { o.detail.clone() } else if fits(tail) { tail.to_string() } else { String::new() };
                    let b = trow(
                        ind(depth),
                        None,
                        icon(ico, 14.0, Tone::Dim).into(),
                        text(name).size(12.5).wrapping(text::Wrapping::None).into(),
                        (!detail.is_empty()).then(|| meta(detail)),
                    );
                    let active = self.sidebar.picked.as_deref() == Some(key.as_str());
                    let menu = if o.kind == "key" { Target::Key(s.name.clone(), o.name.clone()) } else { Target::Object(s.name.clone(), o.clone()) };
                    col = col.push(click_menu(Msg::Objects(ObjectsMsg::OpenObject(s.name.clone(), idx)), key, b, active, menu));
                    continue;
                }
            };
            if !needle.is_empty() && !t.name.to_lowercase().contains(&needle) {
                continue;
            }
            let open = s.open.contains(&t.name);
            let key = format!("t:{}/{}", s.name, t.name);
            let hot = over == Some(key.as_str()) && !live;
            let b = trow(
                ind(d),
                Some(open),
                icon(if t.is_view { Ico::Eye } else { Ico::Table }, 14.0, Tone::Dim).into(),
                // Inside a schema folder the schema is already the parent: show just the table, like DBeaver.
                text(if tree::has_tree(&s.objects) { t.name.split_once('.').map_or(t.name.clone(), |(_, n)| n.to_string()) } else { t.name.clone() }).size(12.5).wrapping(text::Wrapping::None).into(),
                sizes.get(t.name.as_str()).and_then(|&n| {
                    // The name comes first: the bar (and then its number) only appear when they fit beside it.
                    let label_px = tab_label_len(&t.name, tree::has_tree(&s.objects)) as f32 * 6.8;
                    let avail = self.sidebar.width - ind(d) - 80.0;
                    if label_px + 65.0 <= avail {
                        Some(size_bar(n, biggest, true))
                    } else if label_px + 30.0 <= avail {
                        Some(size_bar(n, biggest, false))
                    } else {
                        None
                    }
                }),
            );
            col = col.push(
                mouse_area(tree_row(b, self.sidebar.picked.as_deref() == Some(key.as_str()), hot, false))
                    .on_press(Msg::Sidebar(SidebarMsg::ClickTable(s.name.clone(), t.name.clone())))
                    // The two presses toggle the column list twice (no net change); the double click opens the data.
                    .on_double_click(Msg::Results(ResultsMsg::OpenTable(s.name.clone(), t.name.clone())))
                    .on_right_press(Msg::Menu(MenuMsg::Open(Target::Table(s.name.clone(), t.name.clone()))))
                    .on_enter(Msg::Sidebar(SidebarMsg::Hover(key.clone())))
                    .on_exit(Msg::Sidebar(SidebarMsg::HoverOff(key)))
                    .interaction(iced::mouse::Interaction::Pointer),
            );
            if open {
                for ci in s.cols.get(&t.name).into_iter().flatten() {
                    let lead: El = if ci.primary_key { icon(Ico::Key, 12.0, Tone::Warn).into() } else { Space::new().width(12).into() };
                    let key = format!("k:{}/{}/{}", s.name, t.name, ci.name);
                    let hot = over == Some(key.as_str()) && !live;
                    let b = row![
                        Space::new().width(ind(d) + 16.0),
                        lead,
                        text(ci.name.clone()).size(12).style(if ci.primary_key { th::t_ink } else { th::t_dim }).wrapping(text::Wrapping::None),
                        Space::new().width(Fill),
                        text(ci.data_type.clone()).size(10.5).font(th::mono()).style(th::t_faint).wrapping(text::Wrapping::None),
                        Space::new().width(4),
                    ]
                    .spacing(6)
                    .align_y(Center);
                    col = col.push(
                        mouse_area(tree_row(b.into(), false, hot, false))
                            .on_right_press(Msg::Menu(MenuMsg::Open(Target::TreeColumn(s.name.clone(), t.name.clone(), ci.name.clone()))))
                            .on_enter(Msg::Sidebar(SidebarMsg::Hover(key.clone())))
                            .on_exit(Msg::Sidebar(SidebarMsg::HoverOff(key))),
                    );
                }
            }
        }

        col
    }
}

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
use crate::widgets::{El, meta, name_tip};
use datrix_application::queries::key_commands;
use datrix_core::{ColumnInfo, DbObject, TableInfo};
use iced::mouse::Interaction;
use iced::widget::text::{self};
use iced::widget::{Column, MouseArea, Space, container, mouse_area, row};
use iced::{Center, Fill};
use std::collections::HashMap;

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
fn size_bar<'a>(bytes: u64, biggest: u64, with_text: bool) -> El<'a> {
    // Narrow on purpose: the table name gets whatever the sidebar has left, so the bar must not eat it.
    let w = (24.0 * bytes as f32 / biggest as f32).clamp(2.0, 24.0);
    let bar = container(container(Space::new()).width(w).height(4).style(th::size_bar)).width(24).align_x(iced::Right);
    if !with_text {
        return bar.into();
    }
    row![bar, container(meta(human_bytes(bytes))).width(32).align_x(iced::Right)].spacing(3).align_y(Center).into()
}

fn kind_icon(kind: tree::Kind) -> Ico {
    match kind {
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
        tree::Kind::DocIndex | tree::Kind::Collection => Ico::Layers,
        tree::Kind::Admin => Ico::Shield,
        tree::Kind::SysInfo => Ico::Info,
        tree::Kind::Sys => Ico::Folder,
    }
}

fn object_icon(o: &DbObject) -> Ico {
    match o.kind.as_str() {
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
        "docindex" | "collection" => Ico::Layers,
        "keypage" => Ico::More,
        "sys" => Ico::Hash,
        "tool" => match o.name.as_str() {
            n if n.contains("Lock") => Ico::Lock,
            n if n.contains("Session") || n.contains("Process") => Ico::Activity,
            _ => Ico::Sliders,
        },
        _ => Ico::Layers,
    }
}

/// Table sizes the driver reported (kind "tablesize"), drawn as a bar relative to the biggest table.
struct Sizes<'a> {
    of: HashMap<&'a str, u64>,
    biggest: u64,
}

impl<'a> Sizes<'a> {
    fn new(objects: &'a [DbObject]) -> Self {
        let of: HashMap<&str, u64> = objects.iter().filter(|o| o.kind == "tablesize").filter_map(|o| Some((o.name.as_str(), o.detail.parse::<u64>().ok()?))).collect();
        let biggest = of.values().copied().max().unwrap_or(0).max(1);
        Self { of, biggest }
    }

    /// The bar of a table whose label is `chars` long, in a row with `avail` px for both. The name comes first:
    /// the bar (and then its number) only appear when they fit beside it.
    fn bar(&self, table: &str, chars: usize, avail: f32) -> Option<El<'a>> {
        let n = *self.of.get(table)?;
        let label_px = chars as f32 * 6.8;
        if label_px + 65.0 <= avail {
            Some(size_bar(n, self.biggest, true))
        } else if label_px + 30.0 <= avail {
            Some(size_bar(n, self.biggest, false))
        } else {
            None
        }
    }
}

/// Left padding of a row `depth` levels below its connection.
fn indent(depth: u8) -> f32 {
    8.0 + f32::from(depth + 1) * 14.0
}

impl App {
    /// Something in this session's tree matches the sidebar filter.
    pub(super) fn filter_hits(&self, s: &Session, needle: &str) -> bool {
        !needle.is_empty() && tree::hits(&s.tables, &s.objects, self.sidebar.show_system, needle) > 0
    }

    /// Rows of one session's tree. `base` is the saved connection's name, `extra` indents a tree
    /// nested under a database row, and `body` leaves out the Databases list.
    pub(super) fn session_rows<'a>(&'a self, mut col: Column<'a, Msg>, s: &'a Session, base: &str, extra: u8, body: bool) -> Column<'a, Msg> {
        // A connection found by its own name shows its tree as it is.
        let needle = self.sidebar.filter.trim().to_lowercase();
        let needle = if self.filter_hits(s, &needle) { needle.as_str() } else { "" };
        let sizes = Sizes::new(&s.objects);
        for r in tree::rows(&s.tables, &s.objects, &s.nodes, !body, self.sidebar.show_system, needle, self.caps(&s.name).tables) {
            col = match r {
                tree::Row::Group { key, kind, label, count, depth, open } => col.push(self.group_row(s, key, kind, label, count, open, indent(depth + extra))),
                tree::Row::Item { idx, depth } if s.objects[idx].kind == "database" => self.database_rows(col, s, idx, base, depth, extra),
                tree::Row::Item { idx, depth } => col.push(self.object_row(s, idx, None, indent(depth + extra))),
                // An object row shown under its own label (its name inside its `:` folder).
                tree::Row::Key { idx, depth, label } => col.push(self.object_row(s, idx, Some(label), indent(depth + extra))),
                tree::Row::Table { idx, depth } => self.table_rows(col, s, &s.tables[idx], &sizes, indent(depth + extra)),
            };
        }
        col
    }

    /// A tree row wired for hover and right-click.
    fn tree_item<'a>(&self, key: String, body: El<'a>, active: bool, menu: Target) -> MouseArea<'a, Msg> {
        let live = self.sidebar.drag.as_ref().is_some_and(|d| d.live);
        let hot = self.lit_row() == Some(key.as_str()) && !live;
        mouse_area(tree_row(body, active, hot, false))
            .on_right_press(Msg::Menu(MenuMsg::Open(menu)))
            .on_enter(Msg::Sidebar(SidebarMsg::Hover(key.clone())))
            .on_exit(Msg::Sidebar(SidebarMsg::HoverOff(key)))
    }

    /// A heading (Tables, Views, Roles...), a schema or a key folder.
    #[allow(clippy::too_many_arguments)] // the fields of one `tree::Row::Group`
    fn group_row<'a>(&self, s: &Session, key: String, kind: tree::Kind, label: String, count: usize, open: bool, ind: f32) -> El<'a> {
        let is_schema = kind == tree::Kind::Schema && count == 0; // a schema node, not the "Schemas" heading
        let b = trow(
            ind,
            Some(open),
            icon(if key.starts_with("kp:") { Ico::Folder } else { kind_icon(kind) }, 14.0, Tone::Dim).into(),
            text(label.clone()).size(12.5).font(if is_schema { th::medium() } else { th::ui() }).style(if is_schema { th::t_ink } else { th::t_dim }).wrapping(text::Wrapping::None).into(),
            (count > 0).then(|| meta(count.to_string())),
        );
        let menu = match tree::key_prefix(&key) {
            Some(p) => Target::KeyGroup(s.name.clone(), p.to_string(), count),
            None if is_schema => Target::Schema(s.name.clone(), label),
            None => Target::Group(s.name.clone(), kind, tree::group_schema(&key).to_string()),
        };
        let toggle = Msg::Sidebar(SidebarMsg::ToggleNode(s.name.clone(), key.clone()));
        self.tree_item(format!("g:{}/{key}", s.name), b, false, menu).on_press(toggle).interaction(Interaction::Pointer).into()
    }

    /// A database of the server and, unfolded, what is in it.
    fn database_rows<'a>(&'a self, mut col: Column<'a, Msg>, s: &'a Session, idx: usize, base: &str, depth: u8, extra: u8) -> Column<'a, Msg> {
        let o = &s.objects[idx];
        let cur = o.detail.contains("current");
        let derived = format!("{base} / {}", o.name);
        let nested = if cur { Some(s) } else { self.session(&derived) };
        let needle = self.sidebar.filter.trim().to_lowercase();
        let hit = nested.is_some_and(|n| self.filter_hits(n, &needle));
        if !needle.is_empty() && !hit && self.filter_hits(s, &needle) {
            return col; // the match is in another database
        }
        let unfolded = hit || if cur { s.nodes.contains(&format!("d:{}", o.name)) } else { nested.is_some() && !self.sidebar.shut_conns.contains(&derived) };
        let b = trow(
            indent(depth + extra),
            Some(unfolded),
            icon(Ico::Database, 14.0, if nested.is_some() { Tone::Ink } else { Tone::Dim }).into(),
            text(o.name.clone()).size(12.5).font(if cur { th::medium() } else { th::ui() }).wrapping(text::Wrapping::None).into(),
            Some(if self.connecting.contains(&derived) { spinner(12.0).into() } else { meta(o.detail.clone()) }),
        );
        let item = self.tree_item(format!("o:{}/{idx}", s.name), b, false, Target::Object(s.name.clone(), o.clone()));
        col = col.push(item.on_press(Msg::Objects(ObjectsMsg::OpenObject(s.name.clone(), idx))).interaction(Interaction::Pointer));
        match nested.filter(|_| unfolded) {
            // Schemas, sequences, roles... of that database, under its row.
            Some(n) => self.session_rows(col, n, base, extra + 2, true),
            None => col,
        }
    }

    /// [`name_tip`], but not over an open menu or dialog.
    pub(super) fn row_tip<'a>(&self, content: El<'a>, name: &str, room: f32) -> El<'a> {
        if self.dialog_open() { content } else { name_tip(content, name, room) }
    }

    /// Any other object. `label` replaces its name.
    fn object_row<'a>(&self, s: &Session, idx: usize, label: Option<String>, ind: f32) -> El<'a> {
        let o = &s.objects[idx];
        let key = format!("o:{}/{idx}", s.name);
        let name = label.unwrap_or_else(|| o.name.clone());
        let is_key = o.kind == "key";
        // A key's type and expiry always show; its name gets the room that is left, and shows whole on hover.
        let full = if is_key { o.name.clone() } else { name.clone() };
        let about = if is_key { format!("{} \u{b7} {}", key_commands::kind_of(&o.detail), key_commands::ttl_of(&o.detail)) } else { o.detail.clone() };
        // The name comes first, as for tables: the detail drops its leading parts ("string · 42m" ->
        // "42m"), then goes, when it would not fit beside the name.
        let avail = self.sidebar.width - ind - 80.0;
        let fits = |d: &str| (name.chars().count() as f32 * 6.8) + (d.chars().count() as f32 * 6.0) <= avail;
        let tail = about.rsplit(" \u{b7} ").next().unwrap_or_default();
        let detail = if fits(&about) { about.clone() } else if is_key || fits(tail) { tail.to_string() } else { String::new() };
        let room = if name == full { avail + 30.0 } else { 0.0 };
        let b = trow(
            ind,
            None,
            icon(object_icon(o), 14.0, Tone::Dim).into(),
            text(name).size(12.5).wrapping(text::Wrapping::None).into(),
            (!detail.is_empty()).then(|| meta(detail)),
        );
        let b = self.row_tip(b, &full, room);
        let active = self.sidebar.picked.as_deref() == Some(key.as_str());
        let menu = if o.kind == "key" { Target::Key(s.name.clone(), o.name.clone()) } else { Target::Object(s.name.clone(), o.clone()) };
        self.tree_item(key, b, active, menu).on_press(Msg::Objects(ObjectsMsg::OpenObject(s.name.clone(), idx))).interaction(Interaction::Pointer).into()
    }

    /// A table and, unfolded, its columns.
    fn table_rows<'a>(&self, mut col: Column<'a, Msg>, s: &'a Session, t: &TableInfo, sizes: &Sizes<'a>, ind: f32) -> Column<'a, Msg> {
        let open = s.open.contains(&t.name);
        // Inside a schema folder the schema is already the parent: show just the table, like DBeaver.
        let label = if tree::has_tree(&s.objects) { t.name.name.clone() } else { t.name.to_string() };
        let b = trow(
            ind,
            Some(open),
            icon(if t.is_view { Ico::Eye } else { Ico::Table }, 14.0, Tone::Dim).into(),
            text(label.clone()).size(12.5).wrapping(text::Wrapping::None).into(),
            sizes.bar(&t.name.to_string(), label.chars().count(), self.sidebar.width - ind - 80.0),
        );
        let b = self.row_tip(b, &label, self.sidebar.width - ind - 50.0);
        let key = format!("t:{}/{}", s.name, t.name);
        let active = self.sidebar.picked.as_deref() == Some(key.as_str());
        col = col.push(
            self.tree_item(key, b, active, Target::Table(s.name.clone(), t.name.clone()))
                .on_press(Msg::Sidebar(SidebarMsg::ClickTable(s.name.clone(), t.name.clone())))
                // The two presses toggle the column list twice (no net change); the double click opens the data.
                .on_double_click(Msg::Results(ResultsMsg::OpenTable(s.name.clone(), t.name.clone())))
                .interaction(Interaction::Pointer),
        );
        for c in s.cols.get(&t.name).into_iter().flatten().filter(|_| open) {
            col = col.push(self.column_row(s, t, c, ind));
        }
        col
    }

    fn column_row<'a>(&self, s: &Session, t: &TableInfo, ci: &ColumnInfo, ind: f32) -> El<'a> {
        let lead: El = if ci.primary_key { icon(Ico::Key, 12.0, Tone::Warn).into() } else { Space::new().width(12).into() };
        let b = row![
            Space::new().width(ind + 16.0),
            lead,
            text(ci.name.clone()).size(12).style(if ci.primary_key { th::t_ink } else { th::t_dim }).wrapping(text::Wrapping::None),
            Space::new().width(Fill),
            text(ci.data_type.clone()).size(10.5).font(th::mono()).style(th::t_faint).wrapping(text::Wrapping::None),
            Space::new().width(4),
        ]
        .spacing(6)
        .align_y(Center);
        let menu = Target::TreeColumn(s.name.clone(), t.name.clone(), ci.name.clone());
        self.tree_item(format!("k:{}/{}/{}", s.name, t.name, ci.name), b.into(), false, menu).into()
    }
}

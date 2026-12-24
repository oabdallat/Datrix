use super::{BackupMsg, Dialog, Job};
use crate::app::{App, Msg};
use crate::icons::{Ico, Tone, icon};
use crate::theme as th;
use crate::theme::txt as text;
use crate::widgets::{El, btn, dbtn, dialog, dinput, dlg_title, mb, notice};
use datrix_application::queries::backup_target::Holds;
use datrix_backup::Engine;
use iced::widget::{Column, Space, column, container, row};
use iced::{Center, Fill};

pub(super) fn size(bytes: u64) -> String {
    if bytes < 1 << 20 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else if bytes < 1 << 30 {
        mb(bytes)
    } else {
        format!("{:.1} GB", bytes as f64 / (1u64 << 30) as f64)
    }
}

fn line<'a>(label: &'a str, value: impl Into<El<'a>>) -> El<'a> {
    row![container(text(label).size(12).style(th::t_dim)).width(80), value.into()].spacing(8).align_y(Center).into()
}

fn warning<'a>(t: String) -> El<'a> {
    row![icon(Ico::Alert, 14.0, Tone::Warn), text(t).size(12.5).width(Fill)].spacing(8).into()
}

impl Job {
    /// `Backing up shop · 1.2 GB · 3:12 [Stop]`, for the status bar.
    pub(crate) fn view(&self) -> El<'_> {
        let s = self.since.elapsed().as_secs();
        let time = if s < 3600 { format!("{}:{:02}", s / 60, s % 60) } else { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) };
        let label = format!("{} \u{b7} {} \u{b7} {time}", self.what, size(self.ctl.bytes()));
        let stop: El = if self.ctl.stopped() {
            text("Stopping...").size(11.5).style(th::t_dim).into()
        } else {
            btn("Stop", Some(Msg::Backup(BackupMsg::Stop)), th::ghost).padding([0, 8]).into()
        };
        row![text(label).size(11.5).style(th::t_accent), stop].spacing(6).align_y(Center).into()
    }
}

impl App {
    pub(crate) fn restore_view<'a>(&'a self, d: &'a Dialog) -> El<'a> {
        let msg = Msg::Backup;
        let file = d.file.file_name().unwrap_or(d.file.as_os_str()).to_string_lossy();
        // One row whether or not `about` is there: a row more or less above the field below would take the focus from it.
        let mut of_file = Column::new().spacing(12).push(text(file).size(12.5).wrapping(iced::widget::text::Wrapping::WordOrGlyph));
        if let Some(Ok(f)) = &d.found {
            let name = f.info.engine.name(f.info.mariadb);
            let mut about = vec![f.info.major.map_or_else(|| name.to_string(), |m| format!("{name} {m}"))];
            about.extend(f.info.database.as_ref().map(|d| format!("database {d}")));
            about.extend(f.info.made.clone());
            of_file = of_file.push(text(about.join(", ")).size(12).style(th::t_dim));
        }
        let label = container(text("File").size(12).style(th::t_dim)).width(80);
        let mut body = Column::new().spacing(12).push(row![label, of_file].spacing(8));
        // The file of a SQLite connection is the connection's own.
        let name: El = if d.engine == Engine::Sqlite {
            text(d.db.as_str()).size(12.5).wrapping(iced::widget::text::Wrapping::WordOrGlyph).into()
        } else {
            dinput("name of the database", &d.db).on_input(move |t| msg(BackupMsg::Name(t))).on_submit(msg(BackupMsg::LookAgain)).into()
        };
        body = body.push(line("Database", name));
        for w in d.warnings() {
            body = body.push(warning(w));
        }
        match &d.found {
            None if d.looking => body = body.push(text("Looking at the file and the database...").size(12).style(th::t_dim)),
            None => {}
            Some(Err(e)) => body = body.push(notice(super::last_words(e), false)),
            Some(Ok(f)) => {
                match f.holds {
                    Holds::Missing => body = body.push(text("It does not exist yet and will be created.").size(12).style(th::t_dim)),
                    Holds::Empty => body = body.push(text("It exists and is empty.").size(12).style(th::t_dim)),
                    Holds::Objects(_) => {}
                }
                if d.asks() {
                    let typed = dinput("", &d.typed).on_input(move |t| msg(BackupMsg::Typed(t))).on_submit(msg(BackupMsg::Go));
                    body = body.push(column![text(format!("Type  {}  to confirm", d.word())).size(12).style(th::t_dim), typed].spacing(4));
                }
            }
        }
        let go = match &d.found {
            Some(Ok(f)) => {
                let replace = matches!(f.holds, Holds::Objects(_));
                dbtn(if replace { "Replace and restore" } else { "Restore" }, d.ready().map(|_| msg(BackupMsg::Go)), if replace || d.prod { th::danger } else { th::primary })
            }
            _ => dbtn("Check", (!d.looking && !d.db.is_empty()).then(|| msg(BackupMsg::LookAgain)), th::primary),
        };
        let foot = row![Space::new().width(Fill), dbtn("Cancel", Some(msg(BackupMsg::Cancel)), th::subtle), go].spacing(8).align_y(Center);
        dialog(dlg_title(format!("Restore into \"{}\"", d.conn), "", msg(BackupMsg::Cancel)), None, body, foot, 520.0, self.window.size.height, 52.0)
    }
}

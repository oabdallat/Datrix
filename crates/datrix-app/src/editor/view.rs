//! View of the SQL editor: line numbers, text and the splitter below it.

use crate::app::{App, Msg};
use crate::editor::{EditorMsg, hints};
use crate::tabs::model::Tab;
use crate::theme as th;
use crate::theme::txt as text;
use crate::widgets::El;
use iced::keyboard::key::Named;
use iced::widget::text_editor::{Binding, Motion};
use iced::widget::{Column, Space, column, container, mouse_area, row, text_editor};
use iced::{Fill, Padding, keyboard};

/// Editor line height in px (design: 20px for the 12px editor font).
pub(crate) const EDITOR_LH: f32 = 20.0;

/// The SQL editor, focused when a query tab opens.
pub(crate) const EDITOR_ID: &str = "datrix-sql-editor";

pub(crate) fn focused(kp: &text_editor::KeyPress) -> bool {
    matches!(kp.status, text_editor::Status::Focused { .. })
}

/// Keys the suggestion list takes from the editor while it is open (`listing`).
pub(crate) fn hint_key(k: Named, listing: bool) -> Option<Msg> {
    use hints::HintKey as H;
    let key = match k {
        Named::Tab => H::Tab, // an indent without a list
        Named::Escape => return Some(Msg::Noop), // the app's Escape closes the list or dialog; the editor keeps its focus
        _ if !listing => return None,
        Named::Enter => H::Enter,
        Named::ArrowUp => H::Up,
        Named::ArrowDown => H::Down,
        Named::PageUp => H::PageUp,
        Named::PageDown => H::PageDown,
        _ => return None,
    };
    Some(Msg::Editor(EditorMsg::HintKey(key)))
}

impl App {
    /// Line numbers, the text and the suggestion popup's anchor.
    pub(crate) fn editor_pane<'a>(&'a self, tab: &'a Tab) -> El<'a> {
        let lines = tab.editor.line_count().max(1);
        let cur = tab.editor.cursor().position.line;
        // Whole lines scrolled away are left out; the first one left may be cut.
        let first = (tab.top / EDITOR_LH) as usize;
        let cut = tab.top - first as f32 * EDITOR_LH;
        let visible = ((self.editor.height - 8.0 + cut) / EDITOR_LH).ceil().max(1.0) as usize;
        let mut nums = Column::new().padding(Padding { top: 8.0, right: 0.0, bottom: 0.0, left: 0.0 });
        let height = |n: usize| if n == first { EDITOR_LH - cut } else { EDITOR_LH };
        for n in first..first + visible {
            let real = n < lines;
            nums = nums.push(
                container(text(if real { (n + 1).to_string() } else { String::new() }).size(11.5).font(th::mono()).style(if n == cur { th::t_dim } else { th::t_faint }))
                    .width(48)
                    .height(height(n))
                    .clip(true)
                    .padding(Padding { top: 0.0, right: 16.0, bottom: 0.0, left: 0.0 })
                    .align_x(iced::alignment::Horizontal::Right)
                    .align_y(if n == first && cut > 0.0 { iced::alignment::Vertical::Bottom } else { iced::alignment::Vertical::Center }),
            );
        }
        // The current line, unless it is scrolled out of view.
        let hl: El = if (first..first + visible).contains(&cur) {
            let y = (cur as f32 * EDITOR_LH - tab.top).max(0.0);
            column![Space::new().height(8.0 + y), container(Space::new()).width(Fill).height(height(cur)).style(th::cur_line)].into()
        } else {
            Space::new().into()
        };
        let listing = self.hints_open();
        let selected = tab.editor.selection().is_some();
        let editor = text_editor(&tab.editor)
            .id(EDITOR_ID)
            .on_action(|v| Msg::Editor(EditorMsg::Edit(v)))
            .font(th::mono())
            .size(12)
            .line_height(iced::widget::text::LineHeight::Absolute(EDITOR_LH.into()))
            .padding(Padding { top: 8.0, right: 12.0, bottom: 8.0, left: 0.0 })
            .style(th::editor)
            .highlight("sql", if self.settings.dark { iced::highlighter::Theme::Base16Ocean } else { iced::highlighter::Theme::InspiredGitHub })
            .key_binding(move |kp| match kp.key.as_ref() {
                keyboard::Key::Named(Named::Enter) if kp.modifiers.command() => Some(Binding::Custom(Msg::Editor(EditorMsg::Run))),
                keyboard::Key::Character(c) if kp.modifiers.alt() && c == "x" => Some(Binding::Custom(Msg::Editor(EditorMsg::RunScript))),
                keyboard::Key::Named(Named::Space) | keyboard::Key::Character(" ") if focused(&kp) && kp.modifiers.control() => Some(Binding::Custom(Msg::Editor(EditorMsg::Suggest))),
                keyboard::Key::Named(k) if focused(&kp) && kp.modifiers.is_empty() && hint_key(k, listing).is_some() => hint_key(k, listing).map(Binding::Custom),
                // Ctrl (Option on a Mac) deletes the word beside the caret.
                keyboard::Key::Named(k @ (Named::Backspace | Named::Delete)) if focused(&kp) && kp.modifiers.jump() && !selected => {
                    let (to, delete) = if k == Named::Backspace { (Motion::WordLeft, Binding::Backspace) } else { (Motion::WordRight, Binding::Delete) };
                    Some(Binding::Sequence(vec![Binding::Select(to), delete]))
                }
                _ => match kp.key.to_latin(kp.physical_key) {
                    Some('z') if focused(&kp) && kp.modifiers.command() && !kp.modifiers.alt() => Some(Binding::Custom(Msg::Editor(if kp.modifiers.shift() { EditorMsg::Redo } else { EditorMsg::Undo }))),
                    Some('y') if focused(&kp) && kp.modifiers.command() && !kp.modifiers.alt() => Some(Binding::Custom(Msg::Editor(EditorMsg::Redo))),
                    _ => Binding::from_key_press(kp),
                },
            })
            .height(Fill);
        let stack = iced::widget::stack![row![nums, self.watch_caret(tab, editor)], hl];
        container(stack).height(self.editor.height).width(Fill).clip(true).style(th::canvas).into()
    }

    /// 4px splitter: drag it to resize the editor.
    pub(crate) fn editor_splitter(&self) -> El<'_> {
        mouse_area(container(column![container(Space::new()).width(Fill).height(1).style(th::divider), Space::new().height(2), container(Space::new()).width(Fill).height(1).style(th::divider)]).height(4).width(Fill).style(th::chrome))
            .on_press(Msg::Editor(EditorMsg::SplitStart))
            .interaction(iced::mouse::Interaction::ResizingVertically)
            .into()
    }
}

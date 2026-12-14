//! View of the SQL editor: line numbers, text and the splitter below it.

use crate::app::Msg;
use crate::editor::{EditorMsg, hints};
use iced::keyboard::key::Named;
use iced::widget::text_editor;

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
        _ if !listing => return None,
        Named::Enter => H::Enter,
        Named::ArrowUp => H::Up,
        Named::ArrowDown => H::Down,
        Named::PageUp => H::PageUp,
        Named::PageDown => H::PageDown,
        Named::Escape => return Some(Msg::Noop), // the app's Escape closes the list; the editor keeps its focus
        _ => return None,
    };
    Some(Msg::Editor(EditorMsg::HintKey(key)))
}

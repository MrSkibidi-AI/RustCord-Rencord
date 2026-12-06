//! ShiftActions: holding Shift on a message adds the menu's other actions to
//! the hover toolbar as one-tap icons (Copy Text, Pin, Mark Unread, Copy
//! Message Link, Speak, Copy Message ID). Delete is core and always on Shift.

use crate::{Plugin, PluginMeta};

pub const ID: &str = "ShiftActions";

pub struct ShiftActions;

impl Plugin for ShiftActions {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: ID,
            name: "ShiftActions",
            description: "Hold Shift on a message for copy, pin, mark unread, link, speak and copy-ID buttons.",
            authors: &["Deepseek V4.1 Flash"],
            vencord_equivalent: None,
            default_enabled: false,
        }
    }
}

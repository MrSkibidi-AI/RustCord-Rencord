//! QuickDelete: holding Shift on a message shows a trash button in the hover
//! toolbar that deletes it at once. Off by default: the menu's Delete is the
//! deliberate path, and a stray Shift-click should not remove anything.

use crate::{Plugin, PluginMeta};

pub const ID: &str = "QuickDelete";

pub struct QuickDelete;

impl Plugin for QuickDelete {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: ID,
            name: "QuickDelete",
            description: "Deletes from the right-click / three-dot menu without asking first.",
            authors: &["Deepseek V4.1 Flash"],
            vencord_equivalent: None,
            default_enabled: false,
        }
    }
}

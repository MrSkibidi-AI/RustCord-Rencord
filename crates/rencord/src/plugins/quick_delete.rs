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
            description: "Hold Shift on a message for a trash button that deletes it without confirming.",
            authors: &["RustCord"],
            vencord_equivalent: None,
            default_enabled: false,
        }
    }
}

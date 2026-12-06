//! DragScroll: click-and-drag scrolling (like a phone) in Rencord's lists.
//! Off by default: on a desktop, dragging in the chat selects text, and lists
//! scroll with the wheel. The client reads the plugin state itself, so there
//! are no hooks to implement.

use crate::{Plugin, PluginMeta};

pub const ID: &str = "DragScroll";

pub struct DragScroll;

impl Plugin for DragScroll {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: ID,
            name: "DragScroll",
            description: "Scroll lists by dragging them, like a phone. Off lets drags select text.",
            authors: &["Deepseek V4.1 Flash"],
            vencord_equivalent: None,
            default_enabled: false,
        }
    }
}

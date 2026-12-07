//! Remix: Discord's quick image editor, rebuilt as a Rencord plugin.
//! Gartic-Phone layout: colours on the left, tools on the right, size on the
//! bottom. Brush, eraser, highlighter, text, crop, emoji and stickers; undo,
//! redo and size-targeted export. No layers, filters, animation or AI.

use crate::{Plugin, PluginMeta};

pub const ID: &str = "Remix";

pub struct Remix;

impl Plugin for Remix {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: ID,
            name: "Remix",
            description: "Quickly edit an image (brush, eraser, highlighter, text, crop, emoji, stickers) before sending.",
            authors: &["Deepseek V4.1 Flash"],
            vencord_equivalent: None,
            default_enabled: false,
        }
    }
}

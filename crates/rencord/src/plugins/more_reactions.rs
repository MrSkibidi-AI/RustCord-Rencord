//! MoreReactions: choose how many quick reactions the hover toolbar shows,
//! from none to ten. Off keeps Discord's three.

use crate::{Plugin, PluginMeta, SettingDef, SettingKind};

pub const ID: &str = "MoreReactions";

pub struct MoreReactions;

impl Plugin for MoreReactions {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: ID,
            name: "MoreReactions",
            description: "Sets how many quick reactions appear when hovering a message (0–10).",
            authors: &["RustCord"],
            vencord_equivalent: None,
            default_enabled: false,
        }
    }

    fn settings(&self) -> Vec<SettingDef> {
        vec![SettingDef {
            key: "count",
            label: "Reactions on hover",
            description: "0 hides them, 3 is Discord's default, 10 is the most.",
            kind: SettingKind::Number { default: 3.0, min: 0.0, max: 10.0 },
        }]
    }
}

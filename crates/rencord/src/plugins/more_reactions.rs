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
            authors: &["Deepseek V4.1 Flash"],
            vencord_equivalent: None,
            default_enabled: false,
        }
    }

    fn settings(&self) -> Vec<SettingDef> {
        vec![SettingDef {
            key: "count",
            label: "Reactions on hover",
            description: "0 hides them, 3 is Discord's default, 10 is the most.",
            kind: SettingKind::Select {
                default: "3",
                options: &[("0", "0"), ("1", "1"), ("2", "2"), ("3", "3"), ("4", "4"), ("5", "5"), ("6", "6"), ("7", "7"), ("8", "8"), ("9", "9"), ("10", "10")],
            },
        }]
    }
}

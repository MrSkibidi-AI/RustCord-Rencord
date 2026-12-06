//! Port of Vencord's (and Equicord's) AnonymiseFileNames: renames uploads
//! before they're sent, keeping the extension, so the original file name isn't
//! shared. Equicord's extra spoiler prefix and Date method are included.
//!
//! Vencord's per-upload toggle and Equicord's FixFileExtensions integration
//! aren't ported: when the plugin is on, every upload is renamed.

use crate::{Cx, Plugin, PluginMeta, SettingDef, SettingKind};
use chrono::{DateTime, Datelike, Local, Timelike};
use discord::model::OutgoingMessage;
use rand::Rng;
use std::time::{SystemTime, UNIX_EPOCH};

pub struct AnonymiseFileNames;

/// Vencord's alphabet: no letters that are easy to mix up.
const CHARS: &[u8] = b"0123456789bdfhjkmnpqrstvwxz";

/// The file's extension, with `.tar.gz` treated as one.
fn extension(name: &str) -> &str {
    let lower = name.to_ascii_lowercase();
    if let Some(i) = lower.rfind(".tar.") {
        let tail = &lower[i + 5..];
        if !tail.is_empty() && tail.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return &name[i..];
        }
    }
    match name.rfind('.') {
        Some(i) => &name[i..],
        None => "",
    }
}

/// Equicord's date tokens, replaced in order like its plugin does.
fn date_name(format: &str, now: DateTime<Local>) -> String {
    let out = format
        .replace("YYYY", &now.year().to_string())
        .replace("MM", &format!("{:02}", now.month()))
        .replace("DD", &format!("{:02}", now.day()))
        .replace("HH", &format!("{:02}", now.hour()))
        .replace("mm", &format!("{:02}", now.minute()))
        .replace("ss", &format!("{:02}", now.second()))
        .replace("SSS", &format!("{:03}", now.timestamp_subsec_millis()));
    if out.is_empty() {
        now.timestamp_millis().to_string()
    } else {
        out
    }
}

fn rename(name: &str, method: &str, length: usize, consistent: &str, date_format: &str, now_ms: u128) -> String {
    let ext = extension(name);
    match method {
        "consistent" => format!("{consistent}{ext}"),
        "timestamp" => format!("{now_ms}{ext}"),
        "date" => format!("{}{ext}", date_name(date_format, Local::now())),
        _ => {
            let mut rng = rand::rng();
            let stem: String = (0..length.max(1))
                .map(|_| CHARS[rng.random_range(0..CHARS.len())] as char)
                .collect();
            format!("{stem}{ext}")
        }
    }
}

impl Plugin for AnonymiseFileNames {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "AnonymiseFileNames",
            name: "AnonymiseFileNames",
            description: "Renames files you upload so the original name isn't shared.",
            authors: &["Deepseek V4.1 Flash"],
            vencord_equivalent: Some("AnonymiseFileNames"),
            default_enabled: false,
        }
    }

    fn settings(&self) -> Vec<SettingDef> {
        vec![
            SettingDef::select(
                "method",
                "Anonymising method",
                "How the new file name is made.",
                "random",
                &[
                    ("random", "Random characters"),
                    ("consistent", "Consistent"),
                    ("timestamp", "Timestamp"),
                    ("date", "Date"),
                ],
            ),
            SettingDef {
                key: "randomisedLength",
                label: "Random characters length",
                description: "How many characters a random file name has, before the extension.",
                kind: SettingKind::Number { default: 7.0, min: 1.0, max: 32.0 },
            },
            SettingDef::text(
                "consistent",
                "Consistent filename",
                "The name every upload gets, before the extension, when the method is Consistent.",
                "image",
                false,
            ),
            SettingDef::text(
                "dateFormat",
                "Date format",
                "YYYY, MM, DD, HH, mm, ss and SSS are replaced, when the method is Date.",
                "YYYY-MM-DD_HH-mm-ss-SSS",
                false,
            ),
            SettingDef::bool(
                "spoilerMessages",
                "Spoiler messages",
                "Prefix the new name with SPOILER_ so the attachment arrives hidden.",
                false,
            ),
        ]
    }

    fn before_send(&mut self, cx: &Cx, msg: &mut OutgoingMessage) -> bool {
        if msg.uploads.is_empty() {
            return true;
        }
        let method = cx.settings.text("method");
        let length = cx.settings.number("randomisedLength").max(1.0) as usize;
        let consistent = cx.settings.text("consistent");
        let date_format = cx.settings.text("dateFormat");
        let spoiler = cx.settings.bool("spoilerMessages");
        let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis());
        for upload in &mut msg.uploads {
            let name = rename(&upload.filename, &method, length, &consistent, &date_format, now_ms);
            upload.filename = if spoiler { format!("SPOILER_{name}") } else { name };
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SettingValue;
    use chrono::TimeZone;
    use discord::model::{Id, Upload, UploadData};

    #[test]
    fn extensions_are_kept() {
        assert_eq!(extension("holiday.JPG"), ".JPG");
        assert_eq!(extension("backup.tar.gz"), ".tar.gz");
        assert_eq!(extension("no-extension"), "");
        assert_eq!(rename("holiday.JPG", "consistent", 7, "image", "", 0), "image.JPG");
        assert_eq!(rename("a.txt", "timestamp", 7, "image", "", 123), "123.txt");
    }

    #[test]
    fn dates_use_the_configured_tokens() {
        let now = Local.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap() + chrono::Duration::milliseconds(6);
        assert_eq!(date_name("YYYY-MM-DD_HH-mm-ss-SSS", now), "2026-01-02_03-04-05-006");
        assert_eq!(date_name("DD.MM.YYYY", now), "02.01.2026");
        assert_eq!(date_name("", now), now.timestamp_millis().to_string());
    }

    #[test]
    fn random_names_have_the_set_length_and_alphabet() {
        let name = rename("photo.png", "random", 7, "", "", 0);
        let stem = name.strip_suffix(".png").expect("extension kept");
        assert_eq!(stem.len(), 7);
        assert!(stem.bytes().all(|b| CHARS.contains(&b)));
    }

    #[test]
    fn spoiler_setting_hides_the_attachment() {
        let mut r = crate::Rencord::load(None);
        let idx = r.entries().iter().position(|e| e.meta.id == "AnonymiseFileNames").expect("registered");
        r.set_setting(idx, "method", SettingValue::Text("consistent".into()));
        r.set_setting(idx, "consistent", SettingValue::Text("file".into()));
        r.set_setting(idx, "spoilerMessages", SettingValue::Bool(true));
        r.set_enabled(idx, true);

        let mut msg = OutgoingMessage {
            channel_id: Id(1),
            uploads: vec![Upload { filename: "secret name.pdf".into(), data: UploadData::Memory(Vec::new().into()) }],
            ..Default::default()
        };
        assert!(r.before_send(&mut msg));
        assert_eq!(msg.uploads[0].filename, "SPOILER_file.pdf");
    }

    #[test]
    fn uploads_are_renamed_through_rencord() {
        let mut r = crate::Rencord::load(None);
        let idx = r.entries().iter().position(|e| e.meta.id == "AnonymiseFileNames").expect("registered");
        r.set_setting(idx, "method", SettingValue::Text("consistent".into()));
        r.set_setting(idx, "consistent", SettingValue::Text("file".into()));
        r.set_enabled(idx, true);

        let mut msg = OutgoingMessage {
            channel_id: Id(1),
            content: String::new(),
            uploads: vec![Upload { filename: "secret name.pdf".into(), data: UploadData::Memory(Vec::new().into()) }],
            ..Default::default()
        };
        assert!(r.before_send(&mut msg));
        assert_eq!(msg.uploads[0].filename, "file.pdf");
    }

    #[test]
    fn disabled_plugin_leaves_names_alone() {
        let mut r = crate::Rencord::load(None);
        let mut msg = OutgoingMessage {
            channel_id: Id(1),
            content: String::new(),
            uploads: vec![Upload { filename: "secret name.pdf".into(), data: UploadData::Memory(Vec::new().into()) }],
            ..Default::default()
        };
        assert!(r.before_send(&mut msg));
        assert_eq!(msg.uploads[0].filename, "secret name.pdf");
    }
}

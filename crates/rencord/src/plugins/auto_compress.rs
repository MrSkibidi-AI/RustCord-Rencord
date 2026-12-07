//! Auto-compress: an image too big for Discord's usual 10 MB upload limit is
//! re-encoded as a JPEG that fits, instead of the send being refused. The
//! limit is a setting because Nitro and boosted servers allow more; non-images
//! and animated pictures are left alone (there is nothing to shrink safely).

use crate::{Cx, Plugin, PluginMeta, SettingDef, SettingKind};
use discord::model::{Id, Upload, UploadData};

pub const ID: &str = "AutoCompress";

pub struct AutoCompress;

/// A JPEG copy of `bytes` no bigger than `limit`, or `None` when the file is
/// already small enough or isn't a still image that can be decoded.
fn compress(name: &str, bytes: &[u8], limit: u64) -> Option<(String, Vec<u8>)> {
    if bytes.len() as u64 <= limit || !shrinkable(name) {
        return None;
    }
    let mut img = image::DynamicImage::ImageRgb8(image::load_from_memory(bytes).ok()?.to_rgb8());
    for _ in 0..8 {
        let mut out = Vec::new();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 82);
        encoder.encode_image(&img).ok()?;
        if out.len() as u64 <= limit {
            let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
            return Some((format!("{stem}.jpg"), out));
        }
        let (w, h) = (img.width(), img.height());
        if w <= 64 || h <= 64 {
            return None;
        }
        // One pass rarely lands: shrink by how far over the limit it is.
        let scale = (limit as f64 / out.len() as f64).sqrt().clamp(0.5, 0.9);
        img = img.resize_exact(
            ((w as f64 * scale) as u32).max(1),
            ((h as f64 * scale) as u32).max(1),
            image::imageops::FilterType::Triangle,
        );
    }
    None
}

/// Whether `name` is a still picture AutoCompress can shrink.
pub fn shrinkable(name: &str) -> bool {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "bmp")
}

/// The same encoder the upload hook uses, for callers that want it off the UI
/// thread (attaching a big screenshot used to freeze the window).
pub fn shrink(name: &str, bytes: &[u8], limit: u64) -> Option<(String, Vec<u8>)> {
    compress(name, bytes, limit)
}

impl Plugin for AutoCompress {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: ID,
            name: "AutoCompress",
            description: "Shrinks images over Discord's upload limit instead of letting the send fail.",
            authors: &["Deepseek V4.1 Flash"],
            vencord_equivalent: None,
            default_enabled: false,
        }
    }

    fn settings(&self) -> Vec<SettingDef> {
        vec![
            SettingDef {
                key: "maxSizeMb",
                label: "Upload limit (MB)",
                description: "Images bigger than this are re-encoded as JPEG. Discord allows more with Nitro and on boosted servers.",
                kind: SettingKind::Number { default: 10.0, min: 1.0, max: 500.0 },
            },
            SettingDef {
                key: "videoMode",
                label: "Video compressor",
                description: "How the \"Compress a video…\" button works: on your PC with ffmpeg, or uploaded to CloudConvert.",
                kind: SettingKind::Select {
                    default: "local",
                    options: &[("local", "Local (ffmpeg)"), ("online", "Online (CloudConvert) — unstable")],
                },
            },
            SettingDef {
                key: "videoScale",
                label: "Video size",
                description: "Shrink the resolution a little when cutting the bitrate alone loses too much quality (Local mode).",
                kind: SettingKind::Select {
                    default: "100",
                    options: &[("100", "Original"), ("85", "15% smaller"), ("75", "25% smaller"), ("67", "33% smaller")],
                },
            },
            SettingDef {
                key: "videoSpeed",
                label: "Compression speed",
                description: "How long the encoder may spend: Slow is smallest, Fast finishes soonest.",
                kind: SettingKind::Select {
                    default: "default",
                    options: &[("slow", "Slow"), ("default", "Default (Recommended)"), ("fast", "Fast")],
                },
            },
            SettingDef::text("cloudKey", "CloudConvert API key", "Only used by the Online mode. Create one at cloudconvert.com/dashboard/api/v2/keys.", "API key", false),
            SettingDef::text("notifyWebhook", "Notification webhook", "Optional Discord webhook URL; posts a line when a video finishes. Webhooks post to a server channel, not DMs.", "https://discord.com/api/webhooks/…", false),
            SettingDef::bool("notifyEveryone", "Ping @everyone on finish", "Add @everyone to the notification so both accounts' phones light up.", false),
        ]
    }

    fn before_upload(&mut self, cx: &Cx, _channel: Id, upload: &mut Upload) -> bool {
        let limit = (cx.settings.number("maxSizeMb").clamp(1.0, 500.0) * 1024.0 * 1024.0) as u64;
        // (The bytes are shared with the preview; cloning the handle is cheap.)
        let UploadData::Memory(bytes) = upload.data.clone() else { return true };
        if let Some((name, out)) = compress(&upload.filename, &bytes, limit) {
            upload.filename = name;
            upload.data = UploadData::Memory(out.into());
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SettingValue;
    use std::io::Cursor;

    fn noisy_png(size: u32) -> Vec<u8> {
        let mut seed = 1u32;
        let img = image::RgbImage::from_fn(size, size, |_, _| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            image::Rgb([(seed >> 24) as u8, (seed >> 16) as u8, (seed >> 8) as u8])
        });
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).expect("encodes");
        out.into_inner()
    }

    #[test]
    fn big_pictures_are_shrunk_to_fit() {
        let png = noisy_png(600);
        let limit = 200 * 1024;
        assert!(png.len() as u64 > limit);
        let (name, jpg) = compress("shot.png", &png, limit).expect("compressed");
        assert_eq!(name, "shot.jpg");
        assert!(jpg.len() as u64 <= limit);
        let decoded = image::load_from_memory(&jpg).expect("decodes");
        assert!(decoded.width() > 64 && decoded.height() > 64);
    }

    #[test]
    fn small_files_and_animations_are_left_alone() {
        let png = noisy_png(8);
        assert!(compress("icon.png", &png, 10 * 1024 * 1024).is_none());
        assert!(compress("loop.gif", &vec![0u8; 300 * 1024], 200 * 1024).is_none());
    }

    #[test]
    fn uploads_are_compressed_through_rencord() {
        let mut r = crate::Rencord::load(None);
        let idx = r.entries().iter().position(|e| e.meta.id == "AutoCompress").expect("registered");
        r.set_setting(idx, "maxSizeMb", SettingValue::Number(1.0));
        r.set_enabled(idx, true);

        let png = noisy_png(600);
        let mut upload = Upload { filename: "shot.png".into(), data: UploadData::Memory(png.into()) };
        assert!(r.before_upload(Id(1), &mut upload));
        assert_eq!(upload.filename, "shot.jpg");
        assert!(upload.read_all().expect("readable").len() <= 1024 * 1024);
    }
}

//! Port of Equicord's MessageTranslate: automatically translates incoming
//! messages into your language, caching each result so it is fetched once.
//!
//! Vencord patches Discord's React message renderer. Rencord asks plugins for
//! replacement body text instead (`Plugin::render_message`), so the plugin
//! fetches in the background and the client repaints while `pending` is true.

use crate::{Cx, Plugin, PluginMeta, PluginSettings, SettingDef, SettingKind};
use discord::model::{Id, Message};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const ID: &str = "MessageTranslate";

pub struct MessageTranslate {
    cache: Arc<Mutex<HashMap<Id, Cached>>>,
    in_flight: Arc<Mutex<HashSet<Id>>>,
    failed: Arc<Mutex<HashMap<Id, String>>>,
}

#[derive(Clone)]
struct Cached {
    original: String,
    translated: String,
    source: String,
}

#[derive(Deserialize)]
struct ApiResponse {
    #[serde(default)]
    src: String,
    #[serde(default)]
    confidence: f64,
    #[serde(default)]
    sentences: Vec<Sentence>,
}

#[derive(Deserialize)]
struct Sentence {
    #[serde(default)]
    trans: String,
}

/// Google's free `gtx` endpoint, the one Vencord uses; no API key.
fn fetch(text: &str, target: &str) -> Option<(String, String, f64)> {
    let url = url::Url::parse_with_params(
        "https://translate.googleapis.com/translate_a/single",
        &[("client", "gtx"), ("sl", "auto"), ("tl", target), ("dt", "t"), ("dj", "1"), ("q", text)],
    )
    .ok()?;
    let response = client().get(url).send().ok()?;
    if !response.status().is_success() {
        return None;
    }
    let body: ApiResponse = response.json().ok()?;
    let translated: String = body.sentences.iter().map(|s| s.trans.as_str()).collect();
    if translated.is_empty() || translated == text {
        return None;
    }
    Some((translated, body.src.trim().to_ascii_lowercase(), body.confidence))
}

/// One pooled client: a fresh one per message meant a DNS lookup and TLS
/// handshake per thread, and scrolling a channel spawned a burst of them.
fn client() -> &'static reqwest::blocking::Client {
    static CLIENT: std::sync::OnceLock<reqwest::blocking::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| reqwest::blocking::Client::new())
    })
}

/// Comma-separated ids, e.g. `"123, 456"`.
fn ignored(list: &str, id: Id) -> bool {
    list.split(',').any(|s| s.trim().parse::<u64>() == Ok(id.0))
}

fn languages(list: &str) -> HashSet<String> {
    list.split(',').map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty()).collect()
}

fn display(c: &Cached, settings: &PluginSettings) -> String {
    let mut text = match settings.text("showOriginal").as_str() {
        "orig-in-subtext" => format!("{}\n-# {}", c.original, c.translated),
        "trans-in-subtext" => format!("{}\n-# {}", c.translated, c.original),
        _ => c.translated.clone(),
    };
    if settings.bool("showIndicator") {
        text.push_str(&format!("\n-# translated from {}", c.source));
    }
    text
}

impl MessageTranslate {
    pub fn new() -> Self {
        Self {
            cache: Arc::default(),
            in_flight: Arc::default(),
            failed: Arc::default(),
        }
    }
}

impl Default for MessageTranslate {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for MessageTranslate {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: ID,
            name: "MessageTranslate",
            description: "Automatically translates incoming messages into your language.",
            authors: &["Deepseek V4.1 Flash"],
            vencord_equivalent: Some("MessageTranslate"),
            default_enabled: false,
        }
    }

    fn settings(&self) -> Vec<SettingDef> {
        vec![
            SettingDef {
                key: "targetLanguage",
                label: "Target language",
                description: "Language code to translate into, e.g. en, de, fr.",
                kind: SettingKind::Text { default: "en", multiline: false, placeholder: "en" },
            },
            SettingDef {
                key: "excludedLanguages",
                label: "Excluded languages",
                description: "Comma-separated language codes never translated, e.g. en, de.",
                kind: SettingKind::Text { default: "en", multiline: false, placeholder: "en" },
            },
            SettingDef {
                key: "confidenceRequirement",
                label: "Minimum confidence",
                description: "How sure the detector must be (0 to 1) before a translation is shown.",
                kind: SettingKind::Number { default: 0.8, min: 0.0, max: 1.0 },
            },
            SettingDef::bool("autoTranslate", "Auto translate", "Translate messages as they appear.", true),
            SettingDef::bool("skipOwnMessages", "Skip own messages", "Don't translate messages you sent.", true),
            SettingDef::bool("skipBotMessages", "Skip bot messages", "Don't translate messages from bots.", false),
            SettingDef::bool("skipFriendMessages", "Skip friends' messages", "Don't translate messages from people on your friends list.", true),
            SettingDef::text("ignoredGuilds", "Ignored servers", "Comma-separated server IDs to leave alone.", "", false),
            SettingDef::text("ignoredChannels", "Ignored channels", "Comma-separated channel IDs to leave alone.", "", false),
            SettingDef::text("ignoredUsers", "Ignored users", "Comma-separated user IDs to leave alone.", "", false),
            SettingDef::bool("showIndicator", "Show indicator", "Add \"translated from <lang>\" under translated messages.", true),
            SettingDef::select(
                "showOriginal",
                "Original text",
                "What to do with the message before translating it.",
                "no-orig",
                &[
                    ("no-orig", "Don't show the original"),
                    ("orig-in-subtext", "Original, translation in subtext"),
                    ("trans-in-subtext", "Translation, original in subtext"),
                ],
            ),
        ]
    }

    fn render_message(&self, cx: &Cx, msg: &Message) -> Option<String> {
        if !cx.settings.bool("autoTranslate") || msg.content.is_empty() {
            return None;
        }
        if cx.settings.bool("skipOwnMessages") && cx.me == Some(msg.author.id) {
            return None;
        }
        if cx.settings.bool("skipBotMessages") && msg.author.bot {
            return None;
        }
        if cx.settings.bool("skipFriendMessages") && cx.is_friend(msg.author.id) {
            return None;
        }
        if ignored(&cx.settings.text("ignoredUsers"), msg.author.id)
            || ignored(&cx.settings.text("ignoredChannels"), msg.channel_id)
            || msg.guild_id.is_some_and(|g| ignored(&cx.settings.text("ignoredGuilds"), g))
        {
            return None;
        }

        if let Some(c) = self.cache.lock().ok().and_then(|c| c.get(&msg.id).cloned()) {
            if c.original == msg.content {
                return Some(display(&c, cx.settings));
            }
        }
        if self.failed.lock().ok().is_some_and(|f| f.get(&msg.id) == Some(&msg.content)) {
            return None;
        }

        // Not cached yet: fetch once, in the background (this runs every frame).
        // At most a few at a time: a fast scroll used to start one thread and
        // one TLS handshake per visible message.
        const MAX_IN_FLIGHT: usize = 3;
        {
            let Ok(mut flight) = self.in_flight.lock() else { return None };
            if flight.len() >= MAX_IN_FLIGHT || !flight.insert(msg.id) {
                return None;
            }
        }
        {
            let text = msg.content.clone();
            let target = cx.settings.text("targetLanguage").trim().to_ascii_lowercase();
            let excluded = languages(&cx.settings.text("excludedLanguages"));
            let min_confidence = cx.settings.number("confidenceRequirement");
            let id = msg.id;
            let cache = Arc::clone(&self.cache);
            let in_flight = Arc::clone(&self.in_flight);
            let failed = Arc::clone(&self.failed);
            std::thread::spawn(move || {
                let result = fetch(&text, &target).filter(|(_, src, confidence)| {
                    src != &target && *confidence >= min_confidence && !excluded.contains(src)
                });
                match result {
                    Some((translated, source, _)) => {
                        if let Ok(mut c) = cache.lock() {
                            c.insert(id, Cached { original: text, translated, source });
                        }
                    }
                    None => {
                        if let Ok(mut f) = failed.lock() {
                            f.insert(id, text);
                        }
                    }
                }
                if let Ok(mut s) = in_flight.lock() {
                    s.remove(&id);
                }
            });
        }
        None
    }

    fn pending(&self) -> bool {
        self.in_flight.lock().is_ok_and(|s| !s.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SettingValue;

    fn settings(pairs: &[(&str, SettingValue)]) -> PluginSettings {
        let mut s = PluginSettings::new(MessageTranslate::new().settings(), Default::default());
        for (k, v) in pairs {
            s.set(k, v.clone());
        }
        s
    }

    #[test]
    fn ignored_lists_match_exact_ids_only() {
        assert!(ignored("123, 456", Id(123)));
        assert!(ignored("456", Id(456)));
        assert!(!ignored("1234", Id(123)));
        assert!(!ignored("", Id(123)));
    }

    #[test]
    fn response_is_parsed_like_google_sends_it() {
        let body: ApiResponse = serde_json::from_str(
            r#"{"sentences":[{"trans":"Hi, how are you?","orig":"Привет, как дела?"}],"src":"ru","confidence":1.0}"#,
        )
        .unwrap();
        assert_eq!(body.src, "ru");
        assert_eq!(body.confidence, 1.0);
        assert_eq!(body.sentences[0].trans, "Hi, how are you?");
    }

    #[test]
    fn original_and_translation_are_arranged_by_setting() {
        let c = Cached { original: "привет".into(), translated: "hello".into(), source: "ru".into() };

        let none = settings(&[("showIndicator", SettingValue::Bool(false))]);
        assert_eq!(display(&c, &none), "hello");

        let orig = settings(&[
            ("showOriginal", SettingValue::Text("orig-in-subtext".into())),
            ("showIndicator", SettingValue::Bool(false)),
        ]);
        assert_eq!(display(&c, &orig), "привет\n-# hello");

        let trans = settings(&[
            ("showOriginal", SettingValue::Text("trans-in-subtext".into())),
            ("showIndicator", SettingValue::Bool(true)),
        ]);
        assert_eq!(display(&c, &trans), "hello\n-# привет\n-# translated from ru");
    }

    #[test]
    fn cached_translations_are_rendered_without_network() {
        let plugin = MessageTranslate::new();
        let mut msg = Message {
            id: Id(7),
            channel_id: Id(1),
            author: discord::model::User { id: Id(2), ..Default::default() },
            content: "привет".into(),
            ..Default::default()
        };
        plugin.cache.lock().unwrap().insert(
            msg.id,
            Cached { original: "привет".into(), translated: "hello".into(), source: "ru".into() },
        );
        let cx = Cx { me: None, settings: &settings(&[("showIndicator", SettingValue::Bool(false))]) };
        assert_eq!(plugin.render_message(&cx, &msg), Some("hello".to_string()));
        assert!(!plugin.pending());

        // An edit invalidates the cache entry, so the old text isn't shown.
        // (Marked failed so the test doesn't start a real translation.)
        msg.content = "пока".into();
        plugin.failed.lock().unwrap().insert(msg.id, "пока".into());
        assert_eq!(plugin.render_message(&cx, &msg), None);
    }

    #[test]
    fn own_and_ignored_messages_are_skipped() {
        let plugin = MessageTranslate::new();
        let msg = Message {
            id: Id(7),
            channel_id: Id(1),
            author: discord::model::User { id: Id(2), ..Default::default() },
            content: "привет".into(),
            ..Default::default()
        };
        let own = settings(&[("skipOwnMessages", SettingValue::Bool(true))]);
        assert_eq!(plugin.render_message(&Cx { me: Some(Id(2)), settings: &own }, &msg), None);

        let by_user = settings(&[("ignoredUsers", SettingValue::Text("2".into()))]);
        assert_eq!(plugin.render_message(&Cx { me: None, settings: &by_user }, &msg), None);

        let off = settings(&[("autoTranslate", SettingValue::Bool(false))]);
        assert_eq!(plugin.render_message(&Cx { me: None, settings: &off }, &msg), None);
        assert!(!plugin.pending());
    }
}

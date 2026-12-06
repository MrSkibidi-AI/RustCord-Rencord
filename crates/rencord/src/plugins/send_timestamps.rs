//! Port of Vencord's SendTimestamps: a time in backticks, like `` `17:30` ``
//! or `` `5:30 PM` ``, is sent as a Discord timestamp for today (or tomorrow
//! if that time has already passed).
//!
//! Vencord's chat-bar date picker is UI, which Rencord doesn't expose yet, so
//! only the text shortcut is ported.

use crate::{Cx, Plugin, PluginMeta, SettingDef};
use chrono::{DateTime, Duration, Local, NaiveDateTime, NaiveTime};
use discord::model::OutgoingMessage;
use regex::{Captures, Regex};
use std::sync::OnceLock;

pub struct SendTimestamps;

fn pattern() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)`(\d{1,2}):(\d{2}) ?(am|pm)?`").expect("valid timestamp pattern"))
}

/// The unix time of `hour:minute` (with an optional AM/PM) today, moved to
/// tomorrow if it has already passed. `None` for a time that doesn't exist.
fn timestamp_for(hour: u32, minute: u32, am_pm: Option<&str>, now: DateTime<Local>) -> Option<i64> {
    if minute > 59 {
        return None;
    }
    let mut hour = hour;
    match am_pm.map(|s| s.to_ascii_uppercase()).as_deref() {
        Some("AM") => hour %= 12,
        Some("PM") => hour = hour % 12 + 12,
        Some(_) => return None,
        None => {}
    }
    // Like JavaScript's Date, 24:00 means midnight at the end of the day.
    let mut day = now.date_naive();
    if hour == 24 {
        hour = 0;
        day = day.succ_opt()?;
    }
    if hour > 23 {
        return None;
    }
    let at = NaiveDateTime::new(day, NaiveTime::from_hms_opt(hour, minute, 0)?);
    let at = if at <= now.naive_local() { at + Duration::days(1) } else { at };
    at.and_local_timezone(Local).earliest().map(|d| d.timestamp())
}

fn replace_timestamps(text: &str, now: DateTime<Local>) -> String {
    pattern()
        .replace_all(text, |c: &Captures| {
            let hour = c[1].parse().ok();
            let minute = c[2].parse().ok();
            let suffix = c.get(3).map(|m| m.as_str());
            match (hour, minute) {
                (Some(h), Some(m)) => timestamp_for(h, m, suffix, now)
                    .map_or_else(|| c[0].to_string(), |t| format!("<t:{t}:t>")),
                _ => c[0].to_string(),
            }
        })
        .into_owned()
}

impl Plugin for SendTimestamps {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "SendTimestamps",
            name: "SendTimestamps",
            description: "Write a time in backticks, like `17:30`, and it's sent as a Discord timestamp.",
            authors: &["Deepseek V4.1 Flash"],
            vencord_equivalent: Some("SendTimestamps"),
            default_enabled: false,
        }
    }

    fn settings(&self) -> Vec<SettingDef> {
        vec![SettingDef::bool(
            "replaceMessageContents",
            "Replace timestamps in messages",
            "`17:30`, `5:30 PM` and `24:00` in backticks become timestamps for today, or tomorrow when the time has passed.",
            true,
        )]
    }

    fn before_send(&mut self, cx: &Cx, msg: &mut OutgoingMessage) -> bool {
        if cx.settings.bool("replaceMessageContents") {
            msg.content = replace_timestamps(&msg.content, Local::now());
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PluginSettings, SettingValue};
    use chrono::TimeZone;

    fn now() -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap()
    }

    fn at(hour: u32, minute: u32, day: u32) -> i64 {
        Local.with_ymd_and_hms(2026, 1, day, hour, minute, 0).unwrap().timestamp()
    }

    #[test]
    fn later_today_stays_today() {
        assert_eq!(replace_timestamps("at `13:30`", now()), format!("at <t:{}:t>", at(13, 30, 1)));
    }

    #[test]
    fn passed_time_moves_to_tomorrow() {
        assert_eq!(replace_timestamps("`11:00`", now()), format!("<t:{}:t>", at(11, 0, 2)));
    }

    #[test]
    fn am_pm_and_midnight_are_understood() {
        let now = now();
        assert_eq!(replace_timestamps("`12:30 PM`", now), format!("<t:{}:t>", at(12, 30, 1)));
        assert_eq!(replace_timestamps("`0:13pm`", now), format!("<t:{}:t>", at(12, 13, 1)));
        assert_eq!(replace_timestamps("`12:00 AM`", now), format!("<t:{}:t>", at(0, 0, 2)));
        assert_eq!(replace_timestamps("`24:00`", now), format!("<t:{}:t>", at(0, 0, 2)));
    }

    #[test]
    fn bad_times_and_plain_text_are_left_alone() {
        let now = now();
        assert_eq!(replace_timestamps("`25:00` and `9:99`", now), "`25:00` and `9:99`");
        assert_eq!(replace_timestamps("17:30 without backticks", now), "17:30 without backticks");
    }

    #[test]
    fn setting_off_leaves_messages_alone() {
        let mut s = PluginSettings::new(SendTimestamps.settings(), Default::default());
        s.set("replaceMessageContents", SettingValue::Bool(false));
        let cx = Cx { me: None, settings: &s };
        let mut msg = OutgoingMessage { content: "`13:30`".into(), ..Default::default() };
        assert!(SendTimestamps.before_send(&cx, &mut msg));
        assert_eq!(msg.content, "`13:30`");
    }
}

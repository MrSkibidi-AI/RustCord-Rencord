//! Port of Vencord's Unindent: trims the common leading indentation from
//! fenced code blocks before a message is sent or edited.

use crate::{Cx, Plugin, PluginMeta};
use discord::model::{Id, OutgoingMessage};
use regex::Regex;
use std::sync::OnceLock;

pub struct Unindent;

fn fence() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)```.*?```").expect("valid code block pattern"))
}

/// Drop `n` leading spaces from every line that has them.
fn strip_indent(text: &str, n: usize) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let (body, newline) = match line.strip_suffix('\n') {
            Some(body) => (body, "\n"),
            None => (line, ""),
        };
        out.push_str(body.get(n..).unwrap_or(body));
        out.push_str(newline);
    }
    out
}

/// Tabs become four spaces (people can't send tabs, but bots can), then the
/// smallest indentation of any non-blank line is removed from all of them.
fn dedent(text: &str) -> String {
    let text = text.replace('\t', "    ");
    let min = text
        .split('\n')
        .filter(|line| !line.trim().is_empty())
        .map(|line| line.len() - line.trim_start_matches(' ').len())
        .min()
        .unwrap_or(0);
    if min == 0 {
        return text;
    }
    strip_indent(&text, min)
}

fn unindent_code_blocks(content: &str) -> String {
    fence()
        .replace_all(content, |c: &regex::Captures| {
            let block = &c[0];
            let mut lines: Vec<&str> = block.split('\n').collect();
            if lines.len() < 2 {
                // Inline code, not a fenced block.
                return block.to_string();
            }
            let suffix = if lines.last() == Some(&"```") { lines.pop().unwrap_or_default() } else { "" };
            format!("{}\n{}\n{}", lines[0], dedent(&lines[1..].join("\n")), suffix)
        })
        .into_owned()
}

impl Plugin for Unindent {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "Unindent",
            name: "Unindent",
            description: "Trims the common leading indentation from code blocks you send.",
            authors: &["Deepseek V4.1 Flash"],
            vencord_equivalent: Some("Unindent"),
            default_enabled: false,
        }
    }

    fn before_send(&mut self, _cx: &Cx, msg: &mut OutgoingMessage) -> bool {
        msg.content = unindent_code_blocks(&msg.content);
        true
    }

    fn before_edit(&mut self, _cx: &Cx, _channel: Id, content: &mut String) -> bool {
        *content = unindent_code_blocks(content);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PluginSettings, Rencord};

    fn send(plugin: &mut Unindent, content: &str) -> String {
        let s = PluginSettings::new(plugin.settings(), Default::default());
        let cx = Cx { me: None, settings: &s };
        let mut msg = OutgoingMessage { content: content.into(), ..Default::default() };
        assert!(plugin.before_send(&cx, &mut msg));
        msg.content
    }

    #[test]
    fn trims_the_common_indent_only() {
        let mut p = Unindent;
        let indented = "```rust\n    fn main() {\n        hello();\n    }\n```";
        assert_eq!(send(&mut p, indented), "```rust\nfn main() {\n    hello();\n}\n```");
    }

    #[test]
    fn tabs_become_four_spaces() {
        let mut p = Unindent;
        assert_eq!(send(&mut p, "```\n\tif x {\n\t\ty();\n\t}\n```"), "```\nif x {\n    y();\n}\n```");
    }

    #[test]
    fn leaves_inline_code_and_text_alone() {
        let mut p = Unindent;
        assert_eq!(send(&mut p, "use `  inline  ` and\n    plain text"), "use `  inline  ` and\n    plain text");
        assert_eq!(send(&mut p, "    no fence"), "    no fence");
    }

    #[test]
    fn edits_are_unindented_too() {
        let mut r = Rencord::load(None);
        let idx = r.entries().iter().position(|e| e.meta.id == "Unindent").expect("Unindent registered");
        r.set_enabled(idx, true);
        let mut edit = "```\n    let x = 1;\n```".to_string();
        assert!(r.before_edit(Id(1), &mut edit));
        assert_eq!(edit, "```\nlet x = 1;\n```");
    }
}

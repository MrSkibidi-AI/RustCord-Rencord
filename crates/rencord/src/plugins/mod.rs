//! Built-in Rencord plugins. To add one: implement [`crate::Plugin`] in a new
//! module and register it in [`builtin`].

mod anonymise_file_names;
pub mod auto_compress;
mod clear_urls;
pub mod drag_scroll;
mod message_logger;
pub mod message_translate;
pub mod more_reactions;
pub mod message_select;
mod no_reply_mention;
pub mod quick_delete;
pub mod remix;
mod send_timestamps;
pub mod shift_actions;
pub mod silent_typing;
mod text_replace;
mod unindent;

pub use anonymise_file_names::AnonymiseFileNames;
pub use auto_compress::AutoCompress;
pub use clear_urls::ClearUrls;
pub use drag_scroll::DragScroll;
pub use message_logger::MessageLogger;
pub use message_select::MessageSelect;
pub use message_translate::MessageTranslate;
pub use more_reactions::MoreReactions;
pub use no_reply_mention::NoReplyMention;
pub use quick_delete::QuickDelete;
pub use remix::Remix;
pub use send_timestamps::SendTimestamps;
pub use shift_actions::ShiftActions;
pub use silent_typing::SilentTyping;
pub use text_replace::TextReplace;
pub use unindent::Unindent;

use crate::Plugin;

pub fn builtin() -> Vec<Box<dyn Plugin>> {
    vec![
        Box::new(MessageLogger),
        Box::new(ClearUrls),
        Box::new(MessageSelect),
        Box::new(SilentTyping),
        Box::new(NoReplyMention),
        Box::new(TextReplace),
        Box::new(SendTimestamps),
        Box::new(Unindent),
        Box::new(AnonymiseFileNames),
        Box::new(AutoCompress),
        Box::new(DragScroll),
        Box::new(QuickDelete),
        Box::new(Remix),
        Box::new(ShiftActions),
        Box::new(MoreReactions),
        Box::new(MessageTranslate::new()),
    ]
}

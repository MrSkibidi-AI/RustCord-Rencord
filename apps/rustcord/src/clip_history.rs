//! Recent clipboard items, remembered while RustCord runs.
//!
//! Windows gives an app one clipboard item (the latest). Copying several files
//! one after another replaces it each time, so the app keeps the ones it sees
//! change and offers them again in the message box's "Paste from History".
//! Memory only: nothing is written to disk.

use crate::clipboard::Clip;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

const MAX_ITEMS: usize = 20;
/// A few screenshots weigh this much; drop the oldest rather than grow forever.
const MAX_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone)]
pub struct Item {
    pub clip: Clip,
    pub at: std::time::SystemTime,
}

static ITEMS: Mutex<Vec<Item>> = Mutex::new(Vec::new());
static STARTED: AtomicBool = AtomicBool::new(false);

pub fn start() {
    if STARTED.swap(true, Ordering::Relaxed) {
        return;
    }
    std::thread::spawn(|| {
        let mut last: Option<Clip> = None;
        let mut sequence = 0;
        loop {
            if crate::clipboard::changed(&mut sequence) {
                if let Some(clip) = crate::clipboard::read() {
                    let changed = last.as_ref() != Some(&clip);
                    if changed {
                        remember(clip.clone());
                        last = Some(clip);
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(700));
        }
    });
}

fn remember(clip: Clip) {
    let Ok(mut items) = ITEMS.lock() else { return };
    items.retain(|item| item.clip != clip);
    items.insert(0, Item { clip, at: std::time::SystemTime::now() });
    items.truncate(MAX_ITEMS);
    while items.len() > 1 && items.iter().map(|item| size(&item.clip)).sum::<usize>() > MAX_BYTES {
        items.pop();
    }
}

fn size(clip: &Clip) -> usize {
    match clip {
        Clip::Text(t) => t.len(),
        Clip::Files(f) => f.iter().map(|p| p.to_string_lossy().len()).sum(),
        Clip::Image(b) => b.len(),
    }
}

/// Newest first. A copy, so the UI doesn't hold the lock while drawing.
pub fn items() -> Vec<Item> {
    ITEMS.lock().map(|v| v.clone()).unwrap_or_default()
}

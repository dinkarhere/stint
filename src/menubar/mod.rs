//! Menu bar timer and global shortcut.
//!
//! What the menu bar shows is computed here, platform-independently (and
//! unit-tested). The native item lives in `macos.rs`; other platforms get a
//! stub whose constructor fails, so the app simply runs without it.

use chrono::{DateTime, Utc};

use crate::model::Entry;
use crate::timefmt::format_clock;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::MenuBar;

/// The global shortcut in macOS menu glyphs (native menus render these).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const SHORTCUT_LABEL: &str = "⌃⌥T";
/// The same shortcut spelled out, for egui text (its fonts may lack the glyphs).
pub const SHORTCUT_TEXT: &str = "Control-Option-T";

/// Something the user asked for from the menu bar or the global shortcut.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// Only the macOS implementation produces commands.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub enum Command {
    /// Stop the running timer, or resume the last task.
    Toggle,
    ShowWindow,
    Quit,
}

/// Everything the menu bar displays; the native side only re-renders on change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    pub title: String,
    pub status: String,
    pub toggle_label: String,
}

const MAX_LABEL_CHARS: usize = 40;

fn shorten(text: &str) -> String {
    if text.chars().count() <= MAX_LABEL_CHARS {
        return text.to_owned();
    }
    let cut: String = text.chars().take(MAX_LABEL_CHARS - 1).collect();
    format!("{}…", cut.trim_end())
}

pub fn view(running: Option<&Entry>, last: Option<&Entry>, now: DateTime<Utc>) -> View {
    match (running, last) {
        (Some(r), _) => View {
            title: format!("⏱ {}", format_clock(r.duration_secs(now))),
            status: shorten(&format!("{} · {}", r.task, r.project_name)),
            toggle_label: "Stop timer".into(),
        },
        (None, Some(l)) => View {
            title: "⏱".into(),
            status: "Not tracking".into(),
            toggle_label: shorten(&format!("Resume “{}”", l.task)),
        },
        (None, None) => View {
            title: "⏱".into(),
            status: "Not tracking".into(),
            toggle_label: "Start a timer…".into(),
        },
    }
}

#[cfg(not(target_os = "macos"))]
pub struct MenuBar;

#[cfg(not(target_os = "macos"))]
impl MenuBar {
    pub fn new(_ctx: &egui::Context) -> anyhow::Result<(Self, Option<String>)> {
        anyhow::bail!("the menu bar timer is only available on macOS")
    }

    pub fn poll(&mut self) -> Vec<Command> {
        Vec::new()
    }

    pub fn update(&mut self, _view: &View) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(task: &str, start: i64, end: Option<i64>) -> Entry {
        Entry {
            id: 1,
            project_id: 1,
            project_name: "Acme".into(),
            task: task.into(),
            started_at: DateTime::from_timestamp(start, 0).unwrap(),
            ended_at: end.map(|e| DateTime::from_timestamp(e, 0).unwrap()),
            notes: String::new(),
        }
    }

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(10_000, 0).unwrap()
    }

    #[test]
    fn running_shows_clock_and_stop() {
        let r = entry("Write spec", 10_000 - 3723, None);
        let v = view(Some(&r), None, now());
        assert_eq!(v.title, "⏱ 1:02:03");
        assert_eq!(v.status, "Write spec · Acme");
        assert_eq!(v.toggle_label, "Stop timer");
    }

    #[test]
    fn idle_offers_resume_of_last_task() {
        let last = entry("Client call", 0, Some(60));
        let v = view(None, Some(&last), now());
        assert_eq!(v.title, "⏱");
        assert_eq!(v.toggle_label, "Resume “Client call”");
    }

    #[test]
    fn idle_without_history_opens_window() {
        assert_eq!(view(None, None, now()).toggle_label, "Start a timer…");
    }

    #[test]
    fn long_labels_are_shortened() {
        let last = entry(&"x".repeat(100), 0, Some(60));
        let label = view(None, Some(&last), now()).toggle_label;
        assert_eq!(label.chars().count(), MAX_LABEL_CHARS);
        assert!(label.ends_with('…'));
    }
}

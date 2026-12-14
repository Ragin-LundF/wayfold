//! NW-37 (T-364 R1): "Changed recently" marks rows whose modification time lies within the window set in
//! Settings > Browser. Modification times only, no watcher: a mark claims a time, never who changed the file.

use crate::app::settings_model::Settings;
use crate::ui::browser::icon;
use crate::ui::shell::theme::Palette;
use crate::ui::shell::workspace::Workspace;
use gpui_kit::component::Sizable as _;
use gpui_kit::*;
use std::path::Path;
use std::time::{Duration, SystemTime};
use wayfold_core::fs::Entry;

/// How often the shown rows are checked for marks that came or went; driven by the folder poll's tick.
const RECHECK: Duration = Duration::from_secs(30);
pub(crate) const RECENT_WORDS: &str = ", changed recently";

#[cfg(test)]
thread_local! {
    /// The clock marks are measured against; unset: the system clock.
    pub(crate) static TEST_NOW: std::cell::Cell<Option<SystemTime>> = const { std::cell::Cell::new(None) };
}

#[cfg(not(test))]
pub(crate) fn now() -> SystemTime {
    SystemTime::now()
}

#[cfg(test)]
pub(crate) fn now() -> SystemTime {
    TEST_NOW.get().unwrap_or_else(SystemTime::now)
}

/// The rule one render applies to all its rows; `None` while the setting is Off.
#[derive(Clone, Copy)]
pub(crate) struct RecentMarks {
    now: SystemTime,
    minutes: u64,
}

impl RecentMarks {
    pub(crate) fn current(cx: &App) -> Option<Self> {
        let minutes = cx.global::<Settings>().recent_changes.minutes()?;
        Some(Self { now: now(), minutes })
    }

    pub(crate) fn marks(self, e: &Entry) -> bool {
        e.modified.is_some_and(|m| is_recent(m, self.now, self.minutes))
    }

    /// The history icon after a row's name, explained by a tooltip; the row's label says "changed recently".
    /// Muted on purpose (T-378): the mark is a hint, not an alert.
    pub(crate) fn mark(self, path: &Path, p: &Palette) -> AnyElement {
        let tip = SharedString::from(self.tip());
        div()
            .id(SharedString::from(format!("recent-mark-{}", path.display())))
            .test_support()
            .flex_none()
            // Lucide 1.x ships the `history` glyph as `rotate-ccw-clock`.
            .child(icon("rotate-ccw-clock").xsmall().text_color(p.muted))
            .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx))
            .into_any_element()
    }

    pub(crate) fn tip(self) -> String {
        format!("Changed in the last {}", window_words(self.minutes))
    }
}

/// A window as people say it: minutes below an hour, hours from one hour on ("5 min", "1 hour", "4 hours").
pub(crate) fn window_words(minutes: u64) -> String {
    match minutes / 60 {
        0 => format!("{minutes} min"),
        1 => "1 hour".to_owned(),
        hours => format!("{hours} hours"),
    }
}

/// Within `minutes` of `now` on either side: a file stamped slightly ahead (a share's clock) is recent too,
/// one stamped far in the future is not.
fn is_recent(modified: SystemTime, now: SystemTime, minutes: u64) -> bool {
    let apart = now.duration_since(modified).unwrap_or_else(|ahead| ahead.duration());
    apart < Duration::from_secs(minutes * 60)
}

impl Workspace {
    /// Runs on the folder poll's tick: at most every `RECHECK` it re-renders, and only when a shown row's
    /// mark came or went since the last check. New and changed files re-render through their listing.
    pub(crate) fn recheck_recent_marks(&mut self, cx: &mut Context<Self>) {
        let now = now();
        // A clock set back counts as due, so the check restarts from the new time.
        if now.duration_since(self.recent_checked).is_ok_and(|since| since < RECHECK) {
            return;
        }
        let last = std::mem::replace(&mut self.recent_checked, now);
        let Some(minutes) = cx.global::<Settings>().recent_changes.minutes() else { return };
        let flipped = |e: &Entry| e.modified.is_some_and(|m| is_recent(m, last, minutes) != is_recent(m, now, minutes));
        let listed = self.visible_dirs().into_iter().filter_map(|d| self.cache.get(&d)).any(|l| l.entries.iter().any(flipped));
        if listed {
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{RecentMarks, is_recent, window_words};
    use std::time::{Duration, SystemTime};

    #[test]
    fn recent_is_within_the_window_on_either_side_of_now() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let minute = Duration::from_secs(60);
        assert!(is_recent(now - 14 * minute, now, 15));
        assert!(!is_recent(now - 15 * minute, now, 15), "the window's end is out");
        assert!(is_recent(now + minute, now, 15), "slightly ahead (a share's clock)");
        assert!(!is_recent(now + 16 * minute, now, 15), "far ahead");
    }

    #[test]
    fn the_tooltip_names_short_windows_in_minutes_and_long_ones_in_hours() {
        let tip = |minutes| RecentMarks { now: SystemTime::UNIX_EPOCH, minutes }.tip();
        assert_eq!(tip(15), "Changed in the last 15 min");
        assert_eq!(tip(60), "Changed in the last 1 hour");
        assert_eq!(tip(24 * 60), "Changed in the last 24 hours");
        assert_eq!(window_words(4 * 60), "4 hours");
    }

    #[test]
    fn the_history_glyph_is_bundled() {
        use gpui_kit::AssetSource as _;
        assert!(gpui_kit::assets::AllAssets.load("icons/rotate-ccw-clock.svg").unwrap().is_some(), "a missing icon draws nothing");
    }
}

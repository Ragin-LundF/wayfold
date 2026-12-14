//! The Accessibility > Display switches WayFold follows (TH-06, D8). Read-only; never saved into Settings.

use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSWorkspace, NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification};
use objc2_foundation::NSOperationQueue;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AccessibilityFlags {
    pub reduce_transparency: bool,
    pub increase_contrast: bool,
    pub reduce_motion: bool,
}

/// The current switches.
pub fn accessibility_flags() -> AccessibilityFlags {
    let workspace = NSWorkspace::sharedWorkspace();
    AccessibilityFlags {
        reduce_transparency: workspace.accessibilityDisplayShouldReduceTransparency(),
        increase_contrast: workspace.accessibilityDisplayShouldIncreaseContrast(),
        reduce_motion: workspace.accessibilityDisplayShouldReduceMotion(),
    }
}

/// Calls `changed` on the main thread after any of the switches changed, for the life of the app. AppKit holds the
/// change back while the app is inactive and posts it on return, after a window became active (T-535). The marker proves the call is on the main thread.
pub fn observe_accessibility_flags(_main_thread: MainThreadMarker, changed: impl Fn() + 'static) {
    let block = RcBlock::new(move |_| changed());
    // SAFETY: the name is AppKit's own constant; the main queue runs the non-Send block on the main thread, where it was made.
    unsafe {
        NSWorkspace::sharedWorkspace().notificationCenter().addObserverForName_object_queue_usingBlock(
            Some(NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification),
            None,
            Some(&NSOperationQueue::mainQueue()),
            &block,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Read-only: exercises the shared NSWorkspace and the three AppKit calls on the real system.
    #[test]
    fn accessibility_flags_read_without_panic() {
        let flags = accessibility_flags();
        assert_eq!(flags, accessibility_flags(), "two reads in a row agree");
    }
}

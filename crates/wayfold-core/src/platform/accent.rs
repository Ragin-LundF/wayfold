//! The highlight color picked in System Settings > Appearance (RD-04).

use objc2_core_foundation::{CFNumber, CFPreferencesCopyAppValue, CFString, kCFPreferencesAnyApplication};

/// The raw `AppleAccentColor` of the global domain: -1 Graphite, 0 Red … 6 Pink; `None` when unset
/// (Multicolor). Read-only. Not `NSUserDefaults integerForKey`: it reports an unset key as 0, Red.
pub fn accent_color() -> Option<i64> {
    let key = CFString::from_static_str("AppleAccentColor");
    // SAFETY: a constant CoreFoundation defines for the whole process lifetime.
    let any_app = unsafe { kCFPreferencesAnyApplication };
    CFPreferencesCopyAppValue(&key, any_app)?.downcast_ref::<CFNumber>()?.as_i64()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Read-only: exercises the CFPreferences ownership and number conversion on the real domain.
    #[test]
    fn accent_color_is_unset_or_a_known_value() {
        assert!(accent_color().is_none_or(|value| (-1..=6).contains(&value)));
    }
}

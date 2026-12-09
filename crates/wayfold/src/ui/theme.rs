//! Semantic theme tokens from 02-design.md. Components read roles, never literal colors.

use crate::app::settings_model::{Accent, Settings, UiSize};
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{App, Global, Hsla, rgb};
use wayfold_core::color;
use wayfold_core::git::Badge;

/// Interface text at 100 % (`UiSize::Small` since RD-23); gpui-component's Root makes it the window's rem size, so
/// every `text_*` style follows a change.
pub const BASE_FONT_SIZE: f32 = 13.;
const BASE_MONO_FONT_SIZE: f32 = 12.;

#[derive(Clone, Copy)]
pub struct Palette {
    pub canvas: Hsla,
    pub panel: Hsla,
    pub line: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    pub accent: Hsla,
    /// Text and icons on an accent fill (primary buttons).
    pub accent_fg: Hsla,
    pub selection: Hsla,
    pub warning: Hsla,
    pub danger: Hsla,
    /// Done states (an agent's finished turn, Q-155).
    pub success: Hsla,
    pub hover: Hsla,
    pub control: Hsla,
    /// Strength of a colored tab's tag tint over `control`: (inactive, active) (TB-01). Dark mode stays lighter,
    /// so the title keeps 4.5:1.
    pub tab_tints: (f32, f32),
}

impl Global for Palette {}

impl Palette {
    /// The palette of a mode, with `accent` and its tints (selection, hover) taken from the chosen highlight color.
    pub fn new(dark: bool, accent: Accent) -> Self {
        let (canvas, (selection_alpha, hover_alpha)) = if dark { (0x15181d, (0.30, 0.18)) } else { (0xffffff, (0.22, 0.10)) };
        let accent = accent_rgb(accent, dark);
        let tint = |alpha| rgb(color::blend(accent, canvas, alpha)).into();
        let neutral = |light_rgb: u32, dark_rgb: u32| rgb(if dark { dark_rgb } else { light_rgb }).into();
        Self {
            canvas: rgb(canvas).into(),
            panel: neutral(0xf3f4f6, 0x1d2128),
            line: neutral(0xd7dbe1, 0x303641),
            // Light text and muted are checked against WCAG AA.
            text: neutral(0x1b1f24, 0xe5e9f0),
            muted: neutral(0x5b6472, 0x98a3b4),
            accent: rgb(accent).into(),
            accent_fg: rgb(color::text_on(accent, 0xffffff, 0x15181d)).into(),
            selection: tint(selection_alpha),
            warning: neutral(0x8a5a00, 0xe6b86b),
            danger: neutral(0xb42318, 0xef6464),
            success: neutral(0x17692e, 0x6fcf97),
            hover: tint(hover_alpha),
            control: neutral(0xffffff, 0x242933),
            tab_tints: if dark { (0.15, 0.32) } else { (0.22, 0.45) },
        }
    }
}

/// The highlight color of a preset in light or dark mode. Every value contrasts at least 4.5:1 with that mode's
/// canvas and panel. Pass `System` through `resolve_accent` first; on its own it is Blue.
pub fn accent_rgb(accent: Accent, dark: bool) -> u32 {
    let (light, dark_rgb) = match accent {
        Accent::System | Accent::Blue => (0x2563c9, 0x78a9ff),
        Accent::Purple => (0x7c3fc4, 0xb79cff),
        Accent::Pink => (0xc0307a, 0xff8ac4),
        Accent::Red => (0xc22a2a, 0xff8080),
        Accent::Orange => (0xb35300, 0xffa257),
        Accent::Yellow => (0x8a6a00, 0xf2cf4a),
        Accent::Green => (0x1d7a3a, 0x6fd08f),
        Accent::Graphite => (0x5f6670, 0xaab1bb),
    };
    if dark { dark_rgb } else { light }
}

/// The preset macOS's raw `AppleAccentColor` maps to (RD-04). Mapping to our presets keeps their contrast
/// guarantees. Unset (Multicolor) and unknown values are Blue.
pub fn accent_from_system(value: Option<i64>) -> Accent {
    match value {
        Some(-1) => Accent::Graphite,
        Some(0) => Accent::Red,
        Some(1) => Accent::Orange,
        Some(2) => Accent::Yellow,
        Some(3) => Accent::Green,
        Some(5) => Accent::Purple,
        Some(6) => Accent::Pink,
        _ => Accent::Blue,
    }
}

#[cfg(test)]
thread_local! {
    /// The raw `AppleAccentColor` test builds see instead of the real one; unset is Multicolor.
    pub(crate) static TEST_SYSTEM_ACCENT: std::cell::Cell<Option<i64>> = const { std::cell::Cell::new(None) };
}

fn read_system_accent() -> Accent {
    #[cfg(test)]
    let raw = TEST_SYSTEM_ACCENT.get();
    #[cfg(not(test))]
    let raw = wayfold_core::platform::accent_color();
    accent_from_system(raw)
}

/// The preset `Accent::System` stood for at the last `apply`.
#[derive(Clone, Copy)]
struct SystemAccent(Accent);

impl Global for SystemAccent {}

/// `accent`, with `System` replaced by the macOS accent's preset as read by the last `apply`.
pub fn resolve_accent(accent: Accent, cx: &App) -> Accent {
    match accent {
        Accent::System => cx.try_global::<SystemAccent>().map_or(Accent::Blue, |system| system.0),
        preset => preset,
    }
}

/// Re-applies the theme when the macOS accent changed since the last `apply`, also under a preset, so the
/// System swatch shows the new color. Called when a WayFold window becomes active; there is no live observer.
pub fn follow_system_accent(cx: &mut App) {
    let system = read_system_accent();
    if system != resolve_accent(Accent::System, cx) {
        apply_with_system(system, cx);
    }
}

pub fn palette(cx: &App) -> Palette {
    *cx.global::<Palette>()
}

/// Scale of the interface text (R18, RD-23). Large stays at 125 %: rows keep fixed heights and must not clip.
pub fn ui_scale(size: UiSize) -> f32 {
    match size {
        UiSize::Small => 1.,
        UiSize::Standard => 1.15,
        UiSize::Large => 1.25,
    }
}

/// Applies the theme and interface text size of the `Settings` global to the app and to
/// gpui-component's theme, so inputs, dialogs and menus match in every window.
pub fn apply(cx: &mut App) {
    apply_with_system(read_system_accent(), cx);
}

fn apply_with_system(system: Accent, cx: &mut App) {
    cx.set_global(SystemAccent(system));
    let settings = cx.global::<Settings>();
    let (dark, scale) = (!settings.light_theme, ui_scale(settings.ui_size));
    let p = Palette::new(dark, resolve_accent(settings.accent, cx));
    cx.set_global(p);
    Theme::change(if dark { ThemeMode::Dark } else { ThemeMode::Light }, None, cx);
    Theme::update(cx, |t| {
        t.font_size = gpui_kit::px(BASE_FONT_SIZE * scale);
        t.mono_font_size = gpui_kit::px(BASE_MONO_FONT_SIZE * scale);
        t.background = p.canvas;
        t.foreground = p.text;
        t.border = p.line;
        t.input = p.line;
        t.muted = p.panel;
        t.muted_foreground = p.muted;
        t.primary = p.accent;
        t.primary_hover = p.accent.opacity(0.85);
        t.primary_active = p.accent.opacity(0.75);
        // Buttons read their own fields, which otherwise keep the stock theme's neutral primary.
        t.button_primary = t.primary;
        t.button_primary_hover = t.primary_hover;
        t.button_primary_active = t.primary_active;
        t.primary_foreground = p.accent_fg;
        t.button_primary_foreground = p.accent_fg;
        t.ring = p.accent;
        // Stock gpui-component blues that would ignore the highlight color; the alphas are the stock ones.
        t.drag_border = p.accent;
        t.drop_target = p.accent.opacity(if dark { 0.10 } else { 0.25 });
        t.list_active_border = p.accent;
        t.list_highlight_foreground = p.accent;
        t.popover = p.panel;
        t.popover_foreground = p.text;
        t.accent = p.hover;
        t.accent_foreground = p.text;
        t.list_active = p.selection;
        t.list_hover = p.hover;
        t.selection = p.selection;
        t.secondary = p.control;
        t.secondary_hover = p.hover;
        t.secondary_foreground = p.text;
        t.warning = p.warning;
        t.danger = p.danger;
        t.progress_bar = p.accent;
        t.tab_bar = p.panel;
        t.sidebar = p.panel;
        t.title_bar = p.panel;
        t.status_bar = p.panel;
    });
}

/// The seven Finder tag colors (v0.3). Finder stores tags by name with a color index.
pub const TAGS: [(&str, u32); 7] = [
    ("Red", 0xef6464),
    ("Orange", 0xf49b50),
    ("Yellow", 0xeac54b),
    ("Green", 0x65c786),
    ("Blue", 0x68a5ef),
    ("Purple", 0xb28ae6),
    ("Gray", 0x9da5af),
];

/// Dot color for a Finder color index (names are localized, the index is not).
pub fn tag_color(color: u8) -> Option<Hsla> {
    TAGS.iter().find(|(n, _)| wayfold_core::fs::tags::color_index(n) == Some(color)).map(|(_, c)| rgb(*c).into())
}

/// English name of a Finder color index ("Blue"), as the tab color menu shows it (TB-01).
pub fn tag_color_name(color: u8) -> Option<&'static str> {
    TAGS.iter().map(|(n, _)| *n).find(|n| wayfold_core::fs::tags::color_index(n) == Some(color))
}

/// Background of a tab (TB-01): a tint of its tag color, stronger on the active tab; uncolored tabs keep
/// `selection` (active) and `control`.
pub fn tab_bg(color: Option<u8>, active: bool, p: &Palette) -> Hsla {
    let Some(tag) = color.and_then(tag_color) else { return if active { p.selection } else { p.control } };
    p.control.blend(tag.opacity(if active { p.tab_tints.1 } else { p.tab_tints.0 }))
}

/// Fill of a git status badge (NW-08); its letter is drawn in `canvas`, so the letter contrasts with the fill
/// as the fill does with the canvas, on any row background (selection, hover, tag tint).
pub fn git_badge_color(badge: Badge, p: &Palette) -> Hsla {
    match badge {
        Badge::Modified => p.warning,
        Badge::Added | Badge::Untracked => p.success,
        Badge::Deleted | Badge::Conflict => p.danger,
        Badge::Renamed => p.muted,
    }
}

// Layout tokens (02-design.md "Layout").
pub const SIDEBAR_W: f32 = 180.;
pub const TOOLBAR_H: f32 = 44.;
pub const TABSTRIP_H: f32 = 34.;
pub const HEADER_H: f32 = 28.;
/// Title bar of a pane (preview, terminal, transfer queue, search results): room for default-size (26 pt) buttons.
pub const PANE_HEADER_H: f32 = 36.;
pub const ROW_H: f32 = 30.;
pub const STATUS_H: f32 = 26.;
/// Height the status bar is drawn with.
pub const STATUS_BAR_H: f32 = STATUS_H + 4.;
pub const PREVIEW_W: f32 = 320.;
pub const TERMINAL_H: f32 = 200.;
pub const QUEUE_H: f32 = 260.;
pub const NARROW_W: f32 = 900.;
/// The file list keeps at least this width beside (or under) the side pane, and each split pane too.
pub const MIN_LIST_W: f32 = 240.;
/// The action strip between the split panes (RD-16).
pub const STRIP_W: f32 = 68.;

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::Rgba;

    const PRESETS: [Accent; 8] =
        [Accent::Blue, Accent::Purple, Accent::Pink, Accent::Red, Accent::Orange, Accent::Yellow, Accent::Green, Accent::Graphite];

    fn to_rgb(color: Hsla) -> u32 {
        let c = Rgba::from(color);
        [c.r, c.g, c.b].into_iter().fold(0, |rgb, v| rgb << 8 | (v * 255.).round() as u32)
    }

    fn contrast(a: Hsla, b: Hsla) -> f64 {
        color::contrast_ratio(to_rgb(a), to_rgb(b))
    }

    #[test]
    fn every_preset_stays_readable_in_both_modes() {
        for accent in PRESETS {
            for dark in [false, true] {
                let p = Palette::new(dark, accent);
                let case = format!("{accent:?} dark={dark}");
                assert!(contrast(p.accent, p.canvas) >= 4.5, "{case}: accent on canvas");
                assert!(contrast(p.accent, p.panel) >= 4.5, "{case}: accent on panel");
                assert!(contrast(p.accent_fg, p.accent) >= 4.5, "{case}: text on accent");
                assert!(contrast(p.text, p.selection) >= 4.5, "{case}: text on selection");
                assert!(contrast(p.muted, p.selection) >= 3.0, "{case}: muted on selection");
            }
        }
    }

    #[test]
    fn colored_tabs_keep_their_title_readable_and_the_active_one_stands_out() {
        for accent in PRESETS {
            for dark in [false, true] {
                let p = Palette::new(dark, accent);
                for (name, _) in TAGS {
                    let color = wayfold_core::fs::tags::color_index(name);
                    let (inactive, active) = (tab_bg(color, false, &p), tab_bg(color, true, &p));
                    for (tab, bg) in [("inactive", inactive), ("active", active)] {
                        let ratio = contrast(p.text, bg);
                        assert!(ratio >= 4.5, "{accent:?} dark={dark} {name}: title on {tab} tab {ratio:.2}");
                    }
                    assert_ne!(to_rgb(inactive), to_rgb(active), "{accent:?} dark={dark} {name}: active tab differs");
                }
            }
        }
    }

    #[test]
    fn git_badge_letters_stay_readable_in_both_modes() {
        let badges = [Badge::Modified, Badge::Added, Badge::Deleted, Badge::Renamed, Badge::Untracked, Badge::Conflict];
        for accent in PRESETS {
            for dark in [false, true] {
                let p = Palette::new(dark, accent);
                for badge in badges {
                    let ratio = contrast(p.canvas, git_badge_color(badge, &p));
                    assert!(ratio >= 4.5, "{accent:?} dark={dark} {badge:?}: letter on fill {ratio:.2}");
                }
                assert_eq!(git_badge_color(Badge::Renamed, &p), p.muted, "T366-D1: Renamed is no accent-coloured mark");
            }
        }
    }

    #[test]
    fn blue_keeps_todays_look() {
        // (dark, accent, selection, hover) before RD-02.
        for (dark, accent, selection, hover) in [(false, 0x2563c9, 0xcfe0fb, 0xe8eef8), (true, 0x78a9ff, 0x283e60, 0x263243)] {
            let p = Palette::new(dark, Accent::Blue);
            assert_eq!(p.accent, rgb(accent).into(), "dark={dark}");
            for (role, now, before) in [("selection", p.selection, selection), ("hover", p.hover, hover)] {
                let now = to_rgb(now);
                let drift = [16, 8, 0].map(|s| (now >> s & 0xff).abs_diff(before >> s & 0xff));
                assert!(drift.iter().all(|d| *d <= 12), "dark={dark} {role}: {now:06x} vs {before:06x}");
            }
            // The text on primary buttons stays what it was: the canvas color.
            assert_eq!(p.accent_fg, p.canvas, "dark={dark}");
        }
    }

    #[test]
    fn the_macos_accent_maps_to_our_presets_and_unset_is_blue() {
        let presets =
            [Accent::Graphite, Accent::Red, Accent::Orange, Accent::Yellow, Accent::Green, Accent::Blue, Accent::Purple, Accent::Pink];
        for (raw, preset) in (-1..=6).zip(presets) {
            assert_eq!(accent_from_system(Some(raw)), preset, "AppleAccentColor {raw}");
        }
        // Unset is Multicolor, not 0 (Red) as `NSUserDefaults integerForKey` would report it.
        for raw in [None, Some(-2), Some(7), Some(i64::MAX)] {
            assert_eq!(accent_from_system(raw), Accent::Blue, "{raw:?}");
        }
    }
}

//! Semantic theme tokens from 02-design.md. Components read roles, never literal colors.

use crate::app::settings_model::{Accent, BackgroundVeil, Settings, Theme, UiSize};
use gpui_kit::component::{Theme as ComponentTheme, ThemeMode};
use gpui_kit::{App, Global, Hsla, rgb, rgba};
use wayfold_core::color;
use wayfold_core::git::Badge;
use wayfold_core::platform::AccessibilityFlags;

/// Interface text at 100 % (`UiSize::Small` since RD-23); gpui-component's Root makes it the window's rem size, so
/// every `text_*` style follows a change.
pub const BASE_FONT_SIZE: f32 = 13.;
const BASE_MONO_FONT_SIZE: f32 = 12.;

#[derive(Clone, Copy)]
pub struct Palette {
    /// The window background behind every surface ("Base" in the design guide).
    pub canvas: Hsla,
    /// The opaque file surface.
    pub paper: Hsla,
    /// Translucent inspector material: `paper` at 60 % over the artwork, opaque with Increase contrast.
    pub glass: Hsla,
    /// The keyboard focus ring.
    pub focus: Hsla,
    pub panel: Hsla,
    pub line: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    /// Secondary text in the sidebar, over the window's artwork: `muted`, shifted until it reaches 4.5:1 on the
    /// artwork's least readable spot there too (TH-17 M3).
    pub sidebar_muted: Hsla,
    pub accent: Hsla,
    /// Text and icons on an accent fill (primary buttons).
    pub accent_fg: Hsla,
    pub selection: Hsla,
    /// Accent text on `selection` (the current sidebar row, TH-17 N2): the accent, shifted where it would miss 4.5:1.
    pub accent_on_selection: Hsla,
    /// The 1 pt inset stroke around a selected row: accent at 14 %.
    pub selection_stroke: Hsla,
    pub warning: Hsla,
    pub danger: Hsla,
    /// Done states (an agent's finished turn, Q-155).
    pub success: Hsla,
    pub hover: Hsla,
    pub control: Hsla,
    /// Strength of a colored tab's tag tint over `control`: (inactive, active) (TB-01). Dark mode stays lighter,
    /// so the title keeps 4.5:1.
    pub tab_tints: (f32, f32),
    /// The `TAGS` colors in their order, readable (≥ 3:1) on `canvas` and `paper`, where dots are painted.
    tags: [Hsla; 7],
}

impl Global for Palette {}

impl Palette {
    /// The palette of a theme with the chosen highlight color. Accent, muted text and tag dots are darkened (light
    /// themes) or lightened (dark themes) just enough to stay readable on the theme's surfaces (TH-Q16).
    /// `contrast` (R5): opaque glass, separators of text at 45 % and secondary text in the primary color.
    pub fn new(theme: Theme, accent: Accent, contrast: bool) -> Self {
        Self::with_veil(theme, accent, contrast, custom_veil(theme, BackgroundVeil::default()))
    }

    /// [`Palette::new`] with sidebar text fitted to a custom background under `veil` (a [`custom_veil`]).
    pub fn with_veil(theme: Theme, accent: Accent, contrast: bool, veil: f32) -> Self {
        let dark = !theme.is_light();
        let colors = ThemeColors::of(theme);
        let surfaces = [colors.base, colors.paper];
        let accent = match accent {
            Accent::ThemeDefault => colors.accent,
            preset => accent_rgb(preset, dark),
        };
        let accent = readable(accent, &surfaces, 4.5, dark);
        let neutral = |light_rgb: u32, dark_rgb: u32| rgb(if dark { dark_rgb } else { light_rgb }).into();
        let paper: Hsla = rgb(colors.paper).into();
        let text: Hsla = rgb(colors.text).into();
        let muted = readable(colors.muted, &surfaces, 4.5, dark);
        let selection = color::blend(accent, colors.paper, 0.13);
        Self {
            canvas: rgb(colors.base).into(),
            paper,
            glass: if contrast { paper } else { paper.opacity(0.6) },
            focus: rgb(accent).into(),
            panel: rgb(colors.base).into(),
            line: if contrast { text.opacity(0.45) } else { rgba(colors.line).into() },
            text,
            muted: if contrast { text } else { rgb(muted).into() },
            sidebar_muted: if contrast { text } else { rgb(readable(muted, &colors.sidebar_surfaces(dark, veil), FIT_RATIO, dark)).into() },
            accent: rgb(accent).into(),
            accent_fg: rgb(color::text_on(accent, 0xffffff, 0x15181d)).into(),
            selection: rgb(selection).into(),
            accent_on_selection: rgb(readable(accent, &[selection], 4.5, dark)).into(),
            selection_stroke: Hsla::from(rgb(accent)).opacity(0.14),
            warning: neutral(0x8a5a00, 0xe6b86b),
            danger: neutral(0xb42318, 0xef6464),
            success: neutral(0x17692e, 0x6fcf97),
            hover: rgb(color::blend(colors.text, colors.paper, 0.06)).into(),
            control: paper,
            tab_tints: if dark { (0.15, 0.32) } else { (0.22, 0.45) },
            tags: TAGS.map(|(_, tag)| rgb(readable(tag, &surfaces, 3.0, dark)).into()),
        }
    }
}

/// `rgb` mixed toward black (light themes) or white (dark themes) in 1 % steps until it reaches `ratio` against
/// every surface; hue stays, and an already readable color is returned unchanged.
fn readable(rgb: u32, surfaces: &[u32], ratio: f64, dark: bool) -> u32 {
    let target = if dark { 0xffffff } else { 0x000000 };
    (0..=100)
        .map(|step| color::blend(target, rgb, f64::from(step) / 100.))
        .find(|&c| surfaces.iter().all(|&s| color::contrast_ratio(c, s) >= ratio))
        .unwrap_or(target)
}

/// A theme's row of the design guide's color table, plus the prototype's separator (RGBA). The theme's mist
/// veil is baked into the artwork JPEGs by scripts/render-artwork.sh.
struct ThemeColors {
    base: u32,
    paper: u32,
    text: u32,
    muted: u32,
    accent: u32,
    line: u32,
    /// The artwork's least readable spot behind the sidebar (darkest in light themes, lightest in dark ones), mist
    /// included; a test keeps it in step with the JPEGs.
    sidebar_art: u32,
}

impl ThemeColors {
    fn of(theme: Theme) -> Self {
        let (base, paper, text, muted, accent) = match theme {
            Theme::Glacier => (0xeaf1ff, 0xfbfcff, 0x172038, 0x59657d, 0x2759d5),
            Theme::Ink => (0x121924, 0x181f2b, 0xf3f5fc, 0xa9b5cb, 0x90c7ff),
            Theme::Linen => (0xe9e3da, 0xfffdf7, 0x322f29, 0x72685e, 0xb43d18),
            Theme::Jade => (0xd9ebe5, 0xfbfffa, 0x16312c, 0x4b6a61, 0x007362),
            Theme::Dusk => (0x291b31, 0x2b2034, 0xfff6ee, 0xd0bcca, 0xffb18e),
            Theme::Graphite => (0x161616, 0x242424, 0xfafafa, 0xbcbcbc, 0xeeeeee),
        };
        let line = match theme {
            Theme::Linen => 0x38200222,
            _ if theme.is_light() => 0x14295b19,
            _ => 0xd1dfff21,
        };
        let sidebar_art = match theme {
            Theme::Glacier => 0xb5aefe,
            Theme::Ink => 0x4c4f5a,
            Theme::Linen => 0xddcfb8,
            Theme::Jade => 0x7dc1bb,
            Theme::Dusk => 0x6f6674,
            Theme::Graphite => 0x3b3b3b,
        };
        Self { base, paper, text, muted, accent, line, sidebar_art }
    }
}

impl ThemeColors {
    /// What sidebar text can sit on: the artwork's worst spot, and the worst custom background under `veil`. Text
    /// is fitted to [`FIT_RATIO`] there.
    fn sidebar_surfaces(&self, dark: bool, veil: f32) -> [u32; 2] {
        [self.sidebar_art, self.veiled_worst_image(dark, veil)]
    }

    /// The least readable custom background, a black (light themes) or white (dark themes) image, under `veil` of
    /// the base.
    fn veiled_worst_image(&self, dark: bool, veil: f32) -> u32 {
        color::blend(self.base, if dark { 0xffffff } else { 0x000000 }, f64::from(veil))
    }
}

/// Text over the window's background is fitted to 4.6:1, a margin over 4.5 for decoders that differ by a few
/// hundredths.
const FIT_RATIO: f64 = 4.6;

/// How much of the theme's base covers a custom background (the built-in mists are 74–93 % at the edges): the chosen
/// veil, raised in 1 % steps where the theme's text would not reach 4.5:1 on any image under it (Dusk at 60 %), so
/// a lighter veil never costs readability (TH-17 N14).
pub fn custom_veil(theme: Theme, veil: BackgroundVeil) -> f32 {
    let colors = ThemeColors::of(theme);
    let dark = !theme.is_light();
    (veil.percent()..=100)
        .map(|percent| f32::from(percent) / 100.)
        .find(|&v| color::contrast_ratio(colors.text, colors.veiled_worst_image(dark, v)) >= FIT_RATIO)
        .unwrap_or(1.)
}

/// A theme's own highlight color (`Accent::ThemeDefault`) before `Palette::new` adjusts it for contrast.
pub fn theme_accent_rgb(theme: Theme) -> u32 {
    ThemeColors::of(theme).accent
}

/// The highlight color of a preset in light or dark mode: the prototype's tones for Blue, Purple, Pink, Orange and
/// Teal, the earlier ones for the rest. `Palette::new` adjusts it per theme to ≥ 4.5:1 on paper and base, and
/// resolves `ThemeDefault` to the theme's own accent. Pass `System` through `resolve_accent` first; on its own, and
/// `ThemeDefault` here, are Blue.
pub fn accent_rgb(accent: Accent, dark: bool) -> u32 {
    let (light, dark_rgb) = match accent {
        Accent::ThemeDefault | Accent::System | Accent::Blue => (0x2350d0, 0x8dbafd),
        Accent::Purple => (0x7334bd, 0xcab1ff),
        Accent::Pink => (0xba2955, 0xff9fbe),
        Accent::Red => (0xc22a2a, 0xff8080),
        Accent::Orange => (0xa54014, 0xffb478),
        Accent::Yellow => (0x8a6a00, 0xf2cf4a),
        Accent::Green => (0x1d7a3a, 0x6fd08f),
        Accent::Graphite => (0x5f6670, 0xaab1bb),
        Accent::Teal => (0x007163, 0x71dfcc),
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
    /// The Accessibility > Display switches test builds see instead of the real ones (TH-06); all off.
    pub(crate) static TEST_SYSTEM_FLAGS: std::cell::Cell<AccessibilityFlags> = const {
        std::cell::Cell::new(AccessibilityFlags { reduce_transparency: false, increase_contrast: false, reduce_motion: false })
    };
}

fn read_system() -> SystemLook {
    #[cfg(test)]
    let (raw, flags) = (TEST_SYSTEM_ACCENT.get(), TEST_SYSTEM_FLAGS.get());
    #[cfg(not(test))]
    let (raw, flags) = (wayfold_core::platform::accent_color(), wayfold_core::platform::accessibility_flags());
    SystemLook { accent: accent_from_system(raw), flags }
}

/// The macOS settings the last `apply` read (D8): the preset `Accent::System` stood for and the accessibility
/// switches. Never written into `Settings`.
#[derive(Clone, Copy, PartialEq)]
struct SystemLook {
    accent: Accent,
    flags: AccessibilityFlags,
}

impl Global for SystemLook {}

fn system_flags(cx: &App) -> AccessibilityFlags {
    cx.try_global::<SystemLook>().map(|system| system.flags).unwrap_or_default()
}

/// `accent`, with `System` replaced by the macOS accent's preset as read by the last `apply`.
pub fn resolve_accent(accent: Accent, cx: &App) -> Accent {
    match accent {
        Accent::System => cx.try_global::<SystemLook>().map_or(Accent::Blue, |system| system.accent),
        preset => preset,
    }
}

/// Increase contrast in effect: the setting or the macOS switch (TH-06).
pub fn increase_contrast(cx: &App) -> bool {
    cx.global::<Settings>().increase_contrast || system_flags(cx).increase_contrast
}

/// Whether the window shows the flat base instead of the background artwork (TH-05/06): artwork off, Increase
/// contrast or the macOS Reduce Transparency switch.
pub fn flat_window(cx: &App) -> bool {
    !cx.global::<Settings>().background_art || increase_contrast(cx) || system_flags(cx).reduce_transparency
}

/// Re-applies the theme when the macOS accent or accessibility switches changed since the last `apply`, also under
/// a preset, so the System swatch shows the new color. Called when a WayFold window becomes active and when macOS
/// reports a changed accessibility switch ([`watch_system`]).
pub fn follow_system(cx: &mut App) {
    let system = read_system();
    if cx.try_global::<SystemLook>() != Some(&system) {
        apply_with_system(system, cx);
    }
}

/// Follows the Accessibility > Display switches as macOS reports them. Needed besides the activation check: AppKit
/// updates the switches only after the app is active again, so that check alone can read the old values.
pub fn watch_system(main_thread: wayfold_core::platform::MainThreadMarker, cx: &mut App) {
    let (changed, changes) = async_channel::unbounded::<()>();
    wayfold_core::platform::observe_accessibility_flags(main_thread, move || {
        let _ = changed.try_send(());
    });
    cx.spawn(async move |cx| {
        while changes.recv().await.is_ok() {
            cx.update(follow_system);
        }
    })
    .detach();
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

/// Height of a file row in list and columns (R10, TH-Q10, TH-C2): 46 pt, 34 pt with Compact rows, at the Standard
/// text size, scaling with the text size from there. The one metric for row layout, scroll and paging.
pub fn file_row_h(settings: &Settings) -> f32 {
    let base = if settings.compact_rows { 34. } else { 46. };
    (base * ui_scale(settings.ui_size) / ui_scale(UiSize::Standard)).round()
}

/// Height of a Folders / Files heading line in the icon view (T-544): 32 pt at the Standard text size, scaling with it.
pub fn icon_heading_h(settings: &Settings) -> f32 {
    (32. * ui_scale(settings.ui_size) / ui_scale(UiSize::Standard)).round()
}

/// Side of a file row's visual (folder illustration, page icon): 74 % of the row, at most 40 pt (guide, "List").
pub fn file_visual_size(row_h: f32) -> f32 {
    (row_h * 0.74).min(40.).round()
}

/// Applies the theme and interface text size of the `Settings` global to the app and to
/// gpui-component's theme, so inputs, dialogs and menus match in every window.
pub fn apply(cx: &mut App) {
    apply_with_system(read_system(), cx);
}

fn apply_with_system(system: SystemLook, cx: &mut App) {
    cx.set_global(system);
    // Base transitions, springs and reveals consult this flag.
    cx.set_reduce_motion(system.flags.reduce_motion);
    let settings = cx.global::<Settings>();
    let (dark, scale) = (!settings.theme.is_light(), ui_scale(settings.ui_size));
    // Without a custom background the veil is the default one, so sidebar text keeps its usual shade.
    let veil = if settings.custom_background.is_some() { settings.background_veil } else { BackgroundVeil::default() };
    let veil = custom_veil(settings.theme, veil);
    let p = Palette::with_veil(settings.theme, resolve_accent(settings.accent, cx), increase_contrast(cx), veil);
    cx.set_global(p);
    ComponentTheme::change(if dark { ThemeMode::Dark } else { ThemeMode::Light }, None, cx);
    ComponentTheme::update(cx, |t| {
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
        t.ring = p.focus;
        // The off track sits on paper (Settings) and must reach 3:1 there; muted text does in every theme.
        t.switch = p.muted;
        // Stock gpui-component blues that would ignore the highlight color; the alphas are the stock ones.
        t.drag_border = p.accent;
        t.drop_target = p.accent.opacity(if dark { 0.10 } else { 0.25 });
        t.list_active_border = p.accent;
        t.list_highlight_foreground = p.accent;
        t.popover = p.paper;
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

/// Dot color for a Finder color index in this palette (names are localized, the index is not).
pub fn tag_color(color: u8, p: &Palette) -> Option<Hsla> {
    TAGS.iter().position(|(n, _)| wayfold_core::fs::tags::color_index(n) == Some(color)).map(|ix| p.tags[ix])
}

/// English name of a Finder color index ("Blue"), as the tab color menu shows it (TB-01).
pub fn tag_color_name(color: u8) -> Option<&'static str> {
    TAGS.iter().map(|(n, _)| *n).find(|n| wayfold_core::fs::tags::color_index(n) == Some(color))
}

/// Background of a tab (TB-01): a tint of its tag color, stronger on the active tab; uncolored tabs keep
/// `selection` (active) and `control`.
pub fn tab_bg(color: Option<u8>, active: bool, p: &Palette) -> Hsla {
    let Some(tag) = color.and_then(|c| tag_color(c, p)) else { return if active { p.selection } else { p.control } };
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
/// Windows this high or lower take the short title bar and footer (TH-Q24, TH-C3).
pub const SHORT_WINDOW_H: f32 = 740.;

/// Height of the window's title bar (TH-Q24): 62 pt, 51 pt in a short window.
pub fn title_bar_h(viewport_h: f32) -> f32 {
    if viewport_h <= SHORT_WINDOW_H { 51. } else { 62. }
}

/// Height of the footer action bar (TH-C3): 50 pt, 42 pt in a short window.
pub fn footer_h(viewport_h: f32) -> f32 {
    if viewport_h <= SHORT_WINDOW_H { 42. } else { 50. }
}

/// Sidebar width until the user drags one (TH-C1): 16.9 % of the window, 197 to 276 pt.
pub fn default_sidebar_w(viewport_w: f32) -> f32 {
    (viewport_w * 0.169).round().clamp(197., 276.)
}

/// Tabular (same-width) figures, so sizes and counts line up in a column (guide: type).
pub fn tabular_figures() -> gpui_kit::FontFeatures {
    // One shared list: every visible row asks each frame.
    static TNUM: std::sync::LazyLock<gpui_kit::FontFeatures> =
        std::sync::LazyLock::new(|| gpui_kit::FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)])));
    TNUM.clone()
}

/// Added to a file row's half-rem gap between thumbnail and name: the guide's 12 pt there at the Standard text size,
/// scaling with it.
pub const NAME_EXTRA_GAP_REMS: f32 = 0.3;

/// The active view segment (TH-17 N16): a text tint, and an edge of text that reaches 3:1 on paper in the dark
/// themes, where the stock grey segment was lost (Kreta asked 24 %, which stays near 2:1).
pub const SEGMENT_FILL: f32 = 0.12;
pub const SEGMENT_EDGE: f32 = 0.36;

/// A browser pane's topline: tabs (2 pt underline included), view switcher and filter (TH-08).
pub const TABSTRIP_H: f32 = 53.;
/// A browser pane's path row: Back/Forward, crumbs, edit path and view options.
pub const PATH_ROW_H: f32 = 47.;
/// A browser pane's status row.
pub const PANE_STATUS_H: f32 = 37.;
/// Corner radius of the browser's file surface (Glide).
pub const SURFACE_RADIUS: f32 = 18.;
/// Room between the sidebar and the first file surface.
pub const SURFACE_GAP: f32 = 11.;
/// Room between the last file surface and the window's right edge.
pub const SURFACE_INSET: f32 = 13.;
pub const HEADER_H: f32 = 28.;
/// Title bar of a pane (preview, terminal, transfer queue, search results): room for default-size (26 pt) buttons.
pub const PANE_HEADER_H: f32 = 36.;
pub const ROW_H: f32 = 30.;
pub const STATUS_H: f32 = 26.;
pub const PREVIEW_W: f32 = 320.;
pub const TERMINAL_H: f32 = 200.;
pub const QUEUE_H: f32 = 260.;
/// Corner radius of the terminal and queue cards under the browser (the prototype's console, TH-16).
pub const BOTTOM_PANE_RADIUS: f32 = 14.;
pub const NARROW_W: f32 = 900.;
/// The file list keeps at least this width beside (or under) the side pane, and each split pane too.
pub const MIN_LIST_W: f32 = 240.;
/// The action strip between the split panes (RD-16): one column of small icon buttons (TH-14).
pub const STRIP_W: f32 = 36.;

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::Rgba;

    #[test]
    fn file_rows_are_46_and_34_pt_at_the_standard_text_size_and_scale_from_there() {
        let row_h = |ui_size, compact_rows| file_row_h(&Settings { ui_size, compact_rows, ..Settings::default() });
        assert_eq!((row_h(UiSize::Standard, false), row_h(UiSize::Standard, true)), (46., 34.));
        assert_eq!((row_h(UiSize::Small, false), row_h(UiSize::Small, true)), (40., 30.));
        assert_eq!((row_h(UiSize::Large, false), row_h(UiSize::Large, true)), (50., 37.));
    }

    #[test]
    fn title_bar_and_footer_are_short_up_to_740_pt() {
        assert_eq!((title_bar_h(740.), footer_h(740.)), (51., 42.));
        assert_eq!((title_bar_h(741.), footer_h(741.)), (62., 50.));
    }

    const PRESETS: [Accent; 9] = [
        Accent::Blue,
        Accent::Purple,
        Accent::Pink,
        Accent::Red,
        Accent::Orange,
        Accent::Yellow,
        Accent::Green,
        Accent::Graphite,
        Accent::Teal,
    ];

    fn to_rgb(color: Hsla) -> u32 {
        let c = Rgba::from(color);
        [c.r, c.g, c.b].into_iter().fold(0, |rgb, v| rgb << 8 | (v * 255.).round() as u32)
    }

    fn contrast(a: Hsla, b: Hsla) -> f64 {
        color::contrast_ratio(to_rgb(a), to_rgb(b))
    }

    /// TH-17 M3: secondary sidebar text reaches 4.5:1 on every text-sized patch of the artwork the sidebar can cover,
    /// between title bar and footer, in every theme. The widest share is a stored maximum width in the narrowest window
    /// that keeps it (narrower ones take the slim sidebar).
    #[test]
    fn sidebar_muted_text_is_readable_on_the_artwork_behind_the_sidebar() {
        use crate::ui::shell::pane_resize::SIDEBAR_MAX_W;
        use gpui_kit::AssetSource as _;
        use image::GenericImageView as _;
        // About one 12 pt text line in the 2400 px artwork stretched over a 1360 pt window.
        const BLOCK: u32 = 24;
        for theme in Theme::ALL {
            let p = Palette::new(theme, Accent::ThemeDefault, false);
            let bytes = crate::assets::Assets.load(crate::assets::artwork(theme)).unwrap().expect("artwork");
            let art = image::load_from_memory(&bytes).expect("decodes").to_rgb8();
            let (w, h) = art.dimensions();
            let share = SIDEBAR_MAX_W / NARROW_W;
            let (top, bottom, right) = ((h as f32 * 0.07) as u32, (h as f32 * 0.94) as u32, (w as f32 * share) as u32);
            for y in (top..bottom).step_by(BLOCK as usize) {
                for x in (0..right).step_by(BLOCK as usize) {
                    let mut sum = [0u32; 3];
                    for (_, _, px) in art.view(x, y, BLOCK, BLOCK).pixels() {
                        sum.iter_mut().zip(px.0).for_each(|(s, v)| *s += u32::from(v));
                    }
                    let patch = sum.into_iter().fold(0, |rgb, s| (rgb << 8) | (s / (BLOCK * BLOCK)));
                    let ratio = color::contrast_ratio(to_rgb(p.sidebar_muted), patch);
                    assert!(ratio >= 4.5, "{theme:?}: {ratio:.2} on {patch:06x} at ({x}, {y})");
                }
            }
        }
    }

    /// TH-17 M3, N14 and F2 on a custom background, at every veil and accent: the worst image under it is black (light
    /// themes) or white (dark). The veil is never lighter than chosen. Bare chrome (title bar, sidebar, footer) carries
    /// only text and sidebar text (4.5:1); muted text (command field) and the terminal badge's tones sit on opaque base
    /// fills (4.5:1); the disk card's accent bar and border sit on glass over the image (3:1). The title bar's accent
    /// mark is a logo, and tag dots have their name beside them.
    #[test]
    fn chrome_is_readable_on_any_custom_background_at_every_veil() {
        for veil in [BackgroundVeil::Light, BackgroundVeil::Standard, BackgroundVeil::Strong] {
            for theme in Theme::ALL {
                let share = custom_veil(theme, veil);
                assert!(share >= f32::from(veil.percent()) / 100., "{theme:?} {veil:?}: veil {share} lighter than chosen");
                for accent in [Accent::ThemeDefault].into_iter().chain(PRESETS) {
                    let p = Palette::with_veil(theme, accent, false, share);
                    let image = if theme.is_light() { 0x000000 } else { 0xffffff };
                    let bare = color::blend(to_rgb(p.canvas), image, f64::from(share));
                    let glass = color::blend(to_rgb(p.paper), bare, 0.6);
                    let case = format!("{theme:?} {veil:?} {accent:?}");
                    let checks = [
                        ("text", p.text, bare, 4.5),
                        ("sidebar text", p.sidebar_muted, bare, 4.5),
                        ("muted text on its fill", p.muted, to_rgb(p.canvas), 4.5),
                        ("warning badge", p.warning, to_rgb(p.canvas), 4.5),
                        ("danger badge", p.danger, to_rgb(p.canvas), 4.5),
                        ("success badge", p.success, to_rgb(p.canvas), 4.5),
                        ("sidebar text on glass", p.sidebar_muted, glass, 4.5),
                        ("accent on glass", p.accent, glass, 3.0),
                    ];
                    for (name, fg, surface, min) in checks {
                        let ratio = color::contrast_ratio(to_rgb(fg), surface);
                        assert!(ratio >= min, "{case}: {name} {ratio:.2} on {surface:06x}");
                    }
                }
            }
        }
    }

    #[test]
    fn every_theme_and_accent_stays_readable() {
        for accent in [Accent::ThemeDefault].into_iter().chain(PRESETS) {
            for theme in Theme::ALL {
                let p = Palette::new(theme, accent, false);
                let case = format!("{accent:?} {theme:?}");
                assert!(contrast(p.accent, p.paper) >= 4.5, "{case}: accent on paper");
                assert!(contrast(p.accent, p.canvas) >= 4.5, "{case}: accent on base");
                assert!(contrast(p.accent_fg, p.accent) >= 4.5, "{case}: text on accent");
                assert!(contrast(p.text, p.selection) >= 4.5, "{case}: text on selection");
                assert!(contrast(p.muted, p.selection) >= 3.0, "{case}: muted on selection");
                assert!(contrast(p.accent_on_selection, p.selection) >= 4.5, "{case}: accent text on selection (active sidebar row)");
                for (name, _) in TAGS {
                    let tag = tag_color(wayfold_core::fs::tags::color_index(name).expect("standard tag"), &p).expect("tag dot");
                    assert!(contrast(tag, p.paper) >= 3.0, "{case} {name}: tag dot on paper");
                    assert!(contrast(tag, p.canvas) >= 3.0, "{case} {name}: tag dot on base");
                }
            }
        }
    }

    #[test]
    fn colored_tabs_keep_their_title_readable_and_the_active_one_stands_out() {
        for accent in PRESETS {
            for theme in Theme::ALL {
                let p = Palette::new(theme, accent, false);
                for (name, _) in TAGS {
                    let color = wayfold_core::fs::tags::color_index(name);
                    let (inactive, active) = (tab_bg(color, false, &p), tab_bg(color, true, &p));
                    for (tab, bg) in [("inactive", inactive), ("active", active)] {
                        let ratio = contrast(p.text, bg);
                        assert!(ratio >= 4.5, "{accent:?} {theme:?} {name}: title on {tab} tab {ratio:.2}");
                    }
                    assert_ne!(to_rgb(inactive), to_rgb(active), "{accent:?} {theme:?} {name}: active tab differs");
                }
            }
        }
    }

    #[test]
    fn git_badges_stand_out_on_paper_in_every_theme() {
        let badges = [Badge::Modified, Badge::Added, Badge::Deleted, Badge::Renamed, Badge::Untracked, Badge::Conflict];
        for accent in PRESETS {
            for theme in Theme::ALL {
                let p = Palette::new(theme, accent, false);
                for badge in badges {
                    let fill = git_badge_color(badge, &p);
                    let ratio = contrast(fill, p.paper);
                    assert!(ratio >= 3.0, "{accent:?} {theme:?} {badge:?}: badge on paper {ratio:.2}");
                    let letter = contrast(p.canvas, fill);
                    assert!(letter >= 4.5, "{accent:?} {theme:?} {badge:?}: letter on its fill {letter:.2}");
                }
                assert_eq!(git_badge_color(Badge::Renamed, &p), p.muted, "T366-D1: Renamed is no accent-coloured mark");
            }
        }
    }

    #[test]
    fn the_active_view_segment_edge_reaches_3_to_1_on_dark_paper() {
        for theme in Theme::ALL.into_iter().filter(|t| !t.is_light()) {
            let p = Palette::new(theme, Accent::Blue, false);
            let edge = contrast(p.paper.blend(p.text.opacity(SEGMENT_EDGE)), p.paper);
            assert!(edge >= 3.0, "{theme:?}: segment edge {edge:.2}");
        }
    }

    #[test]
    fn text_stays_readable_on_every_themes_surfaces() {
        for theme in Theme::ALL {
            let p = Palette::new(theme, Accent::Blue, false);
            for (surface, bg) in [("base", p.canvas), ("paper", p.paper)] {
                assert!(contrast(p.text, bg) >= 4.5, "{theme:?}: text on {surface}");
                assert!(contrast(p.muted, bg) >= 4.5, "{theme:?}: muted on {surface}");
            }
        }
    }

    #[test]
    fn increase_contrast_makes_glass_opaque_lines_stronger_and_muted_text_primary() {
        for theme in Theme::ALL {
            let (normal, strong) = (Palette::new(theme, Accent::Blue, false), Palette::new(theme, Accent::Blue, true));
            assert_eq!(strong.glass, strong.paper, "{theme:?}: opaque glass");
            assert!(normal.glass.a < 1., "{theme:?}: translucent glass without contrast");
            assert_eq!(strong.muted, strong.text, "{theme:?}: secondary text in the primary color");
            let line = |p: &Palette| contrast(p.paper.blend(p.line), p.paper);
            assert!(line(&strong) > line(&normal), "{theme:?}: stronger separators");
            assert_eq!(strong.line, strong.text.opacity(0.45), "{theme:?}: separators of text at 45 %");
            assert_eq!(strong.accent, normal.accent, "{theme:?}: the accent stays");
        }
    }

    #[test]
    fn theme_default_is_the_themes_own_accent() {
        let ink = Palette::new(Theme::Ink, Accent::ThemeDefault, false).accent;
        assert_eq!(ink, rgb(0x90c7ff).into());
        assert_ne!(Palette::new(Theme::Linen, Accent::ThemeDefault, false).accent, ink);
    }

    #[test]
    fn readable_keeps_a_passing_color_and_darkens_a_failing_one_just_enough() {
        assert_eq!(readable(0x2350d0, &[0xffffff], 4.5, false), 0x2350d0, "already readable");
        let darker = readable(0xeac54b, &[0xffffff], 3.0, false);
        let steps = (1..=100).find(|&step| color::blend(0x000000, 0xeac54b, f64::from(step) / 100.) == darker).expect("a mix");
        assert!(color::contrast_ratio(darker, 0xffffff) >= 3.0);
        let one_step_less = color::blend(0x000000, 0xeac54b, f64::from(steps - 1) / 100.);
        assert!(color::contrast_ratio(one_step_less, 0xffffff) < 3.0, "no darker than needed");
        assert!(color::contrast_ratio(readable(0x30344a, &[0x121924], 4.5, true), 0x121924) >= 4.5, "dark themes lighten");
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

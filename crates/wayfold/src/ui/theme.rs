//! Semantic theme tokens from 02-design.md. Components read roles, never literal colors.

use crate::app::settings_model::{Settings, UiSize};
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{App, Global, Hsla, rgb};

/// Interface text at `UiSize::Standard`; gpui-component's Root makes it the window's rem size, so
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
    pub selection: Hsla,
    pub warning: Hsla,
    pub danger: Hsla,
    /// Done states (an agent's finished turn, Q-155).
    pub success: Hsla,
    pub hover: Hsla,
    pub control: Hsla,
}

impl Global for Palette {}

impl Palette {
    pub fn dark() -> Self {
        Self {
            canvas: rgb(0x15181d).into(),
            panel: rgb(0x1d2128).into(),
            line: rgb(0x303641).into(),
            text: rgb(0xe5e9f0).into(),
            muted: rgb(0x98a3b4).into(),
            accent: rgb(0x78a9ff).into(),
            selection: rgb(0x283e60).into(),
            warning: rgb(0xe6b86b).into(),
            danger: rgb(0xef6464).into(),
            success: rgb(0x6fcf97).into(),
            hover: rgb(0x263243).into(),
            control: rgb(0x242933).into(),
        }
    }

    /// Light equivalents of the same roles (contrast checked against WCAG AA for text/muted).
    pub fn light() -> Self {
        Self {
            canvas: rgb(0xffffff).into(),
            panel: rgb(0xf3f4f6).into(),
            line: rgb(0xd7dbe1).into(),
            text: rgb(0x1b1f24).into(),
            muted: rgb(0x5b6472).into(),
            accent: rgb(0x2563c9).into(),
            selection: rgb(0xcfe0fb).into(),
            warning: rgb(0x8a5a00).into(),
            danger: rgb(0xb42318).into(),
            success: rgb(0x17692e).into(),
            hover: rgb(0xe8eef8).into(),
            control: rgb(0xffffff).into(),
        }
    }
}

pub fn palette(cx: &App) -> Palette {
    *cx.global::<Palette>()
}

/// Scale of the interface text (R18). Large stays at 115 %: rows keep fixed heights and must not clip.
pub fn ui_scale(size: UiSize) -> f32 {
    match size {
        UiSize::Small => 0.9,
        UiSize::Standard => 1.,
        UiSize::Large => 1.15,
    }
}

/// Applies the theme and interface text size of the `Settings` global to the app and to
/// gpui-component's theme, so inputs, dialogs and menus match in every window.
pub fn apply(cx: &mut App) {
    let settings = cx.global::<Settings>();
    let (dark, scale) = (!settings.light_theme, ui_scale(settings.ui_size));
    let p = if dark { Palette::dark() } else { Palette::light() };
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
        // Canvas on accent: white on the light theme's blue, near-black on the dark theme's light blue.
        t.primary_foreground = p.canvas;
        t.button_primary_foreground = p.canvas;
        t.ring = p.accent;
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

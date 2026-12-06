//! Keyboard shortcut cheat sheet (FW-10): built from the registered key bindings, so it never drifts
//! from `bind_keys`. Labels come from the palette, else from the action name.
//! Holding ⌘ shows the same keys as badges on the toolbar buttons (FW-11); the key bar shows its keys always.

use crate::app::actions::{WORKSPACE, choose_key_preset, palette_commands};
use crate::app::settings_model::{KeyPreset, Settings};
use crate::ui::settings_tabs::COMMANDER_KEYS;
use crate::ui::theme::palette;
use crate::ui::workspace::Workspace;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::{WindowExt as _, h_flex, v_flex};
use gpui_kit::*;
use std::time::Duration;

/// How long ⌘ must be held alone before the key badges show.
const KEY_BADGE_DELAY: Duration = Duration::from_millis(600);

pub struct ShortcutSection {
    pub title: &'static str,
    pub rows: Vec<ShortcutRow>,
}

pub struct ShortcutRow {
    pub label: String,
    pub keys: Vec<Keystroke>,
}

/// Groups the app's bindings by key context, in binding order; several keys for one action share a row.
pub fn shortcut_sections(cx: &App) -> Vec<ShortcutSection> {
    let labels = palette_commands();
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let mut sections: Vec<ShortcutSection> = Vec::new();
    for binding in keymap.bindings() {
        let name = binding.action().name();
        let Some(short) = name.strip_prefix("wayfold::") else { continue };
        let title = section_title(binding.predicate().map(|p| p.to_string()).as_deref());
        let label = labels.iter().find(|(_, a)| a.name() == name).map_or_else(|| words(short), |(l, _)| (*l).to_string());
        let keys = binding.keystrokes().iter().map(|k| k.inner().clone());
        let section = match sections.iter().position(|s| s.title == title) {
            Some(ix) => &mut sections[ix],
            None => {
                sections.push(ShortcutSection { title, rows: Vec::new() });
                sections.last_mut().expect("just pushed")
            }
        };
        match section.rows.iter_mut().find(|r| r.label == label) {
            Some(row) => {
                // A key bound twice (⌘O, see `bind_keys`) shows once.
                for key in keys {
                    if !row.keys.contains(&key) {
                        row.keys.push(key);
                    }
                }
            }
            None => section.rows.push(ShortcutRow { label, keys: keys.collect() }),
        }
    }
    sections
}

/// The single-stroke key bound to `action` last: the preset's and `keymap.json`'s keys come after the
/// defaults, so a hint shows the key the user chose.
pub(crate) fn key_for(action: &dyn Action, cx: &App) -> Option<Keystroke> {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    keymap.bindings().rev().filter(|b| b.action().name() == action.name()).find_map(single_stroke)
}

/// The single-stroke key that runs `action` while `focus` has the focus, by GPUI's own resolver (context,
/// shadowing and `NoAction` count; the last binding wins). Reads the last frame: `None` before `focus` was drawn.
pub(crate) fn key_in(action: &dyn Action, focus: &FocusHandle, window: &Window) -> Option<Keystroke> {
    window.bindings_for_action_in(action, focus).iter().rev().find_map(single_stroke)
}

/// Like [`key_in`], for a key that works anywhere in the window: one bound in the `Workspace` context alone.
pub(crate) fn key_in_workspace(action: &dyn Action, window: &Window) -> Option<Keystroke> {
    let mut context = KeyContext::default();
    context.add(WORKSPACE);
    window.bindings_for_action_in_context(action, context).iter().rev().find_map(single_stroke)
}

fn single_stroke(binding: &KeyBinding) -> Option<Keystroke> {
    match binding.keystrokes() {
        [key] => Some(key.inner().clone()),
        _ => None,
    }
}

/// `button` with its key badge overlaid while ⌘ is held; the badge does not shift the layout.
pub(crate) fn with_key_badge(button: impl IntoElement, id: &'static str, action: &dyn Action, w: &Workspace, cx: &App) -> impl IntoElement {
    let badge = w.key_badges.then(|| key_for(action, cx)).flatten();
    div().relative().child(button).children(
        badge.map(|key| {
            div().debug_selector(move || format!("key-badge-{id}")).absolute().right(px(-4.)).bottom(px(-6.)).child(Kbd::new(key))
        }),
    )
}

fn section_title(context: Option<&str>) -> &'static str {
    match context {
        None | Some("Workspace") => "General",
        Some("FileBrowser") => "File List",
        Some("FileBrowser && split") => "Split View",
        Some("PathInput") => "Path Field",
        Some("SidebarHeading") => "Sidebar",
        Some(_) => "Other",
    }
}

/// "GoBack" -> "Go Back".
fn words(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for (i, c) in name.chars().enumerate() {
        if i > 0 && c.is_uppercase() {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

pub struct ShortcutSheet {
    pub sections: Vec<ShortcutSection>,
}

impl Render for ShortcutSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let sections = self.sections.iter().map(|s| {
            v_flex().w(px(330.)).gap_1().child(div().font_weight(FontWeight::SEMIBOLD).text_color(p.muted).child(s.title)).children(
                s.rows.iter().map(|r| {
                    h_flex()
                        .gap_2()
                        .text_sm()
                        .child(div().flex_1().min_w_0().truncate().child(r.label.clone()))
                        .children(r.keys.iter().map(|k| Kbd::new(k.clone())))
                }),
            )
        });
        div()
            .id("shortcut-sheet")
            .max_h(px(560.))
            .overflow_y_scroll()
            .child(h_flex().flex_wrap().items_start().gap_x_6().gap_y_4().children(sections))
    }
}

impl Workspace {
    /// ⌘ alone starts the badge timer; any other modifier state hides the badges.
    pub(crate) fn key_badge_modifiers(&mut self, modifiers: Modifiers, cx: &mut Context<Self>) {
        if modifiers != Modifiers::command() {
            self.hide_key_badges(cx);
            return;
        }
        if self.key_badges || self.key_badge_timer.is_some() {
            return;
        }
        self.key_badge_timer = Some(cx.spawn(async move |w, cx| {
            cx.background_executor().timer(KEY_BADGE_DELAY).await;
            w.update(cx, |w, cx| {
                w.key_badges = true;
                cx.notify();
            })
            .ok();
        }));
    }

    fn hide_key_badges(&mut self, cx: &mut Context<Self>) {
        self.key_badge_timer = None;
        if std::mem::take(&mut self.key_badges) {
            cx.notify();
        }
    }

    /// Any keystroke (⌘C, …) cancels a pending timer, so a shortcut never flashes the badges.
    pub(crate) fn hide_key_badges_on_keystroke(cx: &mut Context<Self>) -> Subscription {
        let workspace = cx.entity().downgrade();
        cx.intercept_keystrokes(move |_, _, cx| {
            workspace.update(cx, |w, cx| w.hide_key_badges(cx)).ok();
        })
    }

    pub(crate) fn open_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.new(|cx| ShortcutSheet { sections: shortcut_sections(cx) });
        #[cfg(test)]
        {
            self.dialog_view = Some(AnyView::from(view.clone()).downgrade());
        }
        window.open_dialog(cx, move |dialog, _, _| dialog.title("Keyboard Shortcuts").w(px(740.)).child(view.clone()));
    }
}

/// FW-26: on the first start, offers the Commander keys once. Marked as asked when shown, so quitting
/// without an answer does not ask again.
pub fn offer_key_preset(window: &mut Window, cx: &mut App) {
    if cx.global::<Settings>().key_preset_asked {
        return;
    }
    Settings::update(cx, |s| s.key_preset_asked = true);
    window.open_alert_dialog(cx, |alert, _, _| {
        // Enter and Escape both keep Finder keys (today's behavior): only the Commander button switches.
        alert
            .title("Which keyboard shortcuts do you want?")
            .description(format!("Finder keys, or Commander keys: {COMMANDER_KEYS} You can change this in Settings."))
            .footer(
                DialogFooter::new()
                    .child(Button::new("key-preset-commander").label("Commander Keys").on_click(|_, window, cx| {
                        choose_key_preset(KeyPreset::Commander, cx);
                        window.close_dialog(cx);
                    }))
                    .child(
                        Button::new("key-preset-finder").primary().label("Finder Keys").on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
            )
    });
}

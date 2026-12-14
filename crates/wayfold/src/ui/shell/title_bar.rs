//! The window's title bar (TH-07): sidebar toggle, branding, mode picker (TH-19), workspace switcher, the centered
//! ⌘K field, and on the right Split view, the preview panel, Appearance and the ⋯ More menu.

use crate::app::actions::*;
use crate::app::settings_model::{Mode, Settings, UiSize};
use crate::ui::browser::icon;
use crate::ui::remote::off_if_refused;
use crate::ui::settings::{SettingsTab, open_settings_at};
use crate::ui::shell::chrome::{chrome_bg, tool_button};
use crate::ui::shell::shortcuts::{key_for, with_key_badge};
use crate::ui::shell::theme::{BASE_FONT_SIZE, Palette, palette, title_bar_h, ui_scale};
use crate::ui::shell::workspace::Workspace;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Selectable as _, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// Below this window width (at the Standard text size, the prototype's) the mark and wordmark give their room to
/// the controls; larger text needs proportionally more width.
const BRAND_MIN_W: f32 = 1110.;
/// After the brand, at this width the mode picker drops its name and keeps the mode's icon.
const PICKER_COMPACT_W: f32 = 900.;

/// Each mode with its action, icon and one-line description (design/next).
const MODES: [(Mode, &str, &str, &str); 3] = [
    (Mode::Glide, "Glide", "film", "Skim nearby images in the preview strip."),
    (Mode::Frame, "Frame", "pin", "Pin a reference, then compare as you browse."),
    (Mode::Stack, "Stack", "layers", "Collect files and copy or move them together to another folder."),
];

/// NW-05: `TitleBar` (id `title-bar`) moves the window from its empty parts, zooms on a double click and keeps
/// 80 pt free for the traffic lights, which full screen hides. Back/Forward sit in each pane's path row (TH-08).
pub(crate) fn render_title_bar(w: &Workspace, window: &Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    let p = palette(cx);
    let viewport_w = window.viewport_size().width.to_f64() as f32;
    let standard_rem = BASE_FONT_SIZE * ui_scale(UiSize::Standard);
    let text_scale = window.rem_size().to_f64() as f32 / standard_rem;
    let brand_shown = viewport_w > BRAND_MIN_W * text_scale;
    let compact = viewport_w <= PICKER_COMPACT_W * text_scale;
    let command = with_key_badge(command_field(&p, cx), "command-field", &OpenCommandPalette, w, cx);
    // TitleBar pads its start: 80 pt for the traffic lights, in full screen our own px_3. The right side takes the
    // difference to our px_3 end padding as extra room, so the field sits in the middle of the window until a side
    // needs more. A definite width: with `size_full` the bar would grow to its min-content, which counts the
    // widest side once per flexible item.
    let end_pad = window.rem_size() * 0.75;
    let start_pad = if window.is_fullscreen() { end_pad } else { px(80.) };
    let lights_inset = start_pad - end_pad;
    let items = h_flex()
        .id("toolbar")
        .test_support()
        .role(Role::Toolbar)
        .aria_label("Title bar")
        .w(window.viewport_size().width - start_pad)
        .h_full()
        .pr_3()
        .gap_1()
        .child(
            h_flex()
                .flex_1()
                .flex_basis(px(0.))
                .gap_1()
                .child(buttons("toolbar-buttons").child(sidebar_button(w, cx)))
                // Outside the buttons' group: a double click on the brand zooms like an empty part of the bar.
                .when(brand_shown, |d| d.child(brand(&p)))
                // TH-Q5: the switcher follows the mode picker.
                .child(buttons("toolbar-switcher").child(mode_picker(compact, cx)).child(with_key_badge(
                    workspace_switcher(w, cx),
                    "workspace-switcher",
                    &SwitchWorkspace,
                    w,
                    cx,
                ))),
        )
        // Shrinks from 360 to 160 px so the title bar fits the 760 px minimum window width.
        .child(div().id("command-slot").flex_1().min_w(px(160.)).max_w(px(360.)).on_click(|_, _, cx| cx.stop_propagation()).child(command))
        .child(h_flex().flex_1().flex_basis(px(0.)).pl(lights_inset).justify_end().child(right_buttons(w, cx)));
    component::TitleBar::new()
        .h(px(title_bar_h(window.viewport_size().height.to_f64() as f32)))
        .bg(chrome_bg(&p, cx))
        .border_color(p.line)
        // Full screen: no lights; the bar adds its own px_3 start padding.
        .when(window.is_fullscreen(), |bar| bar.pl_0())
        .child(items)
}

/// gpui's Button lets a click bubble on: a double click on a button would also zoom the window through
/// TitleBar's double-click handler. Empty parts of the bar still zoom and drag.
fn buttons(id: &'static str) -> Stateful<Div> {
    h_flex().id(id).flex_none().gap_1().on_click(|_, _, cx| cx.stop_propagation())
}

fn sidebar_button(w: &Workspace, cx: &App) -> impl IntoElement {
    let shown = !w.prefs.sidebar_hidden;
    with_key_badge(
        tool_button("sidebar-toggle", "panel-left", "Sidebar", &ToggleSidebar, cx)
            .selected(shown)
            .toggled(shown)
            .on_click(|_, window, cx| window.dispatch_action(Box::new(ToggleSidebar), cx)),
        "sidebar-toggle",
        &ToggleSidebar,
        w,
        cx,
    )
}

/// The WayFold mark in the accent colour at 29 pt, with the wordmark (17 pt on the prototype's 14 pt body).
/// Decorative: the window title names the app.
fn brand(p: &Palette) -> impl IntoElement {
    h_flex()
        .debug_selector(|| "title-brand".into())
        .flex_none()
        .gap(px(6.))
        .px_1()
        .child(svg().path("mark.svg").flex_none().size(px(29.)).text_color(p.accent))
        .child(div().text_size(rems(17. / 14.)).font_weight(FontWeight::SEMIBOLD).child("WayFold"))
}

fn right_buttons(w: &Workspace, cx: &mut Context<Workspace>) -> impl IntoElement {
    let split = w.panes.len() > 1;
    let preview = w.preview_open;
    buttons("toolbar-right")
        .child(with_key_badge(
            tool_button("split-toggle", "columns-2", "Split view", &ToggleSplit, cx)
                .selected(split)
                .toggled(split)
                .on_click(|_, window, cx| window.dispatch_action(Box::new(ToggleSplit), cx)),
            "split-toggle",
            &ToggleSplit,
            w,
            cx,
        ))
        .child(with_key_badge(
            off_if_refused(
                tool_button("preview-toggle", "panel-right", "Preview", &TogglePreview, cx).selected(preview).toggled(preview),
                w,
                &TogglePreview,
            )
            .on_click(|_, window, cx| window.dispatch_action(Box::new(TogglePreview), cx)),
            "preview-toggle",
            &TogglePreview,
            w,
            cx,
        ))
        .child(
            Button::new("appearance")
                .ghost()
                .small()
                .icon(icon("palette"))
                .accessibility_label("Appearance")
                .tooltip("Appearance")
                .on_click(cx.listener(|w, _, window, cx| open_settings_at(SettingsTab::Appearance, w, window, cx))),
        )
        .child(
            Button::new("more")
                .ghost()
                .small()
                .icon(icon("ellipsis"))
                .accessibility_label("More")
                .tooltip("More")
                .dropdown_menu(|menu, _, _| more_menu(menu)),
        )
}

/// ⋯ More (TH-Q5): Refresh, then View and Window commands without a title-bar button. Each item names its action,
/// so the menu shows the current key and runs the same handler as the menu bar.
fn more_menu(menu: PopupMenu) -> PopupMenu {
    menu.menu("Refresh", Box::new(Refresh))
        .separator()
        .menu("Preview in Window / Side Pane", Box::new(TogglePreviewMode))
        .menu("Swap Panes", Box::new(SwapPanes))
        .menu("Show This Folder in Other Pane", Box::new(SameFolderInOtherPane))
        .menu("Terminal", Box::new(ToggleTerminal))
        .menu("Transfers", Box::new(ToggleQueue))
        .menu("Show/Hide Actions Bar", Box::new(ToggleActionsBar))
        .menu("Show/Hide Hidden Files", Box::new(ToggleHidden))
        .separator()
        .menu("Minimize", Box::new(MinimizeWindow))
        .menu("Zoom", Box::new(ZoomWindow))
        .menu("Enter Full Screen", Box::new(ToggleFullScreen))
}

fn mode_action(mode: Mode) -> &'static dyn Action {
    match mode {
        Mode::Glide => &ModeGlide,
        Mode::Frame => &ModeFrame,
        Mode::Stack => &ModeStack,
    }
}

/// R15: the app-wide mode's name and a chevron (`compact`: its icon instead of the name), with a menu of the three
/// modes, their descriptions and keys. Items run the mode actions, so they act like ⌃⌘1–3. No key badge: the current
/// mode's key would do nothing.
/// The chevron of the compact picker, as large as the other chevrons.
const PICKER_CHEVRON: f32 = 13.;

fn mode_picker(compact: bool, cx: &App) -> impl IntoElement {
    let current = cx.global::<Settings>().mode;
    let (_, name, ico, _) = MODES.iter().find(|m| m.0 == current).copied().unwrap_or(MODES[0]);
    let keys: Vec<String> = MODES.iter().filter_map(|m| key_for(mode_action(m.0), cx)).map(|k| Kbd::format(&k)).collect();
    let tip = if keys.is_empty() { "Switch mode".to_owned() } else { format!("Switch mode {}", keys.join(" / ")) };
    // Compact, the name moves into the tooltip.
    let tip = if compact { format!("{name} mode. {tip}") } else { tip };
    Button::new("mode-picker")
        .ghost()
        .small()
        .flex_none()
        .icon(icon(ico))
        .when(!compact, |b| b.label(name).dropdown_caret(true))
        // An icon-only Button squeezes its caret into a 24 pt square; a child keeps the 13 pt chevron (TH-17 N15).
        .when(compact, |b| {
            b.child(div().debug_selector(|| "mode-picker-chevron".into()).child(icon("chevron-down").with_size(px(PICKER_CHEVRON))))
        })
        .accessibility_label(format!("Mode {name}"))
        .tooltip(tip)
        .dropdown_menu(move |menu, _, _| {
            MODES.iter().fold(menu.min_w(px(280.)), |menu, &(mode, name, ico, text)| {
                menu.menu_element_with_check(mode == current, mode_action(mode).boxed_clone(), move |_, cx| {
                    mode_item(name, ico, text, key_for(mode_action(mode), cx), palette(cx).muted)
                })
            })
        })
}

fn mode_item(name: &'static str, ico: &'static str, text: &'static str, key: Option<Keystroke>, muted: Hsla) -> impl IntoElement {
    h_flex()
        .debug_selector(move || format!("mode-item-{name}"))
        .w_full()
        .gap_2()
        .py_1()
        .child(icon(ico).small())
        .child(
            div().flex_1().child(div().font_weight(FontWeight::SEMIBOLD).child(name)).child(div().text_xs().text_color(muted).child(text)),
        )
        .children(key.map(Kbd::new))
}

/// The current workspace's name (RD-Q7) with a menu: the saved workspaces (a click switches), then
/// Save, Rename and Delete. The list is read when the menu opens, so other windows' saves show.
fn workspace_switcher(w: &Workspace, cx: &Context<Workspace>) -> impl IntoElement + use<> {
    let name = w.current_workspace.clone();
    let label = name.clone().unwrap_or_else(|| "Workspaces".into());
    let ws = cx.entity().downgrade();
    Button::new("workspace-switcher")
        .ghost()
        .small()
        .max_w(px(180.))
        .label(label)
        .dropdown_caret(true)
        .accessibility_label(name.map_or_else(|| "Workspaces".to_owned(), |n| format!("Workspace {n}")))
        .tooltip("Switch or save a workspace")
        .dropdown_menu(move |menu, window, cx| {
            let saved = crate::app::saved_workspace::load_all();
            let any = !saved.is_empty();
            // Deferred: the menu is built while the window draws.
            let (ws_now, names): (_, Vec<String>) = (ws.clone(), saved.iter().map(|s| s.name.clone()).collect());
            window.defer(cx, move |_, cx| {
                ws_now.update(cx, |w, cx| w.forget_missing_workspace(&names, cx)).ok();
            });
            let menu = saved.into_iter().fold(menu, |menu, s| {
                let (ws, name) = (ws.clone(), s.name.clone());
                menu.item(PopupMenuItem::new(s.name).on_click(move |_, window, cx| {
                    let (ws, name) = (ws.clone(), name.clone());
                    // Deferred: the menu hands the focus back first, then the switch focuses the list.
                    window.defer(cx, move |window, cx| {
                        ws.update(cx, |w, cx| w.switch_workspace(name, window, cx)).ok();
                    });
                }))
            });
            let menu = if any { menu.separator() } else { menu };
            menu.menu("Save Workspace…", Box::new(SaveWorkspace))
                .menu("Rename…", Box::new(RenameWorkspace))
                .menu("Delete…", Box::new(DeleteWorkspace))
        })
}

/// A field-styled button that opens the command palette.
fn command_field(p: &Palette, cx: &App) -> Button {
    const TEXT: &str = "Find a folder, file or command";
    Button::new("command-field")
        .outline()
        .small()
        .w_full()
        // Opaque in dark themes too (gpui-component's are translucent), so the muted text stays readable over a
        // custom background (TH-17 F2).
        .bg(p.canvas)
        .accessibility_label(TEXT)
        .child(
            h_flex()
                .w_full()
                .gap_2()
                .text_color(p.muted)
                .child(icon("search").small())
                .child(div().flex_1().min_w_0().truncate().child(TEXT))
                .children(key_for(&OpenCommandPalette, cx).map(Kbd::new)),
        )
        .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenCommandPalette), cx))
}

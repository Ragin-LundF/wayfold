//! Window chrome: sidebar, footer, optional panels and the overall layout; the title bar is in `title_bar`.

use crate::app::actions::*;
use crate::app::settings_model::{Settings, SidebarSection};
use crate::app::state::*;
use crate::ui::browser::{DragPreview, glyph_item, icon, render_pane, scrollbar};
use crate::ui::shell::pane_resize::{HANDLE_HALF, PaneDrag, resize_handle};
use crate::ui::shell::shortcuts::key_for;
use crate::ui::shell::theme::{
    BASE_FONT_SIZE, BOTTOM_PANE_RADIUS, NARROW_W, Palette, SHORT_WINDOW_H, STRIP_W, SURFACE_GAP, SURFACE_INSET, custom_veil, flat_window,
    palette,
};
use crate::ui::shell::workspace::Workspace;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::menu::ContextMenuExt;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::{Path, PathBuf};
use wayfold_core::fs::{Entry, format_size, is_virtual, split_virtual};

pub fn render_workspace(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    w.ensure_scroll_handles();
    w.reconcile_clipboard();
    let p = palette(cx);
    let viewport = window.viewport_size();
    let (viewport_w, viewport_h) = (viewport.width.to_f64() as f32, viewport.height.to_f64() as f32);
    let narrow = viewport_w <= NARROW_W;
    let footer_room =
        crate::ui::shell::footer::FooterRoom::of(viewport_w, window.rem_size().to_f64() as f32 / BASE_FONT_SIZE, w.clipboard.is_some());
    let sidebar_w = w.sidebar_width(viewport_w);
    let shown = !w.prefs.sidebar_hidden;

    // TH-25: disk usage takes the panes' and the preview's place; the hidden panes keep all their state.
    let disk_usage = w.disk_usage.clone().filter(|_| w.disk_usage_shown);
    let content = match disk_usage.clone() {
        Some(view) => disk_usage_surface(view).into_any_element(),
        None => render_browsers(w, viewport_w, window, cx).into_any_element(),
    };
    let mut main = v_flex().flex_1().min_w_0().h_full().child(content);
    if w.terminal_open
        && let Some(term) = &w.terminal
    {
        let height = w.terminal_height(viewport_h);
        main = main.child(bottom_pane(height, term.clone().into_any_element(), PaneDrag::Terminal, &p, cx));
    }
    if w.queue_open {
        let queue = crate::ui::fileops::transfers::render_queue(w, cx).into_any_element();
        main = main.child(bottom_pane(w.queue_height(viewport_h), queue, PaneDrag::Queue, &p, cx));
    }
    let main = main.on_drag_move(cx.listener(|w, ev: &DragMoveEvent<PaneDrag>, window, cx| {
        let viewport = window.viewport_size();
        // A bottom handle starts under the pane's 1 pt top border.
        let bottom = (ev.bounds.bottom() - ev.event.position.y).to_f64() as f32 + HANDLE_HALF + 1.;
        match *ev.drag(cx) {
            PaneDrag::Queue => w.resize_pane(PaneDrag::Queue, bottom, viewport, cx),
            // The queue sits under the terminal.
            PaneDrag::Terminal => {
                let queue = w.queue_height(viewport.height.to_f64() as f32);
                w.resize_pane(PaneDrag::Terminal, bottom - queue, viewport, cx);
            }
            _ => {}
        }
    }));

    let preview_w = if disk_usage.is_some() { 0. } else { w.side_preview_width(viewport_w) };
    let preview = (preview_w > 0.).then(|| crate::ui::preview::render_preview(w, window, cx).into_any_element());

    let root = v_flex()
        .id("workspace")
        .relative()
        .size_full()
        .bg(p.canvas)
        .children(background_art(cx))
        .text_color(p.text)
        .text_size(rems(1.))
        .key_context(WORKSPACE)
        .on_modifiers_changed(cx.listener(|w, e: &ModifiersChangedEvent, _, cx| w.key_badge_modifiers(e.modifiers, cx)))
        .child(crate::ui::shell::title_bar::render_title_bar(w, window, cx))
        .child(
            h_flex()
                .flex_1()
                .min_h_0()
                .relative()
                .when(shown, |d| d.child(render_sidebar(w, sidebar_w, window, cx)))
                .child(main)
                .when_some(preview, |d, pv| {
                    let pane = div().w(px(preview_w)).h_full().child(pv).child(resize_handle(PaneDrag::Preview, cx).left_0());
                    if narrow {
                        // Narrow windows overlay the preview instead of squeezing file columns.
                        d.child(pane.absolute().right_0().top_0().bottom_0().shadow_lg())
                    } else {
                        d.child(pane.relative().flex_none())
                    }
                })
                // Narrow windows keep the slim sidebar. Placed after `main`, so the handle is on top of it.
                .when(shown && !narrow, |d| d.child(resize_handle(PaneDrag::Sidebar, cx).left(px(sidebar_w - HANDLE_HALF))))
                // The preview is the row's last child, so its width is the distance to the row's right edge.
                .on_drag_move(cx.listener(|w, ev: &DragMoveEvent<PaneDrag>, window, cx| {
                    let viewport = window.viewport_size();
                    match *ev.drag(cx) {
                        PaneDrag::Preview => {
                            let width = (ev.bounds.right() - ev.event.position.x).to_f64() as f32 + HANDLE_HALF;
                            w.resize_pane(PaneDrag::Preview, width, viewport, cx);
                        }
                        PaneDrag::Sidebar => {
                            let width = (ev.event.position.x - ev.bounds.left()).to_f64() as f32;
                            w.resize_pane(PaneDrag::Sidebar, width, viewport, cx);
                        }
                        _ => {}
                    }
                })),
        )
        .child(crate::ui::shell::footer::render_footer(w, footer_room, window, cx));
    let root = w.register_window_actions(root, cx);
    // TH-25: hidden panes must not be changed unseen; unregistered, their actions' menu items are disabled too.
    let root = if w.disk_usage_shown {
        root
    } else {
        let root = w.register_actions(root, cx);
        let root = w.register_file_actions(root, cx);
        crate::ui::remote::guard_actions(root, cx)
    };
    w.register_saved_workspace_actions(root, cx)
}

/// The window's background over the whole window, under title bar, sidebar and footer. `img` decodes once and keeps
/// the image in GPUI's asset cache, so a frame never decodes and each theme has one image.
fn background_art(cx: &App) -> Option<impl IntoElement + use<>> {
    let settings = cx.global::<Settings>();
    let shown =
        settings.custom_background.as_ref().map_or_else(|| crate::assets::artwork(settings.theme).to_string(), |p| p.display().to_string());
    (!flat_window(cx)).then(|| {
        div()
            .absolute()
            .inset_0()
            .debug_selector(move || format!("window-art {shown}"))
            .child(background_image(settings).size_full())
            // The built-in artwork has the theme's mist baked in (render-artwork.sh); a user's image gets a veil
            // of the theme's base, so text over it stays as readable.
            .when(settings.custom_background.is_some(), |d| {
                d.child(div().absolute().inset_0().bg(palette(cx).canvas.opacity(custom_veil(settings.theme, settings.background_veil))))
            })
    })
}

/// The background image: the user's own, cropped to fill, or the theme's 16:10 artwork, stretched like the prototype.
pub(crate) fn background_image(settings: &Settings) -> Img {
    match &settings.custom_background {
        Some(path) => img(path.clone()).object_fit(ObjectFit::Cover),
        None => img(crate::assets::artwork(settings.theme)).object_fit(ObjectFit::Fill),
    }
}

/// Title bar, sidebar and footer: transparent over the artwork, else the flat panel color.
pub(crate) fn chrome_bg(p: &Palette, cx: &App) -> Hsla {
    if flat_window(cx) { p.panel } else { transparent_black() }
}

/// Browser panes side by side; in Split view the first takes `split_ratio` of the area beside the
/// action strip (RD-16), with the split's resize handle centred on the strip's left edge.
fn render_browsers(w: &Workspace, viewport_w: f32, window: &mut Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    // The panes paint their own opaque surfaces (TH-08); around them the window's artwork shows.
    let browsers = h_flex().flex_1().min_h_0().relative().bg(chrome_bg(&palette(cx), cx));
    let counts: Vec<PaneCounts> = (0..w.panes.len()).map(|ix| PaneCounts::of(w, ix)).collect();
    if w.panes.len() < 2 {
        return browsers.child(render_pane(w, 0, &counts[0], window, cx));
    }
    let first_w = w.pane_width(0, viewport_w);
    browsers
        .child(h_flex().h_full().min_w_0().flex_none().w(px(first_w)).child(render_pane(w, 0, &counts[0], window, cx)))
        .child(crate::ui::shell::strip::render(w, &counts[w.active_pane], window, cx))
        .children((1..w.panes.len()).map(|ix| render_pane(w, ix, &counts[ix], window, cx).into_any_element()))
        .child(resize_handle(PaneDrag::Split, cx).left(px(first_w - HANDLE_HALF)))
        .on_drag_move(cx.listener(|w, ev: &DragMoveEvent<PaneDrag>, _, cx| {
            if *ev.drag(cx) == PaneDrag::Split {
                let area = ev.bounds.size.width.to_f64() as f32 - STRIP_W;
                let ratio = (ev.event.position.x - ev.bounds.left()).to_f64() as f32 / area;
                w.resize_split(ratio, area, cx);
            }
        }))
}

/// The disk usage view where the panes were, inset like a single pane's surface.
fn disk_usage_surface(view: Entity<crate::ui::tools::diskusage::DiskUsageView>) -> impl IntoElement {
    div().flex_1().min_h_0().pl(px(SURFACE_GAP)).pr(px(SURFACE_INSET)).child(view)
}

/// A terminal or queue under the browser: a paper card inset like the panes (TH-16), with its resize handle on the
/// top edge. The transparent 1 pt top border keeps the handle's offset that the resize math counts on.
fn bottom_pane(height: f32, content: AnyElement, kind: PaneDrag, p: &Palette, cx: &mut Context<Workspace>) -> impl IntoElement {
    let card = div()
        .size_full()
        .overflow_hidden()
        .rounded(px(BOTTOM_PANE_RADIUS))
        .border_1()
        .border_color(p.line)
        .bg(p.paper)
        .shadow_sm()
        .child(content);
    div()
        .relative()
        .h(px(height))
        .flex_none()
        .bg(chrome_bg(p, cx))
        .border_t_1()
        .border_color(transparent_black())
        .pt(px(SURFACE_GAP - 1.))
        .pl(px(SURFACE_GAP))
        .pr(px(SURFACE_INSET))
        .child(card)
        .child(resize_handle(kind, cx).top_0())
}

/// An icon button whose tooltip carries the action's current key, if any.
pub(crate) fn tool_button(id: impl Into<ElementId>, ico: &'static str, label: &'static str, action: &dyn Action, cx: &App) -> Button {
    keyed_button(id, ico, label, key_for(action, cx).as_ref())
}

/// An icon button whose tooltip carries `key`, the key shown beside it.
pub(crate) fn keyed_button(id: impl Into<ElementId>, ico: &'static str, label: &'static str, key: Option<&Keystroke>) -> Button {
    let tip = key.map_or_else(|| label.to_owned(), |key| format!("{label} {}", Kbd::format(key)));
    Button::new(id).ghost().small().icon(icon(ico)).accessibility_label(label).tooltip(tip)
}

/// Accessible name of a sidebar tag button; `label` is the shown (localized) tag name.
pub(crate) fn tag_aria_label(label: &str) -> String {
    format!("Filter by tag {label}")
}

/// Tooltip and accessible name of a CLOUD entry: the label plus the full path, which carries the
/// account that the shown label leaves out.
fn label_cloud_drive(label: &str, path: &Path) -> String {
    format!("{label}, {}", path.display())
}

/// Accessible name of the x that removes favorite `name` from the sidebar (the folder itself is kept).
pub(crate) fn label_remove_favorite(name: &str) -> String {
    format!("Remove {name} from Favorites")
}

/// Title of the alert that asks before favorite `name` is removed (NW-101).
pub(crate) fn confirm_remove_favorite_title(name: &str) -> String {
    format!("Remove “{name}” from Favorites?")
}

/// Height of a sidebar row (guide: rows 30–44): 36 pt at the reference text size, growing with larger text. A short
/// window takes 28 pt rows, never under 30 pt, so more of the list fits (TH-17 M5).
fn sidebar_row_h(short: bool, window: &Window) -> Pixels {
    let rem = window.rem_size();
    if short { (rem * (28. / BASE_FONT_SIZE)).max(px(30.)) } else { rem * (36. / BASE_FONT_SIZE) }
}

/// A sidebar row's frame: the current row is a pill of the selection (13 % accent over paper, 1 pt 14 % accent
/// stroke) with semibold accent text (TH-17 N2), others get a hover tint.
fn sidebar_row(id: SharedString, on: bool, row_h: Pixels, p: &Palette) -> Stateful<Div> {
    h_flex()
        .id(id)
        .role(Role::Button)
        .aria_selected(on)
        .flex_none()
        .h(row_h)
        .px_3()
        .gap_3()
        .rounded(px(10.))
        .text_sm()
        .when(on, |d| {
            d.bg(p.selection)
                .border_1()
                .border_color(p.selection_stroke)
                .text_color(p.accent_on_selection)
                .font_weight(FontWeight::SEMIBOLD)
        })
        .when(!on, |d| d.hover(|s| s.bg(p.hover)))
}

pub(crate) fn sidebar_item(id: SharedString, ico: Icon, label: SharedString, on: bool, row_h: Pixels, p: &Palette) -> Stateful<Div> {
    sidebar_row(id, on, row_h, p).aria_label(label.clone()).child(ico.small()).child(div().flex_1().truncate().child(label))
}

use gpui_kit::component::Icon;

/// Accessible name of a sidebar section heading (T19).
pub(crate) fn label_section_heading(section: SidebarSection, collapsed: bool) -> String {
    format!("{}, section, {}. Option Up or Down to move.", section.name(), if collapsed { "collapsed" } else { "expanded" })
}

/// Drag payload of a sidebar section heading.
struct SectionDrag(SidebarSection);

/// A section heading: a click (or Space/Return when focused) collapses or expands the section;
/// right-click or Option+Up/Down on the focused heading moves it among the shown sections, the
/// alternatives to dragging the heading onto another section (T19).
fn sidebar_heading(
    section: SidebarSection,
    collapsed: bool,
    prev: Option<SidebarSection>,
    next: Option<SidebarSection>,
    trailing: Option<AnyElement>,
    gap: Pixels,
    p: &Palette,
) -> impl IntoElement {
    let id = format!("sidebar-section-{}", section.name());
    let preview_label = SharedString::from(section.name());
    let move_onto = move |onto: SidebarSection, cx: &mut App| Settings::update(cx, |s| s.move_sidebar_section(section, onto));
    div()
        .id(SharedString::from(id.clone()))
        .debug_selector(move || id.clone())
        .key_context(SIDEBAR_HEADING)
        .when_some(prev, |d, prev| d.on_action(move |_: &MoveSectionUp, _, cx| move_onto(prev, cx)))
        .when_some(next, |d, next| d.on_action(move |_: &MoveSectionDown, _, cx| move_onto(next, cx)))
        .flex()
        .items_center()
        .mt(gap)
        .mb_1()
        .on_drag(SectionDrag(section), move |_, _, _, cx| cx.new(|_| DragPreview { label: preview_label.clone() }))
        .child(
            // Left-aligned with the rows' icons, the disclosure after the name (TH-17 N1). Children, not
            // label/icon: Button centres those.
            Button::new(SharedString::from(format!("sidebar-heading-{}", section.name())))
                .ghost()
                .xsmall()
                .flex_1()
                .text_color(p.sidebar_muted)
                .child(
                    h_flex()
                        .debug_selector(move || format!("sidebar-heading-text-{}", section.name()))
                        .flex_1()
                        .pl_2()
                        .gap_1()
                        .text_size(rems(12. / BASE_FONT_SIZE))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(section.name())
                        .child(icon(if collapsed { "chevron-right" } else { "chevron-down" }).xsmall()),
                )
                .accessibility_label(label_section_heading(section, collapsed))
                .on_click(move |_, _, cx| Settings::update(cx, |s| s.toggle_collapsed(section))),
        )
        .children(trailing)
        .context_menu(move |menu, _, _| {
            let move_item = |label: &'static str, glyph: &str, onto: SidebarSection| {
                glyph_item(label, glyph).on_click(move |_: &ClickEvent, _: &mut Window, cx: &mut App| move_onto(onto, cx))
            };
            menu.when_some(prev, |m, prev| m.item(move_item("Move Up", "arrow-up", prev)))
                .when_some(next, |m, next| m.item(move_item("Move Down", "arrow-down", next)))
                .separator()
                .item(
                    glyph_item(if collapsed { "Expand" } else { "Collapse" }, if collapsed { "chevron-down" } else { "chevron-right" })
                        .on_click(move |_, _, cx| Settings::update(cx, |s| s.toggle_collapsed(section))),
                )
        })
}

fn navigate_on_click(path: PathBuf) -> impl Fn(&mut Workspace, &ClickEvent, &mut Window, &mut Context<Workspace>) {
    move |w, _, window, cx| {
        w.navigate(path.clone(), cx);
        w.show_browser(window, cx);
    }
}

fn render_sidebar(w: &Workspace, width: f32, window: &mut Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    let p = palette(cx);
    // The Overview's folder is not shown, so no sidebar item marks it.
    // Nor while disk usage shows: then its card is the current one (TH-25).
    let loc = if w.tab().overview || w.disk_usage_shown { PathBuf::new() } else { w.tab().location.clone() };
    let recents: Vec<PathBuf> =
        w.prefs.recents.iter().filter(|r| **r != w.home && !w.prefs.favorites.contains(r)).take(5).cloned().collect();
    let settings = cx.global::<Settings>();
    // Recents are still recorded while hidden (T18); an empty RECENT section is not shown at all.
    let show_recent = settings.show_recent_folders && !recents.is_empty();
    let sections: Vec<(SidebarSection, bool)> = settings
        .sidebar_order()
        .into_iter()
        .filter(|s| *s != SidebarSection::Recent || show_recent)
        .filter(|s| *s != SidebarSection::Cloud || !w.clouds.is_empty())
        .map(|s| (s, settings.is_collapsed(s)))
        .collect();

    let short = window.viewport_size().height.to_f64() as f32 <= SHORT_WINDOW_H;
    let row_h = sidebar_row_h(short, window);
    let section_gap = if short { px(10.) } else { window.rem_size() };
    let scroll = window.use_keyed_state("sidebar-scroll", cx, |_, _| ScrollHandle::new()).read(cx).clone();
    let mut sidebar = v_flex()
        .id("sidebar")
        .debug_selector(|| "sidebar-scroll".into())
        .size_full()
        .px_2()
        .pt_1()
        .pb_3()
        .overflow_y_scroll()
        .track_scroll(&scroll)
        .child(
            sidebar_item(
                "sidebar-overview".into(),
                icon("layout-grid"),
                "Overview".into(),
                w.tab().overview && !w.disk_usage_shown,
                row_h,
                &p,
            )
            .test_support()
            .mt_1()
            .on_click(cx.listener(|w, _, window, cx| {
                w.show_overview(cx);
                w.show_browser(window, cx);
            })),
        );
    sidebar = sidebar.child(
        sidebar_item("sidebar-home".into(), icon("house"), "Home".into(), loc == w.home, row_h, &p)
            .test_support()
            .on_click(cx.listener(navigate_on_click(w.home.clone()))),
    );
    for (ix, &(section, collapsed)) in sections.iter().enumerate() {
        let prev = ix.checked_sub(1).map(|i| sections[i].0);
        let next = sections.get(ix + 1).map(|s| s.0);
        let items = if collapsed { Vec::new() } else { section_items(w, section, &loc, &recents, row_h, &p, cx) };
        sidebar = sidebar.child(
            v_flex()
                .id(SharedString::from(format!("sidebar-block-{}", section.name())))
                .rounded_md()
                .drag_over::<SectionDrag>(move |s, _, _, _| s.bg(p.hover))
                .on_drop(move |d: &SectionDrag, _, cx| {
                    if d.0 != section {
                        Settings::update(cx, |s| s.move_sidebar_section(d.0, section));
                    }
                })
                .child(sidebar_heading(section, collapsed, prev, next, heading_button(section, collapsed, &p, cx), section_gap, &p))
                .children(items),
        );
    }
    sidebar = sidebar.child(crate::ui::stack::shelf::render_shelf(window, row_h, &p, cx));
    let bar = scrollbar(&scroll, "sidebar-bar".into(), cx);
    v_flex()
        .debug_selector(|| "sidebar-pane".into())
        .key_context(SIDEBAR)
        .w(px(width))
        .flex_none()
        .h_full()
        .bg(chrome_bg(&p, cx))
        .border_r_1()
        .border_color(p.line)
        // Room between the last row and the cards under the list, so a row cut by the fold never touches them
        // (TH-17 N17).
        .child(div().relative().flex_1().min_h_0().pb(px(12.)).child(sidebar).children(bar))
        .children(crate::ui::stack::shelf::render_shelf_summary(window, &p, cx))
        .children(crate::ui::fileops::transfers::render_activity_card(w, cx))
        .child(crate::ui::shell::sidebar_bottom::render_disk_card(w, short, &p, cx))
        .child(crate::ui::shell::sidebar_bottom::render_sidebar_footer(&p, cx))
}

/// The `plus` beside the Favorites heading (TH-11): adds the selected or current folder. Hidden with the
/// section's rows while it is collapsed.
fn heading_button(section: SidebarSection, collapsed: bool, p: &Palette, cx: &mut Context<Workspace>) -> Option<AnyElement> {
    (section == SidebarSection::Favorites && !collapsed).then(|| {
        div()
            .id("fav-add")
            .debug_selector(|| "fav-add".into())
            .role(Role::Button)
            .aria_label("Add favorite")
            .flex_none()
            .size_6()
            .mr_1()
            .flex()
            .items_center()
            .justify_center()
            .rounded_sm()
            .text_color(p.sidebar_muted)
            .hover(|s| s.bg(p.hover).text_color(p.text))
            .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new("Add the selected or current folder").build(window, cx))
            .child(icon("plus").xsmall())
            .on_click(cx.listener(|w, _, _, cx| w.add_favorite(cx)))
            .into_any_element()
    })
}

fn section_items(
    w: &Workspace,
    section: SidebarSection,
    loc: &Path,
    recents: &[PathBuf],
    row_h: Pixels,
    p: &Palette,
    cx: &mut Context<Workspace>,
) -> Vec<AnyElement> {
    match section {
        SidebarSection::Favorites => favorite_items(w, loc, row_h, p, cx),
        SidebarSection::Recent => recents
            .iter()
            .map(|r| {
                sidebar_item(format!("recent-{}", r.display()).into(), icon("clock"), display_name(r).into(), loc == r, row_h, p)
                    .on_click(cx.listener(navigate_on_click(r.clone())))
                    .into_any_element()
            })
            .collect(),
        SidebarSection::Cloud => w
            .clouds
            .iter()
            .map(|c| {
                let id = format!("cloud-{}", c.path.display());
                let full = SharedString::from(label_cloud_drive(&c.label, &c.path));
                sidebar_item(id.clone().into(), icon("cloud"), c.label.clone().into(), loc == c.path, row_h, p)
                    .debug_selector(move || id.clone())
                    .aria_label(full.clone())
                    .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(full.clone()).build(window, cx))
                    .on_click(cx.listener(navigate_on_click(c.path.clone())))
                    .into_any_element()
            })
            .collect(),
        SidebarSection::Tags => tag_items(w, row_h, p, cx),
        SidebarSection::Locations => w
            .volumes
            .iter()
            .filter(|m| m.local)
            .map(|m| {
                sidebar_item(format!("vol-{}", m.path.display()).into(), icon("hard-drive"), m.name().into(), loc == m.path, row_h, p)
                    .on_click(cx.listener(navigate_on_click(m.path.clone())))
                    .children(m.ejectable.then(|| crate::ui::remote::network::eject_button(m, cx)))
                    .into_any_element()
            })
            .collect(),
        SidebarSection::Network => {
            let mut items = crate::ui::remote::network::network_items(w, loc, row_h, p, cx);
            items.extend(crate::ui::remote::sidebar_items(loc, row_h, p, cx));
            items.push(
                sidebar_item("connect".into(), icon("plus"), "Connect to server…".into(), false, row_h, p)
                    .text_color(p.sidebar_muted)
                    .on_click(|_, w, cx| w.dispatch_action(Box::new(ConnectToServer), cx))
                    .into_any_element(),
            );
            items
        }
    }
}

fn favorite_items(w: &Workspace, loc: &Path, row_h: Pixels, p: &Palette, cx: &mut Context<Workspace>) -> Vec<AnyElement> {
    w.prefs
        .favorites
        .iter()
        // Home is the row on top (TH-Q7); it stays stored so an older version still lists it.
        .filter(|f| **f != w.home)
        .map(|f| {
            // A server folder is never stat'ed here; its listing tells.
            let missing = !is_virtual(f) && !f.exists();
            let server = split_virtual(f).filter(|(_, folder)| folder == Path::new("/")).map(|(id, _)| id);
            let label: SharedString = match &server {
                Some(id) => crate::ui::remote::connection_label(id, cx).into(),
                None => display_name(f).into(),
            };
            let remove_name = if server.is_some() { label.to_string() } else { display_name(f) };
            let (remove, shown, selector) = (f.clone(), label.clone(), format!("fav-{}", f.display()));
            let menu_target = (f.clone(), remove_name.clone());
            let group = SharedString::from(selector.clone());
            let row = sidebar_item(selector.clone().into(), icon("folder"), label.clone(), loc == f, row_h, p)
                .relative()
                .group(group.clone())
                .test_support()
                .debug_selector(move || selector)
                .when(missing, |d| d.opacity(0.5))
                .on_click(cx.listener(navigate_on_click(f.clone())))
                .child(
                    div()
                        .id(SharedString::from(format!("fav-rm-{}", remove.display())))
                        .debug_selector(|| format!("fav-rm-{}", remove.display()))
                        .test_support()
                        .role(Role::Button)
                        .aria_label(SharedString::from(label_remove_favorite(&remove_name)))
                        // Shown on hover only and laid over the row's end, so the name keeps the row's width (TH-17 M5).
                        .absolute()
                        .top_1()
                        .bottom_1()
                        .right_1()
                        .w_6()
                        .opacity(0.)
                        .group_hover(group, |s| s.opacity(1.))
                        .bg(p.paper)
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_sm()
                        .text_color(p.sidebar_muted)
                        .hover(|s| s.bg(p.hover).text_color(p.text))
                        .tooltip(move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(format!("Remove {label} from Favorites (folder is kept)"))
                                .build(window, cx)
                        })
                        .child(icon("x").small())
                        .on_click(cx.listener(move |w, _, window, cx| {
                            cx.stop_propagation();
                            w.confirm_remove_favorite(remove.clone(), remove_name.clone(), window, cx);
                        })),
                );
            favorite_menu(row, menu_target, server.map(|id| (id, shown)), cx).into_any_element()
        })
        .collect()
}

/// A favorite's menu: Remove from Favorites (the keyboard and VoiceOver way to the hover-only x, TH-17 F4) and, on a
/// server favorite, Rename… to name the server, as on its sidebar row.
fn favorite_menu<E: ContextMenuExt + 'static>(
    row: E,
    (path, name): (PathBuf, String),
    server: Option<(String, SharedString)>,
    cx: &mut Context<Workspace>,
) -> gpui_kit::component::menu::ContextMenu<E> {
    let rename = server.map(|(id, shown)| (crate::ui::remote::known(&id, cx).address, shown.to_string()));
    let ws = cx.entity().downgrade();
    row.context_menu(move |menu, _, _| {
        let (remove_ws, path, name) = (ws.clone(), path.clone(), name.clone());
        let menu = menu.item(glyph_item("Remove from Favorites", "x").on_click(move |_, window, cx| {
            let _ = remove_ws.update(cx, |w, cx| w.confirm_remove_favorite(path.clone(), name.clone(), window, cx));
        }));
        let ws = ws.clone();
        menu.when_some(rename.clone(), move |m, (address, shown)| {
            m.item(glyph_item("Rename…", "pencil").on_click(move |_, window, cx| {
                let _ = ws.update(cx, |w, cx| w.rename_server(address.clone(), shown.clone(), window, cx));
            }))
        })
    })
}

fn tag_items(w: &Workspace, row_h: Pixels, p: &Palette, cx: &mut Context<Workspace>) -> Vec<AnyElement> {
    w.standard_tags
        .iter()
        .map(|(name, tag)| {
            // The English name stays the filter key; Finder's localized name is shown (D-3).
            let on = w.tag_filter.as_deref() == Some(*name);
            let (name, label) = (*name, w.tag_label(name));
            sidebar_row(SharedString::from(format!("tag-{name}")), on, row_h, p)
                .aria_label(SharedString::from(tag_aria_label(&label)))
                .child(div().size(px(10.)).rounded_full().bg(crate::ui::shell::theme::tag_color(tag.color, p).unwrap_or(p.muted)))
                .child(SharedString::from(label))
                .on_click(cx.listener(move |w, _, _, cx| w.toggle_tag_filter(name, cx)))
                .into_any_element()
        })
        .collect()
}

/// Pane `ix`'s item count and selection, worked out once per frame for its footer and selection bar.
pub(crate) struct PaneCounts<'a> {
    /// Like Finder, the folder's own items, not those of expanded folders.
    items: usize,
    /// The selected rows that are shown: a selection the filter hides counts as none.
    pub(crate) selected: Vec<&'a Entry>,
    pub(crate) bytes: u64,
}

impl<'a> PaneCounts<'a> {
    pub(crate) fn of(w: &'a Workspace, ix: usize) -> Self {
        let tab = w.panes[ix].tab();
        let grouped = w.grouped_rows(tab);
        // A collapsed group's items still belong to the folder (TH-10).
        let items =
            grouped.counts.map_or_else(|| grouped.shown.iter().filter(|r| r.depth == 0).count(), |[folders, files]| folders + files);
        let rows: Vec<&Entry> = grouped.shown.iter().map(|r| r.entry).collect();
        let selected = tab.selected(&rows);
        let bytes = selected.iter().filter_map(|e| e.size).sum();
        Self { items, selected, bytes }
    }
}

/// The footer's item count, then the selection and the selection's size.
pub(crate) fn status_info(counts: &PaneCounts) -> String {
    let mut info = if counts.items == 1 { "1 item".to_owned() } else { format!("{} items", counts.items) };
    if !counts.selected.is_empty() {
        info.push_str(&format!(" · {} selected", counts.selected.len()));
        if counts.bytes > 0 {
            info.push_str(&format!(" · {}", format_size(counts.bytes)));
        }
    }
    info
}

//! Window chrome: toolbar, sidebar, key bar, optional panels and the overall layout.

use crate::app::actions::*;
use crate::app::settings_model::{Settings, SidebarSection};
use crate::app::state::*;
use crate::ui::browser::{DragPreview, icon, render_pane, scrollbar};
use crate::ui::pane_resize::{HANDLE_HALF, PaneDrag, resize_handle};
use crate::ui::shortcuts::{key_for, key_in, key_in_workspace, with_key_badge};
use crate::ui::theme::{BASE_FONT_SIZE, NARROW_W, Palette, STATUS_BAR_H, STATUS_H, STRIP_W, TOOLBAR_H, palette};
use crate::ui::workspace::Workspace;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};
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
    // Key labels need room in proportion to the text size (RD-23): at 125 % they go below 1125 pt.
    let keys_narrow = viewport_w <= NARROW_W * window.rem_size().to_f64() as f32 / BASE_FONT_SIZE;
    let sidebar_w = w.sidebar_width(viewport_w);
    let shown = !w.prefs.sidebar_hidden;

    let mut main = v_flex().flex_1().min_w_0().h_full().child(render_browsers(w, viewport_w, window, cx));
    if w.terminal_open
        && let Some(term) = &w.terminal
    {
        let height = w.terminal_height(viewport_h);
        main = main.child(bottom_pane(height, term.clone().into_any_element(), PaneDrag::Terminal, &p, cx));
    }
    if w.queue_open {
        let queue = crate::ui::transfers::render_queue(w, cx).into_any_element();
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

    let preview_w = w.side_preview_width(viewport_w);
    let preview = (preview_w > 0.).then(|| crate::ui::preview::render_preview(w, window, cx).into_any_element());

    let root = v_flex()
        .id("workspace")
        .size_full()
        .bg(p.canvas)
        .text_color(p.text)
        .text_size(rems(1.))
        .key_context(WORKSPACE)
        .on_modifiers_changed(cx.listener(|w, e: &ModifiersChangedEvent, _, cx| w.key_badge_modifiers(e.modifiers, cx)))
        .child(render_toolbar(w, window, cx))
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
        .child(render_key_bar(w, keys_narrow, window, cx));
    let root = w.register_actions(root, cx);
    let root = w.register_file_actions(root, cx);
    let root = crate::ui::remote::guard_actions(root, cx);
    w.register_saved_workspace_actions(root, cx)
}

/// Browser panes side by side; in Split view the first takes `split_ratio` of the area beside the
/// action strip (RD-16), with the split's resize handle centred on the strip's left edge.
fn render_browsers(w: &Workspace, viewport_w: f32, window: &mut Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    let browsers = h_flex().flex_1().min_h_0().relative();
    let counts: Vec<PaneCounts> = (0..w.panes.len()).map(|ix| PaneCounts::of(w, ix)).collect();
    if w.panes.len() < 2 {
        return browsers.child(render_pane(w, 0, &counts[0], window, cx));
    }
    let first_w = w.pane_width(0, viewport_w);
    browsers
        .child(h_flex().h_full().min_w_0().flex_none().w(px(first_w)).child(render_pane(w, 0, &counts[0], window, cx)))
        .child(crate::ui::strip::render(w, &counts[w.active_pane], window, cx))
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

/// A terminal or queue under the browser, with its resize handle on the top edge.
fn bottom_pane(height: f32, content: AnyElement, kind: PaneDrag, p: &Palette, cx: &mut Context<Workspace>) -> impl IntoElement {
    div().relative().h(px(height)).flex_none().border_t_1().border_color(p.line).child(content).child(resize_handle(kind, cx).top_0())
}

/// An icon button whose tooltip carries the action's current key, if any.
pub(crate) fn tool_button(id: &'static str, ico: &'static str, label: &'static str, action: &dyn Action, cx: &App) -> Button {
    let tip = key_for(action, cx).map_or_else(|| label.to_owned(), |key| format!("{label} {}", Kbd::format(&key)));
    Button::new(id).ghost().small().icon(icon(ico)).accessibility_label(label).tooltip(tip)
}

/// The title bar (RD-11): sidebar and Split view (T-381) buttons, Back/Forward, Refresh (RD-Q12) and the workspace switcher on
/// the left, the ⌘K field in the middle. Up and Search live in the menus, keys and the palette (RD-Q3).
/// NW-05: it is the window's title bar; `TitleBar` (id `title-bar`) moves the window from its empty parts,
/// zooms on a double click and keeps 80 pt free for the traffic lights, which full screen hides.
fn render_toolbar(w: &Workspace, window: &Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    let p = palette(cx);
    let tab = w.tab();
    let (can_back, can_fwd) = (tab.overview || !tab.back.is_empty(), !tab.forward.is_empty());
    let sidebar_shown = !w.prefs.sidebar_hidden;
    let split = w.panes.len() > 1;
    let command = with_key_badge(command_field(&p, cx), "command-field", &OpenCommandPalette, w, cx);
    let items = h_flex()
        .id("toolbar")
        .test_support()
        .role(Role::Toolbar)
        .aria_label("Title bar")
        .size_full()
        .min_w_0()
        .pr_3()
        .gap_1()
        // gpui's Button lets a click bubble on: a double click on a button would also zoom the window through
        // TitleBar's double-click handler. Empty parts of the bar still zoom and drag.
        .child(
            h_flex()
                .id("toolbar-buttons")
                .gap_1()
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(with_key_badge(
                    tool_button("sidebar-toggle", "panel-left", "Sidebar", &ToggleSidebar, cx)
                        .selected(sidebar_shown)
                        .toggled(sidebar_shown)
                        .on_click(|_, w, cx| w.dispatch_action(Box::new(ToggleSidebar), cx)),
                    "sidebar-toggle",
                    &ToggleSidebar,
                    w,
                    cx,
                ))
                .child(with_key_badge(
                    tool_button("split-toggle", "columns-2", "Split view", &ToggleSplit, cx)
                        .selected(split)
                        .toggled(split)
                        .on_click(|_, w, cx| w.dispatch_action(Box::new(ToggleSplit), cx)),
                    "split-toggle",
                    &ToggleSplit,
                    w,
                    cx,
                ))
                .child(with_key_badge(
                    tool_button("back", "chevron-left", "Back", &GoBack, cx)
                        .disabled(!can_back)
                        .on_click(|_, w, cx| w.dispatch_action(Box::new(GoBack), cx)),
                    "back",
                    &GoBack,
                    w,
                    cx,
                ))
                .child(with_key_badge(
                    tool_button("fwd", "chevron-right", "Forward", &GoForward, cx)
                        .disabled(!can_fwd)
                        .on_click(|_, w, cx| w.dispatch_action(Box::new(GoForward), cx)),
                    "fwd",
                    &GoForward,
                    w,
                    cx,
                ))
                .child(with_key_badge(
                    tool_button("refresh", "refresh-cw", "Refresh", &Refresh, cx)
                        .on_click(|_, w, cx| w.dispatch_action(Box::new(Refresh), cx)),
                    "refresh",
                    &Refresh,
                    w,
                    cx,
                ))
                .child(with_key_badge(workspace_switcher(w, cx), "workspace-switcher", &SwitchWorkspace, w, cx)),
        )
        .child(div().flex_1())
        // Shrinks from 360 to 160 px so the title bar fits the 760 px minimum window width.
        .child(div().id("command-slot").flex_1().min_w(px(160.)).max_w(px(360.)).on_click(|_, _, cx| cx.stop_propagation()).child(command))
        .child(div().flex_1());
    component::TitleBar::new()
        .h(px(TOOLBAR_H))
        .bg(p.panel)
        .border_color(p.line)
        // Full screen: no lights; the bar adds its own px_3 start padding.
        .when(window.is_fullscreen(), |bar| bar.pl_0())
        .child(items)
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

pub(crate) fn sidebar_item(id: SharedString, ico: Icon, label: SharedString, on: bool, p: &Palette) -> Stateful<Div> {
    h_flex()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .aria_selected(on)
        .h(px(28.))
        .px_2()
        .gap_2()
        .rounded_md()
        .text_sm()
        .when(on, |d| d.bg(p.selection))
        .when(!on, |d| d.hover(|s| s.bg(p.hover)))
        .child(ico.small().text_color(p.muted))
        .child(div().flex_1().truncate().child(label))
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
    p: &Palette,
) -> impl IntoElement {
    let id = format!("sidebar-section-{}", section.name());
    let preview_label = SharedString::from(section.name().to_uppercase());
    let move_onto = move |onto: SidebarSection, cx: &mut App| Settings::update(cx, |s| s.move_sidebar_section(section, onto));
    div()
        .id(SharedString::from(id.clone()))
        .debug_selector(move || id.clone())
        .key_context(SIDEBAR_HEADING)
        .when_some(prev, |d, prev| d.on_action(move |_: &MoveSectionUp, _, cx| move_onto(prev, cx)))
        .when_some(next, |d, next| d.on_action(move |_: &MoveSectionDown, _, cx| move_onto(next, cx)))
        .mt_3()
        .mb_1()
        .on_drag(SectionDrag(section), move |_, _, _, cx| cx.new(|_| DragPreview { label: preview_label.clone() }))
        .child(
            Button::new(SharedString::from(format!("sidebar-heading-{}", section.name())))
                .ghost()
                .xsmall()
                .w_full()
                .justify_start()
                .text_color(p.muted)
                .icon(icon(if collapsed { "chevron-right" } else { "chevron-down" }))
                .label(section.name().to_uppercase())
                .accessibility_label(label_section_heading(section, collapsed))
                .on_click(move |_, _, cx| Settings::update(cx, |s| s.toggle_collapsed(section))),
        )
        .context_menu(move |menu, _, _| {
            let move_item = |label: &'static str, onto: SidebarSection| {
                PopupMenuItem::new(label).on_click(move |_: &ClickEvent, _: &mut Window, cx: &mut App| move_onto(onto, cx))
            };
            menu.when_some(prev, |m, prev| m.item(move_item("Move Up", prev)))
                .when_some(next, |m, next| m.item(move_item("Move Down", next)))
                .separator()
                .item(
                    PopupMenuItem::new(if collapsed { "Expand" } else { "Collapse" })
                        .on_click(move |_, _, cx| Settings::update(cx, |s| s.toggle_collapsed(section))),
                )
        })
}

fn navigate_on_click(path: PathBuf) -> impl Fn(&mut Workspace, &ClickEvent, &mut Window, &mut Context<Workspace>) {
    move |w, _, window, cx| {
        w.navigate(path.clone(), cx);
        w.focus_browser(window, cx);
    }
}

fn render_sidebar(w: &Workspace, width: f32, window: &mut Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    let p = palette(cx);
    // The Overview's folder is not shown, so no sidebar item marks it.
    let loc = if w.tab().overview { PathBuf::new() } else { w.tab().location.clone() };
    let recents: Vec<PathBuf> = w.prefs.recents.iter().filter(|r| !w.prefs.favorites.contains(r)).take(5).cloned().collect();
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

    let scroll = window.use_keyed_state("sidebar-scroll", cx, |_, _| ScrollHandle::new()).read(cx).clone();
    let mut sidebar = v_flex().id("sidebar").size_full().px_2().pt_1().pb_3().overflow_y_scroll().track_scroll(&scroll).child(
        sidebar_item("sidebar-overview".into(), icon("layout-grid"), "Overview".into(), w.tab().overview, &p)
            .test_support()
            .mt_1()
            .on_click(cx.listener(|w, _, window, cx| {
                w.show_overview(cx);
                w.focus_browser(window, cx);
            })),
    );
    for (ix, &(section, collapsed)) in sections.iter().enumerate() {
        let prev = ix.checked_sub(1).map(|i| sections[i].0);
        let next = sections.get(ix + 1).map(|s| s.0);
        let items = if collapsed { Vec::new() } else { section_items(w, section, &loc, &recents, &p, cx) };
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
                .child(sidebar_heading(section, collapsed, prev, next, &p))
                .children(items),
        );
    }
    sidebar = sidebar.child(crate::ui::shelf::render_shelf(window, &p, cx));
    let bar = scrollbar(&scroll, "sidebar-bar".into(), cx);
    v_flex()
        .debug_selector(|| "sidebar-pane".into())
        .key_context(SIDEBAR)
        .w(px(width))
        .flex_none()
        .h_full()
        .bg(p.panel)
        .border_r_1()
        .border_color(p.line)
        .child(div().relative().flex_1().min_h_0().child(sidebar).children(bar))
        .children(crate::ui::transfers::render_activity_card(w, cx))
}

fn section_items(
    w: &Workspace,
    section: SidebarSection,
    loc: &Path,
    recents: &[PathBuf],
    p: &Palette,
    cx: &mut Context<Workspace>,
) -> Vec<AnyElement> {
    match section {
        SidebarSection::Favorites => favorite_items(w, loc, p, cx),
        SidebarSection::Recent => recents
            .iter()
            .map(|r| {
                sidebar_item(format!("recent-{}", r.display()).into(), icon("clock"), display_name(r).into(), loc == r, p)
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
                sidebar_item(id.clone().into(), icon("cloud"), c.label.clone().into(), loc == c.path, p)
                    .debug_selector(move || id.clone())
                    .aria_label(full.clone())
                    .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(full.clone()).build(window, cx))
                    .on_click(cx.listener(navigate_on_click(c.path.clone())))
                    .into_any_element()
            })
            .collect(),
        SidebarSection::Tags => tag_items(w, p, cx),
        SidebarSection::Locations => w
            .volumes
            .iter()
            .filter(|m| m.local)
            .map(|m| {
                sidebar_item(format!("vol-{}", m.path.display()).into(), icon("hard-drive"), m.name().into(), loc == m.path, p)
                    .on_click(cx.listener(navigate_on_click(m.path.clone())))
                    .children(m.ejectable.then(|| crate::ui::network::eject_button(m, cx)))
                    .into_any_element()
            })
            .collect(),
        SidebarSection::Network => {
            let mut items = crate::ui::network::network_items(w, loc, p, cx);
            items.extend(crate::ui::remote::sidebar_items(loc, p, cx));
            items.push(
                sidebar_item("connect".into(), icon("plus"), "Connect to server…".into(), false, p)
                    .text_color(p.muted)
                    .on_click(|_, w, cx| w.dispatch_action(Box::new(ConnectToServer), cx))
                    .into_any_element(),
            );
            items
        }
    }
}

fn favorite_items(w: &Workspace, loc: &Path, p: &Palette, cx: &mut Context<Workspace>) -> Vec<AnyElement> {
    let mut items: Vec<AnyElement> = w
        .prefs
        .favorites
        .iter()
        .map(|f| {
            // A server folder is never stat'ed here; its listing tells.
            let missing = !is_virtual(f) && !f.exists();
            let server = split_virtual(f).filter(|(_, folder)| folder == Path::new("/")).map(|(id, _)| id);
            let label: SharedString = match &server {
                Some(id) => crate::ui::remote::connection_label(id, cx).into(),
                None if *f == w.home => "Home".into(),
                None => display_name(f).into(),
            };
            let remove_name = if server.is_some() { label.to_string() } else { display_name(f) };
            let (remove, shown, selector) = (f.clone(), label.clone(), format!("fav-{}", f.display()));
            let row =
                sidebar_item(selector.clone().into(), icon(if *f == w.home { "house" } else { "folder" }), label.clone(), loc == f, p)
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
                            .flex_none()
                            .size_6()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_sm()
                            .text_color(p.muted)
                            .hover(|s| s.bg(p.line).text_color(p.text))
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
            match server {
                Some(id) => rename_server_menu(row, &id, shown, cx).into_any_element(),
                None => row.into_any_element(),
            }
        })
        .collect();
    items.push(
        sidebar_item("fav-add".into(), icon("plus"), "Add favorite".into(), false, p)
            .debug_selector(|| "fav-add".into())
            .text_color(p.muted)
            .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new("Add the selected or current folder").build(window, cx))
            .on_click(cx.listener(|w, _, _, cx| w.add_favorite(cx)))
            .into_any_element(),
    );
    items
}

/// A server favorite's menu: Rename… names the server, as on its sidebar row.
fn rename_server_menu<E: ContextMenuExt + 'static>(
    row: E,
    id: &str,
    shown: SharedString,
    cx: &mut Context<Workspace>,
) -> gpui_kit::component::menu::ContextMenu<E> {
    let address = crate::ui::remote::known(id, cx).address;
    let ws = cx.entity().downgrade();
    row.context_menu(move |menu, _, _| {
        let (ws, address, shown) = (ws.clone(), address.clone(), shown.to_string());
        menu.item(PopupMenuItem::new("Rename…").on_click(move |_, window, cx| {
            let _ = ws.update(cx, |w, cx| w.rename_server(address.clone(), shown.clone(), window, cx));
        }))
    })
}

fn tag_items(w: &Workspace, p: &Palette, cx: &mut Context<Workspace>) -> Vec<AnyElement> {
    w.standard_tags
        .iter()
        .map(|(name, color, _)| {
            // The English name stays the filter key; Finder's localized name is shown (D-3).
            let on = w.tag_filter.as_deref() == Some(*name);
            let (name, label) = (*name, w.tag_label(name));
            h_flex()
                .id(SharedString::from(format!("tag-{name}")))
                .role(Role::Button)
                .aria_label(SharedString::from(tag_aria_label(&label)))
                .aria_selected(on)
                .h(px(28.))
                .px_2()
                .gap_2()
                .rounded_md()
                .text_sm()
                .when(on, |d| d.bg(p.selection))
                .when(!on, |d| d.hover(|s| s.bg(p.hover)))
                .child(div().size(px(10.)).rounded_full().bg(rgb(*color)))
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
        let tree = w.tree_rows_for(tab);
        let items = tree.iter().filter(|r| r.depth == 0).count();
        let rows: Vec<&Entry> = tree.iter().map(|r| r.entry).collect();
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

/// The key bar (RD-09): view and window keys on the left, then the status text and the Full Disk Access
/// button; the clipboard chip and, while the sidebar is hidden, the activity chip (RD-10) on the right.
fn render_key_bar(w: &Workspace, narrow: bool, window: &Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    let p = palette(cx);
    let split = w.panes.len() > 1;
    // The keys that work in the active pane's list, where Space previews.
    let pane = &w.pane_focus[w.active_pane];
    // `key_in` reads the last frame, which a new list (window open, split, workspace switch) is not in
    // yet: draw once more. The list is always drawn, so this ends after one frame.
    if !pane.is_rendered(window) {
        let ws = cx.entity().downgrade();
        window.on_next_frame(move |_, cx| {
            ws.update(cx, |_, cx| cx.notify()).ok();
        });
    }
    let key = |id, label, action: &dyn Action, on| key_button(id, label, key_in(action, pane, window), on, narrow, &p);
    let preview = crate::ui::remote::off_if_refused(key("key-preview", "Preview", &TogglePreview, Some(w.preview_open)), w, &TogglePreview)
        .on_click(cx.listener(|w, _, window, cx| {
            window.dispatch_action(Box::new(TogglePreview), cx);
            w.focus_browser(window, cx);
        }));
    h_flex()
        .id("key-bar")
        .debug_selector(|| "key-bar".into())
        .role(Role::Toolbar)
        .aria_label("Keys")
        .h(px(STATUS_BAR_H))
        .flex_none()
        .px_3()
        .gap_1()
        .text_xs()
        .bg(p.panel)
        .border_t_1()
        .border_color(p.line)
        .child(preview)
        .child(key("key-split", "Split", &ToggleSplit, Some(split)).on_click(dispatch(&ToggleSplit)))
        // Tab switches panes only from the list; the key bar shows a key that works from anywhere.
        .when(split, |d| {
            let other = key_in_workspace(&FocusOtherPane, window);
            d.child(key_button("key-other-pane", "Other pane", other, None, narrow, &p).on_click(dispatch(&FocusOtherPane)))
        })
        .child(
            key("key-terminal", "Terminal", &ToggleTerminal, Some(w.terminal_open))
                .when_some(
                    w.terminal_badge.as_ref().filter(|_| !w.terminal_open).and_then(|b| Some((b, b.text?))),
                    |button, (badge, text)| {
                        let color = badge.look.tone.color(&p);
                        button.accessibility_label(format!("Terminal, {text}")).child(
                            h_flex()
                                .gap_1()
                                .text_color(color)
                                .child(crate::terminal_view::state_icon(&badge.look, Some(color)))
                                .child(text),
                        )
                    },
                )
                .on_click(dispatch(&ToggleTerminal)),
        )
        .child(
            crate::ui::remote::off_if_refused(key("key-new-folder", "New folder", &NewFolder, None), w, &NewFolder)
                .on_click(dispatch(&NewFolder)),
        )
        .child(key("key-new-tab", "New tab", &NewTab, None).on_click(dispatch(&NewTab)))
        .child(div().ml_3().min_w_0().truncate().text_color(p.text).children(w.status.clone()))
        .when(crate::ui::fda::status_offers(w, cx), |d| d.child(crate::ui::fda::grant_button("status-fda").ghost().small().h(px(STATUS_H))))
        .when(crate::ui::admin::status_offers(w), |d| d.child(crate::ui::admin::retry_button(w, cx).ghost().small().h(px(STATUS_H))))
        .child(div().flex_1())
        .when_some(w.clipboard.as_ref(), |d, c| {
            d.child(
                Button::new("clip")
                    .ghost()
                    .small()
                    .h(px(STATUS_H))
                    .label(c.chip_label())
                    .tooltip("Clear clipboard marks")
                    .on_click(cx.listener(|w, _, _, cx| w.clear_clipboard(cx))),
            )
        })
        .children(crate::ui::transfers::render_activity_chip(w, cx))
}

/// `[key] Label`; the caller adds the click. An unbound key shows the label alone, a narrow window the
/// key alone. `on` is the pressed state of a toggle key.
fn key_button(id: &'static str, label: &'static str, key: Option<Keystroke>, on: Option<bool>, narrow: bool, p: &Palette) -> Button {
    let show_label = !narrow || key.is_none();
    Button::new(id)
        .ghost()
        .small()
        .h(px(STATUS_H))
        .accessibility_label(label)
        .children(key.map(Kbd::new))
        .when(show_label, |b| b.child(label))
        .when(!show_label, |b| b.tooltip(label))
        .when_some(on, |b, on| b.selected(on).toggled(on).when(on, |b| b.text_color(p.accent)))
}

fn dispatch(action: &dyn Action) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let action = action.boxed_clone();
    move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx)
}

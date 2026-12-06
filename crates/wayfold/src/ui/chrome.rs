//! Window chrome: toolbar, sidebar, status bar, optional panels and the overall layout.

use crate::app::actions::*;
use crate::app::settings_model::{Settings, SidebarSection};
use crate::app::state::*;
use crate::ui::browser::{DragPreview, icon, render_pane, scrollbar};
use crate::ui::pane_resize::{HANDLE_HALF, PaneDrag, resize_handle};
use crate::ui::shortcuts::with_key_badge;
use crate::ui::theme::{NARROW_W, Palette, STATUS_BAR_H, STATUS_H, TOOLBAR_H, palette};
use crate::ui::workspace::Workspace;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::{Path, PathBuf};
use wayfold_core::fs::{Entry, format_size};

pub fn render_workspace(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    w.ensure_scroll_handles();
    w.reconcile_clipboard();
    let p = palette(cx);
    let viewport = window.viewport_size();
    let (viewport_w, viewport_h) = (viewport.width.to_f64() as f32, viewport.height.to_f64() as f32);
    let narrow = viewport_w <= NARROW_W;
    let sidebar_w = w.sidebar_width(viewport_w);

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
        .child(render_toolbar(w, cx))
        .child(
            h_flex()
                .flex_1()
                .min_h_0()
                .relative()
                .child(render_sidebar(w, sidebar_w, window, cx))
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
                .when(!narrow, |d| d.child(resize_handle(PaneDrag::Sidebar, cx).left(px(sidebar_w - HANDLE_HALF))))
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
        .child(render_status(w, cx));
    let root = w.register_actions(root, cx);
    let root = w.register_file_actions(root, cx);
    w.register_saved_workspace_actions(root, cx)
}

/// Browser panes side by side; in Split view the first takes `split_ratio` of the area.
fn render_browsers(w: &mut Workspace, viewport_w: f32, window: &mut Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    let browsers = h_flex().flex_1().min_h_0().relative();
    if w.panes.len() < 2 {
        return browsers.child(render_pane(w, 0, window, cx));
    }
    let ratio = w.split_ratio(viewport_w);
    browsers
        .child(h_flex().h_full().min_w_0().flex_none().w(relative(ratio)).child(render_pane(w, 0, window, cx)))
        .children((1..w.panes.len()).map(|ix| render_pane(w, ix, window, cx).into_any_element()))
        .child(resize_handle(PaneDrag::Split, cx).left(relative(ratio)))
        .on_drag_move(cx.listener(|w, ev: &DragMoveEvent<PaneDrag>, _, cx| {
            if *ev.drag(cx) == PaneDrag::Split {
                let area = ev.bounds.size.width.to_f64() as f32;
                let ratio = ((ev.event.position.x - ev.bounds.left()).to_f64() as f32 - HANDLE_HALF) / area;
                w.resize_split(ratio, area, cx);
            }
        }))
}

/// A terminal or queue under the browser, with its resize handle on the top edge.
fn bottom_pane(height: f32, content: AnyElement, kind: PaneDrag, p: &Palette, cx: &mut Context<Workspace>) -> impl IntoElement {
    div().relative().h(px(height)).flex_none().border_t_1().border_color(p.line).child(content).child(resize_handle(kind, cx).top_0())
}

fn tool_button(id: &'static str, ico: &'static str, tip: &'static str) -> Button {
    Button::new(id).ghost().small().icon(icon(ico)).tooltip(tip)
}

fn render_toolbar(w: &Workspace, cx: &mut Context<Workspace>) -> impl IntoElement {
    let p = palette(cx);
    let tab = w.tab();
    let (can_back, can_fwd, can_up) = (!tab.back.is_empty(), !tab.forward.is_empty(), tab.location.parent().is_some());
    let view = tab.view;
    let split = w.panes.len() > 1;
    let path_field: AnyElement = if w.path_editing {
        div()
            .key_context(PATH_INPUT)
            .on_action(cx.listener(|w, _: &CompletePath, window, cx| w.complete_path(window, cx)))
            .child(Input::new(&w.path_input).small().cleanable(false).list(&w.path_list))
            .into_any_element()
    } else {
        div()
            .id("path-display")
            .role(Role::Button)
            .aria_label(SharedString::from(format!("Current folder {}, click to edit path", tab.location.display())))
            .flex_1()
            .h(px(28.))
            .px_2()
            .flex()
            .items_center()
            .rounded_md()
            .border_1()
            .border_color(p.line)
            .bg(p.control)
            .text_sm()
            .truncate()
            .cursor_text()
            .child(SharedString::from(crate::demo::shown_path(&tab.location)))
            .on_click(cx.listener(|w, _, window, cx| w.start_path_edit(window, cx)))
            .into_any_element()
    };
    h_flex()
        .h(px(TOOLBAR_H))
        .flex_none()
        .px_3()
        .gap_1()
        .bg(p.panel)
        .border_b_1()
        .border_color(p.line)
        .child(with_key_badge(
            tool_button("back", "chevron-left", "Back (⌘[)")
                .disabled(!can_back)
                .on_click(|_, w, cx| w.dispatch_action(Box::new(GoBack), cx)),
            "back",
            &GoBack,
            w,
            cx,
        ))
        .child(with_key_badge(
            tool_button("fwd", "chevron-right", "Forward (⌘])")
                .disabled(!can_fwd)
                .on_click(|_, w, cx| w.dispatch_action(Box::new(GoForward), cx)),
            "fwd",
            &GoForward,
            w,
            cx,
        ))
        .child(with_key_badge(
            tool_button("up", "arrow-up", "Enclosing folder (⌘↑)")
                .disabled(!can_up)
                .on_click(|_, w, cx| w.dispatch_action(Box::new(GoUp), cx)),
            "up",
            &GoUp,
            w,
            cx,
        ))
        .child(with_key_badge(
            tool_button("refresh", "refresh-cw", "Refresh (⌘R)").on_click(|_, w, cx| w.dispatch_action(Box::new(Refresh), cx)),
            "refresh",
            &Refresh,
            w,
            cx,
        ))
        .child(div().flex_1().min_w(px(90.)).mx_2().child(path_field))
        .child(with_key_badge(
            Button::new("search")
                .ghost()
                .small()
                .icon(icon("search"))
                .label("Search")
                .tooltip("Search (⌘F)")
                .on_click(|_, w, cx| w.dispatch_action(Box::new(Search), cx)),
            "search",
            &Search,
            w,
            cx,
        ))
        .child(
            Button::new("view")
                .ghost()
                .small()
                .icon(icon(match view {
                    ViewMode::List => "list",
                    ViewMode::Icons => "layout-grid",
                    ViewMode::Columns => "columns-3",
                }))
                .label("View")
                .tooltip("View options")
                .dropdown_menu({
                    let f = w.filters;
                    let group = tab.sort.group_kind;
                    let folders_first = w.prefs.folders_first;
                    let ext = w.prefs.show_extensions;
                    let (cs, ck, cm) = (w.column_visible("Size"), w.column_visible("Kind"), w.column_visible("Modified"));
                    let all_sizes = w.all_sizes_on(&tab.location);
                    let flat_on = w.search.flat_view_for(tab.id);
                    move |menu, _, _| {
                        menu.menu_with_check("as Icons  ⌘1", view == ViewMode::Icons, Box::new(ViewIcons))
                            .menu_with_check("as List  ⌘2", view == ViewMode::List, Box::new(ViewList))
                            .menu_with_check("as Columns  ⌘3", view == ViewMode::Columns, Box::new(ViewColumns))
                            .separator()
                            .menu("Sort by Name", Box::new(SortByName))
                            .menu("Sort by Size", Box::new(SortBySize))
                            .menu("Sort by Kind", Box::new(SortByKind))
                            .menu("Sort by Date Modified", Box::new(SortByModified))
                            .menu_with_check("Group by kind", group, Box::new(ToggleGroupByKind))
                            .menu_with_check("Folders first", folders_first, Box::new(ToggleFoldersFirst))
                            .separator()
                            .menu_with_check("Hidden files", f.show_hidden, Box::new(ToggleHidden))
                            .menu_with_check("System files", f.show_system, Box::new(ToggleSystem))
                            .menu_with_check("File extensions", ext, Box::new(ToggleExtensions))
                            .separator()
                            .menu_with_check("Size column", cs, Box::new(ToggleSizeColumn))
                            .menu_with_check("Kind column", ck, Box::new(ToggleKindColumn))
                            .menu_with_check("Modified column", cm, Box::new(ToggleModifiedColumn))
                            .separator()
                            .menu_with_check("Calculate all sizes", all_sizes, Box::new(ToggleAllSizes))
                            .menu_with_check("Flat view", flat_on, Box::new(ToggleFlatView))
                    }
                }),
        )
        .child(with_key_badge(
            Button::new("split")
                .ghost()
                .small()
                .icon(icon("columns-2"))
                .label("Split")
                .selected(split)
                .tooltip("Split view (⌘⇧D)")
                .on_click(|_, w, cx| w.dispatch_action(Box::new(ToggleSplit), cx)),
            "split",
            &ToggleSplit,
            w,
            cx,
        ))
        .child(with_key_badge(more_button(), "more", &OpenCommandPalette, w, cx))
        .children(crate::ui::transfers::render_status_icon(w, cx))
}

fn more_button() -> impl IntoElement {
    tool_button("more", "ellipsis", "More commands (⌘K)").dropdown_menu(|menu, _, _| {
        menu.menu("Command Palette…", Box::new(OpenCommandPalette))
            .separator()
            .menu("Add to Favorites", Box::new(AddFavorite))
            .menu("Tags…", Box::new(EditTags))
            .separator()
            .menu("Copy", Box::new(CopyItems))
            .menu("Cut", Box::new(CutItems))
            .menu("Paste", Box::new(PasteItems))
            .separator()
            .menu("Batch Rename…", Box::new(BatchRename))
            .menu("Open With…", Box::new(OpenWith))
            .menu("Preview", Box::new(TogglePreview))
            .separator()
            .menu("Compare Folders…", Box::new(CompareFolders))
            .menu("Analyze Disk Usage…", Box::new(AnalyzeDiskUsage))
            .menu("Create Archive…", Box::new(CreateArchive))
            .menu("Extract Archive…", Box::new(ExtractArchive))
            .separator()
            .menu("Connect to Server…", Box::new(ConnectToServer))
    })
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
    let loc = w.tab().location.clone();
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
    let mut sidebar = v_flex().id("sidebar").size_full().px_2().py_1().overflow_y_scroll().track_scroll(&scroll);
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
    div()
        .debug_selector(|| "sidebar-pane".into())
        .relative()
        .w(px(width))
        .flex_none()
        .h_full()
        .bg(p.panel)
        .border_r_1()
        .border_color(p.line)
        .child(sidebar)
        .children(bar)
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
            let missing = !f.exists();
            let label: SharedString = if *f == w.home { "Home".into() } else { display_name(f).into() };
            let remove = f.clone();
            sidebar_item(
                format!("fav-{}", f.display()).into(),
                icon(if *f == w.home { "house" } else { "folder" }),
                label.clone(),
                loc == f,
                p,
            )
            .when(missing, |d| d.opacity(0.5))
            .on_click(cx.listener(navigate_on_click(f.clone())))
            .child(
                div()
                    .id(SharedString::from(format!("fav-rm-{}", remove.display())))
                    .debug_selector(|| format!("fav-rm-{}", remove.display()))
                    .role(Role::Button)
                    .aria_label(SharedString::from(label_remove_favorite(&display_name(&remove))))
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
                    .on_click(cx.listener(move |w, _, _, cx| {
                        cx.stop_propagation();
                        w.remove_favorite(&remove, cx);
                    })),
            )
            .into_any_element()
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

/// The status bar's left text: item count, then the selection and its size.
pub(crate) fn status_info(w: &Workspace) -> String {
    let tree = w.tree_rows_for(w.tab());
    let top_level = tree.iter().filter(|r| r.depth == 0).count();
    let rows: Vec<&Entry> = tree.iter().map(|r| r.entry).collect();
    let sel = w.tab().selected(&rows);
    let sel_bytes: u64 = sel.iter().filter_map(|e| e.size).sum();
    // Like Finder, the count is of the folder's own items, not of expanded folders' children.
    let mut info = format!("{} items", top_level);
    if !sel.is_empty() {
        info.push_str(&format!(" · {} selected", sel.len()));
        if sel_bytes > 0 {
            info.push_str(&format!(" · {}", format_size(sel_bytes)));
        }
    }
    info
}

fn render_status(w: &Workspace, cx: &mut Context<Workspace>) -> impl IntoElement {
    let p = palette(cx);
    let info = status_info(w);
    h_flex()
        .debug_selector(|| "status-bar".into())
        .h(px(STATUS_BAR_H))
        .flex_none()
        .px_3()
        .gap_2()
        .text_xs()
        .bg(p.panel)
        .border_t_1()
        .border_color(p.line)
        .child(div().text_color(p.muted).child(SharedString::from(info)))
        .when_some(w.status.clone(), |d, s| d.child(div().ml_3().text_color(p.text).truncate().child(s)))
        .when(crate::ui::fda::status_offers(w, cx), |d| d.child(crate::ui::fda::grant_button("status-fda").ghost().small().h(px(STATUS_H))))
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
        .child(with_key_badge(
            Button::new("term")
                .ghost()
                .small()
                .h(px(STATUS_H))
                .selected(w.terminal_open)
                .icon(icon("square-terminal"))
                .label("Terminal")
                .tooltip("Toggle terminal (F4)")
                .when_some(w.terminal_badge.as_ref().filter(|_| !w.terminal_open), |button, badge| {
                    let color = badge.look.tone.color(&p);
                    button.accessibility_label(format!("Terminal, {}", badge.text)).child(
                        h_flex()
                            .gap_1()
                            .text_color(color)
                            .child(crate::terminal_view::state_icon(&badge.look, Some(color)))
                            .child(badge.text),
                    )
                })
                .on_click(|_, win, cx| win.dispatch_action(Box::new(ToggleTerminal), cx)),
            "term",
            &ToggleTerminal,
            w,
            cx,
        ))
}

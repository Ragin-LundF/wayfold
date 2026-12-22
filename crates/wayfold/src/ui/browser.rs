//! One browser pane: tab strip, breadcrumb, and list / icon / Miller-column views.
//! All views are virtualized (`uniform_list`) so 100k-entry folders stay smooth.

pub mod all_sizes;
pub mod clipboard;
pub mod entry_menu;
pub mod expand_all;
pub mod file_groups;
pub mod file_visual;
pub mod folder_history;
pub mod folder_watch;
pub mod git_status;
pub mod icon_list;
pub mod path_complete;
pub mod pockets;
pub mod recent_changes;
pub mod search;
pub mod select_pattern;
pub mod selection_bar;
pub mod thumbnails;

use crate::app::actions::*;
use crate::app::settings_model::{Mode, Settings};
use crate::app::state::*;
use crate::ui::agent::marks::{AGENT_FILTER, AGENT_WORDS, AgentMarks, filter_chip};
use crate::ui::browser::entry_menu::{MenuItem, background_menu, entry_menu, show_in_enclosing_folder};
use crate::ui::browser::file_groups::{IconLine, group_heading, icon_lines};
use crate::ui::browser::file_visual::entry_visual;
use crate::ui::browser::icon_list::{IconList, LineHeights, TabScroll};
use crate::ui::browser::pockets::{pocket_line, pockets_per_line};
use crate::ui::browser::recent_changes::{RECENT_WORDS, RecentMarks};
use crate::ui::fileops::SizeState;
use crate::ui::settings::tabs::LABEL_FOLDER_GROUPS;
use crate::ui::shell::chrome::{PaneCounts, status_info, tool_button};
use crate::ui::shell::keyboard_menu::{anchor_path, forget_row, is_anchor, record_body, record_row};
use crate::ui::shell::shortcuts::key_for;
use crate::ui::shell::theme::{self, HEADER_H, PANE_STATUS_H, PATH_ROW_H, Palette, TABSTRIP_H, palette};
use crate::ui::shell::workspace::{LIST_COLUMN_MAX_W, LIST_COLUMN_MIN_W, Workspace};
use gpui_kit::base::ElementExt as _;
use gpui_kit::base::TestTextExt as _;
use gpui_kit::base::input::Escape;
use gpui_kit::component::button::{Button, ButtonGroup, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::{Scrollbar, ScrollbarHandle, ScrollbarMode};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _, WindowExt as _};
use gpui_kit::component::{Icon, Side, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::OnceCell;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use wayfold_core::fs::tags::Tag;
use wayfold_core::fs::{self as wfs, Entry, Kind, format_size, free_space_at};
use wayfold_core::git::{Badge, Head};

pub fn icon(name: &str) -> Icon {
    Icon::empty().path(SharedString::from(format!("icons/{name}.svg")))
}

pub fn entry_icon(e: &Entry) -> Icon {
    match e.kind {
        Kind::Dir => icon("folder"),
        Kind::Symlink { to_dir: true, .. } => icon("folder-symlink"),
        Kind::Symlink { .. } => icon("file-symlink"),
        _ => file_icon(e.kind_label()),
    }
}

/// The icon of a file of `kind` (`Entry::kind_label`).
pub(crate) fn file_icon(kind: &str) -> Icon {
    match kind {
        "Image" => icon("file-image"),
        "Archive" => icon("file-archive"),
        "Code" => icon("file-code"),
        "Markdown" | "Text" | "PDF" | "HTML" => icon("file-text"),
        "CSV" => icon("file-spreadsheet"),
        "Audio" => icon("file-music"),
        "Video" => icon("file-play"),
        _ => icon("file"),
    }
}

/// Miller columns: up to two ancestors above the current folder, then the folder itself. A server
/// folder's ancestors end at the server's root.
pub fn column_dirs(loc: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::iter::successors(Some(loc), |dir| wfs::parent_dir(dir)).take(3).map(Path::to_path_buf).collect();
    v.reverse();
    v
}

/// Drag payload for entries moved between panes / folders (F02 drag & drop).
#[derive(Clone)]
pub struct DraggedEntries {
    pub paths: std::rc::Rc<[PathBuf]>,
    /// Same order as `paths`: whether each is a folder (needed for native drags out).
    pub dirs: std::rc::Rc<[bool]>,
}

pub struct DragPreview {
    pub label: SharedString,
}

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        div().px_2().py_1().rounded_md().bg(p.selection).text_color(p.text).text_sm().child(self.label.clone())
    }
}

pub fn format_time(t: Option<SystemTime>) -> String {
    let Some(t) = t else { return "—".into() };
    let Ok(d) = t.duration_since(SystemTime::UNIX_EPOCH) else { return "—".into() };
    let utc = d.as_secs() as i64;
    let secs = utc + wayfold_core::platform::utc_offset(utc);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, dd) = civil_from_days(days);
    format!("{y:04}-{m:02}-{dd:02} {:02}:{:02}", rem / 3600, (rem % 3600) / 60)
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

const TAG_DOT: f32 = 9.;

pub fn tag_dots(e: &Entry, p: &Palette) -> impl IntoElement {
    h_flex().gap(px(3.)).children(
        e.tags.iter().filter_map(|t| theme::tag_color(t.color, p).map(|c| div().size(px(TAG_DOT)).rounded_full().bg(c).flex_none())),
    )
}

/// Clipboard mark: icon + text, never color alone (F01).
pub(crate) fn clip_mark(w: &Workspace, e: &Entry, p: &Palette) -> Option<AnyElement> {
    let mode = w.clip_mode_for(&e.path)?;
    let (ico, label) = if mode == ClipMode::Cut { ("scissors", "CUT") } else { ("copy", "COPY") };
    Some(h_flex().gap_1().text_xs().text_color(p.warning).child(icon(ico).xsmall().text_color(p.warning)).child(label).into_any_element())
}

/// NW-08: the git status letter of a row, never color alone: spoken as its label, explained by a tooltip.
fn git_badge(badge: Option<Badge>, path: &Path, p: &Palette) -> Option<AnyElement> {
    let badge = badge?;
    let letter = SharedString::new_static(badge.letter());
    let tip = SharedString::from(format!("{} (Git)", badge.label()));
    let element = div()
        .id(SharedString::from(format!("git-badge-{}", path.display())))
        .test_support()
        .role(Role::Label)
        .aria_label(badge.label())
        .size(rems(14. / theme::BASE_FONT_SIZE))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_sm()
        .bg(theme::git_badge_color(badge, p))
        .text_color(p.canvas)
        .text_size(rems(10. / theme::BASE_FONT_SIZE))
        .font_weight(FontWeight::BOLD)
        .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx))
        .child(letter.clone())
        .test_text(letter);
    Some(element.into_any_element())
}

/// The row's git state for screen readers, e.g. ", Git modified"; empty without a badge.
fn git_words(badge: Option<Badge>) -> String {
    badge.map(|badge| format!(", Git {}", badge.label().to_lowercase())).unwrap_or_default()
}

use clipboard::ClipMode;

/// T-240: a vertical bar that stays visible (the hint that more follows) while the content is longer
/// than the view; `None` when turned off in Settings. Overlays its parent, which must be `relative()`.
/// Paints with the debug selector `scrollbar-<name>`.
pub(crate) fn scrollbar<H: ScrollbarHandle + Clone>(handle: &H, name: SharedString, cx: &App) -> Option<impl IntoElement + use<H>> {
    cx.global::<Settings>().show_scrollbars.then(|| {
        let selector = format!("scrollbar-{name}");
        div()
            .absolute()
            .inset_0()
            .debug_selector(move || selector)
            .child(Scrollbar::vertical(handle).id(name).mode(ScrollbarMode::Always).viewport_from_layout())
    })
}

/// Right padding that keeps row content out from under the scroll bar, which takes clicks on its strip.
pub(crate) fn bar_gutter(cx: &App) -> Pixels {
    if cx.global::<Settings>().show_scrollbars { Scrollbar::width() } else { px(0.) }
}

pub fn render_pane(w: &Workspace, ix: usize, counts: &PaneCounts, window: &mut Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    let p = palette(cx);
    let pane = &w.panes[ix];
    let tab = pane.tab();
    let active = ix == w.active_pane;
    let focus = w.pane_focus[ix].clone();
    let listing = w.cache.get(&tab.location);
    if active {
        forget_row(w);
    }
    crate::ui::tools::overview::hand_back_focus(w, ix, window, cx);
    let bar = selection_bar::render(w, ix, counts, window, cx);
    let room = selection_bar::room(w, bar.is_some());

    let body: AnyElement = match (listing, tab.view) {
        _ if tab.overview => crate::ui::tools::overview::render(w, ix, cx),
        _ if w.search.active_for(tab.id) => crate::ui::browser::search::render_results(w, ix, room, window, cx),
        (Some(l), _) if l.error.is_some() => listing_error(&p, &tab.location, l.error.as_deref().unwrap_or(""), cx),
        (None, _) => status_message(&p, "Loading…", false),
        (_, ViewMode::List) => render_list(w, ix, room, window, cx).into_any_element(),
        (_, ViewMode::Icons) => render_icons(w, ix, room, window, cx).into_any_element(),
        (_, ViewMode::Columns) => render_columns(w, ix, room, window, cx).into_any_element(),
    };
    let loading = !tab.overview && listing.is_some_and(|l| l.loading);

    let (margin_left, margin_right) = surface_margins(w, ix);
    let surface = v_flex()
        .size_full()
        .overflow_hidden()
        .rounded(px(theme::SURFACE_RADIUS))
        .border_1()
        // In Split view the active pane wears the accent, so it stands out without a selection (R8).
        .border_color(if active && w.panes.len() > 1 { p.accent } else { p.line })
        .bg(p.paper)
        .shadow_sm()
        .child(render_topline(w, ix, cx))
        .child(render_pane_header(w, ix, loading, window, cx))
        .child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .child(
                    div()
                        .id(("pane-body", ix))
                        .test_support()
                        .role(if tab.overview { Role::Group } else { Role::List })
                        .aria_label(SharedString::from({
                            let title = crate::ui::remote::tab_title(tab, cx);
                            if tab.overview { title } else { format!("Files in {title}") }
                        }))
                        .size_full()
                        .track_focus(&focus)
                        // The Overview has no list keys, so Space and Return reach its focused cards.
                        .when(!tab.overview, |d| d.key_context(if w.panes.len() > 1 { BROWSER_SPLIT } else { BROWSER }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |w, _, window, cx| {
                                if w.active_pane != ix {
                                    w.activate_pane(ix, window, cx);
                                }
                            }),
                        )
                        .on_key_down(cx.listener(|w, ev: &KeyDownEvent, _, cx| {
                            let ks = &ev.keystroke;
                            if ks.modifiers.platform || ks.modifiers.control || ks.modifiers.function {
                                return;
                            }
                            if let Some(ch) = ks.key_char.as_deref().filter(|c| c.chars().all(|c| !c.is_control() && c != ' ')) {
                                w.type_to_select(ch, cx);
                            }
                        }))
                        // The Overview shows no folder to drop into.
                        .when(!tab.overview, |d| {
                            d.on_drop(cx.listener(move |w, d: &DraggedEntries, window, cx| {
                                let dest = w.panes[ix].tab().location.clone();
                                w.drop_paths(d.paths.to_vec(), dest, window, cx);
                            }))
                            .on_drop(cx.listener(move |w, d: &ExternalPaths, window, cx| {
                                let dest = w.panes[ix].tab().location.clone();
                                w.drop_paths(d.paths().to_vec(), dest, window, cx);
                            }))
                        })
                        .when(active, |d| d.on_prepaint(record_body(w, ix)))
                        .child(body),
                )
                // After the body, so it paints on top and Tab from the list reaches it next.
                .children(bar),
        )
        .when(!tab.overview, |d| d.child(render_footer(w, ix, counts, &p, cx)));
    div()
        .flex_1()
        .min_w_0()
        .h_full()
        .pl(px(margin_left))
        .pr(px(margin_right))
        // NW-105: a tab from the other pane dropped anywhere but on a tab joins this pane at the end.
        .on_drop(cx.listener(move |w, d: &TabDrag, window, cx| {
            if d.pane != ix {
                w.move_tab_to_pane(d.pane, d.id, ix, None, window, cx);
            }
        }))
        .child(surface)
}

/// Room left and right of pane `ix`'s file surface: the gap to the sidebar before the first pane, the window
/// inset after the last. Between split panes the action strip keeps them apart.
fn surface_margins(w: &Workspace, ix: usize) -> (f32, f32) {
    let left = if ix == 0 { theme::SURFACE_GAP } else { 0. };
    let right = if ix + 1 == w.panes.len() { theme::SURFACE_INSET } else { 0. };
    (left, right)
}

/// The surface's left and right 1-pt borders.
const SURFACE_BORDERS: f32 = 2.;

/// Width of pane `ix`'s file surface inside its borders.
pub(crate) fn surface_width(w: &Workspace, ix: usize, window: &Window) -> f32 {
    let (left, right) = surface_margins(w, ix);
    w.pane_width(ix, window.viewport_size().width.to_f64() as f32) - left - right - SURFACE_BORDERS
}

/// The pane's status row: item count and selection on the left; branch, server and the free space of its
/// volume on the right (RD-08, restyled in TH-08).
fn render_footer(w: &Workspace, ix: usize, counts: &PaneCounts, p: &Palette, cx: &App) -> impl IntoElement {
    let label = |id: &'static str, text: String| {
        let text = SharedString::from(text);
        div().id((id, ix)).test_support().role(Role::Label).aria_label(text.clone()).truncate().child(text)
    };
    let location = &w.panes[ix].tab().location;
    // The whole mount table: a folder on a hidden mount (nobrowse share) shows that mount's space.
    let free = free_space_at(location);
    let branch = w.git.get(location).and_then(Option::as_ref).map(|head| git_branch_label(ix, head));
    h_flex()
        .debug_selector(move || format!("pane-footer-{ix}"))
        .flex_none()
        .justify_between()
        .h(px(PANE_STATUS_H))
        .gap(px(13.))
        .px(px(22.))
        .border_t_1()
        .border_color(p.line)
        .text_size(rems(12. / theme::BASE_FONT_SIZE))
        .text_color(p.muted)
        .font_features(theme::tabular_figures())
        .whitespace_nowrap()
        .child(label("pane-items", status_info(counts)))
        .child(
            h_flex()
                .min_w_0()
                .gap(px(13.))
                .children(branch)
                .children(crate::ui::remote::badge(("pane-sftp", ix), location, p, cx))
                .when_some(free, |d, free| d.child(label("pane-free", format!("{} available", format_size(free))).flex_none())),
        )
}

/// NW-02: the branch of the shown folder's repository, or the short hash of a detached HEAD.
/// It truncates while the free space stays whole.
fn git_branch_label(ix: usize, head: &Head) -> impl IntoElement {
    let (text, aria) = match head {
        Head::Branch(name) => (name.clone(), format!("Git branch {name}")),
        Head::Detached(hash) => (hash.clone(), format!("Git, detached at {hash}")),
    };
    h_flex()
        .id(("pane-branch", ix))
        .test_support()
        .role(Role::Label)
        .aria_label(SharedString::from(aria))
        .min_w_0()
        .gap_1()
        .child(icon("git-branch").xsmall().flex_none())
        .child(div().min_w_0().truncate().child(SharedString::from(text)))
}

/// A folder that could not be listed; a permission error offers Full Disk Access while it is missing,
/// a remote folder its own row (NW-97).
fn listing_error(p: &Palette, location: &Path, error: &str, cx: &mut Context<Workspace>) -> AnyElement {
    if let Some(row) = crate::ui::remote::error_row(location, error, cx) {
        return row;
    }
    let msg = format!("Cannot open folder: {error}");
    if !crate::ui::fileops::fda::error_offers(error, location, cx) {
        return status_message(p, &msg, true);
    }
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap_3()
        .text_color(p.danger)
        .child(SharedString::from(msg))
        .child(crate::ui::fileops::fda::grant_button("listing-fda"))
        .into_any_element()
}

fn status_message(p: &Palette, msg: &str, error: bool) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_color(if error { p.danger } else { p.muted })
        .child(SharedString::from(msg.to_owned()))
        .into_any_element()
}

/// The pane's topline (TH-08): its tabs, then the view switcher, the refresh and the filter button pinned at the right.
fn render_topline(w: &Workspace, ix: usize, cx: &mut Context<Workspace>) -> impl IntoElement {
    let p = palette(cx);
    let folder_shown = !w.panes[ix].tab().overview;
    h_flex()
        .debug_selector(move || format!("topline-{ix}"))
        .flex_none()
        .h(px(TABSTRIP_H))
        .pl_2()
        .pr(px(13.))
        .gap(px(3.))
        .border_b_1()
        .border_color(p.line)
        .child(render_tabs(w, ix, cx))
        .when(folder_shown, |d| d.child(view_switcher(w, ix, cx)).child(refresh_button(ix, cx)).child(filter_button(w, ix, cx)))
}

/// Tabs: one container per tab with separate activate and close hit targets (v0.3); the active tab
/// carries a 2 pt accent underline (R8).
fn render_tabs(w: &Workspace, ix: usize, cx: &mut Context<Workspace>) -> impl IntoElement {
    let p = palette(cx);
    let pane = &w.panes[ix];
    let single = pane.tabs.len() == 1;
    let split = w.panes.len() > 1;
    h_flex()
        .id(("tabs", ix))
        .debug_selector(move || format!("tabs-{ix}"))
        .flex_1()
        .min_w_0()
        .h_full()
        .gap(px(3.))
        .overflow_x_scroll()
        .children(pane.tabs.iter().enumerate().map(|(j, t)| {
            let on = j == pane.active;
            let id = t.id;
            let title = SharedString::from(crate::ui::remote::tab_title(t, cx));
            let label = match t.color.and_then(theme::tag_color_name) {
                Some(color) => format!("{title} tab, {color}"),
                None => format!("{title} tab"),
            };
            let preview = title.clone();
            // Muted is too faint on a coloured tab (2.66:1 on the active one in dark mode).
            let icon_color = if t.color.is_some() || on { p.text } else { p.muted };
            let menu = TabMenu { pane: ix, id, color: t.color, first: j == 0, last: j + 1 == pane.tabs.len(), single, split };
            let group = SharedString::from(format!("tab-group-{}", id.0));
            h_flex()
                .id(("tab-chip", id.0))
                .debug_selector(move || format!("tab-{}", id.0))
                .group(group.clone())
                .relative()
                .flex_none()
                .min_w(px(120.))
                .max_w(px(210.))
                .h_full()
                .px_1()
                // A tab color tints the whole tab; plain tabs stay on the paper.
                .when(t.color.is_some(), |d| d.bg(theme::tab_bg(t.color, on, &p)))
                .on_drag(TabDrag { pane: ix, id }, move |_, _, _, cx| cx.new(|_| DragPreview { label: preview.clone() }))
                .drag_over::<TabDrag>(move |s, d, _, _| if d.id != id { s.bg(p.hover) } else { s })
                .on_drop(cx.listener(move |w, d: &TabDrag, window, cx| w.drop_tab(d, ix, id, window, cx)))
                .child(
                    div()
                        .id(("tab", id.0))
                        .role(Role::Tab)
                        .aria_label(SharedString::from(label))
                        .aria_selected(on)
                        .flex_1()
                        .min_w_0()
                        .p(px(6.))
                        .rounded_md()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .text_sm()
                        .when(on, |d| d.font_weight(FontWeight::SEMIBOLD))
                        .hover(|s| s.bg(p.hover))
                        .when(t.color.is_some(), |d| d.debug_selector(move || format!("tab-color-{}", id.0)))
                        .child(icon(if t.overview { "layout-grid" } else { "folder" }).small().flex_none().text_color(icon_color))
                        .child(div().min_w_0().truncate().child(title.clone()))
                        .on_click(cx.listener(move |w, _, window, cx| {
                            w.active_pane = ix;
                            if let Some(k) = w.panes[ix].tabs.iter().position(|t| t.id == id) {
                                w.panes[ix].active = k;
                            }
                            w.after_location_change(cx);
                            w.focus_browser(window, cx);
                        })),
                )
                .child(
                    div()
                        .id(("tab-close", id.0))
                        .debug_selector(move || format!("tab-close-{}", id.0))
                        .role(Role::Button)
                        .aria_label(SharedString::from(format!("Close {title} tab")))
                        .flex_none()
                        .p_1()
                        .rounded_md()
                        .flex()
                        .items_center()
                        .text_color(p.muted)
                        // Shown on the active tab and on hover, like the prototype; a lone tab cannot close.
                        .when(!on, |d| d.opacity(0.).group_hover(group, |s| s.opacity(1.)))
                        .when(single, |d| d.opacity(0.25))
                        .when(!single, |d| {
                            d.hover(|s| s.bg(p.hover).text_color(p.text)).on_click(cx.listener(move |w, _, _, cx| {
                                cx.stop_propagation();
                                w.close_tab(ix, id, cx);
                            }))
                        })
                        .tooltip(move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(format!("Close {title} tab")).build(window, cx)
                        })
                        .child(icon("x").small()),
                )
                .when(on, |d| d.child(div().absolute().bottom_0().left(px(8.)).right(px(8.)).h(px(2.)).rounded(px(2.)).bg(p.accent)))
                .context_menu(tab_menu(menu, cx.entity().downgrade()))
        }))
        .child(tool_button(("new-tab", ix), "plus", "New tab", &NewTab, cx).on_click(cx.listener(move |w, _, window, cx| {
            w.active_pane = ix;
            w.panes[ix].new_tab();
            w.after_location_change(cx);
            w.focus_browser(window, cx);
        })))
}

/// Lists this pane's folders again (a server reports no changes); a click activates the pane first, as in `view_switcher`.
fn refresh_button(ix: usize, cx: &mut Context<Workspace>) -> Button {
    tool_button(("refresh", ix), "rotate-cw", "Refresh pane", &Refresh, cx).on_click(cx.listener(move |w, _, window, cx| {
        w.activate_pane(ix, window, cx);
        w.refresh_active(cx);
    }))
}

/// `list-filter`: opens Search on this pane with the Filter scope, the same dialog as ⌘F; the remembered scope
/// changes only when the search runs. Pressed while the pane's folder is filtered.
fn filter_button(w: &Workspace, ix: usize, cx: &mut Context<Workspace>) -> Button {
    let filtered = !w.panes[ix].tab().filter.is_empty();
    tool_button(("filter", ix), "list-filter", "Filter files", &Search, cx).selected(filtered).toggled(filtered).on_click(cx.listener(
        move |w, _, window, cx| {
            w.activate_pane(ix, window, cx);
            crate::ui::browser::search::open_search_dialog(w, crate::ui::browser::search::Scope::Filter, window, cx);
        },
    ))
}

/// Drag payload of a tab (TB-01): it drops onto tabs of its own pane, and anywhere on the other pane (NW-105).
struct TabDrag {
    pane: usize,
    id: TabId,
}

impl Workspace {
    /// A tab dropped onto tab `onto` of pane `ix` takes its place; one from the other pane goes before it.
    /// The drop stops here, so the pane root below does not append the tab as well.
    fn drop_tab(&mut self, d: &TabDrag, ix: usize, onto: TabId, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if d.pane != ix {
            self.move_tab_to_pane(d.pane, d.id, ix, Some(onto), window, cx);
        } else if let Some(to) = self.panes[ix].tabs.iter().position(|t| t.id == onto) {
            self.move_tab(ix, d.id, to, cx);
        }
    }
}

/// What a tab's context menu needs to know about the tab.
struct TabMenu {
    pane: usize,
    id: TabId,
    color: Option<u8>,
    first: bool,
    last: bool,
    single: bool,
    split: bool,
}

/// A filled circle, the color mark before each color in the tab menu.
const DOT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="12" cy="12" r="8"/></svg>"#;

/// A tab's right-click menu (TB-01): move it, color it, close it.
fn tab_menu(t: TabMenu, ws: WeakEntity<Workspace>) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu {
    move |menu, _, cx| {
        let TabMenu { pane, id, color, first, last, single, split } = t;
        let p = palette(cx);
        let item = |label: &'static str, glyph: &str, change: fn(&mut Workspace, &mut Context<Workspace>, usize, TabId)| {
            let ws = ws.clone();
            glyph_item(label, glyph).on_click(move |_, _, cx| {
                let _ = ws.update(cx, |w, cx| change(w, cx, pane, id));
            })
        };
        let color_item = |label: &'static str, value: Option<u8>| {
            let ws = ws.clone();
            let item = PopupMenuItem::new(label).checked(color == value).on_click(move |_, _, cx| {
                let _ = ws.update(cx, |w, cx| w.set_tab_color(pane, id, value, cx));
            });
            // "No Color" gets an invisible dot, so its label lines up with the others.
            let dot = value.and_then(|c| theme::tag_color(c, &p)).unwrap_or_else(transparent_black);
            item.icon(menu_icon(Icon::default().data(DOT_SVG).text_color(dot)))
        };
        // The color dots take the left side, so the current color's check mark goes right.
        let mut menu = menu
            .check_side(Side::Right)
            .item(item("Move Tab Left", "arrow-left", |w, cx, pane, id| w.shift_tab(pane, id, false, cx)).disabled(first))
            .item(item("Move Tab Right", "arrow-right", |w, cx, pane, id| w.shift_tab(pane, id, true, cx)).disabled(last));
        if split {
            let ws = ws.clone();
            menu = menu.item(glyph_item("Move Tab to Other Pane", "arrow-right-left").on_click(move |_, window, cx| {
                let _ = ws.update(cx, |w, cx| w.move_tab_to_pane(pane, id, 1 - pane, None, window, cx));
            }));
        }
        menu = menu.separator().item(color_item("No Color", None));
        for (name, _) in theme::TAGS {
            menu = menu.item(color_item(name, wfs::tags::color_index(name)));
        }
        menu.separator().item(item("Close Tab", "x", |w, cx, pane, id| w.close_tab(pane, id, cx)).disabled(single))
    }
}

/// The pane's path row (TH-08): Back/Forward (TH-Q5), the path (crumbs, or the path field while editing),
/// edit path and the view options.
fn render_pane_header(w: &Workspace, ix: usize, loading: bool, window: &Window, cx: &mut Context<Workspace>) -> AnyElement {
    let editing = w.path_editing && ix == w.active_pane;
    let path = if editing { path_field(w, ix, cx) } else { crumbs(w, ix, loading, cx) };
    let folder_shown = !w.panes[ix].tab().overview;
    h_flex()
        .debug_selector(move || format!("pane-header-{ix}"))
        .flex_none()
        .h(px(PATH_ROW_H))
        .px(px(13.))
        .gap_1()
        .child(history_button(w, ix, false, cx))
        .child(history_button(w, ix, true, cx))
        .child(path)
        .when(!editing && folder_shown, |d| d.child(edit_path_button(ix, cx)))
        .when(folder_shown, |d| d.child(view_options(w, ix, window, cx)))
        .into_any_element()
}

/// Back (`forward` false) or Forward for pane `ix`: a click activates the pane, then moves in its history.
/// The active pane's buttons show their key badge (FW-11) under the ids the title bar used.
fn history_button(w: &Workspace, ix: usize, forward: bool, cx: &mut Context<Workspace>) -> AnyElement {
    let tab = w.panes[ix].tab();
    let (id, ico, label, action, enabled): (&'static str, _, _, &dyn Action, _) = if forward {
        ("fwd", "chevron-right", "Forward", &GoForward, !tab.forward.is_empty())
    } else {
        ("back", "chevron-left", "Back", &GoBack, tab.overview || !tab.back.is_empty())
    };
    let button = tool_button((id, ix), ico, label, action, cx).disabled(!enabled).on_click(cx.listener(move |w, _, window, cx| {
        if w.active_pane != ix {
            w.activate_pane(ix, window, cx);
        }
        w.go_in_history(forward, cx);
    }));
    if ix == w.active_pane {
        crate::ui::shell::shortcuts::with_key_badge(button, id, action, w, cx).into_any_element()
    } else {
        button.into_any_element()
    }
}

/// `pencil`: turns pane `ix`'s crumbs into the path field, like ⌘L.
fn edit_path_button(ix: usize, cx: &mut Context<Workspace>) -> Button {
    tool_button(("edit-path", ix), "pencil", "Edit path", &FocusPath, cx).on_click(cx.listener(move |w, _, window, cx| {
        if w.active_pane != ix {
            w.activate_pane(ix, window, cx);
        }
        w.start_path_edit(window, cx);
    }))
}

fn path_field(w: &Workspace, ix: usize, cx: &mut Context<Workspace>) -> AnyElement {
    div()
        .flex_1()
        .min_w_0()
        .px_2()
        .debug_selector(move || format!("path-field-{ix}"))
        .key_context(PATH_INPUT)
        .on_action(cx.listener(|w, _: &CompletePath, window, cx| w.complete_path(window, cx)))
        // The input lets Escape through once nothing of its own is open: cancel the edit.
        .on_action(cx.listener(|w, _: &Escape, window, cx| w.cancel_path_edit(window, cx)))
        .child(Input::new(&w.path_input).small().cleanable(false).list(&w.path_list).aria_label("Folder path"))
        .into_any_element()
}

/// Clickable breadcrumb segments of the pane's location (N01); a click on the empty area, ⌘L or
/// ⇧⌘G turns the active pane's row into the path field.
fn crumbs(w: &Workspace, ix: usize, loading: bool, cx: &mut Context<Workspace>) -> AnyElement {
    let p = palette(cx);
    let tab = w.panes[ix].tab();
    // Demo mode shows the crumbs of the shown path; a click maps the crumb back to the real folder.
    let shown = crate::demo::shown_location(&tab.location);
    // The Overview shows its name instead of a path.
    let mut crumbs: Vec<PathBuf> = if tab.overview { Vec::new() } else { shown.ancestors().map(Path::to_path_buf).collect() };
    // A remote folder's crumbs start at the server's root; the badge before them names the server.
    if wfs::is_virtual(&tab.location) {
        crumbs.retain(|c| wfs::is_virtual(c));
    }
    crumbs.reverse();
    let label = if tab.overview { tab.title() } else { crumbs_label(&shown, key_for(&FocusPath, cx)) };
    let n = crumbs.len();
    let start_edit = cx.listener(move |w, _: &ClickEvent, window, cx| {
        if w.active_pane != ix {
            w.activate_pane(ix, window, cx);
        }
        w.start_path_edit(window, cx);
    });
    h_flex()
        .id(("crumbs", ix))
        .test_support()
        .debug_selector(move || format!("crumbs-{ix}"))
        .role(Role::Group)
        .aria_label(SharedString::from(label))
        .flex_1()
        .min_w_0()
        .h_full()
        .px(px(9.))
        .gap_1()
        .text_sm()
        .text_color(p.muted)
        .overflow_x_scroll()
        .children(crate::ui::remote::badge(("crumbs-sftp", ix), &tab.location, &p, cx))
        .children(crumbs.into_iter().enumerate().flat_map(move |(k, c)| {
            let remote_root = wfs::split_virtual(&c).is_some_and(|(_, remote)| remote == Path::new("/"));
            let label = SharedString::from(if remote_root { "/".to_owned() } else { display_name(&c) });
            let last = k + 1 == n;
            let seg = div()
                .id(SharedString::from(format!("crumb-{ix}-{k}")))
                .debug_selector(move || format!("crumb-{ix}-{k}"))
                .role(Role::Link)
                .aria_label(SharedString::from(format!("Go to {label}")))
                .flex_none()
                .px_1()
                .rounded_sm()
                .when(last, |d| d.text_color(p.text).font_weight(FontWeight::SEMIBOLD))
                .hover(|s| s.bg(p.hover))
                .child(label)
                .cursor_pointer()
                .on_click(cx.listener(move |w, _, window, cx| {
                    // The row behind starts path editing on click.
                    cx.stop_propagation();
                    let target = crate::demo::real_location(&c);
                    // In demo mode "Macintosh HD" and "Users" sit above the demo home: they lead nowhere.
                    if crate::demo::is_outside(&target) {
                        return;
                    }
                    w.active_pane = ix;
                    w.navigate(target, cx);
                    w.focus_browser(window, cx);
                }))
                .test_support()
                .into_any_element();
            let sep = (!last).then(|| icon("chevron-right").xsmall().text_color(p.muted).into_any_element());
            std::iter::once(seg).chain(sep)
        }))
        .when(tab.overview, |d| d.child(div().px_1().text_color(p.text).child(tab.title())))
        .when(!tab.filter.is_empty(), |d| {
            d.child(div().ml_2().text_color(p.warning).child(SharedString::from(format!("Filter: {}", tab.filter))))
        })
        .when_some(w.tag_filter.as_deref().map(|t| w.tag_label(t)), |d, t| {
            d.child(div().ml_2().text_color(p.warning).child(SharedString::from(format!("Tag: {t}"))))
        })
        .when(w.agent_watch.filter && !tab.overview, |d| d.child(filter_chip(ix, w.rows_for(tab).len(), &p)))
        .when(loading, |d| d.child(div().ml_auto().text_xs().child("Loading…")))
        .cursor_text()
        .on_click(start_edit)
        .into_any_element()
}

/// Accessible name of the crumb row: the full path and how to edit it.
fn crumbs_label(location: &Path, edit_key: Option<Keystroke>) -> String {
    let how = edit_key.map_or_else(|| "click".to_owned(), |key| Kbd::format(&key));
    format!("Path {}, {how} to edit", wfs::display_path(location))
}

/// List / Icons / Columns for this pane (Q-332 order); a click activates the pane, then sets its view.
fn view_switcher(w: &Workspace, ix: usize, cx: &mut Context<Workspace>) -> ButtonGroup {
    let view = w.panes[ix].tab().view;
    let options: [(&'static str, &str, &str, ViewMode, &dyn Action); 3] = [
        ("view-list", "List", "list", ViewMode::List, &ViewList),
        ("view-icons", "Icons", "layout-grid", ViewMode::Icons, &ViewIcons),
        ("view-columns", "Columns", "columns-3", ViewMode::Columns, &ViewColumns),
    ];
    let p = palette(cx);
    ButtonGroup::new(("view-switcher", ix)).children(options.into_iter().map(|(id, label, ico, mode, action)| {
        let on = mode == view;
        tool_button((id, ix), ico, label, action, cx)
            .selected(on)
            .when(on, |b| b.bg(p.text.opacity(theme::SEGMENT_FILL)).border_1().border_color(p.text.opacity(theme::SEGMENT_EDGE)))
            .on_click(cx.listener(move |w, _, window, cx| {
                w.activate_pane(ix, window, cx);
                w.set_view(mode, cx);
            }))
    }))
}

/// "⋯ View options": the former toolbar View menu without its "as …" rows. Opening it activates
/// the pane, so the options apply to the pane they were opened from. The column checks tell what the
/// pane shows after its width rules.
fn view_options(w: &Workspace, ix: usize, window: &Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    let tab = w.panes[ix].tab();
    let f = w.filters;
    let group = tab.sort.group_kind;
    let folders_first = w.prefs.folders_first;
    let folder_groups = w.group_folders;
    let ext = w.prefs.show_extensions;
    let [cs, ck, cm] = list_columns(w, ix, window, cx).shown;
    let all_sizes = w.all_sizes_on(&tab.location);
    let agent_filter = w.agent_watch.filter;
    Button::new(("view-options", ix))
        .ghost()
        .small()
        .icon(icon("sliders-horizontal"))
        .accessibility_label("View options")
        .tooltip("View options")
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            menu.menu("Sort by Name", Box::new(SortByName))
                .menu("Sort by Size", Box::new(SortBySize))
                .menu("Sort by Kind", Box::new(SortByKind))
                .menu("Sort by Date Modified", Box::new(SortByModified))
                .menu_with_check("Group by kind", group, Box::new(ToggleGroupByKind))
                .menu_with_check("Folders first", folders_first, Box::new(ToggleFoldersFirst))
                .menu_with_check(LABEL_FOLDER_GROUPS, folder_groups, Box::new(ToggleFolderGroups))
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
                .menu_with_check(AGENT_FILTER, agent_filter, Box::new(ToggleAgentFilter))
        })
        .on_open_change(cx.listener(move |w, open: &bool, window, cx| {
            if *open && w.active_pane != ix {
                w.activate_pane(ix, window, cx);
            }
        }))
}

/// Row click semantics shared by all views (N05).
pub(crate) fn click_entry(w: &mut Workspace, ix: usize, path: &Path, ev: &ClickEvent, window: &mut Window, cx: &mut Context<Workspace>) {
    if w.active_pane != ix {
        w.activate_pane(ix, window, cx);
    }
    let m = ev.modifiers();
    let mut t = w.tab().clone();
    let rows = w.rows_for(&t);
    if m.platform {
        t.toggle(path);
    } else if m.shift {
        t.select_range(&rows, path);
    } else {
        t.select_only(path);
    }
    let open = ev.click_count() == 2 && !m.platform && !m.shift;
    let entry = rows.iter().find(|e| e.path == path).map(|e| (*e).clone());
    *w.tab_mut() = t;
    if open {
        if let Some(e) = entry {
            w.open_entry(&e, window, cx);
        }
    } else if w.tab().view == ViewMode::Columns {
        w.refresh_visible(cx);
    }
    // Opening an archive opens its Extract dialog: the list behind it must not take the dialog's
    // focus, or the dialog no longer counts as topmost and never closes itself (T-463).
    if !window.has_active_dialog(cx) {
        w.focus_browser(window, cx);
    }
    cx.notify();
}

/// The menu is built when it opens, after `select_for_context`, from the selection it acts on (T16).
pub(crate) fn entry_context_menu<E: ContextMenuExt + 'static>(
    el: E,
    ws: WeakEntity<Workspace>,
) -> gpui_kit::component::menu::ContextMenu<E> {
    el.context_menu(move |menu, window, cx| {
        let Some(ws) = ws.upgrade() else { return menu };
        let menu = menu.max_h(menu_room(window));
        let w = ws.read(cx);
        let selection = w.selected_entries();
        let mut groups = entry_menu(&selection, w.paste_sources().is_some(), cx.global::<Settings>().folder_click);
        if selection.len() == 1 && w.search.active_for(w.tab().id) {
            groups[0].insert(1, show_in_enclosing_folder());
        }
        fill_menu(menu, w, menu_header(&selection, w.tab(), cx), groups, cx)
    })
}

/// Background menu (T16). A right-click on empty space first clears the selection, as Finder does, so
/// the items act on the pane's current folder. `el` needs an element id: the menu's state is keyed by it.
/// Column rows have no menu of their own (it would not draw once the columns shift): their right-click
/// selects the row and prevents the default, so this menu then shows the entry menu for that selection.
fn background_context_menu<E: ContextMenuExt + 'static>(
    el: E,
    ix: usize,
    cx: &mut Context<Workspace>,
) -> gpui_kit::component::menu::ContextMenu<E> {
    let ws = cx.entity().downgrade();
    el.on_mouse_down(
        MouseButton::Right,
        cx.listener(move |w, _, window, cx| {
            if !window.default_prevented() {
                select_background(w, ix, window, cx);
            }
        }),
    )
    .context_menu(move |menu, window, cx| {
        let Some(ws) = ws.upgrade() else { return menu };
        let menu = menu.max_h(menu_room(window));
        let w = ws.read(cx);
        let (selection, clipboard_has_items) = (w.selected_entries(), w.paste_sources().is_some());
        let folder_click = cx.global::<Settings>().folder_click;
        fill_menu(
            menu,
            w,
            menu_header(&selection, w.tab(), cx),
            if selection.is_empty() {
                background_menu(clipboard_has_items)
            } else {
                entry_menu(&selection, clipboard_has_items, folder_click)
            },
            cx,
        )
    })
}

fn select_background(w: &mut Workspace, ix: usize, window: &mut Window, cx: &mut Context<Workspace>) {
    if w.active_pane != ix {
        w.activate_pane(ix, window, cx);
    }
    w.tab_mut().selection_mut().clear();
    cx.notify();
}

/// The room under the selection bar at a view's end (TH-17 N10): no row is drawn there, a click there reaches the view's
/// background, and the wheel there scrolls the view's list.
pub(crate) fn bar_room<H: ScrollbarHandle + Clone>(room: Pixels, scroll: &H) -> impl IntoElement + use<H> {
    let scroll = scroll.clone();
    div().flex_none().h(room).on_scroll(move |ev, window, _| {
        let offset = scroll.offset();
        let max = scroll.content_size().height - scroll.viewport_bounds().size.height;
        let y = (offset.y + ev.delta.pixel_delta(window.line_height()).y).clamp(-max.max(px(0.)), px(0.));
        scroll.set_offset(point(offset.x, y));
        window.refresh();
    })
}

pub(crate) const MENU_HEADER_MAX_CHARS: usize = 40;

/// Keeps the start and the end of a long name (the extension stays visible), "…" in between.
pub(crate) fn shorten_middle(name: &str, max_chars: usize) -> String {
    let count = name.chars().count();
    if count <= max_chars {
        return name.to_owned();
    }
    let tail = (max_chars - 1) / 2;
    let head = max_chars - 1 - tail;
    let start: String = name.chars().take(head).collect();
    let end: String = name.chars().skip(count - tail).collect();
    format!("{start}…{end}")
}

/// The popup menu forces its icons to `xsmall` (0.75 rem, about 10 px), so they are drawn 1.4×
/// larger. The 0.15 rem margins cover the overflow of the bigger drawing; the right one adds what
/// the menu's 0.25 rem gap lacks for 5 px of clear space before the label.
pub(crate) fn menu_icon(icon: Icon) -> Icon {
    icon.transform(Transformation::scale(size(1.4, 1.4))).ml(rems(0.15)).mr(rems(0.15 + 5. / theme::BASE_FONT_SIZE - 0.25))
}

/// A context-menu row with its glyph in the menu's icon column, so every menu lines up (TH-15c).
pub(crate) fn glyph_item(label: impl Into<SharedString>, glyph: &str) -> PopupMenuItem {
    PopupMenuItem::new(label).icon(menu_icon(icon(glyph)))
}

/// The menu's quiet first row names its target: the entry, "N items", or the current folder.
fn menu_header(selection: &[Entry], tab: &Tab, cx: &App) -> (SharedString, Icon) {
    match selection {
        [] => (shorten_middle(&crate::ui::remote::tab_title(tab, cx), MENU_HEADER_MAX_CHARS).into(), icon("folder-open")),
        [entry] => (shorten_middle(&entry.display_name(), MENU_HEADER_MAX_CHARS).into(), entry_icon(entry)),
        many => (format!("{} items", many.len()).into(), icon("files")),
    }
}

/// The window's height less the 8 pt a menu keeps to each edge. gpui-component stops a menu of more than 20 items at
/// half the window, which would hide Compress… and Move to Trash until the user scrolls.
fn menu_room(window: &Window) -> Pixels {
    window.viewport_size().height - px(16.)
}

/// A disabled header row naming the target comes first; the external app commands (FW-09, when an
/// app is set) form their own group after the first group of items. Items refused in a remote
/// folder are disabled (NW-97).
fn fill_menu(menu: PopupMenu, w: &Workspace, (title, title_icon): (SharedString, Icon), groups: Vec<Vec<MenuItem>>, cx: &App) -> PopupMenu {
    let danger = palette(cx).danger;
    let external = external_app_commands(cx.global::<Settings>(), crate::ui::remote::ssh_label(w.tab(), cx));
    let mut groups =
        groups.into_iter().map(|g| g.into_iter().map(|(label, icon, action)| (SharedString::from(label), icon, action)).collect());
    let first = groups.next();
    let menu = menu.item(PopupMenuItem::new(title).icon(menu_icon(title_icon)).disabled(true)).separator();
    first.into_iter().chain((!external.is_empty()).then_some(external)).chain(groups).enumerate().fold(menu, |menu, (i, group)| {
        let menu = if i > 0 { menu.separator() } else { menu };
        group.into_iter().fold(menu, |menu, (label, name, action)| {
            let item_icon = if action.name() == TrashItems.name() { icon(name).text_color(danger) } else { icon(name) };
            let refused = crate::ui::remote::refusal(w, action.as_ref()).is_some();
            let label = crate::ui::remote::trash_item_label(w.tab(), label, action.as_ref());
            menu.menu_with_icon_and_disabled(label, menu_icon(item_icon), action, refused)
        })
    })
}

/// Right-click selects the row first (unless it is already part of the selection).
pub(crate) fn select_for_context(w: &mut Workspace, ix: usize, path: &Path, window: &mut Window, cx: &mut Context<Workspace>) {
    if w.active_pane != ix {
        w.activate_pane(ix, window, cx);
    }
    if !w.tab().selection.contains(path) {
        w.tab_mut().select_only(path);
        cx.notify();
    }
}

/// `selection` holds the selection's payload of the frame: every drawn selected row shares it, so a big selection
/// costs one pass over the rows per frame, not one per drawn row (T-545). The selection is pane `ix`'s, which need not
/// be the active pane.
pub(crate) fn drag_source<E: StatefulInteractiveElement>(
    el: E,
    w: &Workspace,
    ix: usize,
    e: &Entry,
    selection: &OnceCell<DraggedEntries>,
) -> E {
    let tab = w.panes[ix].tab();
    let dragged = if tab.selection.contains(&e.path) {
        selection
            .get_or_init(|| {
                let rows = w.rows_for(tab);
                let (paths, dirs): (Vec<PathBuf>, Vec<bool>) =
                    tab.selected(&rows).into_iter().map(|e| (e.path.clone(), e.is_dir())).unzip();
                DraggedEntries { paths: paths.into(), dirs: dirs.into() }
            })
            .clone()
    } else {
        DraggedEntries { paths: std::rc::Rc::from([e.path.clone()]), dirs: std::rc::Rc::from([e.is_dir()]) }
    };
    let label: SharedString =
        if dragged.paths.len() == 1 { e.display_name().into() } else { format!("{} items", dragged.paths.len()).into() };
    el.on_drag(dragged, move |_, _, _, cx| cx.new(|_| DragPreview { label: label.clone() })).external_drag_payload(
        // Other apps get local files only: a remote item exists only inside WayFold (NW-97).
        |d: &DraggedEntries, _, _| {
            (!d.paths.iter().any(|p| wfs::is_virtual(p)))
                .then(|| ExternalDragPayload::Files(FileDragPaths::new(d.paths.iter().cloned().zip(d.dirs.iter().copied()))))
        },
    )
}

/// Selection wins; otherwise a tagged item gets a light tint of its first tag colour, so tagged
/// rows stand out beyond the small dots (the dots and the label still carry the tag names).
pub(crate) fn row_bg(sel: bool, tags: &[Tag], p: &Palette) -> Hsla {
    if sel {
        return p.selection;
    }
    tags.iter().find_map(|t| theme::tag_color(t.color, p)).map_or(gpui_kit::transparent_black(), |c| c.opacity(TAG_TINT))
}

/// Where a row's selection pill sits (TH-17 N4): a tile is wholly the pill; a list, column or search row gets a pill
/// inset 6 pt from its sides, with the mode's corners.
#[derive(Clone, Copy)]
pub(crate) enum RowShape {
    Tile,
    Row(Mode),
}

impl RowShape {
    /// (horizontal inset, vertical inset, corner radius) of the pill.
    fn pill(self) -> (f32, f32, f32) {
        match self {
            Self::Tile => (0., 0., 6.),
            Self::Row(Mode::Glide) => (6., 2., 8.),
            Self::Row(Mode::Frame) => (6., 2., 6.),
            Self::Row(Mode::Stack) => (6., 2., 4.),
        }
    }
}

/// Hover group of a file row, so its pill (a child) tints while the pointer is anywhere on the row.
const ROW_GROUP: &str = "file-row";

/// A file row's or tile's background (R8): a pill of the selection at 13 % accent with a 1 pt inset stroke, a 6 % text
/// hover otherwise. The pill is the row's first child, under the content, so selecting never moves it. `ring` adds
/// the 2 pt keyboard focus ring (accent at 70 %) on the pill's edge (TH-17 N5).
pub(crate) fn row_look(row: Stateful<Div>, sel: bool, shape: RowShape, ring: bool, tags: &[Tag], p: &Palette) -> Stateful<Div> {
    let (x, y, radius) = shape.pill();
    let pill = div()
        .absolute()
        .left(px(x))
        .right(px(x))
        .top(px(y))
        .bottom(px(y))
        .rounded(px(radius))
        .bg(row_bg(sel, tags, p))
        .when(sel, |d| d.border_1().border_color(p.selection_stroke))
        .when(!sel, |d| d.group_hover(ROW_GROUP, |s| s.bg(p.hover)));
    // On the pill: a list clips its rows, so a ring outside would lose its edge on the first and last rows (TH-17 F4).
    let ring = ring.then(|| {
        div()
            .debug_selector(|| "row-focus-ring".into())
            .absolute()
            .left(px(x))
            .right(px(x))
            .top(px(y))
            .bottom(px(y))
            .rounded(px(radius))
            .border_2()
            .border_color(p.focus.opacity(0.7))
    });
    row.relative().group(ROW_GROUP).child(pill).children(ring)
}

/// The row that wears the keyboard focus ring in pane `ix`: its cursor, while the list has focus and the last input
/// came from the keyboard (focus-visible); a click or mouse move hides it.
pub(crate) fn ring_path(w: &Workspace, ix: usize, window: &Window) -> Option<PathBuf> {
    let shows = window.last_input_was_keyboard() && w.pane_focus[ix].is_focused(window);
    shows.then(|| w.panes[ix].tab().cursor.clone()).flatten()
}

/// Strength of the tag tint behind an unselected row: a hint beside the dots, never mistaken for the selection
/// (TH-17 N7).
pub(crate) const TAG_TINT: f32 = 0.08;

const COLUMNS: [&str; 3] = ["Size", "Kind", "Modified"];

/// Whether pane `ix` shows column `name` ("Size", "Kind" or "Modified") after its width rules.
pub(crate) fn shows_column(w: &Workspace, ix: usize, name: &str, window: &Window, cx: &App) -> bool {
    COLUMNS.iter().position(|c| *c == name).is_some_and(|i| list_columns(w, ix, window, cx).shown[i])
}

/// The list columns as a pane shows them.
#[derive(Debug, PartialEq)]
struct ShownColumns {
    /// Size, Kind and Modified.
    shown: [bool; 3],
    /// The Name column's width: the user's width, or less where the pane is too narrow for it.
    name_w: f32,
}

/// Name never gets narrower than this; below it Size gives way.
const NAME_MIN_W: f32 = 160.;

/// The columns of pane `ix` after its width rules (see [`fit_columns`]).
fn list_columns(w: &Workspace, ix: usize, window: &Window, cx: &App) -> ShownColumns {
    let width = surface_width(w, ix, window);
    // The scroll bar gutter takes room from the row.
    let room = width - bar_gutter(cx).to_f64() as f32;
    let visible = COLUMNS.map(|c| w.column_visible(c));
    let chosen = COLUMNS.map(|c| w.column_chosen(c));
    fit_columns(w.prefs.list_columns, width, room, visible, chosen)
}

/// Size, Kind and Modified as a pane `width` wide (`room` without the scroll bar) shows them: a column the user hid
/// never. Kind gives way below 670 pt of pane width, Modified below 510 pt (R14), unless the user turned it on; and
/// both, Kind first, while the columns would not fit, so no label is cut (RD-20). Then Name gives up width down to
/// `NAME_MIN_W`, and below that Size goes too (TH-17 M4).
fn fit_columns(cols: [f32; 4], width: f32, room: f32, visible: [bool; 3], chosen: [bool; 3]) -> ShownColumns {
    let mut shown = visible;
    let others = |shown: &[bool; 3]| (0..3).filter(|&i| shown[i]).map(|i| cols[i + 1] + 5.).sum::<f32>();
    for (column, min_pane_w) in [(1, 670.), (2, 510.)] {
        let too_narrow = width < min_pane_w && !chosen[column];
        if too_narrow || cols[0] + 5. + others(&shown) > room {
            shown[column] = false;
        }
    }
    if NAME_MIN_W.min(cols[0]) + 5. + others(&shown) > room {
        shown[0] = false;
    }
    let name_w = (room - 5. - others(&shown)).clamp(NAME_MIN_W.min(cols[0]), cols[0]);
    ShownColumns { shown, name_w }
}

fn render_list(w: &Workspace, ix: usize, room: Pixels, window: &Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    let p = palette(cx);
    let tab = w.panes[ix].tab();
    let ShownColumns { shown: [size_col, kind_col, modified_col], name_w } = list_columns(w, ix, window, cx);
    let row_h = theme::file_row_h(cx.global::<Settings>());
    if w.shows_pockets(tab) {
        w.set_icons_per_line(tab, pockets_per_line(w, ix, row_h, window, cx));
    }
    let count = {
        let (rows, items) = w.display_for(tab);
        w.tile_lines(tab, &rows, &items).map_or(items.len(), |lines| lines.len())
    };
    let scroll = w.scroll.get(&tab.id).cloned().unwrap_or_default();
    let ws = cx.entity().downgrade();
    let cols = w.prefs.list_columns;
    let sort = tab.sort;
    let header_cell = |label: &'static str, key: SortKey, width: f32, col: usize, cx: &mut Context<Workspace>| {
        let arrow = if sort.key == key { if sort.ascending { " ▲" } else { " ▼" } } else { "" };
        h_flex()
            .w(px(width))
            .flex_none()
            .h_full()
            .child(
                div()
                    .id(SharedString::from(format!("th-{ix}-{label}")))
                    .debug_selector(move || format!("th-{ix}-{label}"))
                    .flex_1()
                    .px_2()
                    .h_full()
                    .flex()
                    .items_center()
                    .hover(|s| s.bg(p.hover))
                    .child(SharedString::from(format!("{label}{arrow}")))
                    .on_click(cx.listener(move |w, _, _, cx| {
                        w.active_pane = ix;
                        w.sync_all_sizes(cx);
                        w.set_sort(key, cx);
                    })),
            )
            .child(
                // Column resize handle (N02 adjustable columns).
                div()
                    .id(SharedString::from(format!("th-resize-{ix}-{col}")))
                    .debug_selector(move || format!("th-resize-{ix}-{col}"))
                    .w(px(5.))
                    .h_full()
                    .cursor_col_resize()
                    .border_r_1()
                    .border_color(p.line)
                    .on_drag(ColumnDrag(ix, col), |_, _, _, cx| cx.new(|_| EmptyView))
                    .on_drag_move(cx.listener(move |w, ev: &DragMoveEvent<ColumnDrag>, _, cx| {
                        // Every handle hears every column drag; only the dragged one may use its bounds.
                        if *ev.drag(cx) != ColumnDrag(ix, col) {
                            return;
                        }
                        // `ev.bounds` is this handle, which ends at the column's right edge; `width` is the column as shown.
                        let left = ev.bounds.right().to_f64() as f32 - width;
                        let width = (ev.event.position.x.to_f64() as f32 - left).clamp(LIST_COLUMN_MIN_W, LIST_COLUMN_MAX_W);
                        w.update_prefs_soon(cx, |p| p.list_columns[col] = width);
                        cx.notify();
                    })),
            )
    };
    let header = h_flex()
        .w_full()
        .h(px(HEADER_H))
        .flex_none()
        .bg(p.panel)
        .text_sm()
        .text_color(p.muted)
        .border_b_1()
        .border_color(p.line)
        .child(header_cell("Name", SortKey::Name, name_w, 0, cx))
        .when(size_col, |d| d.child(header_cell("Size", SortKey::Size, cols[1], 1, cx)))
        .when(kind_col, |d| d.child(header_cell("Kind", SortKey::Kind, cols[2], 2, cx)))
        .when(modified_col, |d| d.child(header_cell("Modified", SortKey::Modified, cols[3], 3, cx)));

    let list = uniform_list(
        ("list", tab.id.0),
        count,
        cx.processor(move |w: &mut Workspace, range: std::ops::Range<usize>, window, cx| {
            let w: &Workspace = w;
            let p = palette(cx);
            let tab = w.panes[ix].tab().clone();
            let (rows, items) = w.display_for(&tab);
            let cols = w.prefs.list_columns;
            let gutter = bar_gutter(cx);
            let anchor = anchor_path(w, ix);
            let ring = ring_path(w, ix, window);
            let recent = RecentMarks::current(cx);
            let agent = AgentMarks::of(w, &tab.location);
            let row_h = theme::file_row_h(cx.global::<Settings>());
            let selection_drag = OnceCell::new();
            let item_element = |item: &DisplayItem, cx: &mut Context<Workspace>| -> AnyElement {
                let tree_row = match item {
                    DisplayItem::Header(kind) => {
                        return h_flex()
                            .id(SharedString::from(format!("group-{kind}")))
                            .w_full()
                            .h(px(row_h))
                            .px_2()
                            .items_end()
                            .pb_1()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.muted)
                            .border_b_1()
                            .border_color(p.line)
                            .child(*kind)
                            .into_any_element();
                    }
                    DisplayItem::Group(group, n) => return group_heading(ix, *group, *n, &tab, px(row_h), &p, cx),
                    DisplayItem::Row(i) => &rows[*i],
                };
                let (e, depth) = (tree_row.entry, tree_row.depth);
                let expanded = expandable(e).then(|| tab.expanded.contains(&e.path));
                let sel = tab.selection.contains(&e.path);
                let cut = w.clip_mode_for(&e.path) == Some(ClipMode::Cut);
                let path = e.path.clone();
                let path2 = e.path.clone();
                let badge = w.git_status.badge(&e.path);
                let mark = recent.filter(|r| r.marks(e));
                let agent_mark = agent.as_ref().and_then(|a| a.marker(e, &p));
                let row = h_flex()
                    .id(SharedString::from(e.path.to_string_lossy().into_owned()))
                    .debug_selector(|| format!("list-row-{}", e.name.to_string_lossy()))
                    .role(Role::Row)
                    .aria_label(a11y_label(w, e, badge, mark.is_some(), agent_mark.is_some()))
                    .aria_selected(sel)
                    .when_some(expanded, |d, open| d.aria_expanded(open))
                    .w_full()
                    .h(px(row_h))
                    .pr(gutter)
                    .text_sm()
                    .when(cut, |d| d.opacity(0.5))
                    .border_b_1()
                    .border_color(p.line.opacity(0.4));
                let row = row_look(row, sel, RowShape::Row(w.mode), ring.as_ref() == Some(&e.path), &e.tags, &p)
                    .child(
                        h_flex()
                            .w(px(name_w + 5.))
                            .h_full()
                            .flex_none()
                            .px_2()
                            .gap_2()
                            .overflow_hidden()
                            .child(disclosure(ix, e, depth, expanded, &p, cx))
                            .child(entry_visual(e, theme::file_visual_size(row_h), w.thumbnail(e, cx), &p))
                            // The name gives way first, so the marks after it always keep their room.
                            .child(
                                div()
                                    .debug_selector(|| format!("list-name-{}", e.name.to_string_lossy()))
                                    .ml(rems(theme::NAME_EXTRA_GAP_REMS))
                                    .min_w_0()
                                    .truncate()
                                    .when(sel, |d| d.font_weight(FontWeight::SEMIBOLD))
                                    .child(shown_name(w, e)),
                            )
                            .child(
                                h_flex()
                                    .flex_none()
                                    .gap_2()
                                    .children(mark.filter(|_| agent_mark.is_none()).map(|r| r.mark(&e.path, &p)))
                                    .children(agent_mark)
                                    .child(tag_dots(e, &p))
                                    .children(git_badge(badge, &e.path, &p))
                                    .children(clip_mark(w, e, &p)),
                            )
                            .when_some(e.error.clone(), |d, err| d.child(div().text_xs().text_color(p.danger).child(format!("⚠ {err}")))),
                    )
                    .when(size_col, |d| {
                        let cell = div().w(px(cols[1] + 5.)).flex_none().px_2().text_color(p.muted);
                        d.child(cell.font_features(theme::tabular_figures()).child(size_cell(w, e, &p)))
                    })
                    .when(kind_col, |d| {
                        d.child(div().w(px(cols[2] + 5.)).flex_none().px_2().text_color(p.muted).truncate().child(e.kind_label()))
                    })
                    .when(modified_col, |d| {
                        // T364-D1: accent text fails contrast on the selected row's background, so it takes the normal text colour.
                        let color = match (mark, sel) {
                            (None, _) => p.muted,
                            (Some(_), true) => p.text,
                            (Some(_), false) => p.accent,
                        };
                        d.child(
                            div()
                                .debug_selector(|| format!("list-modified-{}-{color:?}", e.name.to_string_lossy()))
                                .w(px(cols[3] + 5.))
                                .flex_none()
                                .px_2()
                                .text_color(color)
                                .child(format_time(e.modified)),
                        )
                    })
                    .when(is_anchor(&anchor, &e.path), |d| d.on_prepaint(record_row(w, ix, &e.path)))
                    .on_click(cx.listener(move |w, ev, window, cx| click_entry(w, ix, &path, ev, window, cx)))
                    .on_mouse_down(MouseButton::Right, cx.listener(move |w, _, window, cx| select_for_context(w, ix, &path2, window, cx)));
                let row = drag_source(row, w, ix, e, &selection_drag);
                let row = drop_target(row, e, ix, cx);
                entry_context_menu(row, ws.clone()).into_any_element()
            };
            let Some(lines) = w.tile_lines(&tab, &rows, &items) else {
                return items[range.start.min(items.len())..range.end.min(items.len())]
                    .iter()
                    .map(|item| item_element(item, cx))
                    .collect::<Vec<_>>();
            };
            lines[range.start.min(lines.len())..range.end.min(lines.len())]
                .iter()
                .map(|line| match line {
                    IconLine::Group(group, n) => group_heading(ix, *group, *n, &tab, px(row_h), &p, cx),
                    IconLine::Row(i) => item_element(&DisplayItem::Row(*i), cx),
                    IconLine::Tiles(pockets) => {
                        pocket_line(w, ix, &tab, &rows[pockets.clone()], row_h, &selection_drag, &anchor, window, cx)
                    }
                })
                .collect::<Vec<_>>()
        }),
    )
    .track_scroll(&scroll)
    .size_full();

    let view = v_flex()
        .id(("list-background", ix))
        .size_full()
        .child(header)
        .child(if count == 0 {
            empty_folder(&p).into_any_element()
        } else {
            let bar = scrollbar(&scroll, format!("list-{ix}").into(), cx);
            let rows = div().debug_selector(move || format!("list-view-{ix}")).relative().flex_1().min_h_0();
            rows.child(list).children(bar).into_any_element()
        })
        .child(bar_room(room, &scroll));
    background_context_menu(view, ix, cx)
}

/// Indent per tree level and width of the triangle slot in list rows (FW-14).
const TREE_INDENT: f32 = 16.;
const DISCLOSURE_W: f32 = 16.;

/// Folders that get a disclosure triangle. Like Finder, app bundles are opened, not expanded.
// shortcut: only `.app` counts as a package (as in entry_menu); .bundle/.framework still expand.
// Ask LaunchServices (LSTypeIsPackage) if users trip over that.
pub(crate) fn expandable(e: &Entry) -> bool {
    e.is_dir() && e.extension() != "app"
}

/// The indented slot before a list row's icon: a triangle for folders (`expanded` is `Some`), empty
/// for other rows so names at one level line up. A press toggles the folder and stops there, so the
/// row neither changes its selection, opens nor starts a drag.
fn disclosure(ix: usize, e: &Entry, depth: usize, expanded: Option<bool>, p: &Palette, cx: &mut Context<Workspace>) -> AnyElement {
    let slot = h_flex().w(px(depth as f32 * TREE_INDENT + DISCLOSURE_W)).h_full().flex_none().justify_end();
    let Some(open) = expanded else { return slot.into_any_element() };
    let path = e.path.clone();
    let name = e.display_name();
    slot.child(
        div()
            .id(SharedString::from(format!("disclosure-{}", e.path.to_string_lossy())))
            .debug_selector(move || format!("disclosure-{name}"))
            .w(px(DISCLOSURE_W))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .child(icon(if open { "chevron-down" } else { "chevron-right" }).xsmall().text_color(p.muted))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |w, ev: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    toggle_folder(w, ix, &path, ev.modifiers.alt, window, cx);
                }),
            ),
    )
    .into_any_element()
}

/// With ⌥ an expanding press expands every level below the folder (FW-15); collapsing forgets them anyway.
fn toggle_folder(w: &mut Workspace, ix: usize, dir: &Path, all_levels: bool, window: &mut Window, cx: &mut Context<Workspace>) {
    if w.active_pane != ix {
        w.activate_pane(ix, window, cx);
    }
    if !w.collapse_folder(dir, cx) && w.expand_folder(dir, cx) && all_levels {
        w.expand_all(dir, cx);
    }
    w.focus_browser(window, cx);
}

/// FW-14 ←/→ in list view: → expands a collapsed folder or steps onto its first child; ← collapses an
/// expanded folder or steps up to the parent row. Files and app bundles ignore →. With several
/// items selected, like Finder, it only expands or collapses every selected folder.
pub(crate) fn tree_arrow(w: &mut Workspace, right: bool, cx: &mut Context<Workspace>) {
    if w.search.active_for(w.tab().id) {
        return;
    }
    if w.tab().selection.len() > 1 {
        return toggle_selected_folders(w, right, cx);
    }
    let Some(cursor) = w.focused_entry() else { return };
    let (depth, first_child) = {
        let rows = w.tree_rows_for(w.tab());
        let Some(at) = rows.iter().position(|r| r.entry.path == cursor.path) else { return };
        let depth = rows[at].depth;
        (depth, rows.get(at + 1).filter(|r| r.depth > depth).map(|r| r.entry.path.clone()))
    };
    let expanded = w.tab().expanded.contains(&cursor.path);
    let target = match (right, expanded) {
        (true, false) if expandable(&cursor) => {
            w.expand_folder(&cursor.path, cx);
            None
        }
        (true, true) => first_child,
        (false, true) => {
            w.collapse_folder(&cursor.path, cx);
            None
        }
        (false, false) if depth > 0 => cursor.path.parent().map(Path::to_path_buf),
        _ => None,
    };
    if let Some(target) = target {
        w.move_cursor_with(cx, |t, _| t.select_only(&target));
    }
}

fn toggle_selected_folders(w: &mut Workspace, expand: bool, cx: &mut Context<Workspace>) {
    let folders: Vec<_> = w.selected_entries().into_iter().filter(expandable).map(|e| e.path).collect();
    for dir in &folders {
        if expand {
            w.expand_folder(dir, cx);
        } else {
            w.collapse_folder(dir, cx);
        }
    }
}

/// Pane index and column of the dragged list column handle.
#[derive(Clone, PartialEq)]
struct ColumnDrag(usize, usize);

pub enum DisplayItem {
    Header(&'static str),
    /// TH-10: a Folders / Files heading and its top-level item count.
    Group(FileGroup, usize),
    Row(usize),
}

#[derive(Clone, Copy)]
pub enum Headings {
    None,
    /// Group by Kind (N02).
    Kind,
    /// TH-10: Folders / Files, with each group's top-level count (collapsed ones included).
    Groups([usize; 2]),
}

/// Rows plus section headings. Only top-level rows open a section; an expanded folder's children
/// stay right below it (FW-13). A collapsed group keeps its heading without rows.
pub fn display_items(rows: &[TreeRow], headings: Headings) -> Vec<DisplayItem> {
    let mut out = Vec::with_capacity(rows.len() + 8);
    let mut last: Option<&'static str> = None;
    let mut files_open = false;
    let group = |out: &mut Vec<DisplayItem>, g: FileGroup, counts: [usize; 2]| {
        if counts[g as usize] > 0 {
            out.push(DisplayItem::Group(g, counts[g as usize]));
        }
    };
    if let Headings::Groups(counts) = headings {
        group(&mut out, FileGroup::Folders, counts);
    }
    for (i, row) in rows.iter().enumerate() {
        let e = row.entry;
        match headings {
            Headings::Kind if row.depth == 0 => {
                let k = if e.is_dir() { "Folders" } else { e.kind_label() };
                if last != Some(k) {
                    out.push(DisplayItem::Header(k));
                    last = Some(k);
                }
            }
            Headings::Groups(counts) if row.depth == 0 && !files_open && FileGroup::of(e) == FileGroup::Files => {
                group(&mut out, FileGroup::Files, counts);
                files_open = true;
            }
            _ => {}
        }
        out.push(DisplayItem::Row(i));
    }
    if let (Headings::Groups(counts), false) = (headings, files_open) {
        group(&mut out, FileGroup::Files, counts);
    }
    out
}

pub fn shown_name(w: &Workspace, e: &Entry) -> String {
    if w.prefs.show_extensions || e.is_dir() {
        return e.display_name();
    }
    e.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| e.display_name())
}

fn empty_folder(p: &Palette) -> impl IntoElement {
    div().flex_1().flex().items_center().justify_center().text_color(p.muted).child("No items")
}

/// Folders accept drops of entries (move/copy into that folder).
pub(crate) fn drop_target<E: InteractiveElement>(el: E, e: &Entry, _ix: usize, cx: &mut Context<Workspace>) -> E {
    if !e.is_dir() {
        return el;
    }
    let dest = e.path.clone();
    let dest2 = e.path.clone();
    let p = palette(cx);
    el.drag_over::<DraggedEntries>(move |s, _, _, _| s.bg(p.selection))
        .on_drop(cx.listener(move |w, d: &DraggedEntries, window, cx| {
            cx.stop_propagation();
            w.drop_paths(d.paths.to_vec(), dest.clone(), window, cx);
        }))
        .on_drop(cx.listener(move |w, d: &ExternalPaths, window, cx| {
            cx.stop_propagation();
            w.drop_paths(d.paths().to_vec(), dest2.clone(), window, cx);
        }))
}

/// Screen reader text: name, kind, size, clipboard and git state, never color alone (Q01/F01, NW-08).
pub(crate) fn a11y_label(w: &Workspace, e: &Entry, badge: Option<Badge>, recent: bool, agent: bool) -> SharedString {
    let mut s = format!("{}, {}, {}", e.display_name(), e.kind_label(), size_text(w, e));
    if !e.tags.is_empty() {
        let names: Vec<&str> = e.tags.iter().map(|t| t.name.as_str()).collect();
        s.push_str(&format!(", tags {}", names.join(" ")));
    }
    match w.clip_mode_for(&e.path) {
        Some(ClipMode::Cut) => s.push_str(", cut"),
        Some(ClipMode::Copy) => s.push_str(", copied"),
        None => {}
    }
    if recent {
        s.push_str(RECENT_WORDS);
    }
    if agent {
        s.push_str(AGENT_WORDS);
    }
    s.push_str(&git_words(badge));
    s.into()
}

pub(crate) const LABEL_CALCULATING: &str = "Calculating size";

/// T-379: a small spinner where a tight cell used to say "calculating…"; screen readers hear its label.
pub(crate) fn calculating_spinner(id: SharedString, p: &Palette) -> AnyElement {
    div()
        .id(id)
        .test_support()
        .role(Role::ProgressIndicator)
        .aria_label(LABEL_CALCULATING)
        .flex_none()
        .child(SpinningIcon { name: "loader", color: Some(p.muted) })
        .into_any_element()
}

/// One spinner turn (T4 "Reduced motion"); GPUI shows a static frame when the user reduces motion.
const SPIN: Duration = Duration::from_millis(1200);

/// The spinner turns in the scene, so it never re-renders the view that draws it (a per-frame
/// `with_animation`, as in gpui-component's `Spinner`, would redraw the whole panel or Workspace).
/// `Icon` takes no timed transformation; `color: None` keeps the surrounding text colour.
#[derive(IntoElement)]
pub(crate) struct SpinningIcon {
    pub(crate) name: &'static str,
    pub(crate) color: Option<Hsla>,
}

impl RenderOnce for SpinningIcon {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        svg()
            .path(format!("icons/{}.svg", self.name))
            .flex_shrink_0()
            .size(px(14.))
            .text_color(self.color.unwrap_or(window.text_style().color))
            .with_timed_transformation(TimedTransformation::rotation(SPIN, Transformation::default()))
    }
}

/// The size column's cell: the size text, or while a folder is counted the spinner and the bytes so far.
pub(crate) fn size_cell(w: &Workspace, e: &Entry, p: &Palette) -> AnyElement {
    match w.folder_sizes.get(&e.path) {
        Some(SizeState::Calculating(t)) if e.is_dir() => h_flex()
            .gap_1()
            .child(calculating_spinner(SharedString::from(format!("size-spinner-{}", e.path.display())), p))
            .child(div().child(format_size(t.bytes)).test_text(format_size(t.bytes)))
            .into_any_element(),
        _ => size_text(w, e).into_any_element(),
    }
}

pub fn size_text(w: &Workspace, e: &Entry) -> SharedString {
    if e.is_dir() {
        return w.folder_size_label(&e.path);
    }
    e.size.map(format_size).unwrap_or_else(|| "—".into()).into()
}

const TILE_W: f32 = 108.;
/// Room between two lines of tiles.
const TILE_LINE_GAP: f32 = 8.;

/// Height of a line of tiles (T-544): the icon, a two-line name and the tag dots, inside the tile's padding (`p_2`,
/// `gap_1`), plus the room between lines. Only a clipboard mark, a text line high, makes a line taller.
fn tile_line_h(window: &Window) -> Pixels {
    let rem = window.rem_size();
    let font_size = rems(0.75).to_pixels(rem);
    let text_line = window.pixel_snap(window.text_style().line_height.to_pixels(font_size.into(), rem));
    rem * 1.5 + px(36.) + text_line * 2. + px(TAG_DOT) + px(TILE_LINE_GAP)
}

fn render_icons(w: &Workspace, ix: usize, room: Pixels, window: &mut Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    let p = palette(cx);
    let tab = w.panes[ix].tab();
    let gutter = bar_gutter(cx).to_f64() as f32;
    let pane_w = (surface_width(w, ix, window) - 24. - gutter).max(TILE_W);
    let per_row = ((pane_w / (TILE_W + 8.)) as usize).max(1);
    w.set_icons_per_line(tab, per_row);
    let (rows, items) = w.display_for(tab);
    let lines = std::rc::Rc::new(icon_lines(&items, per_row));
    let shown = shown_entry_indices(w, tab, &rows);
    let Some(list) = w.icon_lists.get(&tab.id).cloned() else { return div().into_any_element() };
    let heights = LineHeights { heading: px(theme::icon_heading_h(cx.global::<Settings>())), tiles: tile_line_h(window) };
    let cursor_line = || {
        let cursor = tab.cursor.as_ref()?;
        let row = rows.iter().position(|r| &r.entry.path == cursor)?;
        lines.iter().position(|l| l.shows(row))
    };
    list.prepare(&lines, per_row, heights, cursor_line);
    let body = if lines.is_empty() {
        empty_folder(&p).into_any_element()
    } else {
        let bar = scrollbar(list.state(), format!("icons-{ix}").into(), cx);
        let rows = icon_rows(&list, IconRows { lines, shown, anchor: anchor_path(w, ix) }, heights, ix, cx);
        div().relative().flex_1().min_h_0().child(rows).children(bar).into_any_element()
    };
    background_context_menu(v_flex().id(("icons-background", ix)).size_full().child(body).child(bar_room(room, list.state())), ix, cx)
        .into_any_element()
}

/// The icon view lists only the tab's own folder (no tree, no search results), so each shown row is an entry of
/// its listing; indices keep the rows past the borrow of the Workspace that collected them.
fn shown_entry_indices(w: &Workspace, tab: &Tab, rows: &[TreeRow]) -> std::rc::Rc<[usize]> {
    let Some(listing) = w.cache.get(&tab.location) else { return std::rc::Rc::from([]) };
    rows.iter().filter_map(|row| listing.entries.element_offset(row.entry)).collect()
}

/// What the icon view collects once per draw (each a pass over the rows), not for each drawn line.
struct IconRows {
    lines: std::rc::Rc<Vec<IconLine>>,
    /// The shown rows as indices into the folder's listing.
    shown: std::rc::Rc<[usize]>,
    anchor: Option<PathBuf>,
}

/// The list asks for each drawn line on its own.
fn icon_rows(icon_list: &std::rc::Rc<IconList>, rows: IconRows, heights: LineHeights, ix: usize, cx: &mut Context<Workspace>) -> List {
    let IconRows { lines, shown, anchor } = rows;
    let ws = cx.entity();
    let icon_list = icon_list.clone();
    // The list asks for each line on its own, so the lines of this frame share the selection's payload.
    let selection_drag = OnceCell::new();
    list(icon_list.state().clone(), move |r, window, cx| {
        ws.update(cx, |w, cx| {
            let w = &*w;
            let p = palette(cx);
            let tab = w.panes[ix].tab();
            let tiles = match lines.get(r) {
                None => return div().into_any_element(),
                Some(IconLine::Group(group, count)) => return group_heading(ix, *group, *count, tab, heights.heading, &p, cx),
                Some(IconLine::Tiles(tiles)) => &shown[tiles.clone()],
                Some(IconLine::Row(i)) => &shown[*i..=*i],
            };
            let Some(listing) = w.cache.get(&tab.location) else { return div().into_any_element() };
            let gutter = bar_gutter(cx);
            let ring = ring_path(w, ix, window);
            let recent = RecentMarks::current(cx);
            let agent = AgentMarks::of(w, &tab.location);
            h_flex()
                .id(("icon-row", r))
                .items_stretch()
                .min_h(heights.tiles)
                .py(px(TILE_LINE_GAP / 2.))
                .px_3()
                .pr(px(12.) + gutter)
                .gap_2()
                .children(tiles.iter().filter_map(|&i| listing.entries.get(i)).map(|e| {
                    let sel = tab.selection.contains(&e.path);
                    if tab.cursor.as_ref() == Some(&e.path) {
                        icon_list.cursor_drawn_in(r);
                    }
                    let cut = w.clip_mode_for(&e.path) == Some(ClipMode::Cut);
                    let path = e.path.clone();
                    let path2 = e.path.clone();
                    let mark = recent.filter(|r| r.marks(e));
                    let agent_mark = agent.as_ref().and_then(|a| a.marker(e, &p));
                    let tile = v_flex()
                        .id(SharedString::from(e.path.to_string_lossy().into_owned()))
                        .debug_selector(|| format!("icon-tile-{}", e.name.to_string_lossy()))
                        .role(Role::ListItem)
                        .aria_label(a11y_label(w, e, w.git_status.badge(&e.path), mark.is_some(), agent_mark.is_some()))
                        .aria_selected(sel)
                        .w(px(TILE_W))
                        .p_2()
                        .gap_1()
                        .items_center()
                        .rounded_md()
                        .when(cut, |d| d.opacity(0.5));
                    let tile = row_look(tile, sel, RowShape::Tile, ring.as_ref() == Some(&e.path), &e.tags, &p)
                        .child(entry_visual(e, 36., w.thumbnail(e, cx), &p))
                        .child(
                            div()
                                .debug_selector(|| format!("icon-name-{}", e.name.to_string_lossy()))
                                .when(sel, |d| d.font_weight(FontWeight::SEMIBOLD))
                                .w_full()
                                .text_xs()
                                .text_center()
                                .line_clamp(2)
                                .text_ellipsis()
                                .child(shown_name(w, e)),
                        )
                        .child(
                            h_flex()
                                .debug_selector(|| format!("icon-marks-{}", e.name.to_string_lossy()))
                                .gap_1()
                                .children(mark.filter(|_| agent_mark.is_none()).map(|r| r.mark(&e.path, &p)))
                                .children(agent_mark)
                                .child(tag_dots(e, &p))
                                .children(clip_mark(w, e, &p)),
                        )
                        .when(is_anchor(&anchor, &e.path), |d| d.on_prepaint(record_row(w, ix, &e.path)))
                        .on_click(cx.listener(move |w, ev, window, cx| click_entry(w, ix, &path, ev, window, cx)))
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |w, _, window, cx| select_for_context(w, ix, &path2, window, cx)),
                        );
                    let tile = drag_source(tile, w, ix, e, &selection_drag);
                    entry_context_menu(drop_target(tile, e, ix, cx), cx.entity().downgrade())
                }))
                .into_any_element()
        })
    })
    .size_full()
}

/// Miller columns: ancestors on the left, current folder, then the selected subfolder. One menu covers
/// all columns: on empty space it acts on the current folder, on a row on that row (see
/// `background_context_menu`); a menu per column or row would not draw once the columns shift.
fn render_columns(w: &Workspace, ix: usize, room: Pixels, window: &mut Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    let p = palette(cx);
    let tab = w.panes[ix].tab();
    let mut dirs = column_dirs(&tab.location);
    if let Some(c) = tab.cursor.as_ref().filter(|c| tab.selection.len() == 1 && w.cache.get(c).is_some()) {
        dirs.push(c.clone());
    }
    let n = dirs.len();
    let columns = h_flex().id(("columns-background", ix)).size_full().children(dirs.into_iter().enumerate().map(|(k, dir)| {
        let is_current = dir == tab.location;
        let entries: Vec<Entry> = w
            .cache
            .get(&dir)
            .map(|l| {
                // Like the name filter, the agent filter narrows the current column only.
                let agent = AgentMarks::filtering(w, &dir).filter(|_| is_current);
                visible_rows(&l.entries, w.filters, if is_current { &tab.filter } else { "" }, w.effective_sort(tab.sort))
                    .into_iter()
                    .filter(|e| agent.as_ref().is_none_or(|m| m.keeps(e)))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        // In ancestor columns the child on the path is highlighted.
        let on_path: Option<PathBuf> = tab.location.ancestors().find(|a| a.parent() == Some(dir.as_path())).map(Path::to_path_buf);
        let selection = tab.selection.clone();
        let entries = std::rc::Rc::new(entries);
        let count = entries.len();
        let dir_for_list = dir.clone();
        // Keyed by tab, not pane: Swap Panes keeps each column's scroll offset.
        let list_id = SharedString::from(format!("col-{}-{}", tab.id.0, dir.display()));
        // Columns have no tab-owned handle; the window keeps one per column list, as the list kept its own offset.
        let scroll = window
            .use_keyed_state(SharedString::from(format!("{list_id}-scroll")), cx, |_, _| UniformListScrollHandle::new())
            .read(cx)
            .clone();
        if is_current {
            // SM-01: a column that becomes the current folder starts at the top, as the list does.
            let shown = w.column_scroll.borrow_mut().insert(tab.id, (dir.clone(), scroll.clone()));
            if shown.is_none_or(|(shown, _)| shown != dir) {
                scroll.0.borrow().base_handle.set_offset(Point::default());
            }
            w.reveal_pending_cursor(tab, &TabScroll::Uniform(scroll.clone()));
        }
        let column = v_flex().flex_1().min_w(px(160.)).h_full().when(k + 1 < n, |d| d.border_r_1().border_color(p.line));
        let bar = scrollbar(&scroll, format!("col-{ix}-{k}").into(), cx);
        let rows = div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                uniform_list(
                    list_id,
                    count,
                    cx.processor(move |w: &mut Workspace, range: std::ops::Range<usize>, window, cx| {
                        let p = palette(cx);
                        let gutter = bar_gutter(cx);
                        let anchor = if is_current { anchor_path(w, ix) } else { None };
                        let ring = if is_current { ring_path(w, ix, window) } else { None };
                        let recent = RecentMarks::current(cx);
                        let agent = AgentMarks::of(w, &dir_for_list);
                        let row_h = theme::file_row_h(cx.global::<Settings>());
                        entries[range.start.min(count)..range.end.min(count)]
                            .iter()
                            .map(|e| {
                                let sel = if is_current { selection.contains(&e.path) } else { on_path.as_ref() == Some(&e.path) };
                                let path = e.path.clone();
                                let dir = dir_for_list.clone();
                                let badge = w.git_status.badge(&e.path);
                                let mark = recent.filter(|r| r.marks(e));
                                let recent_words = if mark.is_some() { RECENT_WORDS } else { "" };
                                let agent_mark = agent.as_ref().and_then(|a| a.marker(e, &p));
                                let agent_words = if agent_mark.is_some() { AGENT_WORDS } else { "" };
                                let row = h_flex()
                                    .id(SharedString::from(e.path.to_string_lossy().into_owned()))
                                    .debug_selector(|| format!("col-row-{}", e.name.to_string_lossy()))
                                    .role(Role::ListItem)
                                    .aria_label(SharedString::from(format!(
                                        "{}, {}{recent_words}{agent_words}{}",
                                        e.display_name(),
                                        e.kind_label(),
                                        git_words(badge)
                                    )))
                                    .aria_selected(sel)
                                    .h(px(row_h))
                                    .px_2()
                                    .pr(px(8.) + gutter)
                                    .gap_2()
                                    .text_sm();
                                row_look(row, sel, RowShape::Row(w.mode), ring.as_ref() == Some(&e.path), &e.tags, &p)
                                    .child(entry_visual(e, theme::file_visual_size(row_h), w.thumbnail(e, cx), &p))
                                    .child(
                                        div()
                                            .ml(rems(theme::NAME_EXTRA_GAP_REMS))
                                            .flex_1()
                                            .truncate()
                                            .when(sel, |d| d.font_weight(FontWeight::SEMIBOLD))
                                            .child(e.display_name()),
                                    )
                                    .children(mark.filter(|_| agent_mark.is_none()).map(|r| r.mark(&e.path, &p)))
                                    .children(agent_mark)
                                    .child(tag_dots(e, &p))
                                    .children(git_badge(badge, &e.path, &p))
                                    .when(e.is_dir(), |d| d.child(icon("chevron-right").xsmall().text_color(p.muted)))
                                    .when(is_anchor(&anchor, &e.path), |d| d.on_prepaint(record_row(w, ix, &e.path)))
                                    .on_mouse_down(MouseButton::Right, {
                                        let (path, dir) = (path.clone(), dir.clone());
                                        cx.listener(move |w, _, window, cx| {
                                            window.prevent_default();
                                            if w.active_pane != ix {
                                                w.activate_pane(ix, window, cx);
                                            }
                                            // The actions act on the current folder's rows: make the row's column current.
                                            if w.tab().location != dir {
                                                w.navigate(dir.clone(), cx);
                                            }
                                            select_for_context(w, ix, &path, window, cx);
                                        })
                                    })
                                    .on_click(cx.listener(move |w, ev: &ClickEvent, window, cx| {
                                        if w.tab().location != dir {
                                            // Clicking in another column moves the current folder there.
                                            w.active_pane = ix;
                                            w.navigate(dir.clone(), cx);
                                        }
                                        click_entry(w, ix, &path, ev, window, cx);
                                    }))
                                    .test_support()
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&scroll)
                .size_full(),
            )
            .children(bar);
        column.child(rows).child(bar_room(room, &scroll))
    }));
    background_context_menu(columns, ix, cx)
}

impl Workspace {
    pub fn ensure_scroll_handles(&mut self) {
        for p in &self.panes {
            for t in &p.tabs {
                self.scroll.entry(t.id).or_default();
                self.icon_lists.entry(t.id).or_insert_with(IconList::new);
            }
        }
        self.scroll_follow_locations();
        let live: std::collections::HashSet<TabId> = self.panes.iter().flat_map(|p| p.tabs.iter().map(|t| t.id)).collect();
        self.scroll.retain(|id, _| live.contains(id));
        self.icon_lists.retain(|id, _| live.contains(id));
        self.scroll_shown.retain(|id, _| live.contains(id));
        self.scroll_reveal.get_mut().retain(|id, _| live.contains(id));
        self.column_scroll.borrow_mut().retain(|id, _| live.contains(id));
        self.prune_row_cache(&live);
    }

    /// T-377, SM-01: a tab's list and icons share one scroll handle across folders. When the tab shows
    /// another folder, it starts at the top; then its cursor row (the child Up came from, a revealed
    /// file) is scrolled into view. Runs before layout, so the folder's first frame is already right.
    fn scroll_follow_locations(&mut self) {
        for t in self.panes.iter().flat_map(|p| &p.tabs) {
            if self.scroll_shown.get(&t.id) == Some(&t.location) {
                continue;
            }
            self.scroll_shown.insert(t.id, t.location.clone());
            self.scroll_reveal.get_mut().insert(t.id, ScrollStrategy::Center);
            if let Some(handle) = self.scroll.get(&t.id) {
                handle.0.borrow().base_handle.set_offset(Point::default());
            }
            if let Some(list) = self.icon_lists.get(&t.id) {
                list.scroll_to_line(0, ScrollStrategy::Top);
            }
        }
        for t in self.panes.iter().flat_map(|p| &p.tabs).filter(|t| t.view != ViewMode::Columns) {
            if let Some(handle) = self.cursor_scroll(t) {
                self.reveal_pending_cursor(t, &handle);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{NAME_MIN_W, ShownColumns, fit_columns, shorten_middle};

    const DEFAULT_COLUMNS: [f32; 4] = [360., 90., 120., 160.];
    const ALL: [bool; 3] = [true; 3];

    /// TH-17 M4: Frame's 425 pt list kept the 360 pt Name and cut Size ("81.8 KE"); now Name gives way and Size fits.
    #[test]
    fn name_gives_way_so_size_is_never_cut() {
        let room = 425. - 10.;
        let fit = fit_columns(DEFAULT_COLUMNS, 425., room, ALL, [false; 3]);
        assert_eq!(fit.shown, [true, false, false], "Kind and Modified give way first");
        assert_eq!(fit.name_w + 5. + DEFAULT_COLUMNS[1] + 5., room, "Name and Size fill the row exactly");
    }

    #[test]
    fn size_goes_once_name_is_at_its_minimum_and_a_wide_pane_keeps_the_users_widths() {
        let narrow = fit_columns(DEFAULT_COLUMNS, 240., 230., ALL, [false; 3]);
        assert_eq!(narrow, ShownColumns { shown: [false; 3], name_w: 225. });
        let tight = fit_columns(DEFAULT_COLUMNS, 270., 260., ALL, [false; 3]);
        assert_eq!(tight, ShownColumns { shown: [true, false, false], name_w: NAME_MIN_W });
        let wide = fit_columns(DEFAULT_COLUMNS, 1000., 990., ALL, [false; 3]);
        assert_eq!(wide, ShownColumns { shown: ALL, name_w: 360. });
    }

    #[test]
    fn a_short_name_stays_whole() {
        assert_eq!(shorten_middle("notes.txt", 40), "notes.txt");
        let exactly_max = "a".repeat(40);
        assert_eq!(shorten_middle(&exactly_max, 40), exactly_max);
    }

    #[test]
    fn a_long_name_keeps_its_start_and_extension() {
        let name = format!("{}.txt", "x".repeat(250));
        let short = shorten_middle(&name, 40);
        assert_eq!(short.chars().count(), 40);
        assert!(short.starts_with("xxxx") && short.ends_with("x.txt") && short.contains('…'), "{short}");
    }

    #[test]
    fn multibyte_names_are_cut_between_characters() {
        let name = format!("{}.pdf", "Größe-日本語-".repeat(10));
        let short = shorten_middle(&name, 40);
        assert_eq!(short.chars().count(), 40);
        assert!(short.starts_with("Größe-日本語-") && short.ends_with(".pdf"), "{short}");
    }
}

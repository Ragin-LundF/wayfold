//! One browser pane: tab strip, breadcrumb, and list / icon / Miller-column views.
//! All views are virtualized (`uniform_list`) so 100k-entry folders stay smooth.

use crate::app::actions::*;
use crate::app::settings_model::Settings;
use crate::app::state::*;
use crate::ui::agent_marks::{AGENT_FILTER, AGENT_WORDS, AgentMarks, filter_chip};
use crate::ui::chrome::{PaneCounts, status_info};
use crate::ui::entry_menu::{MenuItem, background_menu, entry_menu, show_in_enclosing_folder};
use crate::ui::fileops::SizeState;
use crate::ui::keyboard_menu::{anchor_path, forget_row, is_anchor, record_body, record_row};
use crate::ui::recent_changes::{RECENT_WORDS, RecentMarks};
use crate::ui::selection_bar;
use crate::ui::shortcuts::key_for;
use crate::ui::theme::{self, HEADER_H, Palette, ROW_H, TABSTRIP_H, palette};
use crate::ui::workspace::{LIST_COLUMN_MAX_W, LIST_COLUMN_MIN_W, Workspace};
use gpui_kit::base::ElementExt as _;
use gpui_kit::base::TestTextExt as _;
use gpui_kit::base::input::Escape;
use gpui_kit::component::button::{Button, ButtonGroup, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::{Scrollbar, ScrollbarHandle, ScrollbarMode};
use gpui_kit::component::{Icon, Side, h_flex, v_flex};
use gpui_kit::component::{Selectable as _, Sizable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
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
    pub paths: Vec<PathBuf>,
    /// Same order as `paths`: whether each is a folder (needed for native drags out).
    pub dirs: Vec<bool>,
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

pub fn tag_dots(e: &Entry) -> impl IntoElement {
    h_flex()
        .gap(px(3.))
        .children(e.tags.iter().filter_map(|t| theme::tag_color(t.color).map(|c| div().size(px(9.)).rounded_full().bg(c).flex_none())))
}

/// Clipboard mark: icon + text, never color alone (F01).
fn clip_mark(w: &Workspace, e: &Entry, p: &Palette) -> Option<AnyElement> {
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

pub use crate::ui::clipboard::ClipMode;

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
fn bar_gutter(cx: &App) -> Pixels {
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
    crate::ui::overview::hand_back_focus(w, ix, window, cx);
    let bar = selection_bar::render(w, ix, counts, window, cx);
    let room = selection_bar::room(w, bar.is_some());

    let body: AnyElement = match (listing, tab.view) {
        _ if tab.overview => crate::ui::overview::render(w, ix, cx),
        _ if w.search.active_for(tab.id) => crate::ui::search::render_results(w, ix, room, cx),
        (Some(l), _) if l.error.is_some() => listing_error(&p, &tab.location, l.error.as_deref().unwrap_or(""), cx),
        (None, _) => status_message(&p, "Loading…", false),
        (_, ViewMode::List) => render_list(w, ix, room, window, cx).into_any_element(),
        (_, ViewMode::Icons) => render_icons(w, ix, room, window, cx).into_any_element(),
        (_, ViewMode::Columns) => render_columns(w, ix, room, window, cx).into_any_element(),
    };
    let loading = !tab.overview && listing.is_some_and(|l| l.loading);

    v_flex()
        .flex_1()
        .min_w_0()
        .h_full()
        .overflow_hidden()
        .border_r_1()
        .border_color(p.line)
        // NW-105: a tab from the other pane dropped anywhere but on a tab joins this pane at the end.
        .on_drop(cx.listener(move |w, d: &TabDrag, window, cx| {
            if d.pane != ix {
                w.move_tab_to_pane(d.pane, d.id, ix, None, window, cx);
            }
        }))
        // Both split panes keep the accent line's room, so their rows line up; only the active one shows it.
        .when(w.panes.len() > 1, |d| d.child(div().flex_none().h(px(2.)).when(active, |d| d.bg(p.accent))))
        // RD-Q10: a single pane with one tab needs no strip; ⌘T brings it back.
        .when(w.panes.len() > 1 || pane.tabs.len() > 1, |d| d.child(render_tabs(w, ix, cx)))
        .child(render_pane_header(w, ix, loading, cx))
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
                                w.drop_paths(d.paths.clone(), dest, window, cx);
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
        .when(!tab.overview, |d| d.child(render_footer(w, ix, counts, &p, cx)))
}

/// The pane's item count and selection on the left, the free space of its volume on the right (RD-08).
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
        .gap_2()
        .px_3()
        .py_1()
        .border_t_1()
        .border_color(p.line)
        .text_size(rems(11. / theme::BASE_FONT_SIZE))
        .text_color(p.muted)
        .whitespace_nowrap()
        .child(label("pane-items", status_info(counts)))
        .child(
            h_flex()
                .min_w_0()
                .gap_2()
                .children(branch)
                .children(crate::ui::remote::badge(("pane-sftp", ix), location, p, cx))
                .when_some(free, |d, free| d.child(label("pane-free", format!("{} free", format_size(free))).flex_none())),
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
    if !crate::ui::fda::error_offers(error, location, cx) {
        return status_message(p, &msg, true);
    }
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap_3()
        .text_color(p.danger)
        .child(SharedString::from(msg))
        .child(crate::ui::fda::grant_button("listing-fda"))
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

/// Tabs: one container per tab with separate activate and close hit targets (v0.3).
fn render_tabs(w: &Workspace, ix: usize, cx: &mut Context<Workspace>) -> impl IntoElement {
    let p = palette(cx);
    let pane = &w.panes[ix];
    let single = pane.tabs.len() == 1;
    let split = w.panes.len() > 1;
    let active_pane = ix == w.active_pane;
    h_flex()
        .id(("tabs", ix))
        .debug_selector(move || format!("tabs-{ix}"))
        .h(px(TABSTRIP_H + 8.))
        .px_2()
        .gap_2()
        .bg(p.panel)
        .border_b_1()
        .border_color(p.line)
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
            let icon_color = if t.color.is_some() { p.text } else { p.muted };
            let menu = TabMenu { pane: ix, id, color: t.color, first: j == 0, last: j + 1 == pane.tabs.len(), single, split };
            h_flex()
                .id(("tab-chip", id.0))
                .debug_selector(move || format!("tab-{}", id.0))
                .flex_none()
                .h(px(TABSTRIP_H - 6.))
                .rounded(px(6.))
                .border_1()
                // Only the active pane's tab wears the accent, so the active pane stands out.
                .border_color(if on && active_pane { p.accent } else { p.line })
                .bg(theme::tab_bg(t.color, on, &p))
                .overflow_hidden()
                .on_drag(TabDrag { pane: ix, id }, move |_, _, _, cx| cx.new(|_| DragPreview { label: preview.clone() }))
                .drag_over::<TabDrag>(move |s, d, _, _| if d.id != id { s.bg(p.hover) } else { s })
                .on_drop(cx.listener(move |w, d: &TabDrag, window, cx| w.drop_tab(d, ix, id, window, cx)))
                .child(
                    div()
                        .id(("tab", id.0))
                        .role(Role::Tab)
                        .aria_label(SharedString::from(label))
                        .aria_selected(on)
                        .px_3()
                        .h_full()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_sm()
                        .hover(|s| s.bg(p.hover))
                        .when(t.color.is_some(), |d| d.debug_selector(move || format!("tab-color-{}", id.0)))
                        .child(icon(if t.overview { "layout-grid" } else { "folder" }).xsmall().text_color(icon_color))
                        .child(title.clone())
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
                        .px_2()
                        .h_full()
                        .flex()
                        .items_center()
                        .text_color(p.muted)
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
                .context_menu(tab_menu(menu, cx.entity().downgrade()))
        }))
        .child(
            div()
                .id(("new-tab", ix))
                .role(Role::Button)
                .aria_label("New tab")
                .flex_none()
                .px_2()
                .py_1()
                .rounded_md()
                .hover(|s| s.bg(p.hover))
                .child(icon("plus").small())
                .on_click(cx.listener(move |w, _, window, cx| {
                    w.active_pane = ix;
                    w.panes[ix].new_tab();
                    w.after_location_change(cx);
                    w.focus_browser(window, cx);
                })),
        )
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
    move |menu, _, _| {
        let TabMenu { pane, id, color, first, last, single, split } = t;
        let item = |label: &'static str, change: fn(&mut Workspace, &mut Context<Workspace>, usize, TabId)| {
            let ws = ws.clone();
            PopupMenuItem::new(label).on_click(move |_, _, cx| {
                let _ = ws.update(cx, |w, cx| change(w, cx, pane, id));
            })
        };
        let color_item = |label: &'static str, value: Option<u8>| {
            let ws = ws.clone();
            let item = PopupMenuItem::new(label).checked(color == value).on_click(move |_, _, cx| {
                let _ = ws.update(cx, |w, cx| w.set_tab_color(pane, id, value, cx));
            });
            match value.and_then(theme::tag_color) {
                Some(c) => item.icon(Icon::default().data(DOT_SVG).text_color(c)),
                None => item,
            }
        };
        // The color dots take the left side, so the current color's check mark goes right.
        let mut menu = menu
            .check_side(Side::Right)
            .item(item("Move Tab Left", |w, cx, pane, id| w.shift_tab(pane, id, false, cx)).disabled(first))
            .item(item("Move Tab Right", |w, cx, pane, id| w.shift_tab(pane, id, true, cx)).disabled(last));
        if split {
            let ws = ws.clone();
            menu = menu.item(PopupMenuItem::new("Move Tab to Other Pane").on_click(move |_, window, cx| {
                let _ = ws.update(cx, |w, cx| w.move_tab_to_pane(pane, id, 1 - pane, None, window, cx));
            }));
        }
        menu = menu.separator().item(color_item("No Color", None));
        for (name, _) in theme::TAGS {
            menu = menu.item(color_item(name, wfs::tags::color_index(name)));
        }
        menu.separator().item(item("Close Tab", |w, cx, pane, id| w.close_tab(pane, id, cx)).disabled(single))
    }
}

/// The pane header row: the path (crumbs, or the path field while editing), the view switcher and
/// the view options.
fn render_pane_header(w: &Workspace, ix: usize, loading: bool, cx: &mut Context<Workspace>) -> AnyElement {
    let p = palette(cx);
    let path = if w.path_editing && ix == w.active_pane { path_field(w, ix, cx) } else { crumbs(w, ix, loading, cx) };
    let folder_shown = !w.panes[ix].tab().overview;
    h_flex()
        .debug_selector(move || format!("pane-header-{ix}"))
        .h(px(30.))
        .pr_1()
        .gap_1()
        .border_b_1()
        .border_color(p.line)
        .child(path)
        .when(folder_shown, |d| d.child(view_switcher(w, ix, cx)).child(view_options(w, ix, cx)))
        .into_any_element()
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
        .px_3()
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
                .when(last, |d| d.text_color(p.text))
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
    ButtonGroup::new(("view-switcher", ix)).children(options.into_iter().map(|(id, label, ico, mode, action)| {
        let tip = key_for(action, cx).map_or_else(|| label.to_owned(), |key| format!("{label} {}", Kbd::format(&key)));
        Button::new((id, ix)).ghost().small().icon(icon(ico)).accessibility_label(label).tooltip(tip).selected(mode == view).on_click(
            cx.listener(move |w, _, window, cx| {
                w.activate_pane(ix, window, cx);
                w.set_view(mode, cx);
            }),
        )
    }))
}

/// "⋯ View options": the former toolbar View menu without its "as …" rows. Opening it activates
/// the pane, so the options apply to the pane they were opened from.
fn view_options(w: &Workspace, ix: usize, cx: &mut Context<Workspace>) -> impl IntoElement {
    let tab = w.panes[ix].tab();
    let f = w.filters;
    let group = tab.sort.group_kind;
    let folders_first = w.prefs.folders_first;
    let ext = w.prefs.show_extensions;
    let (cs, ck, cm) = (w.column_visible("Size"), w.column_visible("Kind"), w.column_visible("Modified"));
    let all_sizes = w.all_sizes_on(&tab.location);
    let agent_filter = w.agent_watch.filter;
    Button::new(("view-options", ix))
        .ghost()
        .small()
        .icon(icon("ellipsis"))
        .accessibility_label("View options")
        .tooltip("View options")
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            menu.menu("Sort by Name", Box::new(SortByName))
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
                .menu_with_check(AGENT_FILTER, agent_filter, Box::new(ToggleAgentFilter))
        })
        .on_open_change(cx.listener(move |w, open: &bool, window, cx| {
            if *open && w.active_pane != ix {
                w.activate_pane(ix, window, cx);
            }
        }))
}

/// Row click semantics shared by all views (N05).
fn click_entry(w: &mut Workspace, ix: usize, path: &Path, ev: &ClickEvent, window: &mut Window, cx: &mut Context<Workspace>) {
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
    el.context_menu(move |menu, _, cx| {
        let Some(ws) = ws.upgrade() else { return menu };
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
    .context_menu(move |menu, _, cx| {
        let Some(ws) = ws.upgrade() else { return menu };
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
fn menu_icon(icon: Icon) -> Icon {
    icon.transform(Transformation::scale(size(1.4, 1.4))).ml(rems(0.15)).mr(rems(0.15 + 5. / theme::BASE_FONT_SIZE - 0.25))
}

/// The menu's quiet first row names its target: the entry, "N items", or the current folder.
fn menu_header(selection: &[Entry], tab: &Tab, cx: &App) -> (SharedString, Icon) {
    match selection {
        [] => (shorten_middle(&crate::ui::remote::tab_title(tab, cx), MENU_HEADER_MAX_CHARS).into(), icon("folder-open")),
        [entry] => (shorten_middle(&entry.display_name(), MENU_HEADER_MAX_CHARS).into(), entry_icon(entry)),
        many => (format!("{} items", many.len()).into(), icon("files")),
    }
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

fn drag_source<E: StatefulInteractiveElement>(el: E, w: &Workspace, e: &Entry) -> E {
    let (paths, dirs): (Vec<PathBuf>, Vec<bool>) = if w.tab().selection.contains(&e.path) {
        let rows = w.rows();
        w.tab().selected(&rows).into_iter().map(|e| (e.path.clone(), e.is_dir())).unzip()
    } else {
        (vec![e.path.clone()], vec![e.is_dir()])
    };
    let label: SharedString = if paths.len() == 1 { e.display_name().into() } else { format!("{} items", paths.len()).into() };
    el.on_drag(DraggedEntries { paths, dirs }, move |_, _, _, cx| cx.new(|_| DragPreview { label: label.clone() })).external_drag_payload(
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
    tags.iter().find_map(|t| theme::tag_color(t.color)).map_or(gpui_kit::transparent_black(), |c| c.opacity(TAG_TINT))
}

/// Strength of the tag tint behind a row: visible in both themes, text contrast unchanged.
const TAG_TINT: f32 = 0.18;

/// Size, Kind and Modified as pane `ix` shows them: a column the user hid never, and Kind, then Modified,
/// give way while the columns would not fit the pane, so no label is cut (RD-20).
fn shown_columns(w: &Workspace, ix: usize, window: &Window, cx: &App) -> [bool; 3] {
    let cols = w.prefs.list_columns;
    // The pane's right border and the scroll bar gutter take room from the row.
    let room = w.pane_width(ix, window.viewport_size().width.to_f64() as f32) - 1. - bar_gutter(cx).to_f64() as f32;
    let mut shown = ["Size", "Kind", "Modified"].map(|c| w.column_visible(c));
    let needed = |shown: &[bool; 3]| cols[0] + 5. + (0..3).filter(|&i| shown[i]).map(|i| cols[i + 1] + 5.).sum::<f32>();
    for column in [1, 2] {
        if needed(&shown) <= room {
            break;
        }
        shown[column] = false;
    }
    shown
}

fn render_list(w: &Workspace, ix: usize, room: Pixels, window: &Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    let p = palette(cx);
    let tab = w.panes[ix].tab();
    let [size_col, kind_col, modified_col] = shown_columns(w, ix, window, cx);
    let count = display_items(&w.tree_rows_for(tab), tab.sort.group_kind).len();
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
                        // `ev.bounds` is this handle, which ends at the column's right edge.
                        let left = ev.bounds.right().to_f64() as f32 - w.prefs.list_columns[col];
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
        .child(header_cell("Name", SortKey::Name, cols[0], 0, cx))
        .when(size_col, |d| d.child(header_cell("Size", SortKey::Size, cols[1], 1, cx)))
        .when(kind_col, |d| d.child(header_cell("Kind", SortKey::Kind, cols[2], 2, cx)))
        .when(modified_col, |d| d.child(header_cell("Modified", SortKey::Modified, cols[3], 3, cx)));

    let list = uniform_list(
        ("list", tab.id.0),
        count,
        cx.processor(move |w: &mut Workspace, range: std::ops::Range<usize>, _window, cx| {
            let p = palette(cx);
            let tab = w.panes[ix].tab().clone();
            let rows = w.tree_rows_for(&tab);
            let cols = w.prefs.list_columns;
            let gutter = bar_gutter(cx);
            let items = display_items(&rows, tab.sort.group_kind);
            let anchor = anchor_path(w, ix);
            let recent = RecentMarks::current(cx);
            let agent = AgentMarks::of(w, &tab.location);
            items[range.start.min(items.len())..range.end.min(items.len())]
                .iter()
                .map(|item| {
                    let tree_row = match item {
                        DisplayItem::Header(kind) => {
                            return h_flex()
                                .id(SharedString::from(format!("group-{kind}")))
                                .w_full()
                                .h(px(ROW_H))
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
                        .h(px(ROW_H))
                        .pr(gutter)
                        .text_sm()
                        .bg(row_bg(sel, &e.tags, &p))
                        .when(!sel, |d| d.hover(|s| s.bg(p.hover)))
                        .when(cut, |d| d.opacity(0.5))
                        .border_b_1()
                        .border_color(p.line.opacity(0.4))
                        .child(
                            h_flex()
                                .w(px(cols[0] + 5.))
                                .h_full()
                                .flex_none()
                                .px_2()
                                .gap_2()
                                .overflow_hidden()
                                .child(disclosure(ix, e, depth, expanded, &p, cx))
                                .child(entry_icon(e).small().text_color(if e.is_dir() { p.accent } else { p.muted }))
                                .child(div().truncate().child(shown_name(w, e)))
                                .children(mark.filter(|_| agent_mark.is_none()).map(|r| r.mark(&e.path, &p)))
                                .children(agent_mark)
                                .child(tag_dots(e))
                                .children(git_badge(badge, &e.path, &p))
                                .children(clip_mark(w, e, &p))
                                .when_some(e.error.clone(), |d, err| {
                                    d.child(div().text_xs().text_color(p.danger).child(format!("⚠ {err}")))
                                }),
                        )
                        .when(size_col, |d| {
                            d.child(div().w(px(cols[1] + 5.)).flex_none().px_2().text_color(p.muted).child(size_cell(w, e, &p)))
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
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |w, _, window, cx| select_for_context(w, ix, &path2, window, cx)),
                        );
                    let row = drag_source(row, w, e);
                    let row = drop_target(row, e, ix, cx);
                    entry_context_menu(row, ws.clone()).into_any_element()
                })
                .collect::<Vec<_>>()
        }),
    )
    .track_scroll(&scroll)
    .size_full()
    .pb(room);

    let view = v_flex().id(("list-background", ix)).size_full().child(header).child(if count == 0 {
        empty_folder(&p).into_any_element()
    } else {
        let bar = scrollbar(&scroll, format!("list-{ix}").into(), cx);
        div().relative().flex_1().min_h_0().child(list).children(bar).into_any_element()
    });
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
    Row(usize),
}

/// Rows plus kind section headers when grouping (N02 group). Only top-level rows open a
/// section; an expanded folder's children stay right below it (FW-13).
pub fn display_items(rows: &[TreeRow], group: bool) -> Vec<DisplayItem> {
    let mut out = Vec::with_capacity(rows.len() + 8);
    let mut last: Option<&'static str> = None;
    for (i, row) in rows.iter().enumerate() {
        let e = row.entry;
        let k = if e.is_dir() { "Folders" } else { e.kind_label() };
        if group && row.depth == 0 && last != Some(k) {
            out.push(DisplayItem::Header(k));
            last = Some(k);
        }
        out.push(DisplayItem::Row(i));
    }
    out
}

/// Row index → index in the displayed list (headers shift it when grouping).
pub fn display_index(rows: &[TreeRow], group: bool, row: usize) -> usize {
    display_items(rows, group).iter().position(|d| matches!(d, DisplayItem::Row(i) if *i == row)).unwrap_or(row)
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
fn drop_target<E: InteractiveElement>(el: E, e: &Entry, _ix: usize, cx: &mut Context<Workspace>) -> E {
    if !e.is_dir() {
        return el;
    }
    let dest = e.path.clone();
    let dest2 = e.path.clone();
    let p = palette(cx);
    el.drag_over::<DraggedEntries>(move |s, _, _, _| s.bg(p.selection))
        .on_drop(cx.listener(move |w, d: &DraggedEntries, window, cx| {
            cx.stop_propagation();
            w.drop_paths(d.paths.clone(), dest.clone(), window, cx);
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
/// Fits a two-line name and the tag/clipboard row at the Large text size (R18, RD-23: about 119 pt).
const TILE_H: f32 = 122.;
/// Height of one row of icon tiles, gap included.
pub const ICON_ROW_H: f32 = TILE_H + 8.;

fn render_icons(w: &Workspace, ix: usize, room: Pixels, window: &mut Window, cx: &mut Context<Workspace>) -> impl IntoElement {
    let p = palette(cx);
    let tab = w.panes[ix].tab();
    let count = w.rows_for(tab).len();
    let vw = window.viewport_size().width.to_f64() as f32;
    let gutter = bar_gutter(cx).to_f64() as f32;
    let pane_w = (w.pane_width(ix, vw) - 24. - gutter).max(TILE_W);
    let per_row = ((pane_w / (TILE_W + 8.)) as usize).max(1);
    w.icons_per_row.set(per_row);
    let row_count = count.div_ceil(per_row);
    let body = if count == 0 {
        empty_folder(&p).into_any_element()
    } else {
        let scroll = w.scroll.get(&tab.id).cloned().unwrap_or_default();
        let bar = scrollbar(&scroll, format!("icons-{ix}").into(), cx);
        let rows = icon_rows(tab.id, &scroll, row_count, per_row, ix, cx).pb(room);
        div().relative().size_full().child(rows).children(bar).into_any_element()
    };
    background_context_menu(v_flex().id(("icons-background", ix)).size_full().child(body), ix, cx)
}

fn icon_rows(
    tab_id: TabId,
    scroll: &UniformListScrollHandle,
    row_count: usize,
    per_row: usize,
    ix: usize,
    cx: &mut Context<Workspace>,
) -> UniformList {
    uniform_list(
        ("icons", tab_id.0),
        row_count,
        cx.processor(move |w: &mut Workspace, range: std::ops::Range<usize>, _window, cx| {
            let p = palette(cx);
            let tab = w.panes[ix].tab().clone();
            let rows = w.rows_for(&tab);
            let gutter = bar_gutter(cx);
            let anchor = anchor_path(w, ix);
            let recent = RecentMarks::current(cx);
            let agent = AgentMarks::of(w, &tab.location);
            range
                .map(|r| {
                    let items = &rows[(r * per_row).min(rows.len())..((r + 1) * per_row).min(rows.len())];
                    h_flex().id(("icon-row", r)).h(px(ICON_ROW_H)).px_3().pr(px(12.) + gutter).gap_2().children(items.iter().map(|e| {
                        let sel = tab.selection.contains(&e.path);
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
                            .h(px(TILE_H))
                            .p_2()
                            .gap_1()
                            .items_center()
                            .rounded_md()
                            .bg(row_bg(sel, &e.tags, &p))
                            .when(!sel, |d| d.hover(|s| s.bg(p.hover)))
                            .when(cut, |d| d.opacity(0.5))
                            .child(entry_icon(e).size(px(36.)).text_color(if e.is_dir() { p.accent } else { p.muted }))
                            .child(
                                div()
                                    .debug_selector(|| format!("icon-name-{}", e.name.to_string_lossy()))
                                    .text_xs()
                                    .text_center()
                                    .line_clamp(2)
                                    .child(shown_name(w, e)),
                            )
                            .child(
                                h_flex()
                                    .debug_selector(|| format!("icon-marks-{}", e.name.to_string_lossy()))
                                    .gap_1()
                                    .children(mark.filter(|_| agent_mark.is_none()).map(|r| r.mark(&e.path, &p)))
                                    .children(agent_mark)
                                    .child(tag_dots(e))
                                    .children(clip_mark(w, e, &p)),
                            )
                            .when(is_anchor(&anchor, &e.path), |d| d.on_prepaint(record_row(w, ix, &e.path)))
                            .on_click(cx.listener(move |w, ev, window, cx| click_entry(w, ix, &path, ev, window, cx)))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |w, _, window, cx| select_for_context(w, ix, &path2, window, cx)),
                            );
                        let tile = drag_source(tile, w, e);
                        entry_context_menu(drop_target(tile, e, ix, cx), cx.entity().downgrade())
                    }))
                })
                .collect::<Vec<_>>()
        }),
    )
    .track_scroll(scroll)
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
            w.reveal_pending_cursor(tab, &scroll);
        }
        let column = div().relative().flex_1().min_w(px(160.)).h_full().when(k + 1 < n, |d| d.border_r_1().border_color(p.line));
        let bar = scrollbar(&scroll, format!("col-{ix}-{k}").into(), cx);
        column
            .child(
                uniform_list(
                    list_id,
                    count,
                    cx.processor(move |w: &mut Workspace, range: std::ops::Range<usize>, _window, cx| {
                        let p = palette(cx);
                        let gutter = bar_gutter(cx);
                        let anchor = if is_current { anchor_path(w, ix) } else { None };
                        let recent = RecentMarks::current(cx);
                        let agent = AgentMarks::of(w, &dir_for_list);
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
                                h_flex()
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
                                    .h(px(ROW_H - 4.))
                                    .px_2()
                                    .pr(px(8.) + gutter)
                                    .gap_2()
                                    .text_sm()
                                    .bg(row_bg(sel, &e.tags, &p))
                                    .when(!sel, |d| d.hover(|s| s.bg(p.hover)))
                                    .child(entry_icon(e).small().text_color(if e.is_dir() { p.accent } else { p.muted }))
                                    .child(div().flex_1().truncate().child(e.display_name()))
                                    .children(mark.filter(|_| agent_mark.is_none()).map(|r| r.mark(&e.path, &p)))
                                    .children(agent_mark)
                                    .child(tag_dots(e))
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
                .size_full()
                .pb(room),
            )
            .children(bar)
    }));
    background_context_menu(columns, ix, cx)
}

impl Workspace {
    pub fn ensure_scroll_handles(&mut self) {
        for p in &self.panes {
            for t in &p.tabs {
                self.scroll.entry(t.id).or_default();
            }
        }
        self.scroll_follow_locations();
        let live: std::collections::HashSet<TabId> = self.panes.iter().flat_map(|p| p.tabs.iter().map(|t| t.id)).collect();
        self.scroll.retain(|id, _| live.contains(id));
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
        }
        for t in self.panes.iter().flat_map(|p| &p.tabs).filter(|t| t.view != ViewMode::Columns) {
            self.reveal_pending_cursor(t, &self.scroll[&t.id]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::shorten_middle;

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

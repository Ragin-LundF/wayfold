//! Search (S01/S02): Filter (default, current folder), scoped Spotlight, recursive filename
//! scan, content/regex. A new query drops the previous task, which cancels its worker.

use crate::app::settings_model::Settings;
use crate::app::state::TabId;
use crate::ui::browser::file_visual::entry_visual;
use crate::ui::browser::{
    RowShape, bar_room, entry_context_menu, format_time, ring_path, row_look, select_for_context, size_cell, tag_dots,
};
use crate::ui::shell::dialog_chrome::{self, field, footer, primary_button};
use crate::ui::shell::keyboard_menu::{anchor_path, is_anchor, record_row};
use crate::ui::shell::theme::{self, PANE_HEADER_H, ROW_H, palette};
use crate::ui::shell::workspace::{CancelGuard, Workspace};
use gpui_kit::base::{ElementExt as _, TestTextExt as _};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Selectable as _, Sizable as _};
use gpui_kit::component::{WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use wayfold_core::fs::tags::Tag;
use wayfold_core::fs::{Entry, stat_entry};
use wayfold_core::ops::UndoAction;
use wayfold_core::platform::spotlight;
use wayfold_core::pool::{CancelToken, Pool};
use wayfold_core::search::{self, ContentQuery, ScanOptions};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Scope {
    #[default]
    Filter,
    Spotlight,
    Recursive,
    Content,
}

impl Scope {
    const ALL: [Scope; 4] = [Scope::Filter, Scope::Spotlight, Scope::Recursive, Scope::Content];
    fn label(self) -> &'static str {
        match self {
            Scope::Filter => "Filter current folder",
            Scope::Spotlight => "Spotlight",
            Scope::Recursive => "Recursive filename",
            Scope::Content => "Content / regex",
        }
    }
}

#[derive(Default)]
pub struct SearchState {
    /// Tab whose view shows the results.
    pub tab: Option<TabId>,
    pub title: String,
    pub results: Vec<Entry>,
    /// Content hits: path → (line, snippet).
    pub snippets: HashMap<PathBuf, (usize, String)>,
    pub running: bool,
    pub note: Option<String>,
    pub skipped: Vec<(PathBuf, String)>,
    pub scope: Scope,
    pub regex: bool,
    pub extensions: String,
    /// Bumped whenever `results` changes; keys the preview's selection summary.
    pub(crate) version: u64,
    task: Option<Task<()>>,
    /// Pool the search stats its hits on; `refresh_results` stats them again there.
    pool: Option<&'static Pool>,
}

impl SearchState {
    pub fn clear(&mut self) {
        *self = SearchState {
            scope: self.scope,
            regex: self.regex,
            extensions: std::mem::take(&mut self.extensions),
            version: self.version + 1,
            ..Default::default()
        };
    }

    pub fn active_for(&self, tab: TabId) -> bool {
        self.tab == Some(tab)
    }
}

enum Hit {
    Paths(Vec<PathBuf>),
    Content(Vec<search::ContentHit>),
}

/// The Search dialog on the active tab, starting on `scope` (⌘F: the remembered one; the pane's filter button: Filter).
pub fn open_search_dialog(w: &mut Workspace, scope: Scope, window: &mut Window, cx: &mut Context<Workspace>) {
    let initial = w.tab().filter.clone();
    let query = cx.new(|cx| InputState::new(window, cx).placeholder("Name, text or pattern").default_value(initial));
    let exts = {
        let e = w.search.extensions.clone();
        cx.new(|cx| InputState::new(window, cx).placeholder("e.g. rs, md, txt (empty = all)").default_value(e))
    };
    let scope = Rc::new(Cell::new(scope));
    let regex = Rc::new(Cell::new(w.search.regex));
    let this = cx.entity().downgrade();
    let location = w.tab().location.clone();
    let first = Cell::new(true);
    let submit = {
        let (query, exts, scope, regex, this) = (query.clone(), exts.clone(), scope.clone(), regex.clone(), this.clone());
        Rc::new(move |window: &mut Window, cx: &mut App| {
            let q = query.read(cx).value().to_string();
            let e = exts.read(cx).value().to_string();
            window.close_dialog(cx);
            let _ = this.update(cx, |w, cx| {
                w.search.scope = scope.get();
                w.search.regex = regex.get();
                w.search.extensions = e;
                run_search(w, q, cx);
                w.focus_browser(window, cx);
            });
        })
    };
    let s2 = submit.clone();
    w._subscriptions.push(cx.subscribe_in(&query, window, move |_, _, ev: &InputEvent, window, cx| {
        if let InputEvent::PressEnter { .. } = ev {
            // Deferred: this runs inside a Workspace update and `submit` updates it again (abort).
            let s2 = s2.clone();
            window.defer(cx, move |window, cx| s2(window, cx));
        }
    }));
    dialog_chrome::open(window, cx, move |dialog, window, cx| {
        if first.replace(false) {
            query.focus_handle(cx).focus(window, cx);
        }
        let p = palette(cx);
        let current = scope.get();
        let (submit, submit_clear, this2) = (submit.clone(), submit.clone(), this.clone());
        let query2 = query.clone();
        dialog
            .title("Search files")
            .w(px(620.))
            .child(field("Search query", Input::new(&query)))
            .child(field(
                "Search method",
                h_flex().flex_wrap().gap_2().children(Scope::ALL.iter().map(|s| {
                    let (s, scope) = (*s, scope.clone());
                    Button::new(SharedString::from(format!("scope-{s:?}")))
                        .small()
                        .label(s.label())
                        .selected(current == s)
                        .when(current == s, |b| b.primary())
                        .on_click(move |_, window, _| {
                            scope.set(s);
                            window.refresh();
                        })
                })),
            ))
            .when(current == Scope::Content, |d| {
                let regex = regex.clone();
                let on = regex.get();
                d.child(field("File extensions", Input::new(&exts))).child(
                    gpui_kit::component::checkbox::Checkbox::new("regex").label("Regular expression").checked(on).on_click(
                        move |v, window, _| {
                            regex.set(*v);
                            window.refresh();
                        },
                    ),
                )
            })
            .child(div().text_sm().text_color(p.muted).child(SharedString::from(format!(
                "Location: {}\nNo persistent index. Spotlight respects macOS privacy settings and falls back to a scan.",
                crate::demo::shown_path(&location)
            ))))
            .footer(
                footer(cx)
                    .child(Button::new("clear").label("Clear").on_click(move |_, window, cx| {
                        query2.update(cx, |q, cx| q.set_value("", window, cx));
                        let _ = this2.update(cx, |w, cx| {
                            w.tab_mut().filter.clear();
                            w.search.clear();
                            w.forget_hidden_rows();
                            cx.notify();
                        });
                        let _ = &submit_clear;
                        window.close_dialog(cx);
                    }))
                    .child(primary_button("go").label("Search").on_click(move |_, window, cx| submit(window, cx))),
            )
    });
}

pub(crate) fn run_search(w: &mut Workspace, query: String, cx: &mut Context<Workspace>) {
    let (scope, root) = (w.search.scope, w.tab().location.clone());
    run_search_with(w, query, scope, root, cx);
}

/// NW-04: a search with its own scope and root (palette rows); the ⌘F dialog's remembered scope stays as it is.
pub(crate) fn run_search_with(w: &mut Workspace, query: String, scope: Scope, root: PathBuf, cx: &mut Context<Workspace>) {
    w.leave_overview(cx);
    w.tag_filter = None;
    if scope == Scope::Filter || query.is_empty() {
        w.search.clear();
        w.tab_mut().filter = query;
        w.forget_hidden_rows();
        cx.notify();
        return;
    }
    w.tab_mut().filter.clear();
    let title = format!("{}: {query}", scope.label());
    let opts = ScanOptions { include_hidden: w.filters.show_hidden, ..Default::default() };
    let content = ContentQuery {
        pattern: query.clone(),
        regex: w.search.regex,
        case_insensitive: true,
        extensions: w
            .search
            .extensions
            .split([',', ' '])
            .map(|s| s.trim().trim_start_matches('.').to_lowercase())
            .filter(|s| !s.is_empty())
            .collect(),
        max_file_bytes: 20 << 20,
    };
    let job_root = root.clone();
    start(w, &job_root, title, cx, move |cancel, tx| match scope {
        Scope::Spotlight => match spotlight_names(&query, &root, cancel, |b| tx.send_blocking(Hit::Paths(b)).is_ok()) {
            Ok(()) => None,
            Err(e) => {
                // Fallback when Spotlight is unavailable for this location.
                let rep = search::find_names(&root, &query, &opts, cancel, |b| {
                    let _ = tx.send_blocking(Hit::Paths(b));
                });
                Some((format!("{e}; used a recursive scan instead"), rep))
            }
        },
        Scope::Recursive => Some((
            String::new(),
            search::find_names(&root, &query, &opts, cancel, |b| {
                let _ = tx.send_blocking(Hit::Paths(b));
            }),
        )),
        Scope::Content => match search::find_content(&root, &content, &opts, cancel, |b| {
            let _ = tx.send_blocking(Hit::Content(b));
        }) {
            Ok(rep) => Some((String::new(), rep)),
            Err(e) => Some((format!("Invalid regular expression: {e}"), Default::default())),
        },
        Scope::Filter => None,
    });
}

#[cfg(not(test))]
fn spotlight_names(query: &str, root: &Path, cancel: &CancelToken, on_batch: impl FnMut(Vec<PathBuf>) -> bool) -> Result<(), String> {
    spotlight::run(&spotlight::name_query(query), root, cancel, 5_000, on_batch)
}

/// Tests never run the real Spotlight (it does not index temp dirs): the error drives the scan fallback over the same root, for every UI test.
#[cfg(test)]
fn spotlight_names(_: &str, _: &Path, _: &CancelToken, _: impl FnMut(Vec<PathBuf>) -> bool) -> Result<(), String> {
    Err("Spotlight is off in tests".into())
}

/// Tag sidebar filter: Spotlight metadata query in the home folder, scan fallback (v0.3).
pub fn start_tag_search(w: &mut Workspace, tag: String, cx: &mut Context<Workspace>) {
    let root = w.home.clone();
    let standard = w.standard_tag(&tag).cloned();
    let local = w.tag_label(&tag);
    let tab_folder = w.tab().location.clone();
    start(w, &tab_folder, format!("Tag: {local}"), cx, move |cancel, tx| {
        let is_tag = |t: &Tag| tag_matches(standard.as_ref(), &tag, t);
        let names: Vec<&str> = if local == tag { vec![&tag] } else { vec![&local, &tag] };
        match spotlight::run(&spotlight::tag_query(&names), &root, cancel, 5_000, |b| tx.send_blocking(Hit::Paths(b)).is_ok()) {
            Ok(()) => None,
            Err(e) => {
                let mut report = wayfold_core::search::ScanReport::default();
                let opts = ScanOptions::default();
                // Scan fallback: names don't matter, check tags of every entry.
                let r = search::find_names(&root, "", &ScanOptions { max_results: usize::MAX, ..opts }, cancel, |b| {
                    let tagged: Vec<PathBuf> = b.into_iter().filter(|p| wayfold_core::fs::tags::read(p).iter().any(is_tag)).collect();
                    if !tagged.is_empty() {
                        let _ = tx.send_blocking(Hit::Paths(tagged));
                    }
                });
                report.skipped = r.skipped;
                Some((format!("{e}; scanned instead"), report))
            }
        }
    });
}

/// Whether `t` is the tag for filter key `key`: the standard tag by color and name (`standard`
/// is Finder's tag for an English key), a custom tag by name only.
pub(crate) fn tag_matches(standard: Option<&Tag>, key: &str, t: &Tag) -> bool {
    standard.map_or(t.name == key, |s| t.is_standard(s, key))
}

/// Renames an undo record holds, as (from, to).
pub(crate) fn renamed_pairs(undo: &UndoAction) -> Vec<(PathBuf, PathBuf)> {
    match undo {
        UndoAction::Renamed(items) => items.iter().map(|i| (i.from.clone(), i.to.clone())).collect(),
        _ => vec![],
    }
}

/// Where `path` lives after `moved` (successful renames or moves, as (from, to)); also for items inside a moved folder.
fn moved_path(path: &Path, moved: &[(PathBuf, PathBuf)]) -> Option<PathBuf> {
    moved.iter().find_map(|(from, to)| {
        let rest = path.strip_prefix(from).ok()?;
        Some(if rest.as_os_str().is_empty() { to.clone() } else { to.join(rest) })
    })
}

/// Keeps the shown results true to disk after an op (T-242): renamed or moved items take their new
/// path (also in the selection) at once, then every result is stated again off the UI thread; items
/// that are gone, or no longer carry the tag of a tag search, leave the list.
pub fn refresh_results(w: &mut Workspace, moved: &[(PathBuf, PathBuf)], cx: &mut Context<Workspace>) {
    // Every tab, not only the search tab: a renamed item stays selected instead of the cursor jumping to the top.
    for tab in w.panes.iter_mut().flat_map(|p| p.tabs.iter_mut()) {
        tab.selection = tab.selection_mut().drain().map(|p| moved_path(&p, moved).unwrap_or(p)).collect();
        for p in [&mut tab.anchor, &mut tab.cursor].into_iter().flatten() {
            if let Some(to) = moved_path(p, moved) {
                *p = to;
            }
        }
    }
    let (Some(_), Some(pool)) = (w.search.tab, w.search.pool) else { return };
    let s = &mut w.search;
    s.version += 1;
    for e in &mut s.results {
        if let Some(to) = moved_path(&e.path, moved) {
            if let Some(snip) = s.snippets.remove(&e.path) {
                s.snippets.insert(to.clone(), snip);
            }
            e.name = to.file_name().map(|n| n.to_os_string()).unwrap_or_default();
            e.path = to;
        }
    }
    let paths: Vec<PathBuf> = w.search.results.iter().map(|e| e.path.clone()).collect();
    let tag = w.tag_filter.clone().map(|key| (w.standard_tag(&key).cloned(), key));
    let fresh = pool.run(move || {
        paths
            .into_iter()
            .map(|p| {
                let gone = p.symlink_metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
                let tagged =
                    |e: &Entry| tag.as_ref().is_none_or(|(standard, key)| e.tags.iter().any(|t| tag_matches(standard.as_ref(), key, t)));
                let e = (!gone).then(|| stat_entry(&p)).filter(tagged);
                (p, e)
            })
            .collect::<HashMap<_, _>>()
    });
    cx.spawn(async move |this, cx| {
        let Some(fresh) = fresh.await else { return };
        this.update(cx, |w, cx| {
            // Hits that came in meanwhile are not in `fresh` and stay.
            w.search.version += 1;
            w.search.results.retain_mut(|e| match fresh.get(&e.path) {
                None => true,
                Some(Some(new)) => {
                    *e = new.clone();
                    true
                }
                Some(None) => false,
            });
            cx.notify();
        })
        .ok();
    })
    .detach();
}

type Job = Box<dyn FnOnce(&CancelToken, &async_channel::Sender<Hit>) -> Option<(String, search::ScanReport)> + Send>;

fn start(
    w: &mut Workspace,
    root: &Path,
    title: String,
    cx: &mut Context<Workspace>,
    job: impl FnOnce(&CancelToken, &async_channel::Sender<Hit>) -> Option<(String, search::ScanReport)> + Send + 'static,
) {
    let job: Job = Box::new(job);
    let tab = w.tab().id;
    w.search.clear();
    w.search.tab = Some(tab);
    w.search.title = title;
    w.search.running = true;
    let (tx, rx) = async_channel::bounded::<Hit>(32);
    let (done_tx, done_rx) = async_channel::bounded(1);
    let cancel = CancelToken::new();
    let c2 = cancel.clone();
    // The job and its stats run on the pool of the searched `root`, so a stalled share holds only its own pool.
    let stat_pool = w.pool_for(root);
    w.search.pool = Some(stat_pool);
    stat_pool.execute(move || {
        let r = job(&c2, &tx);
        drop(tx);
        let _ = done_tx.send_blocking(r);
    });
    w.search.task = Some(cx.spawn(async move |this, cx| {
        let _guard = CancelGuard(cancel);
        while let Ok(hit) = rx.recv().await {
            // Stat on the worker so the UI thread never touches the filesystem.
            let entries = stat_pool
                .run(move || match hit {
                    Hit::Paths(ps) => ps.iter().map(|p| (stat_entry(p), None)).collect::<Vec<_>>(),
                    Hit::Content(hs) => hs.into_iter().map(|h| (stat_entry(&h.path), Some((h.line, h.text)))).collect(),
                })
                .await
                .unwrap_or_default();
            if this
                .update(cx, |w, cx| {
                    w.search.version += 1;
                    for (e, snip) in entries {
                        if let Some(s) = snip {
                            w.search.snippets.insert(e.path.clone(), s);
                        }
                        w.search.results.push(e);
                    }
                    cx.notify();
                })
                .is_err()
            {
                return;
            }
        }
        let report = done_rx.recv().await.ok().flatten();
        this.update(cx, |w, cx| {
            w.search.running = false;
            if let Some((note, rep)) = report {
                let mut parts = vec![];
                if !note.is_empty() {
                    parts.push(note);
                }
                if rep.truncated {
                    parts.push("result limit reached".into());
                }
                if !rep.skipped.is_empty() {
                    parts.push(format!("{} unreadable path(s) skipped", rep.skipped.len()));
                }
                w.search.note = (!parts.is_empty()).then(|| parts.join(" · "));
                w.search.skipped = rep.skipped;
            }
            cx.notify();
        })
        .ok();
    }));
    cx.notify();
}

/// A result row's least height: a name line and a folder or snippet line.
const TWO_LINE_ROW_H: f32 = ROW_H + 8.;

/// Results list for the tab that owns the search; shows each result's folder path.
pub fn render_results(w: &Workspace, ix: usize, room: Pixels, window: &mut Window, cx: &mut Context<Workspace>) -> AnyElement {
    let p = palette(cx);
    let s = &w.search;
    // The tab's rows, not `results`: the agent filter drops results the selection never sees.
    let count = w.rows_for(w.panes[ix].tab()).len();
    let header = h_flex()
        .debug_selector(|| "search-results-header".into())
        .h(px(PANE_HEADER_H))
        .px_3()
        .gap_2()
        .text_sm()
        .border_b_1()
        .border_color(p.line)
        .child(div().font_weight(FontWeight::MEDIUM).child(SharedString::from(s.title.clone())))
        .child({
            let text = SharedString::from(format!("{count} result(s){}", if s.running { " · searching…" } else { "" }));
            div().text_color(p.muted).child(text.clone()).test_text(text)
        })
        .when_some(s.note.clone(), |d, n| d.child(div().text_color(p.warning).truncate().child(SharedString::from(n))))
        .child(div().flex_1())
        .when(s.running, |d| {
            d.child(Button::new("search-stop").label("Stop").on_click(cx.listener(|w, _, _, cx| {
                w.search.task = None;
                w.search.running = false;
                cx.notify();
            })))
        })
        .child(Button::new("search-close").ghost().label("Close results").on_click(cx.listener(|w, _, _, cx| {
            w.search.clear();
            w.tag_filter = None;
            w.forget_hidden_rows();
            cx.notify();
        })));
    let scroll = window
        .use_keyed_state(SharedString::from(format!("search-results-{ix}-scroll")), cx, |_, _| UniformListScrollHandle::new())
        .read(cx)
        .clone();
    let list = uniform_list(
        ("search-results", ix),
        count,
        cx.processor(move |w: &mut Workspace, range: std::ops::Range<usize>, window, cx| {
            let p = palette(cx);
            // TH-16: the file rows' height and look; never below the old height, so the second line keeps its room.
            let row_h = theme::file_row_h(cx.global::<Settings>()).max(TWO_LINE_ROW_H);
            let sel = w.panes[ix].tab().selection.clone();
            let anchor = anchor_path(w, ix);
            let ring = ring_path(w, ix, window);
            let rows = w.rows_for(w.panes[ix].tab());
            rows[range.start.min(rows.len())..range.end.min(rows.len())]
                .iter()
                .map(|&e| {
                    let path = e.path.clone();
                    let parent = e.path.parent().map(crate::demo::shown_path).unwrap_or_default();
                    let snippet = w.search.snippets.get(&e.path).map(|(l, t)| format!("{l}: {t}"));
                    let is_sel = sel.contains(&e.path);
                    let entry = e.clone();
                    let path2 = e.path.clone();
                    let thumbnail = w.thumbnail(e, cx);
                    let row = h_flex()
                        .id(SharedString::from(format!("sr-{}", e.path.display())))
                        .debug_selector(|| format!("result-row-{}", e.path.display()))
                        .role(Role::Row)
                        .aria_label(SharedString::from(format!("{} in {}", e.display_name(), parent)))
                        .aria_selected(is_sel)
                        .w_full()
                        .h(px(row_h))
                        .px_3()
                        .gap_2()
                        .text_sm()
                        .border_b_1()
                        .border_color(p.line.opacity(0.4));
                    let row = row_look(row, is_sel, RowShape::Row(w.mode), ring.as_ref() == Some(&e.path), &e.tags, &p)
                        .child(entry_visual(e, theme::file_visual_size(row_h), thumbnail, &p))
                        .child(
                            v_flex()
                                .ml(rems(theme::NAME_EXTRA_GAP_REMS))
                                .flex_1()
                                .min_w_0()
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .child(
                                            div().truncate().when(is_sel, |d| d.font_weight(FontWeight::SEMIBOLD)).child(e.display_name()),
                                        )
                                        .child(tag_dots(e, &p)),
                                )
                                .child(div().text_xs().text_color(p.muted).truncate().child(SharedString::from(snippet.unwrap_or(parent)))),
                        )
                        .child(div().w(px(90.)).text_color(p.muted).child(size_cell(w, e, &p)))
                        .child(div().w(px(130.)).text_color(p.muted).child(format_time(e.modified)))
                        .when(is_anchor(&anchor, &e.path), |d| d.on_prepaint(record_row(w, ix, &e.path)))
                        .on_click(cx.listener(move |w, ev: &ClickEvent, window, cx| {
                            w.active_pane = ix;
                            w.sync_all_sizes(cx);
                            if ev.click_count() == 2 {
                                // Open reveals the item in its folder, or opens the file.
                                if entry.is_dir() {
                                    // Navigating the results' tab ends the search and its tag filter.
                                    w.navigate(entry.path.clone(), cx);
                                } else {
                                    w.open_entry(&entry, window, cx);
                                }
                            } else {
                                w.tab_mut().select_only(&path);
                                cx.notify();
                            }
                        }))
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |w, _, window, cx| select_for_context(w, ix, &path2, window, cx)),
                        );
                    entry_context_menu(row, cx.entity().downgrade())
                })
                .collect::<Vec<_>>()
        }),
    )
    .track_scroll(&scroll)
    .flex_1();
    v_flex().size_full().child(header).child(list).child(bar_room(room, &scroll)).into_any_element()
}

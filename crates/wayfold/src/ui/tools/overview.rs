//! RD-19: the Overview page a new tab opens: folders to jump back into, files used lately and the
//! volumes with their free space. Its data loads on workers once per opening; when no pane shows it
//! anymore, the data goes and a running Spotlight query is cancelled.

use crate::app::state::display_name;
use crate::ui::browser::{file_icon, format_time, icon};
use crate::ui::shell::theme::{BASE_FONT_SIZE, Palette, palette};
use crate::ui::shell::workspace::{CancelGuard, Workspace};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::*;
use std::path::{Path, PathBuf};
use std::time::Duration;
use wayfold_core::fs::{Mount, display_path, is_virtual, kind_for_extension, parent_dir};
use wayfold_core::pool::{self, CancelToken};
use wayfold_core::tools::overview::{self as data, RecentFile};

/// macOS's default double-click time: for tests and when AppKit reports none.
const DEFAULT_DOUBLE_CLICK: Duration = Duration::from_millis(500);
const CARD_W: f32 = 170.;

#[derive(Default)]
pub(crate) struct OverviewState {
    /// `None` while loading.
    folders: Option<Vec<PathBuf>>,
    files: Option<Vec<RecentFile>>,
    /// The jobs of this opening; dropping them cancels the Spotlight query.
    pub(crate) jobs: Option<(Task<()>, Task<()>, CancelGuard)>,
    /// Bumped by every file click: a pending reveal runs only while it still holds its number.
    reveal_ticket: u64,
}

/// Loads the data when a pane starts showing the Overview and drops it when none does anymore.
pub(crate) fn sync(w: &mut Workspace, cx: &mut Context<Workspace>) {
    if !w.panes.iter().any(|p| p.tab().overview) {
        let o = &mut w.overview;
        (o.folders, o.files, o.jobs) = (None, None, None);
    } else if w.overview.jobs.is_none() {
        w.overview.jobs = Some(load(w, cx));
    }
}

/// ⌘R on the Overview: loads its data again; the shown cards stay until the new ones arrive.
pub(crate) fn reload(w: &mut Workspace, cx: &mut Context<Workspace>) {
    w.overview.jobs = None;
    sync(w, cx);
}

fn load(w: &Workspace, cx: &mut Context<Workspace>) -> (Task<()>, Task<()>, CancelGuard) {
    let (recents, history) = (w.prefs.recents.clone(), crate::ui::browser::folder_history::snapshot(cx));
    // Stats local folders only, so the local pool never waits on a share.
    let folders = cx.spawn(async move |this, cx| {
        let found = pool::local().run(move || data::jump_back_in(&recents, &history, data::JUMP_BACK_IN)).await;
        let _ = this.update(cx, |w, cx| {
            w.overview.folders = Some(found.unwrap_or_default());
            cx.notify();
        });
    });
    let cancel = CancelToken::new();
    let job = recent_files_job(w.home.clone(), cancel.clone());
    let files = cx.spawn(async move |this, cx| {
        let found = pool::local().run(job).await;
        let _ = this.update(cx, |w, cx| {
            w.overview.files = Some(found.unwrap_or_default());
            cx.notify();
        });
    });
    (folders, files, CancelGuard(cancel))
}

/// A file card reveals its file only once no second click came: the reveal replaces the page, so the
/// second click of a double-click would land on a file row and open that row instead. Read once, so a
/// changed setting counts from the next start.
#[cfg(not(test))]
fn double_click() -> Duration {
    static INTERVAL: std::sync::LazyLock<Duration> =
        std::sync::LazyLock::new(|| wayfold_core::platform::double_click_interval().unwrap_or(DEFAULT_DOUBLE_CLICK));
    *INTERVAL
}

/// Tests never depend on the user's setting.
#[cfg(test)]
fn double_click() -> Duration {
    DEFAULT_DOUBLE_CLICK
}

/// Spotlight unavailable: no recent files, the section stays hidden.
#[cfg(not(test))]
fn recent_files_job(home: PathBuf, cancel: CancelToken) -> impl FnOnce() -> Vec<RecentFile> + Send + 'static {
    move || data::recent_files(&home, &cancel).unwrap_or_default()
}

/// Tests never query Spotlight on the real home: they get `TEST_RECENT_FILES` (empty unless set).
#[cfg(test)]
fn recent_files_job(_: PathBuf, _: CancelToken) -> impl FnOnce() -> Vec<RecentFile> + Send + 'static {
    let files = TEST_RECENT_FILES.with_borrow(Clone::clone);
    move || files
}

#[cfg(test)]
thread_local! {
    pub(crate) static TEST_RECENT_FILES: std::cell::RefCell<Vec<RecentFile>> = const { std::cell::RefCell::new(Vec::new()) };
    /// The hour and first name the greeting uses; unset: the clock's hour and no name.
    pub(crate) static TEST_GREETING: std::cell::Cell<Option<(u32, Option<&'static str>)>> = const { std::cell::Cell::new(None) };
}

/// NW-03: the hour comes from the clock at each render; the name is read once, it hardly ever changes.
#[cfg(not(test))]
fn greeting() -> String {
    // shortcut: first render does a blocking account lookup, warm it on pool::local if AD accounts lag.
    static FIRST_NAME: std::sync::LazyLock<Option<String>> =
        std::sync::LazyLock::new(|| wayfold_core::platform::full_user_name().as_deref().and_then(data::first_name));
    data::greeting(local_hour(), FIRST_NAME.as_deref())
}

/// Tests never read the user's account: they get `TEST_GREETING`.
#[cfg(test)]
fn greeting() -> String {
    let (hour, name) = TEST_GREETING.get().unwrap_or_else(|| (local_hour(), None));
    data::greeting(hour, name)
}

fn local_hour() -> u32 {
    let utc = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    ((utc + wayfold_core::platform::utc_offset(utc)).rem_euclid(86_400) / 3600) as u32
}

impl Workspace {
    /// RD-19: the active tab shows the Overview (sidebar item, palette).
    pub(crate) fn show_overview(&mut self, cx: &mut Context<Self>) {
        self.end_search_of(self.active_pane);
        self.tab_mut().show_overview();
        self.after_location_change(cx);
    }

    /// Commands that put items into the tab's folder show that folder first, so their result is in view.
    pub(crate) fn leave_overview(&mut self, cx: &mut Context<Self>) {
        if self.tab().overview {
            self.navigate(self.tab().location.clone(), cx);
        }
    }
}

/// A focused card that went with pane `ix`'s Overview (⌘W, ⌃Tab, Back, …): the list is the next useful stop.
pub(crate) fn hand_back_focus(w: &Workspace, ix: usize, window: &Window, cx: &mut Context<Workspace>) {
    if !w.panes[ix].tab().overview && w.overview_focus[ix].contains_focused(window, cx) {
        cx.defer_in(window, |w, window, cx| w.focus_browser(window, cx));
    }
}

/// Pane `ix`'s Overview: a greeting, then the sections, each hidden while empty; "Recent files" says so while Spotlight runs.
pub(crate) fn render(w: &Workspace, ix: usize, cx: &mut Context<Workspace>) -> AnyElement {
    let p = palette(cx);
    let o = &w.overview;
    let folders: Vec<AnyElement> = o.folders.iter().flatten().map(|dir| folder_card(dir, &w.home, ix, &p, cx)).collect();
    let files: Option<Vec<AnyElement>> = o.files.as_ref().map(|files| files.iter().map(|f| file_card(f, ix, &p, cx)).collect());
    let volumes: Vec<AnyElement> = w.volumes.iter().map(|m| volume_card(m, ix, &p, cx)).collect();
    let loading = div().text_sm().text_color(p.muted).child("Loading…").into_any_element();
    div()
        .id(("overview", ix))
        .track_focus(&w.overview_focus[ix])
        .size_full()
        .overflow_y_scroll()
        .child(
            v_flex()
                .px(px(28.))
                .pt(px(24.))
                .pb(px(40.))
                .gap(px(24.))
                .child(heading(ix))
                .children(section("overview-folders", "Jump back in", ix, folders, &p))
                .children(match files {
                    None => section("overview-files", "Recent files", ix, vec![loading], &p),
                    Some(files) => section("overview-files", "Recent files", ix, files, &p),
                })
                .children(section("overview-volumes", "Locations", ix, volumes, &p)),
        )
        .into_any_element()
}

fn heading(ix: usize) -> impl IntoElement {
    let text = greeting();
    div()
        .id(("overview-greeting", ix))
        .test_support()
        .role(Role::Heading)
        .aria_level(1)
        .aria_label(text.clone())
        .text_2xl()
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

fn section(id: &'static str, title: &'static str, ix: usize, cards: Vec<AnyElement>, p: &Palette) -> Option<impl IntoElement> {
    (!cards.is_empty()).then(|| {
        v_flex()
            .id((id, ix))
            .test_support()
            .role(Role::Group)
            .aria_label(title)
            .gap(px(10.))
            .child(div().text_size(rems(12. / BASE_FONT_SIZE)).font_weight(FontWeight::SEMIBOLD).text_color(p.muted).child(title))
            .child(h_flex().flex_wrap().items_start().gap(px(10.)).children(cards))
    })
}

/// A card: a raised button whose content stacks from the top left, shaped like the prototype's disk card (TH-16).
fn card(id: SharedString, a11y: String, content: Vec<AnyElement>, p: &Palette) -> Button {
    Button::new(id)
        .ghost()
        .w(px(CARD_W))
        .h_auto()
        .p(px(12.))
        .rounded(px(13.))
        .border_1()
        .border_color(p.line)
        .shadow_sm()
        .accessibility_label(a11y)
        .child(v_flex().w_full().min_w_0().items_start().gap(px(6.)).children(content))
}

fn title_line(ico: Icon, name: String, p: &Palette) -> AnyElement {
    h_flex()
        .w_full()
        .min_w_0()
        .gap_2()
        .font_weight(FontWeight::SEMIBOLD)
        .child(ico.small().text_color(p.accent))
        .child(div().min_w_0().truncate().child(name))
        .into_any_element()
}

fn muted_line(text: String, p: &Palette) -> AnyElement {
    div().w_full().truncate().text_size(rems(11. / BASE_FONT_SIZE)).text_color(p.muted).child(text).into_any_element()
}

/// "~/Projects" for a folder below `home`, else the shown path.
fn home_relative(dir: &Path, home: &Path) -> String {
    match dir.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) if is_virtual(dir) => display_path(dir),
        Err(_) => crate::demo::shown_path(dir),
    }
}

fn folder_card(dir: &Path, home: &Path, ix: usize, p: &Palette, cx: &mut Context<Workspace>) -> AnyElement {
    let name = display_name(dir);
    let parent = parent_dir(dir).map(|parent| home_relative(parent, home)).unwrap_or_default();
    let dir = dir.to_path_buf();
    card(
        format!("jump-{}", dir.display()).into(),
        format!("Go to {name}"),
        vec![title_line(icon("folder"), name, p), muted_line(parent, p)],
        p,
    )
    .on_click(cx.listener(move |w, _, window, cx| go_to(w, ix, dir.clone(), window, cx)))
    .into_any_element()
}

fn file_card(file: &RecentFile, ix: usize, p: &Palette, cx: &mut Context<Workspace>) -> AnyElement {
    let name = display_name(&file.path);
    let ext = file.path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let thumb = div()
        .w_full()
        .h(px(64.))
        .rounded(px(10.))
        .bg(p.hover)
        .flex()
        .items_center()
        .justify_center()
        .child(file_icon(kind_for_extension(&ext)).size(px(32.)).text_color(p.muted))
        .into_any_element();
    let date = muted_line(format_time(file.last_used), p);
    let path = file.path.clone();
    card(
        format!("recent-file-{}", path.display()).into(),
        format!("Show {name}, double-click to open"),
        vec![thumb, div().w_full().truncate().child(name).into_any_element(), date],
        p,
    )
    .on_click(cx.listener(move |w, ev: &ClickEvent, window, cx| file_clicked(w, ix, path.clone(), ev.click_count(), window, cx)))
    .into_any_element()
}

fn volume_card(m: &Mount, ix: usize, p: &Palette, cx: &mut Context<Workspace>) -> AnyElement {
    let name = m.name();
    let usage = data::usage(m);
    let mut content = vec![title_line(icon(if m.local { "hard-drive" } else { "network" }), name.clone(), p)];
    if let Some((used, free)) = &usage {
        content.push(
            div()
                .w_full()
                .h(px(6.))
                .rounded_full()
                .bg(p.line)
                .child(div().h_full().rounded_full().bg(p.accent).w(relative(used.clamp(0., 1.))))
                .into_any_element(),
        );
        content.push(muted_line(free.clone(), p));
    }
    let a11y = usage.map_or_else(|| format!("Go to {name}"), |(_, free)| format!("Go to {name}, {free}"));
    let path = m.path.clone();
    card(format!("overview-vol-{}", path.display()).into(), a11y, content, p)
        .on_click(cx.listener(move |w, _, window, cx| go_to(w, ix, path.clone(), window, cx)))
        .into_any_element()
}

fn go_to(w: &mut Workspace, ix: usize, dir: PathBuf, window: &mut Window, cx: &mut Context<Workspace>) {
    if w.active_pane != ix {
        w.activate_pane(ix, window, cx);
    }
    w.navigate(dir, cx);
    w.focus_browser(window, cx);
}

/// A double-click opens the file; a single click reveals it once the double-click time is over.
fn file_clicked(w: &mut Workspace, ix: usize, file: PathBuf, clicks: usize, window: &mut Window, cx: &mut Context<Workspace>) {
    w.overview.reveal_ticket += 1;
    if clicks >= 2 {
        w.open_file(file, window, cx);
        return;
    }
    let (ticket, tab) = (w.overview.reveal_ticket, w.panes[ix].tab().id);
    cx.spawn_in(window, async move |this, cx| {
        cx.background_executor().timer(double_click()).await;
        let _ = this.update_in(cx, |w, window, cx| {
            // Not when another click came or the pane left this Overview meanwhile.
            if w.overview.reveal_ticket != ticket || !w.panes.get(ix).is_some_and(|p| p.tab().id == tab && p.tab().overview) {
                return;
            }
            if w.active_pane != ix {
                w.activate_pane(ix, window, cx);
            }
            if !w.reveal(file, cx) {
                w.notify_status("The file is gone.", cx);
            }
            w.focus_browser(window, cx);
        });
    })
    .detach();
}

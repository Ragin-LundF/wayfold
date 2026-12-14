//! Remote (SFTP) folders in the browser (NW-97, T-361). A remote folder is a virtual path
//! (`fs::is_virtual`). What works on the local disk only is refused there, with one reason per
//! feature: in the status line for keys, menus and the palette, as a tooltip on disabled buttons.
//! The open connections are listed in the sidebar; one closes on Disconnect or after `IDLE_LIMIT`
//! without use. A tab of a closed connection shows an error row with Reconnect, which runs
//! the connect flow again (host key first, then the saved secret, if any). A server can have its
//! own name (T-389), which the badge, the sidebar and the tab show instead of its host; the real
//! `user@host:port` stays in their tooltip, and the connect sheets always name the real host.

pub mod connect;
pub mod delete;
pub mod network;
pub mod sftp_connect;

use crate::app::actions::*;
use crate::ui::browser::{glyph_item, icon};
use crate::ui::remote::connect::{ServerStore, update_servers};
use crate::ui::shell::chrome::sidebar_item;
use crate::ui::shell::theme::{Palette, palette};
use crate::ui::shell::workspace::Workspace;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use wayfold_core::fs::{is_virtual, split_virtual, unregister_remote, virtual_path};
use wayfold_core::remote::servers;
use wayfold_core::sftp::client::CONNECTION_LOST;

/// R9: a connection without a listing for this long is closed.
pub(crate) const IDLE_LIMIT: Duration = Duration::from_secs(5 * 60);

pub(crate) const NEEDS_DOWNLOAD: &str = "Not available on a server: download the file first";
pub(crate) const NO_PREVIEW: &str = "No preview on a server: download the file first";
const NO_TAGS: &str = "Tags are not available on a server";
const NO_SIZES: &str = "Folder sizes are not available on a server";
const NO_INFO: &str = "Get Info is not available on a server";
const LOCAL_TOOL: &str = "This tool works on folders on this Mac only";
const NO_SEARCH: &str = "Search is not available on a server";
const NO_FILE_URL: &str = "Items on a server have no file URL";
const NO_ALIAS: &str = "Aliases and links are not available on a server";
// shortcut: New File, Batch Rename and Duplicate are not built for a server yet (NW-99 did New Folder, Rename, Delete).
const NOT_YET: &str = "Changing files on a server is not available yet";
/// The shelf checks its items on this Mac's disk (`shelf::stat_items`); copying to a server from it works.
const NO_SHELF: &str = "The shelf holds items on this Mac only";

/// One list: `remote_reason` answers from it and `guard_actions` refuses the same actions.
macro_rules! refused_on_remote {
    ($($action:ty => $reason:expr),* $(,)?) => {
        /// Why `action` does not apply to a remote folder or its items; `None` when it does.
        fn remote_reason(action: &dyn Action) -> Option<&'static str> {
            let action = action.as_any();
            $(if action.is::<$action>() { return Some($reason); })*
            None
        }

        /// Refuses those actions in remote tabs before their handlers run (capture phase); Open in
        /// Terminal opens an ssh session there instead.
        pub(crate) fn guard_actions<E: InteractiveElement>(el: E, cx: &mut Context<Workspace>) -> E {
            el $(.capture_action(cx.listener(refuse::<$action>)))*
                .capture_action(cx.listener(ssh_in_terminal))
        }
    };
}

refused_on_remote! {
    OpenWith => NEEDS_DOWNLOAD,
    OpenInEditor => NEEDS_DOWNLOAD,
    Share => NEEDS_DOWNLOAD,
    TogglePreview => NO_PREVIEW,
    TogglePreviewMode => NO_PREVIEW,
    PinReference => NO_PREVIEW,
    EditTags => NO_TAGS,
    GetInfo => NO_INFO,
    ToggleAllSizes => NO_SIZES,
    CompareFolders => LOCAL_TOOL,
    AnalyzeDiskUsage => LOCAL_TOOL,
    Checksum => LOCAL_TOOL,
    EditPermissions => LOCAL_TOOL,
    CreateArchive => LOCAL_TOOL,
    ExtractArchive => LOCAL_TOOL,
    Search => NO_SEARCH,
    CopyFileUrl => NO_FILE_URL,
    MakeAlias => NO_ALIAS,
    RevealOriginal => NO_ALIAS,
    BatchRename => NOT_YET,
    NewFile => NOT_YET,
    DuplicateItems => NOT_YET,
    AddToShelf => NO_SHELF,
}

fn refuse<A: Action>(w: &mut Workspace, action: &A, _: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(reason) = refusal(w, action) {
        w.notify_status(reason, cx);
        cx.stop_propagation();
    }
}

/// T-390: Open in Terminal in a remote tab opens an ssh session to its server in WayFold's own
/// terminal, not the external app, which would open a local folder.
fn ssh_in_terminal(w: &mut Workspace, _: &OpenInTerminal, window: &mut Window, cx: &mut Context<Workspace>) {
    if !is_remote(w.tab()) {
        return;
    }
    cx.stop_propagation();
    let location = w.tab().location.clone();
    w.set_terminal_open(true, location, window, cx);
    if let Some(terminal) = w.terminal.clone() {
        terminal.update(cx, |t, cx| t.open_ssh(window, cx));
    }
}

/// T-390: the menu label of Open in Terminal in a remote tab, which opens an ssh session there.
pub(crate) fn ssh_label(tab: &crate::app::state::Tab, cx: &App) -> Option<String> {
    let (id, _) = split_virtual(&tab.location).filter(|_| is_remote(tab))?;
    Some(format!("SSH to {}", connection_label(&id, cx)))
}

/// Q-455: a server has no Trash, so in a remote tab Move to Trash deletes and its menu and palette item
/// reads "Delete…"; every other `label` stays.
pub(crate) fn trash_item_label(tab: &crate::app::state::Tab, label: SharedString, action: &dyn Action) -> SharedString {
    if is_remote(tab) && action.name() == TrashItems.name() { "Delete…".into() } else { label }
}

/// A tab that shows a remote folder (the Overview shows none).
pub(crate) fn is_remote(tab: &crate::app::state::Tab) -> bool {
    !tab.overview && is_virtual(&tab.location)
}

/// Why `action` is off for what it acts on now: the active tab, for Compare the folders it would
/// compare. `None` in local folders: there nothing changes. Closing an open preview always works.
pub(crate) fn refusal(w: &Workspace, action: &dyn Action) -> Option<&'static str> {
    let action_any = action.as_any();
    if w.preview_open && (action_any.is::<TogglePreview>() || action_any.is::<TogglePreviewMode>()) {
        return None;
    }
    // Unpinning reads nothing.
    if w.pin.is_some() && action_any.is::<PinReference>() {
        return None;
    }
    let remote = if action_any.is::<CompareFolders>() {
        // Checked first: finding the compared folders sorts the rows, too much for every frame.
        w.panes.iter().any(|p| is_remote(p.tab())) && {
            let (left, right) = crate::ui::tools::compared_folders(w);
            is_virtual(&left) || is_virtual(&right)
        }
    } else {
        is_remote(w.tab())
    };
    remote.then(|| remote_reason(action)).flatten()
}

/// `button`, disabled with the reason as its tooltip where `action` is refused.
pub(crate) fn off_if_refused(button: Button, w: &Workspace, action: &dyn Action) -> Button {
    match refusal(w, action) {
        Some(reason) => button.disabled(true).tooltip(reason),
        None => button,
    }
}

/// What a connection was opened with; kept for the session, so Reconnect and the labels still
/// know it after the connection closed. No secret.
#[derive(Clone)]
pub(crate) struct Known {
    /// The recorded `sftp://` address (host as typed), what Reconnect connects to.
    pub address: String,
    pub host: String,
    pub user: String,
    pub home: PathBuf,
}

#[derive(Default)]
pub(crate) struct Connections {
    known: HashMap<String, Known>,
    /// The open connections by id, each with its idle timer.
    open: BTreeMap<String, Task<()>>,
    /// Per connection id, one clone for each running remote file operation (`busy`).
    busy: HashMap<String, Arc<()>>,
}

impl Global for Connections {}

/// Connection `id` was registered (a new connect or a reconnect) from workspace `by`, which lists
/// its folders again itself: listed in the sidebar and timed from now; the other windows list
/// their folders of it again.
pub(crate) fn opened(id: &str, known: Known, by: EntityId, cx: &mut App) {
    let timer = idle_timer(id.to_owned(), cx);
    let connections = cx.default_global::<Connections>();
    connections.known.insert(id.to_owned(), known);
    connections.open.insert(id.to_owned(), timer);
    let id = id.to_owned();
    cx.defer(move |cx| reload_windows(&id, Some(by), cx));
}

/// Every main window but `except` lists its folders of connection `id` again.
fn reload_windows(id: &str, except: Option<EntityId>, cx: &mut App) {
    for ws in crate::ui::shell::windows::main_workspaces(cx).into_iter().filter(|ws| Some(ws.entity_id()) != except) {
        ws.update(cx, |w, cx| w.reload_remote(id, cx));
    }
}

/// A listing of `path` started or ended, or a tab moved there: an open connection it lies on stays
/// open `IDLE_LIMIT` longer.
pub(crate) fn touch(path: &Path, cx: &mut App) {
    let Some((id, _)) = split_virtual(path) else { return };
    if !cx.try_global::<Connections>().is_some_and(|c| c.open.contains_key(&id)) {
        return;
    }
    let timer = idle_timer(id.clone(), cx);
    cx.global_mut::<Connections>().open.insert(id, timer);
}

/// A mark that a remote file operation on `path`'s connection runs (a delete's count, say) until it
/// is dropped, so the idle timer does not close it; `None` for a local path.
pub(crate) fn busy(path: &Path, cx: &mut App) -> Option<Arc<()>> {
    let (id, _) = split_virtual(path)?;
    Some(cx.default_global::<Connections>().busy.entry(id).or_default().clone())
}

fn busy_on(id: &str, cx: &App) -> bool {
    cx.try_global::<Connections>().and_then(|c| c.busy.get(id)).is_some_and(|mark| Arc::strong_count(mark) > 1)
}

/// Closes connection `id` after `IDLE_LIMIT`, unless a transfer (one waiting for a conflict answer
/// sends no events that would `touch` it) or a `busy` operation still runs on it: then it waits
/// another `IDLE_LIMIT`.
fn idle_timer(id: String, cx: &mut App) -> Task<()> {
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(IDLE_LIMIT).await;
            if !cx.update(|cx| transfer_runs_on(&id, cx) || busy_on(&id, cx)) {
                break;
            }
        }
        cx.update(|cx| disconnect(id, cx));
    })
}

fn transfer_runs_on(id: &str, cx: &App) -> bool {
    let on_id = |p: &PathBuf| split_virtual(p).is_some_and(|(on, _)| on == id);
    crate::ui::shell::windows::main_workspaces(cx)
        .iter()
        .any(|ws| ws.read(cx).transfers.iter().any(|t| !t.state.is_final() && t.sources.iter().chain([&t.dest]).any(on_id)))
}

/// Closes connection `id` in every window: its listings are cancelled and its tabs show the
/// not-connected row. Deferred, so a click in one window still reaches every workspace.
pub(crate) fn disconnect(id: String, cx: &mut App) {
    cx.defer(move |cx| {
        unregister_remote(&id);
        let timer = cx.default_global::<Connections>().open.remove(&id);
        reload_windows(&id, None, cx);
        // Dropped last: it may be the timer that runs this.
        drop(timer);
    });
}

/// What connection `id` was opened with; for a tab restored from an earlier run, the kept address
/// that last connected as `id` (its host as typed), else what the id says.
pub(crate) fn known(id: &str, cx: &App) -> Known {
    if let Some(known) = cx.try_global::<Connections>().and_then(|c| c.known.get(id)) {
        return known.clone();
    }
    let (user, rest) = id.rsplit_once('@').unwrap_or(("", id));
    let host = rest.rsplit_once(':').map_or(rest, |(host, _)| host).trim_start_matches('[').trim_end_matches(']');
    let kept = cx.try_global::<ServerStore>().and_then(|store| store.0.address_for(id)).map(str::to_owned);
    let (address, host) = match kept {
        Some(address) => (address.clone(), servers::host(&address).to_owned()),
        None => (format!("sftp://{id}"), host.to_owned()),
    };
    Known { address, host, user: user.to_owned(), home: PathBuf::from("/") }
}

/// A listing error that a new connection can fix: never connected in this run, closed, lost, or a
/// server that stopped answering.
fn needs_reconnect(error: &str) -> bool {
    error == CONNECTION_LOST
        || [io::ErrorKind::NotConnected, io::ErrorKind::TimedOut].into_iter().any(|kind| error == io::Error::from(kind).to_string())
}

/// How the badge, the sidebar and the tab name connection `id`: the server's own name, else its
/// host, or `user@host` while another open connection goes to the same host.
pub(crate) fn connection_label(id: &str, cx: &App) -> String {
    let Known { address, host, user, .. } = known(id, cx);
    if let Some(alias) = cx.try_global::<ServerStore>().and_then(|store| store.0.alias_for(&address)) {
        return alias.to_owned();
    }
    let shared = cx.try_global::<Connections>().is_some_and(|c| c.open.keys().any(|other| other != id && known(other, cx).host == host));
    if shared { format!("{user}@{host}") } else { host }
}

/// The title of `tab`: at a server's root the connection's label, not the internal id.
pub(crate) fn tab_title(tab: &crate::app::state::Tab, cx: &App) -> String {
    match split_virtual(&tab.location) {
        Some((id, folder)) if !tab.overview && folder == Path::new("/") => connection_label(&id, cx),
        _ => tab.title(),
    }
}

/// `el` with the real `user@host:port` of connection `id` as its tooltip and accessible description,
/// so a server's own name never hides which host it is.
fn with_real_host(el: Stateful<Div>, id: &str) -> Stateful<Div> {
    let real = SharedString::from(id.to_owned());
    el.aria_description(real.clone()).tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(real.clone()).build(window, cx))
}

impl Workspace {
    /// "Rename…" on a server's sidebar row or saved row: the server's own name for `address`, with
    /// `shown` (its current label) to start from. Empty shows the host again; `shown` unchanged changes nothing.
    pub(crate) fn rename_server(&mut self, address: String, shown: String, window: &mut Window, cx: &mut Context<Self>) {
        let unchanged = shown.clone();
        self.name_dialog(
            ("Rename Server", "Rename"),
            shown,
            true, // as for a folder: the whole name is selected, no extension kept
            |_| None,
            window,
            cx,
            move |w, name, cx| {
                if name == unchanged {
                    return;
                }
                let mut found = false;
                update_servers(cx, |servers| found = servers.set_alias(&address, &name));
                if !found {
                    w.notify_status("This server is not in the recent list any more", cx);
                }
            },
        );
    }

    /// The error row's Reconnect: the connect flow for the tab's connection. The tab waits for it
    /// (`open_sftp_tab` reuses a tab that waits for its connection).
    pub(crate) fn reconnect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, _)) = split_virtual(&self.tab().location) else { return };
        let address = known(&id, cx).address;
        self.connect_address(&address, window, cx);
    }

    /// Whether the active tab shows a folder of connection `id` that waits for a new connection.
    pub(crate) fn waits_for(&self, id: &str) -> bool {
        let tab = self.tab();
        let waiting = self.cache.get(&tab.location).and_then(|l| l.error.as_deref()).is_some_and(needs_reconnect);
        waiting && split_virtual(&tab.location).is_some_and(|(tab_id, _)| tab_id == id)
    }
}

/// The badge of a remote folder's connection (path bar and pane footer): its host and "SFTP".
pub(crate) fn badge(id: impl Into<ElementId>, location: &Path, p: &Palette, cx: &App) -> Option<AnyElement> {
    let (connection, _) = split_virtual(location)?;
    let host = connection_label(&connection, cx);
    Some(
        with_real_host(h_flex().id(id), &connection)
            .test_support()
            .role(Role::Label)
            .aria_label(SharedString::from(format!("{host}, SFTP")))
            .flex_none()
            .gap_1()
            .px_1()
            .rounded_sm()
            .bg(p.hover)
            .text_color(p.text)
            .child(icon("server").xsmall().flex_none())
            .child(div().max_w(px(160.)).truncate().child(SharedString::from(host)))
            .child(div().text_xs().text_color(p.muted).child("SFTP"))
            .into_any_element(),
    )
}

/// The sidebar rows of the open connections: a click opens its start folder, the menu renames
/// the server or disconnects.
pub(crate) fn sidebar_items(location: &Path, row_h: Pixels, p: &Palette, cx: &mut Context<Workspace>) -> Vec<AnyElement> {
    let Some(connections) = cx.try_global::<Connections>() else { return Vec::new() };
    let ids: Vec<String> = connections.open.keys().cloned().collect();
    let shown = split_virtual(location).map(|(id, _)| id);
    ids.into_iter()
        .map(|id| {
            let name = connection_label(&id, cx);
            let label = SharedString::from(format!("{name} (SFTP)"));
            let Known { address, home, .. } = known(&id, cx);
            let home = virtual_path(&id, &home);
            let selector = format!("sftp-{id}");
            let ws = cx.entity().downgrade();
            let row = sidebar_item(selector.clone().into(), icon("server"), label, shown.as_deref() == Some(id.as_str()), row_h, p);
            with_real_host(row, &id)
                .test_support()
                .debug_selector(move || selector.clone())
                .on_click(cx.listener(move |w, _, window, cx| {
                    w.navigate(home.clone(), cx);
                    w.focus_browser(window, cx);
                }))
                .context_menu(move |menu, _, _| {
                    let (id, ws, address, name) = (id.clone(), ws.clone(), address.clone(), name.clone());
                    menu.item(glyph_item("Rename…", "pencil").on_click(move |_, window, cx| {
                        let _ = ws.update(cx, |w, cx| w.rename_server(address.clone(), name.clone(), window, cx));
                    }))
                    .item(glyph_item("Disconnect", "unplug").on_click(move |_, _, cx| disconnect(id.clone(), cx)))
                })
                .into_any_element()
        })
        .collect()
}

/// The listing error of a remote folder: permission denied offers the start folder (K4), a closed
/// connection offers Reconnect; anything else is shown as it is. Never the Full Disk Access offer.
pub(crate) fn error_row(location: &Path, error: &str, cx: &mut Context<Workspace>) -> Option<AnyElement> {
    let (id, folder) = split_virtual(location)?;
    let p = palette(cx);
    let known = known(&id, cx);
    let (ico, headline, explanation, button) = if error.to_ascii_lowercase().contains("permission denied") {
        let why = format!("You are signed in as {}, but {} is not readable for that user.", known.user, folder.display());
        let home = virtual_path(&id, &known.home);
        let go_home = Button::new("remote-home").primary().label("Go to home folder").on_click(cx.listener(move |w, _, window, cx| {
            w.navigate(home.clone(), cx);
            w.focus_browser(window, cx);
        }));
        ("lock", "Permission denied".to_owned(), why, go_home)
    } else if needs_reconnect(error) {
        let reconnect =
            Button::new("remote-reconnect").primary().label("Reconnect").on_click(cx.listener(|w, _, window, cx| w.reconnect(window, cx)));
        ("unplug", format!("Not connected to {}", known.host), "The connection to the server was closed.".to_owned(), reconnect)
    } else {
        return None;
    };
    let spoken = SharedString::from(format!("{headline}. {explanation}"));
    let row = v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap_3()
        .px_6()
        .child(
            v_flex()
                .id("remote-error")
                .test_support()
                .role(Role::Status)
                .aria_label(spoken)
                .items_center()
                .gap_1()
                .child(h_flex().gap_2().font_weight(FontWeight::SEMIBOLD).child(icon(ico).text_color(p.danger)).child(headline))
                .child(div().text_sm().text_color(p.muted).child(explanation)),
        )
        .child(button.small());
    Some(row.into_any_element())
}

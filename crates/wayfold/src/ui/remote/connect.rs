//! Connect to Server dialog body (R01, spec 10 R24/R25/R27): the address field and the list of
//! recent and saved servers. A click fills the field, a double-click or Return connects through the
//! workspace (`Workspace::connect_server`); only a share that mounted is recorded in `servers.json`. The list is one app-wide [`ServerStore`],
//! shared with the sidebar, so two copies never overwrite each other's saves.

use crate::ui::browser::{format_time, icon};
use crate::ui::shell::dialog_chrome::field;
use crate::ui::shell::theme::{Palette, palette};
use crate::ui::shell::workspace::Workspace;
use gpui_kit::base::actions::Confirm;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wayfold_core::platform;
use wayfold_core::pool;
use wayfold_core::remote::servers::{ServerEntry, Servers};
use wayfold_core::sftp::address as sftp;
use wayfold_core::sftp::sshconfig;

const PLACEHOLDER: &str = "smb://nas.local, sftp://me@server.com, or a name from ~/.ssh/config";
const NAME_PLACEHOLDER: &str = "For example NAS, shown instead of the address";
const HINT_EMPTY: &str = "For example smb://nas.local or sftp://me@server.com";
/// macOS signs in to these servers itself.
pub(crate) const KEYCHAIN_NOTE: &str = "Your password is never stored by WayFold. macOS asks for it and can keep it in your Keychain.";
/// SFTP (and a bare `~/.ssh/config` name) signs in through WayFold's own sheet.
pub(crate) const SFTP_NOTE: &str = "WayFold checks the server's key first. Passwords are kept in your Keychain only if you ask.";

/// The app's one list of recent and saved servers, loaded at start.
pub struct ServerStore(pub Servers);

impl Global for ServerStore {}

/// Changes the server list, saves it and redraws every window (the sidebar shows saved servers).
pub fn update_servers(cx: &mut App, change: impl FnOnce(&mut Servers)) {
    let store = &mut cx.global_mut::<ServerStore>().0;
    change(store);
    store.save();
    cx.refresh_windows();
}

/// Notes a successful connect to `address`; one without a host (e.g. "smb://") is simply not kept.
pub fn record_connect(address: &str, cx: &mut App) {
    let store = &mut cx.global_mut::<ServerStore>().0;
    if store.record(address, now_secs()).is_ok() {
        store.save();
        cx.refresh_windows();
    }
}

pub struct ConnectView {
    workspace: WeakEntity<Workspace>,
    input: Entity<InputState>,
    /// The SFTP server's own name (T-389), kept once it connects; empty keeps the one it has.
    name: Entity<InputState>,
    /// What the user typed; a row click fills the field without narrowing the list.
    filter: String,
    _subscription: Subscription,
}

impl ConnectView {
    pub fn new(workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(PLACEHOLDER).default_value("smb://"));
        let name = cx.new(|cx| InputState::new(window, cx).placeholder(NAME_PLACEHOLDER));
        // Return reaches `connect` through the dialog's `on_ok` (its Enter binding wins over the field).
        let subscription = cx.subscribe(&input, |this, input, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                this.filter = input.read(cx).value().trim().to_lowercase();
                cx.notify();
            }
        });
        Self { workspace, input, name, filter: String::new(), _subscription: subscription }
    }

    pub fn address_focus(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }

    /// Hands a valid address to the workspace and closes the dialog, so macOS's sign-in and volume
    /// picker are not hidden behind it; an `sftp://` address opens WayFold's own SFTP sheet instead.
    /// A bad address keeps the dialog open. A bare name that `~/.ssh/config` has a `Host` line for
    /// connects as `sftp://name`.
    pub fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let address = self.input.read(cx).value().to_string();
        let name = address.trim().to_owned();
        if !name.contains("://") && sftp::valid_host(&name) {
            return self.connect_alias(name, address, window, cx);
        }
        self.connect_checked(address, window, cx);
    }

    /// Reads the config on a worker; a name it does not have gets the usual address error. Nothing
    /// opens when the focus left the field Return came from meanwhile: Escape closed the dialog, or
    /// an earlier Return's sheet took over (a second Return starts no second sheet).
    fn connect_alias(&mut self, name: String, typed: String, window: &mut Window, cx: &mut Context<Self>) {
        let alias = name.clone();
        let lookup = pool::local().run(move || sshconfig::load_default().is_ok_and(|text| sshconfig::names_host(&alias, &text)));
        let asked_from = window.focused(cx);
        cx.spawn_in(window, async move |this, cx| {
            let address = if lookup.await == Some(true) { format!("sftp://{name}") } else { typed };
            let _ = this.update_in(cx, |v, window, cx| {
                if asked_from.is_some_and(|focus| focus.is_focused(window)) {
                    v.connect_checked(address, window, cx);
                }
            });
        })
        .detach();
    }

    fn connect_checked(&mut self, address: String, window: &mut Window, cx: &mut Context<Self>) {
        let checked = platform::check_server_address(&address)
            .and_then(|address| if sftp::is_sftp(address) { sftp::parse(address).map(drop) } else { Ok(()) });
        if let Err(e) = checked {
            window.push_notification(e, cx);
            return;
        }
        let name = self.name.read(cx).value().to_string();
        // Closed first: the SFTP sheet is a dialog of its own.
        window.close_dialog(cx);
        let _ = self.workspace.update(cx, |w, cx| w.connect_named(&address, name, window, cx));
    }

    #[cfg(test)]
    pub(crate) fn servers<'a>(&self, cx: &'a App) -> &'a Servers {
        &cx.global::<ServerStore>().0
    }

    #[cfg(test)]
    pub(crate) fn address(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    /// Entries whose name, own name or URL contains the typed text; a bare `scheme://` filters nothing.
    fn visible(&self, cx: &App) -> Vec<ServerEntry> {
        let filter = match self.filter.split_once("://") {
            Some((_, "")) => "",
            _ => self.filter.as_str(),
        };
        let hit = |e: &ServerEntry| [e.name.as_str(), e.label(), &e.url].iter().any(|text| text.to_lowercase().contains(filter));
        cx.global::<ServerStore>().0.entries().iter().filter(|e| hit(e)).cloned().collect()
    }

    fn fill(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        let url = url.to_string();
        self.input.update(cx, |s, cx| s.set_value(url, window, cx));
        cx.notify();
    }

    fn row(&self, e: ServerEntry, now: u64, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let when = last_used_text(e.last_used, now);
        let (fill_url, star_url, remove_url) = (e.url.clone(), e.url.clone(), e.url.clone());
        let tip = if e.saved { "Remove from the sidebar" } else { "Save to the sidebar" };
        // shortcut: rows are mouse targets only (star and x are Tab stops); add Up/Down list navigation with Return to fill.
        h_flex()
            .id(SharedString::from(format!("server-row-{}", e.url)))
            .role(Role::Button)
            .aria_label(SharedString::from(label_server_row(&e, &when)))
            .h(px(32.))
            .gap_2()
            .px_1()
            .rounded_md()
            .text_sm()
            .hover(|s| s.bg(p.hover))
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                this.fill(&fill_url, window, cx);
                if ev.click_count() == 2 {
                    this.connect(window, cx);
                }
            }))
            .child(
                icon_button(
                    format!("server-star-{}", e.url),
                    if e.saved { "star-fill" } else { "star" },
                    label_star(e.label(), e.saved),
                    tip,
                    cx,
                    move |_, _window, cx| update_servers(cx, |s| s.toggle_saved(&star_url, now_secs())),
                )
                .text_color(if e.saved { p.accent } else { p.muted }),
            )
            .child(div().w(px(130.)).truncate().text_color(p.text).child(e.label().to_owned()))
            .child(div().flex_1().min_w_0().truncate().text_color(p.muted).child(e.url.clone()))
            .child(div().text_color(p.muted).child(when))
            .child(
                icon_button(
                    format!("server-remove-{}", e.url),
                    "x",
                    label_remove_server(e.label()),
                    "Remove from this list",
                    cx,
                    move |this, window, cx| {
                        update_servers(cx, |s| s.remove(&remove_url));
                        // The pressed button is gone with its row; keep keyboard focus inside the dialog.
                        this.address_focus(cx).focus(window, cx);
                    },
                )
                .text_color(p.muted),
            )
            .test_support()
    }
}

impl Render for ConnectView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let typed = self.input.read(cx).value();
        let typed = typed.trim();
        let sftp_like = if typed.contains("://") { sftp::is_sftp(typed) } else { !typed.is_empty() };
        let note = if sftp_like { SFTP_NOTE } else { KEYCHAIN_NOTE };
        let now = now_secs();
        let rows: Vec<_> = self.visible(cx).into_iter().map(|e| self.row(e, now, &p, cx)).collect();
        v_flex()
            .gap_2()
            .child(field("Server address", Input::new(&self.input)))
            .when(sftp_like, |d| d.child(field("Name (optional)", Input::new(&self.name).aria_label("Server name"))))
            .when(cx.global::<ServerStore>().0.entries().is_empty(), |d| {
                d.child(div().id("server-hint").test_support().text_sm().text_color(p.muted).child(HINT_EMPTY))
            })
            .when(!rows.is_empty(), |d| {
                d.child(div().text_sm().mt_2().child("Recent and saved")).child(
                    v_flex()
                        .id("server-list")
                        .max_h(px(192.))
                        .overflow_y_scroll()
                        .p_1()
                        .border_1()
                        .border_color(p.line)
                        .rounded_md()
                        .children(rows)
                        .test_support(),
                )
            })
            .child(div().id("server-note").aria_label(note).mt_2().text_sm().text_color(p.muted).child(note).test_support())
    }
}

/// A focusable 32 x 32 icon button (house focus ring, Enter and Space press it) inside a list row.
fn icon_button(
    id: String,
    name: &str,
    label: String,
    tip: &'static str,
    cx: &mut Context<ConnectView>,
    press: impl Fn(&mut ConnectView, &mut Window, &mut Context<ConnectView>) + 'static,
) -> Button {
    let press = Rc::new(press);
    let on_return = press.clone();
    Button::new(SharedString::from(id))
        .ghost()
        .small()
        .icon(icon(name))
        .size(px(32.))
        .accessibility_label(label)
        .tooltip(tip)
        .on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            press(this, window, cx);
        }))
        // Return is the dialog's Confirm binding, which wins over the button's own key handling and would connect.
        .on_action(cx.listener(move |this, _: &Confirm, window, cx| on_return(this, window, cx)))
}

pub(crate) fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// "last used" text of a row, relative to `now` (Unix seconds).
// shortcut: rolling 24 h windows, not calendar days; switch to local dates if "today"/"yesterday" confuse.
pub(crate) fn last_used_text(last_used: u64, now: u64) -> String {
    const MIN: u64 = 60;
    const DAY: u64 = 86_400;
    match now.saturating_sub(last_used) {
        d if d < MIN => "just now".into(),
        d if d < 60 * MIN => format!("{} min ago", d / MIN),
        d if d < DAY => "today".into(),
        d if d < 2 * DAY => "yesterday".into(),
        d if d < 7 * DAY => format!("{} days ago", d / DAY),
        d if d < 14 * DAY => "last week".into(),
        _ => format_time(Some(UNIX_EPOCH + Duration::from_secs(last_used))).split(' ').next().unwrap_or_default().into(),
    }
}

pub(crate) fn label_server_row(e: &ServerEntry, when: &str) -> String {
    let name = e.label();
    if e.saved { format!("{name}, {}, saved", e.url) } else { format!("{name}, {}, not saved, last used {when}", e.url) }
}

pub(crate) fn label_star(name: &str, saved: bool) -> String {
    if saved { format!("Remove {name} from the sidebar") } else { format!("Save {name} to the sidebar") }
}

pub(crate) fn label_remove_server(name: &str) -> String {
    format!("Remove {name} from recent servers")
}

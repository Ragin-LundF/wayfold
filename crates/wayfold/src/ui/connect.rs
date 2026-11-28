//! Connect to Server dialog body (R01, spec 10 R24/R25/R27): the address field and the list of
//! recent and saved servers. A click fills the field, a double-click or Return connects through the
//! workspace (`Workspace::connect_server`); only a share that mounted is recorded in `servers.json`. The list is one app-wide [`ServerStore`],
//! shared with the sidebar, so two copies never overwrite each other's saves.

use crate::ui::browser::{format_time, icon};
use crate::ui::fileops::field;
use crate::ui::theme::{Palette, palette};
use crate::ui::workspace::Workspace;
use gpui_kit::base::actions::Confirm;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wayfold_core::platform;
use wayfold_core::servers::{ServerEntry, Servers};

const HINT_EMPTY: &str = "For example smb://nas.local or afp://server";
const KEYCHAIN_NOTE: &str = "Your password is never stored by WayFold. macOS asks for it and can keep it in your Keychain.";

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
    /// What the user typed; a row click fills the field without narrowing the list.
    filter: String,
    _subscription: Subscription,
}

impl ConnectView {
    pub fn new(workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).default_value("smb://"));
        // Return reaches `connect` through the dialog's `on_ok` (its Enter binding wins over the field).
        let subscription = cx.subscribe(&input, |this, input, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                this.filter = input.read(cx).value().trim().to_lowercase();
                cx.notify();
            }
        });
        Self { workspace, input, filter: String::new(), _subscription: subscription }
    }

    pub fn address_focus(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }

    /// Hands a valid address to the workspace, which mounts it, and closes the dialog so macOS's
    /// sign-in and volume picker are not hidden behind it. A bad address keeps the dialog open.
    pub fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let address = self.input.read(cx).value().to_string();
        if let Err(e) = platform::check_server_address(&address) {
            window.push_notification(e, cx);
            return;
        }
        let _ = self.workspace.update(cx, |w, cx| w.connect_server(&address, cx));
        window.close_dialog(cx);
    }

    #[cfg(test)]
    pub(crate) fn servers<'a>(&self, cx: &'a App) -> &'a Servers {
        &cx.global::<ServerStore>().0
    }

    #[cfg(test)]
    pub(crate) fn address(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    /// Entries whose name or URL contains the typed text; a bare `scheme://` filters nothing.
    fn visible(&self, cx: &App) -> Vec<ServerEntry> {
        let filter = match self.filter.split_once("://") {
            Some((_, "")) => "",
            _ => self.filter.as_str(),
        };
        let hit = |e: &ServerEntry| e.name.to_lowercase().contains(filter) || e.url.to_lowercase().contains(filter);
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
                    label_star(&e.name, e.saved),
                    tip,
                    cx,
                    move |_, _window, cx| update_servers(cx, |s| s.toggle_saved(&star_url, now_secs())),
                )
                .text_color(if e.saved { p.accent } else { p.muted }),
            )
            .child(div().w(px(130.)).truncate().text_color(p.text).child(e.name.clone()))
            .child(div().flex_1().min_w_0().truncate().text_color(p.muted).child(e.url.clone()))
            .child(div().text_color(p.muted).child(when))
            .child(
                icon_button(
                    format!("server-remove-{}", e.url),
                    "x",
                    label_remove_server(&e.name),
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
        let now = now_secs();
        let rows: Vec<_> = self.visible(cx).into_iter().map(|e| self.row(e, now, &p, cx)).collect();
        v_flex()
            .gap_2()
            .child(field("Server address", Input::new(&self.input)))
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
            .child(div().mt_2().text_sm().text_color(p.muted).child(KEYCHAIN_NOTE))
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
    if e.saved { format!("{}, {}, saved", e.name, e.url) } else { format!("{}, {}, not saved, last used {when}", e.name, e.url) }
}

pub(crate) fn label_star(name: &str, saved: bool) -> String {
    if saved { format!("Remove {name} from the sidebar") } else { format!("Save {name} to the sidebar") }
}

pub(crate) fn label_remove_server(name: &str) -> String {
    format!("Remove {name} from recent servers")
}

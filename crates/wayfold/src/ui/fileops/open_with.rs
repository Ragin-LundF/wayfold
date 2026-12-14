//! Open With…: a palette of the apps that open the focused file, the default first and the others
//! A–Z, filtered by the typed letters. "Choose another app…" is always the last row.

use crate::ui::settings::tabs::prompt_for_app;
use crate::ui::shell::dialog_chrome;
use crate::ui::shell::theme::{Palette, ROW_H, palette};
use crate::ui::shell::workspace::Workspace;
use gpui_kit::component::command::{Command, CommandGroup, CommandItem, CommandState};
use gpui_kit::component::{Disableable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use wayfold_core::fs::kind_for_extension;
use wayfold_core::pool;
use wayfold_core::store::frecency::fuzzy_positions;

/// One app in the list: its bundle, the name shown, the byte offsets of the typed letters in that
/// name, and its folder when another listed app has the same name.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AppRow {
    pub path: PathBuf,
    pub name: String,
    pub matched: Vec<usize>,
    pub folder: Option<String>,
}

/// The apps matching the query: the default (first registered) app, then the others A–Z.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct AppRows {
    pub default: Option<AppRow>,
    pub others: Vec<AppRow>,
}

/// What a palette row does when confirmed.
#[derive(Clone)]
enum Choice {
    App(PathBuf),
    Other,
    /// The empty-state text: a disabled row, never confirmed.
    Notice,
}

/// The rows for `apps` (default first, as `platform::list_open_with` returns them) and `query`.
pub(crate) fn app_rows(apps: &[PathBuf], query: &str) -> AppRows {
    let names: Vec<String> = apps.iter().map(|p| app_name(p)).collect();
    let mut rows = AppRows::default();
    for (ix, (path, name)) in apps.iter().zip(&names).enumerate() {
        let Some(matched) = fuzzy_positions(query, name) else { continue };
        let twins = names.iter().filter(|n| *n == name).count() > 1;
        let folder = twins.then(|| path.parent().map(crate::demo::shown_path).unwrap_or_default());
        let row = AppRow { path: path.clone(), name: name.clone(), matched, folder };
        if ix == 0 {
            rows.default = Some(row);
        } else {
            rows.others.push(row);
        }
    }
    rows.others.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.path.cmp(&b.path)));
    rows
}

/// The header line under the title: the file's kind and, once known, its default app.
pub(crate) fn kind_line(file: &Path, default_app: Option<&str>) -> String {
    let ext = file.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
    let kind = kind_for_extension(&ext.to_lowercase());
    let kind = if kind == "Document" && !ext.is_empty() { format!("{} file", ext.to_uppercase()) } else { kind.to_owned() };
    match default_app {
        Some(app) => format!("{kind} · Default: {app}"),
        None => kind,
    }
}

fn app_name(app: &Path) -> String {
    app.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

impl Workspace {
    /// Opens the palette for the focused file at once; the app list loads on a worker meanwhile.
    pub(crate) fn open_with_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.focused_entry().filter(crate::ui::browser::entry_menu::opens_with) else {
            self.notify_status("Select a file to open", cx);
            return;
        };
        let file = entry.path;
        let apps: Rc<RefCell<Option<Vec<PathBuf>>>> = Rc::default();
        let state = cx.new(|cx| CommandState::new(window, cx));
        state.update(cx, |state, cx| state.set_loading(true, window, cx));
        load_apps(&file, apps.clone(), state.clone(), window, cx);

        let focus = self.pane_focus[self.active_pane].clone();
        let first = Cell::new(true);
        dialog_chrome::open(window, cx, move |dialog, window, cx| {
            if first.replace(false) {
                state.focus_handle(cx).focus(window, cx);
            }
            let (state, apps, file, focus) = (state.clone(), apps.clone(), file.clone(), focus.clone());
            dialog
                .close_button(false)
                .p_0()
                .w(px(480.))
                .content(move |content, _, cx| content.child(open_with_palette(&state, apps.borrow().as_deref(), &file, &focus, cx)))
        });
    }
}

fn load_apps(
    file: &Path,
    apps: Rc<RefCell<Option<Vec<PathBuf>>>>,
    state: Entity<CommandState>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let file = file.to_path_buf();
    let listed = pool::local().run(move || registered_apps(&file));
    cx.spawn_in(window, async move |_, cx| {
        let listed = listed.await.unwrap_or_default();
        let _ = cx.update(|window, cx| {
            *apps.borrow_mut() = Some(listed);
            state.update(cx, |state, cx| state.set_loading(false, window, cx));
            window.refresh();
        });
    })
    .detach();
}

/// The palette for one render. `apps` is `None` while the list loads.
fn open_with_palette(
    state: &Entity<CommandState>,
    apps: Option<&[PathBuf]>,
    file: &Path,
    focus: &FocusHandle,
    cx: &App,
) -> impl IntoElement {
    let query = state.read(cx).query(cx).to_string();
    let rows = apps.map(|apps| app_rows(apps, &query));
    let default_name = apps.and_then(|apps| apps.first()).map(|app| app_name(app));
    let title = format!("Open “{}” with", file.file_name().map(|n| n.to_string_lossy()).unwrap_or_default());
    let kind = kind_line(file, default_name.as_deref());
    let badge = file.extension().map(|e| e.to_string_lossy().to_uppercase().chars().take(4).collect::<String>()).unwrap_or_default();

    let mut command = Command::new(state)
        .bordered(false)
        .filterable(false)
        .placeholder("Filter apps…")
        .header(move |_, _, cx| file_header(&badge, &title, &kind, palette(cx)));
    let mut sections: Vec<Vec<Choice>> = Vec::new();
    match (apps, rows) {
        (Some(apps), Some(rows)) => {
            if let Some(row) = rows.default.clone() {
                command = command.group(CommandGroup::new().label("Default").item(app_item(row.clone(), true)));
                sections.push(vec![Choice::App(row.path)]);
            }
            if !rows.others.is_empty() {
                let heading = if query.trim().is_empty() { "Other apps" } else { "Matches" };
                command =
                    command.group(CommandGroup::new().label(heading).items(rows.others.iter().cloned().map(|row| app_item(row, false))));
                sections.push(rows.others.iter().map(|row| Choice::App(row.path.clone())).collect());
            }
            let mut last = CommandGroup::new();
            let mut choices = Vec::new();
            if let Some((title, hint)) = empty_notice(apps.is_empty(), &rows, &query) {
                last = last.item(notice_item(title, hint));
                choices.push(Choice::Notice);
            }
            command = command.group(last.item(other_app_item()));
            choices.push(Choice::Other);
            sections.push(choices);
        }
        _ => command = command.empty(|_, _, cx| loading_notice(palette(cx))),
    }

    let sections = Rc::new(sections);
    let footer_sections = sections.clone();
    let (file, focus) = (file.to_path_buf(), focus.clone());
    command
        .footer(move |state, _, cx| {
            let choice = state.selected_index().and_then(|ix| footer_sections.get(ix.section)?.get(ix.row).cloned());
            footer(choice, palette(cx))
        })
        .on_confirm(move |ix, window, cx| {
            let Some(choice) = sections.get(ix.section).and_then(|s| s.get(ix.row)).cloned() else { return };
            window.close_dialog(cx);
            window.focus(&focus, cx);
            match choice {
                Choice::App(app) => open_file_with(&file, &app, window, cx),
                Choice::Other => {
                    let file = file.clone();
                    prompt_for_app("Open", window, cx, move |app, window, cx| open_file_with(&file, &app, window, cx));
                }
                Choice::Notice => {}
            }
        })
}

/// The empty-state title and hint, when no app is listed at all or none matches the query.
fn empty_notice(none_registered: bool, rows: &AppRows, query: &str) -> Option<(String, &'static str)> {
    if none_registered {
        return Some(("No app on this Mac opens this kind of file".to_owned(), "Choose an app yourself to try it."));
    }
    (rows.default.is_none() && rows.others.is_empty())
        .then(|| (format!("No app matches “{}”", query.trim()), "Check the spelling, or choose an app yourself."))
}

fn open_file_with(file: &Path, app: &Path, window: &mut Window, cx: &mut App) {
    if let Err(e) = launch(file, app) {
        window.push_notification(format!("Could not open: {e}"), cx);
    }
}

fn file_header(badge: &str, title: &str, kind: &str, p: Palette) -> Div {
    h_flex()
        .gap(px(10.))
        .px(px(14.))
        .pt(px(14.))
        .pb(px(10.))
        .child(
            div()
                .flex_none()
                .w(px(28.))
                .h(px(34.))
                .rounded(px(4.))
                .border_1()
                .border_color(p.line)
                .bg(p.panel)
                .flex()
                .items_end()
                .justify_center()
                .pb(px(4.))
                .text_size(px(8.))
                .font_weight(FontWeight::BOLD)
                .text_color(p.muted)
                .child(badge.to_owned()),
        )
        .child(
            v_flex()
                .min_w_0()
                .child(div().font_weight(FontWeight::SEMIBOLD).truncate().child(title.to_owned()))
                .child(div().text_xs().text_color(p.muted).truncate().child(kind.to_owned())),
        )
}

fn app_item(row: AppRow, is_default: bool) -> CommandItem {
    CommandItem::new().label(row.name.clone()).child(move |_, cx| {
        let p = palette(cx);
        let accent = HighlightStyle { color: Some(p.accent), font_weight: Some(FontWeight::SEMIBOLD), ..Default::default() };
        let highlights = row.matched.iter().filter_map(|&at| {
            let len = row.name[at..].chars().next()?.len_utf8();
            Some((at..at + len, accent))
        });
        row_frame(letter_tile(&row.name))
            .child(div().flex_1().min_w_0().truncate().child(StyledText::new(row.name.clone()).with_highlights(highlights)))
            .when_some(row.folder.clone(), |d, folder| {
                d.child(div().max_w(relative(0.45)).truncate().text_xs().text_color(p.muted).child(folder))
            })
            .when(is_default, |d| {
                d.child(div().text_xs().text_color(p.muted).border_1().border_color(p.line).rounded(px(4.)).px(px(5.)).child("default"))
            })
    })
}

fn other_app_item() -> CommandItem {
    CommandItem::new().label("Choose another app…").child(|_, cx| {
        let p = palette(cx);
        let tile = div().border_1().border_dashed().border_color(p.line).bg(p.panel).text_color(p.muted).child("…");
        row_frame(tile_frame(tile)).child(div().flex_1().child("Choose another app…"))
    })
}

fn notice_item(title: String, hint: &'static str) -> CommandItem {
    CommandItem::new().label(title.clone()).disabled(true).child(move |_, cx| {
        let p = palette(cx);
        v_flex()
            .w_full()
            .items_center()
            .py(px(20.))
            .text_color(p.muted)
            .child(div().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(title.clone()))
            .child(hint)
    })
}

fn loading_notice(p: Palette) -> impl IntoElement {
    div().px(px(8.)).py(px(10.)).text_xs().font_weight(FontWeight::SEMIBOLD).text_color(p.muted).child("Looking for apps…")
}

fn row_frame(tile: impl IntoElement) -> Div {
    h_flex().w_full().h(px(ROW_H)).gap(px(10.)).items_center().child(tile)
}

/// A colored square with the app's first letter; the hue follows the name, so it stays the same.
fn letter_tile(name: &str) -> Div {
    const HUES: [f32; 8] = [212., 4., 145., 280., 30., 190., 330., 95.];
    let sum: usize = name.chars().map(|c| c as usize).sum();
    let letter = name.chars().next().map(String::from).unwrap_or_default();
    tile_frame(div().bg(hsla(HUES[sum % HUES.len()] / 360., 0.55, 0.48, 1.)).text_color(white()).child(letter))
}

fn tile_frame(tile: Div) -> Div {
    tile.flex_none().size(px(20.)).rounded(px(5.)).flex().items_center().justify_center().text_size(px(10.)).font_weight(FontWeight::BOLD)
}

fn footer(choice: Option<Choice>, p: Palette) -> impl IntoElement {
    let (lead, app) = match choice {
        Some(Choice::App(app)) => ("Open in", app_name(&app)),
        Some(Choice::Other) => ("Pick any app from Applications", String::new()),
        _ => ("", String::new()),
    };
    let line = format!("{lead} {app}").trim().to_owned();
    h_flex()
        .gap_2()
        .px(px(14.))
        .py(px(8.))
        .border_t_1()
        .border_color(p.line)
        .bg(p.panel)
        .text_xs()
        .text_color(p.muted)
        .child(
            h_flex()
                .id("open-with-confirm")
                .aria_label(line)
                .test_support()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(lead)
                .child(div().truncate().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(app)),
        )
        .child("↑↓  ↩ open  ·  esc")
}

#[cfg(not(test))]
fn registered_apps(file: &Path) -> Vec<PathBuf> {
    wayfold_core::platform::list_open_with(file)
}

#[cfg(not(test))]
fn launch(file: &Path, app: &Path) -> std::io::Result<()> {
    wayfold_core::platform::open_with(file, app)
}

#[cfg(test)]
use test_apps::{launch, registered_apps};

/// Test seam: tests script the registered apps and read what was opened instead of launching apps.
#[cfg(test)]
pub(crate) mod test_apps {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    static APPS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    static OPENED: Mutex<Vec<(PathBuf, PathBuf)>> = Mutex::new(Vec::new());

    /// The apps the next dialog lists (UI tests run one at a time under the Env lock).
    pub fn script(apps: &[&str]) {
        *APPS.lock().unwrap() = apps.iter().map(PathBuf::from).collect();
        OPENED.lock().unwrap().clear();
    }

    /// (file, app) pairs opened since `script`.
    pub fn opened() -> Vec<(PathBuf, PathBuf)> {
        OPENED.lock().unwrap().clone()
    }

    pub(super) fn registered_apps(_: &Path) -> Vec<PathBuf> {
        APPS.lock().unwrap().clone()
    }

    pub(super) fn launch(file: &Path, app: &Path) -> std::io::Result<()> {
        OPENED.lock().unwrap().push((file.to_path_buf(), app.to_path_buf()));
        Ok(())
    }
}

//! Settings > Appearance > Background image (T-538): the user's own window background instead of the theme's artwork.

use super::SettingsView;
use crate::app::settings_model::{BackgroundVeil, Settings};
use crate::ui::fileops::{Segment, segmented};
use crate::ui::settings::tabs::{group, hint, section};
use crate::ui::shell::chrome::background_image;
use crate::ui::shell::theme;
use crate::ui::shell::theme::palette;
use gpui_kit::component::button::Button;
use gpui_kit::component::{Disableable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use wayfold_core::store::background::{ImportedBackground, SHARP_SIZE, import_background, remove_backgrounds};
use wayfold_core::{pool, store::storage};

pub(crate) const REQUIREMENTS: &str = "JPEG, PNG or HEIC. At least 2400 × 1500 px (16:10) for sharp results on Retina; up to 20 MB. \
     Larger images are scaled down; other shapes are cropped to fill.";
const FOLDER: &str = "backgrounds";
pub(crate) const LABEL_VEIL: &str = "Theme color over the image";
const VEILS: [Segment<BackgroundVeil>; 3] = [
    ("settings-background-veil-60", "60 %", BackgroundVeil::Light),
    ("settings-background-veil-80", "80 %", BackgroundVeil::Standard),
    ("settings-background-veil-90", "90 %", BackgroundVeil::Strong),
];

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum BackgroundNote {
    Preparing,
    Warning(String),
    Error(String),
}

/// The newest pick's or removal's ticket. Picks run detached (Settings may close meanwhile), so a slow, older import
/// can finish after a newer one or after Remove: only the latest ticket's result is applied.
static LATEST_TICKET: AtomicU64 = AtomicU64::new(0);

/// A ticket above every earlier one, in this run and in saved file names from earlier runs (it starts at the clock).
pub(crate) fn next_ticket() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
    let previous = LATEST_TICKET.try_update(Ordering::SeqCst, Ordering::SeqCst, |latest| Some(now.max(latest + 1))).unwrap_or_default();
    now.max(previous + 1)
}

fn is_latest(ticket: u64) -> bool {
    LATEST_TICKET.load(Ordering::SeqCst) == ticket
}

/// Deletes the saved copies older than `ticket`, off the UI thread; the folder is resolved here, on the caller.
fn delete_older_copies(ticket: u64) {
    let dir = storage::data_dir().join(FOLDER);
    pool::local().execute(move || remove_backgrounds(&dir, ticket));
}

/// Remove and Reset appearance: back to the theme's artwork; a pick still running is dropped when it finishes.
pub(crate) fn remove_custom_background(cx: &mut App) {
    let old = cx.global::<Settings>().custom_background.clone();
    Settings::update(cx, |s| s.custom_background = None);
    // Sidebar text is fitted to the veil only while an image is shown (TH-17 N14).
    theme::apply(cx);
    delete_older_copies(next_ticket());
    forget_image(old, cx);
}

/// Applies the import of pick `ticket` unless a newer pick or removal came since; a stale copy is deleted, nothing else.
/// The note to show, if any.
pub(crate) fn apply_import(ticket: u64, result: Result<ImportedBackground, String>, cx: &mut App) -> Option<BackgroundNote> {
    let latest = is_latest(ticket);
    let imported = match result {
        Ok(imported) => imported,
        Err(error) => return latest.then_some(BackgroundNote::Error(error)),
    };
    if !latest {
        pool::local().execute(move || {
            let _ = std::fs::remove_file(imported.path);
        });
        return None;
    }
    let old = cx.global::<Settings>().custom_background.clone();
    Settings::update(cx, |s| s.custom_background = Some(imported.path.clone()));
    theme::apply(cx);
    delete_older_copies(ticket);
    forget_image(old, cx);
    imported.is_small().then(|| {
        let (w, h) = SHARP_SIZE;
        BackgroundNote::Warning(format!(
            "This image is {} × {} px and may look soft; {w} × {h} px or larger looks sharp.",
            imported.width, imported.height
        ))
    })
}

/// Frees a replaced image's decoded copy and texture, which `img(path)` keeps for good. Deferred: inside a window's
/// update `drop_image` cannot reach that window's atlas.
fn forget_image(old: Option<PathBuf>, cx: &mut App) {
    let Some(old) = old else { return };
    cx.defer(move |cx| {
        let source = ImageSource::from(old);
        if let ImageSource::Resource(resource) = &source
            && let Some(Ok(image)) = cx.fetch_asset::<ImgResourceLoader>(resource)
        {
            cx.drop_image(image, None);
        }
        source.remove_asset(cx);
    });
}

#[cfg(not(test))]
fn pick_image() -> async_channel::Receiver<Option<PathBuf>> {
    let pictures = std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), |home| PathBuf::from(home).join("Pictures"));
    wayfold_core::platform::open_panel::choose_file(&pictures, "Choose", &wayfold_core::store::background::EXTENSIONS)
}

#[cfg(test)]
thread_local! {
    static TEST_PICK: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// Tests: the file the next "Choose Image…" picks (`None` = Cancel).
#[cfg(test)]
pub(crate) fn use_test_pick(path: Option<PathBuf>) {
    TEST_PICK.with(|p| *p.borrow_mut() = path);
}

#[cfg(test)]
fn pick_image() -> async_channel::Receiver<Option<PathBuf>> {
    let (answer, picked) = async_channel::bounded(1);
    let _ = answer.try_send(TEST_PICK.with(|p| p.borrow().clone()));
    picked
}

impl SettingsView {
    pub(super) fn render_background(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let settings = cx.global::<Settings>();
        let custom = settings.custom_background.is_some();
        let busy = self.background_busy;
        let note = self.background_note.as_ref().map(|note| match note {
            BackgroundNote::Preparing => div().text_sm().text_color(p.muted).child("Preparing the image…"),
            BackgroundNote::Warning(text) => div().text_sm().text_color(p.warning).child(format!("⚠ {text}")),
            BackgroundNote::Error(text) => div().text_sm().text_color(p.danger).child(format!("⚠ {text}")),
        });
        section("Background image", "image", cx)
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(
                        div()
                            .id("settings-background-preview")
                            .debug_selector(|| "settings-background-preview".into())
                            .w(px(96.))
                            .h(px(60.))
                            .flex_none()
                            .rounded(px(6.))
                            .overflow_hidden()
                            .border_1()
                            .border_color(p.line)
                            .child(background_image(settings).size_full()),
                    )
                    .child(
                        v_flex()
                            .gap_2()
                            .child(div().text_sm().child(if custom { "Your image, over every theme" } else { "The theme's artwork" }))
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        Button::new("settings-background-choose")
                                            .label("Choose Image…")
                                            .disabled(busy)
                                            .on_click(cx.listener(|v, _, _, cx| v.choose_background(cx))),
                                    )
                                    .when(custom, |d| {
                                        d.child(Button::new("settings-background-remove").label("Remove").disabled(busy).on_click(
                                            cx.listener(|v, _, _, cx| {
                                                v.background_note = None;
                                                remove_custom_background(cx);
                                            }),
                                        ))
                                    }),
                            ),
                    ),
            )
            .when(custom, |d| {
                let veil = segmented(
                    "settings-background-veil",
                    &VEILS,
                    settings.background_veil,
                    |_| false,
                    |v, _, cx| {
                        Settings::update(cx, |s| s.background_veil = *v);
                        theme::apply(cx);
                    },
                );
                d.child(div().text_sm().child(LABEL_VEIL))
                    .child(group(LABEL_VEIL, veil))
                    .child(hint("Less shows more of your picture. Text stays readable: some themes keep a little more.", cx))
            })
            .children(note)
            .child(hint(REQUIREMENTS, cx))
    }

    /// Runs detached, so closing Settings meanwhile still applies the image. Choose, Remove and Reset appearance wait
    /// while the panel is open or the image is prepared.
    fn choose_background(&mut self, cx: &mut Context<Self>) {
        self.background_note = None;
        self.background_busy = true;
        cx.notify();
        let ticket = next_ticket();
        let picked = pick_image();
        let dir = storage::data_dir().join(FOLDER);
        cx.spawn(async move |this, cx| {
            let mut note = None;
            if let Ok(Some(source)) = picked.recv().await {
                let _ = this.update(cx, |v, cx| {
                    v.background_note = Some(BackgroundNote::Preparing);
                    cx.notify();
                });
                if let Some(result) = pool::local().run(move || import_background(&source, &dir, ticket)).await {
                    note = cx.update(|cx| apply_import(ticket, result, cx));
                }
            }
            let _ = this.update(cx, |v, cx| {
                v.background_note = note;
                v.background_busy = false;
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
impl SettingsView {
    pub(crate) fn background_note(&self) -> Option<BackgroundNote> {
        self.background_note.clone()
    }
}

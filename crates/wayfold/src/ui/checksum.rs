//! Checksum dialog (T-367, NW-50): MD5, SHA-1, SHA-256, BLAKE3 or all four of one selected file,
//! computed on a worker with progress and Cancel, copied as plain hex and checked against a pasted
//! hash. Closing the dialog drops the view and with it the job's cancel guard.

use crate::ui::browser::icon;
use crate::ui::fileops::{Segment, field, footer, segmented};
use crate::ui::theme::palette;
use crate::ui::workspace::{CancelGuard, Workspace};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::io;
use std::path::PathBuf;
use wayfold_core::checksum::{self, Algorithm};
use wayfold_core::fs::{Entry, Kind};
use wayfold_core::pool::{CancelToken, Pool};

/// `None` is "All": the four checksums from one read.
const PICKS: [Segment<Option<Algorithm>>; 5] = [
    ("checksum-md5", "MD5", Some(Algorithm::Md5)),
    ("checksum-sha1", "SHA-1", Some(Algorithm::Sha1)),
    ("checksum-sha256", "SHA-256", Some(Algorithm::Sha256)),
    ("checksum-blake3", "BLAKE3", Some(Algorithm::Blake3)),
    ("checksum-all", "All", None),
];

const WEAK_NOTE: &str = "not secure, for matching downloads only";

pub(crate) enum Run {
    Idle,
    /// Bytes read so far.
    Running(u64),
    Done(Vec<(Algorithm, String)>),
    Failed(String),
}

enum Event {
    Read(u64),
    Done(io::Result<Vec<String>>),
}

pub struct ChecksumView {
    path: PathBuf,
    size: Option<u64>,
    pool: &'static Pool,
    pick: Option<Algorithm>,
    pub(crate) expected: Entity<InputState>,
    pub(crate) run: Run,
    job: Option<(CancelGuard, Task<()>)>,
    _subscription: Subscription,
}

impl ChecksumView {
    fn new(entry: &Entry, pool: &'static Pool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let expected = cx.new(|cx| InputState::new(window, cx).placeholder("Paste the published checksum"));
        let subscription = cx.subscribe(&expected, |_, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        });
        Self {
            path: entry.path.clone(),
            size: entry.size,
            pool,
            pick: Some(Algorithm::Sha256),
            expected,
            run: Run::Idle,
            job: None,
            _subscription: subscription,
        }
    }

    fn running(&self) -> bool {
        matches!(self.run, Run::Running(_))
    }

    fn select(&mut self, pick: Option<Algorithm>, cx: &mut Context<Self>) {
        self.pick = pick;
        self.run = Run::Idle;
        cx.notify();
    }

    pub(crate) fn compute(&mut self, cx: &mut Context<Self>) {
        let algorithms = self.pick.map_or(Algorithm::ALL.to_vec(), |a| vec![a]);
        let cancel = CancelToken::new();
        let (tx, rx) = async_channel::unbounded();
        let (path, token, job_algorithms) = (self.path.clone(), cancel.clone(), algorithms.clone());
        self.pool.execute(move || {
            let sums = checksum::hash_file(&path, &job_algorithms, &token, |read| {
                let _ = tx.try_send(Event::Read(read));
            });
            let _ = tx.send_blocking(Event::Done(sums));
        });
        let task = cx.spawn(async move |this, cx| {
            while let Ok(mut event) = rx.recv().await {
                // Only the newest progress matters; `Done` is always the last event.
                while let Ok(next) = rx.try_recv() {
                    event = next;
                }
                let done = matches!(event, Event::Done(_));
                if this.update(cx, |v, cx| v.apply(event, &algorithms, cx)).is_err() || done {
                    return;
                }
            }
        });
        self.job = Some((CancelGuard(cancel), task));
        self.run = Run::Running(0);
        cx.notify();
    }

    fn apply(&mut self, event: Event, algorithms: &[Algorithm], cx: &mut Context<Self>) {
        self.run = match event {
            Event::Read(read) => Run::Running(read),
            Event::Done(Ok(sums)) => Run::Done(algorithms.iter().copied().zip(sums).collect()),
            Event::Done(Err(e)) => Run::Failed(format!("Could not read the file: {e}")),
        };
        cx.notify();
    }

    pub(crate) fn cancel(&mut self, cx: &mut Context<Self>) {
        self.job = None;
        self.run = Run::Idle;
        cx.notify();
    }

    /// Once there is a result and a pasted hash: `Some(algorithm)` the paste matches, or `None`.
    pub(crate) fn verdict(&self, cx: &App) -> Option<Option<Algorithm>> {
        let Run::Done(sums) = &self.run else { return None };
        let expected = self.expected.read(cx).value();
        if expected.trim().is_empty() {
            return None;
        }
        Some(sums.iter().find(|(_, hex)| checksum::matches_expected(&expected, hex)).map(|(a, _)| *a))
    }

    fn status(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette(cx);
        match &self.run {
            Run::Idle => div().into_any_element(),
            Run::Running(read) => {
                let percent = self.size.filter(|&s| s > 0).map_or(0., |s| (*read as f64 / s as f64 * 100.).min(100.) as f32);
                v_flex()
                    .gap_1()
                    .child(Progress::new("checksum-progress").value(percent).accessibility_label("Checksum progress"))
                    .child(div().text_xs().text_color(p.muted).child(format!("Reading… {percent:.0} %")))
                    .into_any_element()
            }
            Run::Done(sums) => {
                v_flex().gap_2().children(sums.iter().enumerate().map(|(i, (a, hex))| result_row(i, *a, hex, p.muted))).into_any_element()
            }
            Run::Failed(why) => div().id("checksum-error").text_sm().text_color(p.danger).child(why.clone()).into_any_element(),
        }
    }
}

/// One result: the algorithm (with the weak-hash note), the hex as selectable monospace text, Copy.
fn result_row(i: usize, algorithm: Algorithm, hex: &str, muted: Hsla) -> impl IntoElement + use<> {
    let label = if algorithm.is_weak() { format!("{} · {WEAK_NOTE}", algorithm.label()) } else { algorithm.label().to_string() };
    let copied = hex.to_string();
    v_flex().gap_1().child(div().text_xs().text_color(muted).child(label)).child(
        h_flex()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_family("Menlo")
                    .text_xs()
                    .child(TextView::markdown(("checksum-hex", i), hex.to_string()).selectable(true)),
            )
            .child(
                Button::new(("checksum-copy", i))
                    .small()
                    .icon(icon("copy"))
                    .label("Copy")
                    .accessibility_label(format!("Copy {}", algorithm.label()))
                    .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()))),
            ),
    )
}

impl Render for ChecksumView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let running = self.running();
        let name = self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let picker = segmented(
            "checksum-algorithm",
            &PICKS,
            self.pick,
            |_| running,
            cx.listener(|v, pick: &Option<Algorithm>, _, cx| v.select(*pick, cx)),
        );
        let verdict = self.verdict(cx);
        v_flex()
            .gap_3()
            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).truncate().child(name))
            .child(picker)
            .when(self.pick.is_some_and(Algorithm::is_weak), |d| {
                d.child(div().text_xs().text_color(p.warning).child(format!("{} is {WEAK_NOTE}.", self.pick.map_or("", Algorithm::label))))
            })
            .child(self.status(cx))
            .child(field("Compare with", Input::new(&self.expected)))
            .when_some(verdict, |d, matched| {
                let (text, color) = match matched {
                    Some(a) => (format!("Matches {}", a.label()), p.success),
                    None => ("Does not match".to_string(), p.danger),
                };
                d.child(div().id("checksum-verdict").text_sm().font_weight(FontWeight::SEMIBOLD).text_color(color).child(text))
            })
    }
}

/// The checksum is offered for one selected regular file only (T367-Q3): no folders, links or sets.
pub(crate) fn offers_checksum(w: &Workspace, e: &Entry) -> bool {
    w.tab().selection.len() == 1 && matches!(e.kind, Kind::File)
}

impl Workspace {
    pub(crate) fn checksum_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.focused_entry().filter(|e| offers_checksum(self, e)) else { return };
        let pool = self.pool_for(&entry.path);
        let view = cx.new(|cx| ChecksumView::new(&entry, pool, window, cx));
        #[cfg(test)]
        {
            self.dialog_view = Some(AnyView::from(view.clone()).downgrade());
        }
        window.open_dialog(cx, move |dialog, _, cx| {
            let running = view.read(cx).running();
            let (on_enter, action) = (view.clone(), view.clone());
            let action_button = if running {
                Button::new("checksum-cancel").label("Cancel").on_click(move |_, _, cx| action.update(cx, |v, cx| v.cancel(cx)))
            } else {
                Button::new("checksum-compute")
                    .primary()
                    .label("Compute")
                    .on_click(move |_, _, cx| action.update(cx, |v, cx| v.compute(cx)))
            };
            dialog
                .title("Checksum")
                .w(px(600.))
                .child(view.clone())
                // Return computes (unless a run is going) and never closes the dialog.
                .on_ok(move |_, _, cx| {
                    on_enter.update(cx, |v, cx| {
                        if !v.running() {
                            v.compute(cx);
                        }
                    });
                    false
                })
                .footer(
                    footer(cx)
                        .child(Button::new("checksum-close").label("Close").on_click(|_, window, cx| window.close_dialog(cx)))
                        .child(action_button),
                )
        });
    }
}

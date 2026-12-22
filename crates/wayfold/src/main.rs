//! Wayfold: macOS-first file manager built with GPUI and gpui-component (no WebView).

mod app;
mod assets;
mod demo;
mod terminal_view;
mod ui;
#[cfg(test)]
mod ui_tests;

use ui::shell::windows::{open_main_window, open_paths};
use ui::shell::workspace::Start;

fn main() {
    demo::init();
    let launched = std::time::Instant::now();
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_env("WAYFOLD_LOG").unwrap_or_else(|_| "warn".into()))
        .with_writer(std::io::stderr)
        .init();

    // Crash-safe journal: remove only temp files left by interrupted operations, and only when
    // no other instance runs. The lock must live until the process exits.
    let _journal_lock = wayfold_core::ops::journal::lock_and_recover();

    // Folders macOS asks us to open (spec 09). The callback has no app context, and on a cold
    // start it can fire before the window exists, so requests wait in a channel until then.
    let (open_tx, open_rx) = async_channel::unbounded::<Vec<String>>();
    let app = gpui_kit::application().with_assets(assets::Assets);
    app.on_open_urls(move |urls| {
        let _ = open_tx.send_blocking(urls);
    });
    // Opened on the next run-loop turn: the callback comes from AppKit while the app is borrowed.
    app.on_reopen(|cx| cx.spawn(async |cx| cx.update(ui::shell::windows::reopen)).detach());
    app.run(move |cx| {
        gpui_kit::init(cx);
        terminal_view::register_bundled_fonts(cx);
        wayfold_core::platform::app_icon::set_dock_icon_unless_bundled(include_bytes!("../assets/icon/AppIcon.icns"));
        let seed_saved = app::settings_model::init(cx);
        cx.set_global(ui::remote::connect::ServerStore(wayfold_core::remote::servers::Servers::load()));
        ui::browser::folder_history::init(cx);
        ui::stack::shelf::init(cx);
        app::actions::bind_keys(cx);
        app::actions::set_menus(cx);
        cx.on_action(|_: &app::actions::Quit, cx| cx.quit());
        ui::shell::windows::init(cx);
        ui::shell::theme::watch_system(wayfold_core::platform::MainThreadMarker::new().expect("app.run runs on the main thread"), cx);

        let opened = open_main_window(cx, Start::Restore);
        cx.spawn(async move |cx| {
            let (window, workspace) = opened.await.expect("open main window");
            cx.update(|cx| {
                // Startup benchmark (T-155): main() to the first drawn scene (about one vsync late; dyld time not counted).
                let _ = window.update(cx, |_, window, _| {
                    window.on_next_frame(move |_, _| tracing::info!(startup_ms = launched.elapsed().as_millis() as u64, "first frame"));
                });
                demo::run_startup_actions(window, cx);
                if !demo::is_active() {
                    let _ = window.update(cx, |_, window, cx| ui::shell::welcome::offer_welcome(&workspace, window, cx));
                }
                if seed_saved.is_err() {
                    app::settings_model::report_save_failure(cx);
                }
                cx.activate(true);
            });
            // Only now: a folder to open looks for the first window.
            while let Ok(urls) = open_rx.recv().await {
                let paths = app::open_urls::parse_open_urls(&urls);
                if paths.is_empty() {
                    continue;
                }
                let opened = cx.update(|cx| open_paths(paths, cx)).await;
                if let Err(e) = opened {
                    tracing::warn!("opening a window failed: {e}");
                }
                cx.update(|cx| cx.activate(true));
            }
        })
        .detach();
    });
}

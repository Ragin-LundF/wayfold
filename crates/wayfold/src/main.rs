//! Wayfold: macOS-first file manager built with GPUI and gpui-component (no WebView).

mod app;
mod terminal_view;
mod ui;
#[cfg(test)]
mod ui_tests;

use gpui_kit::*;

fn main() {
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
    let app = gpui_kit::application().with_assets(gpui_kit::assets::AllAssets);
    app.on_open_urls(move |urls| {
        let _ = open_tx.send_blocking(urls);
    });
    app.run(move |cx| {
        gpui_kit::init(cx);
        terminal_view::register_bundled_fonts(cx);
        let prefs: ui::workspace::Prefs = wayfold_core::storage::load("prefs");
        ui::theme::apply(!prefs.light_theme, cx);
        app::actions::bind_keys(cx);
        app::actions::set_menus(cx);
        cx.on_action(|_: &app::actions::Quit, cx| cx.quit());
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let bounds = Bounds::centered(None, size(px(1200.), px(800.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(760.), px(500.))),
            titlebar: Some(TitlebarOptions { title: Some("Wayfold".into()), ..Default::default() }),
            ..Default::default()
        };
        let (_, workspace) = gpui_kit::open_window(options, cx, |window, cx| {
            // Startup benchmark (T-155): main() to the first drawn scene (about one vsync late; dyld time not counted).
            window.on_next_frame(move |_, _| tracing::info!(startup_ms = launched.elapsed().as_millis() as u64, "first frame"));
            cx.new(|cx| ui::workspace::Workspace::new(window, cx))
        })
        .expect("open main window");
        cx.activate(true);
        // Weak: the sender lives in the platform callback forever, so this task never ends by itself
        // and must not keep the Workspace (and the preview panel tied to it) alive after its window closed.
        let workspace = workspace.downgrade();
        cx.spawn(async move |cx| {
            while let Ok(urls) = open_rx.recv().await {
                let paths = app::open_urls::parse_open_urls(&urls);
                if paths.is_empty() {
                    continue;
                }
                if workspace.update(cx, |w, cx| w.open_external(paths, cx)).is_err() {
                    break;
                }
                cx.update(|cx| cx.activate(true));
            }
        })
        .detach();
    });
}

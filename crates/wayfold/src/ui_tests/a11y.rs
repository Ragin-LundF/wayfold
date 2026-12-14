//! U17/U40: accessible names. The test window builds no AccessKit tree (see 06-resume.md, T7), so the
//! label strings are asserted through the helpers the views wire in.

use super::harness::{Env, open, settle};
use super::terminal::{close_terminal, open_terminal};
use crate::ui::browser::a11y_label;
use crate::ui::browser::clipboard::{ClipMode, FileClipboard};
use crate::ui::fileops::label_tag_chip;
use crate::ui::settings::{LABEL_COPY, label_help_toggle, label_make, label_restore};
use crate::ui::shell::chrome::{confirm_remove_favorite_title, label_remove_favorite};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{TestAppContext, px};
use wayfold_core::fs::tags::{self, Tag};

#[gpui_kit::test]
fn u40_icon_tile_label_reads_name_kind_size_tags_and_cut_state(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt", "notes.md"]);
    tags::write(&env.work().join("a.txt"), &[Tag { name: "Rot".into(), color: 6 }]).unwrap();
    let (ws, cx) = open(cx, &env);
    let cut = env.work().join("a.txt");
    ws.update(cx, |w, _| {
        w.clipboard = Some(FileClipboard { mode: ClipMode::Cut, sources: [cut].into(), revision: 1, pasteboard_change: None })
    });

    let labels: Vec<String> =
        ws.read_with(cx, |w, _| w.rows().iter().map(|e| a11y_label(w, e, w.git_status.badge(&e.path), false, false).to_string()).collect());

    assert_eq!(labels, ["a.txt, Text, 1 B, tags Rot, cut", "notes.md, Markdown, 1 B"]);
}

#[test]
fn u40_favorite_remove_label_names_the_favorite() {
    assert_eq!(label_remove_favorite("Projects"), "Remove Projects from Favorites");
}

#[test]
fn nw101_remove_favorite_alert_title_names_the_favorite() {
    assert_eq!(confirm_remove_favorite_title("Projects"), "Remove “Projects” from Favorites?");
}

#[test]
fn u40_tag_chip_label_says_what_a_click_does() {
    assert_eq!(label_tag_chip("Blau", false), "Add tag Blau");
    assert_eq!(label_tag_chip("Blau", true), "Remove tag Blau");
}

#[test]
fn t5_settings_labels_name_the_action_and_the_current_handler() {
    assert_eq!(label_make("Finder"), "Make WayFold the default file manager. \"Show in Finder\" currently opens Finder.");
    assert_eq!(
        label_restore("Path Finder"),
        "Restore Path Finder as the default file manager. \"Show in Finder\" currently opens WayFold."
    );
    assert_eq!(label_help_toggle(false), "About this setting, collapsed");
    assert_eq!(label_help_toggle(true), "About this setting, expanded");
    assert_eq!(LABEL_COPY, "Copy the Terminal command to go back to Finder");
}

/// T-250: pane title bar buttons are comfortable click targets (at least 24 pt each way).
#[gpui_kit::test]
fn t250_pane_header_buttons_have_a_24pt_hit_area(cx: &mut TestAppContext) {
    let env = Env::new(&["a.txt"]);
    let (ws, panel, cx) = open_terminal(cx, &env, "Independent");
    ws.update(cx, |w, cx| {
        w.set_preview_open(true, cx);
        w.queue_open = true;
    });
    settle(&ws, cx);

    for id in ["preview-mode", "preview-close", "terminal-new-session", "terminal-close", "queue-clear", "queue-close"] {
        let bounds = cx.update(|window, cx| {
            window.render_frame(cx);
            window.find(id).bounds()
        });
        assert!(bounds.size.width >= px(24.) && bounds.size.height >= px(24.), "{id} is only {:?}", bounds.size);
    }
    close_terminal(&panel, cx);
}

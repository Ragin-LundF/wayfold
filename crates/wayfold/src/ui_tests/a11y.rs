//! U17/U40: accessible names. The test window builds no AccessKit tree (see 06-resume.md, T7), so the
//! label strings are asserted through the helpers the views wire in.

use super::harness::{Env, open};
use crate::ui::browser::a11y_label;
use crate::ui::chrome::label_remove_favorite;
use crate::ui::clipboard::{ClipMode, FileClipboard};
use crate::ui::fileops::label_tag_chip;
use gpui_kit::TestAppContext;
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

    let labels: Vec<String> = ws.read_with(cx, |w, _| w.rows().iter().map(|e| a11y_label(w, e).to_string()).collect());

    assert_eq!(labels, ["a.txt, Text, 1 B, tags Rot, cut", "notes.md, Markdown, 1 B"]);
}

#[test]
fn u40_favorite_remove_label_names_the_favorite() {
    assert_eq!(label_remove_favorite("Projects"), "Remove Projects from Favorites");
}

#[test]
fn u40_tag_chip_label_says_what_a_click_does() {
    assert_eq!(label_tag_chip("Blau", false), "Add tag Blau");
    assert_eq!(label_tag_chip("Blau", true), "Remove tag Blau");
}

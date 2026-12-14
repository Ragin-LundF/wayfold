//! FW-04: after a reversible operation a toast says what happened and offers Undo (same path as Cmd+Z).

use crate::ui::shell::workspace::Workspace;
use gpui_kit::component::button::Button;
use gpui_kit::component::{WindowExt as _, notification::Notification};
use gpui_kit::*;
use wayfold_core::ops::UndoAction;

/// One toast at a time: a newer one replaces it, so its Undo always matches the top of the undo stack.
struct UndoToast;

/// "2 items moved to Trash", "1 item renamed", ...
pub(crate) fn toast_text(action: &UndoAction) -> String {
    let (n, verb) = match action {
        UndoAction::Trashed(items) => (items.len(), "moved to Trash"),
        UndoAction::Created(items) => (items.len(), "created"),
        UndoAction::Renamed(items) => {
            let moved = items.iter().any(|i| i.from.parent() != i.to.parent());
            (items.len(), if moved { "moved" } else { "renamed" })
        }
        UndoAction::Permissions(items) => (items.len(), "changed permissions"),
        UndoAction::Copied(items) => (items.len(), "copied"),
        UndoAction::MovedAcross(items) => (items.len(), "moved"),
    };
    format!("{n} {} {verb}", if n == 1 { "item" } else { "items" })
}

/// Accessible name of the toast's Undo button; carries the toast text so it is read with context.
pub(crate) fn label_undo(text: &str) -> String {
    format!("Undo: {text}")
}

impl Workspace {
    /// Pushes `action` on the undo stack and shows the undo toast.
    pub fn record_undo(&mut self, action: UndoAction, cx: &mut Context<Self>) {
        let text = toast_text(&action);
        self.undo_stack.push(action);
        let this = cx.weak_entity();
        // Deferred: callers run inside entity updates, where the window may be leased.
        self.with_main_window(cx, move |window, cx| {
            let label = label_undo(&text);
            let note = Notification::new()
                .message(text)
                .id::<UndoToast>()
                .action(move |_, _, cx| {
                    let this = this.clone();
                    Button::new("undo-toast").label("Undo ⌘Z").accessibility_label(label.clone()).on_click(cx.listener(
                        move |note, _, window, cx| {
                            this.update(cx, |w, cx| w.undo(window, cx)).ok();
                            note.dismiss(window, cx);
                        },
                    ))
                })
                // `action` turns autohide off; the toast still fades after the standard timeout.
                .autohide(true);
            window.push_notification(note, cx);
        });
    }

    /// Hides the undo toast once its action was undone another way (Cmd+Z).
    pub fn hide_undo_toast(&self, cx: &mut Context<Self>) {
        self.with_main_window(cx, |window, cx| window.remove_notification::<UndoToast>(cx));
    }

    pub(crate) fn with_main_window(&self, cx: &mut Context<Self>, f: impl FnOnce(&mut Window, &mut App) + 'static) {
        let handle = self.main_window;
        cx.defer(move |cx| {
            handle.update(cx, |_, window, cx| f(window, cx)).ok();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::toast_text;
    use std::path::PathBuf;
    use wayfold_core::ops::{CopiedItem, FileIdentity, RenamedItem, UndoAction};

    fn renamed(from: &str, to: &str) -> RenamedItem {
        RenamedItem { from: PathBuf::from(from), to: PathBuf::from(to), identity: FileIdentity { dev: 0, ino: 0 } }
    }

    #[test]
    fn renames_in_place_say_renamed_and_moves_say_moved() {
        assert_eq!(toast_text(&UndoAction::Renamed(vec![renamed("/d/a", "/d/b")])), "1 item renamed");
        let moved = UndoAction::Renamed(vec![renamed("/d/a", "/d/b"), renamed("/d/c", "/e/c")]);
        assert_eq!(toast_text(&moved), "2 items moved");
    }

    #[test]
    fn copies_say_copied() {
        let copied =
            |path: &str| CopiedItem { path: PathBuf::from(path), identity: FileIdentity { dev: 0, ino: 0 }, stamp: Default::default() };
        assert_eq!(toast_text(&UndoAction::Copied(vec![copied("/d/a")])), "1 item copied");
        assert_eq!(toast_text(&UndoAction::Copied(vec![copied("/d/a"), copied("/d/b")])), "2 items copied");
    }
}

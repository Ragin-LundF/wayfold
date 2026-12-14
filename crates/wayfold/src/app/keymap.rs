//! FW-25: user shortcuts from `keymap.json` in the data folder, a list of `{key, action, context?}`
//! applied over the default bindings. A bad entry is skipped and reported, never fatal.
//!
//! An entry without a context means the whole window: it is scoped to `Workspace`, like the window-wide
//! defaults, so deeper contexts (text inputs, dialogs, the terminal's `NoAction` guards) still outrank it.
//! It replaces every default of its keys except the `NoAction` guards; an entry with a context replaces
//! only the default with that same context. Trade-off: a context-less user binding does not fire while
//! no window is open (gpui would rank a truly context-less binding above every scoped one).

use crate::app::actions::WORKSPACE;
use gpui_kit::{App, Global, KeyBinding, KeyBindingContextPredicate, is_no_action};
use serde::Deserialize;
use serde_json::Value;
use std::io::ErrorKind;
use std::rc::Rc;
use wayfold_core::store::storage;

const FILE: &str = "keymap";

/// What `keymap.json` held that could not be applied; Settings lists it.
#[derive(Default)]
pub struct KeymapProblems(pub Vec<String>);

impl Global for KeymapProblems {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    key: String,
    action: String,
    context: Option<String>,
}

/// A binding from `keymap.json`; `everywhere` when its entry named no context.
pub struct UserBinding {
    pub binding: KeyBinding,
    pub everywhere: bool,
}

/// The user's bindings and the problems found. A file that does not parse is kept as
/// `keymap.broken.json` (by `storage::load`) and gives no bindings.
pub fn load(cx: &App) -> (Vec<UserBinding>, Vec<String>) {
    let path = storage::data_dir().join(format!("{FILE}.json"));
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => return (Vec::new(), Vec::new()),
        Err(e) => return (Vec::new(), vec![format!("{FILE}.json could not be read ({e}); the default shortcuts apply.")]),
    };
    match serde_json::from_slice::<Vec<Value>>(&bytes) {
        Ok(entries) => parse(&entries, cx),
        Err(e) => {
            // storage::load moves the file aside (only while it is unchanged).
            let _: Vec<Value> = storage::load(FILE);
            let kept = if path.exists() { String::new() } else { format!(" and was kept as {FILE}.broken.json") };
            (Vec::new(), vec![format!("{FILE}.json could not be read ({e}){kept}; the default shortcuts apply.")])
        }
    }
}

/// One binding per valid entry; each bad entry gives a message naming its 1-based position instead.
pub fn parse(entries: &[Value], cx: &App) -> (Vec<UserBinding>, Vec<String>) {
    let mut bindings = Vec::new();
    let mut problems = Vec::new();
    for (ix, value) in entries.iter().enumerate() {
        match binding(value, cx) {
            Ok(binding) => bindings.push(binding),
            Err(e) => problems.push(format!("{FILE}.json entry {}: {e}", ix + 1)),
        }
    }
    (bindings, problems)
}

fn binding(value: &Value, cx: &App) -> Result<UserBinding, String> {
    let entry = Entry::deserialize(value).map_err(|e| e.to_string())?;
    if entry.key.trim().is_empty() {
        return Err("the key is empty".into());
    }
    let name = action_name(&entry.action);
    let action = cx.build_action(&name, None).map_err(|_| {
        if cx.all_action_names().contains(&name.as_str()) {
            format!("action \"{}\" needs parameters, which {FILE}.json does not support", entry.action)
        } else {
            format!("unknown action \"{}\"", entry.action)
        }
    })?;
    let context = entry.context.as_deref().unwrap_or(WORKSPACE);
    let predicate = KeyBindingContextPredicate::parse(context).map_err(|e| format!("invalid context \"{context}\": {e}"))?;
    let binding = KeyBinding::load(&entry.key, action, Some(Rc::new(predicate)), false, None, cx)
        .map_err(|_| format!("unknown key \"{}\"", entry.key))?;
    Ok(UserBinding { binding, everywhere: entry.context.is_none() })
}

/// The short form "NewFolder" means "wayfold::NewFolder"; "NoAction" is gpui's "zed::NoAction".
fn action_name(action: &str) -> String {
    match action {
        "NoAction" => "zed::NoAction".into(),
        _ if action.contains("::") => action.into(),
        _ => format!("wayfold::{action}"),
    }
}

/// The defaults without those the user rebinds, then the user's bindings. An `everywhere` binding drops
/// every default of its keys but the `NoAction` guards, a scoped one the default of its keys and context;
/// dropping a default, not just outranking it, keeps it from running when the user's action is not handled.
pub fn apply_over(defaults: Vec<KeyBinding>, user: Vec<UserBinding>) -> Vec<KeyBinding> {
    let replaced = |d: &KeyBinding| {
        user.iter().any(|u| {
            u.binding.keystrokes() == d.keystrokes()
                && if u.everywhere { !is_no_action(d.action()) } else { u.binding.predicate() == d.predicate() }
        })
    };
    let mut kept: Vec<KeyBinding> = defaults.into_iter().filter(|d| !replaced(d)).collect();
    kept.extend(user.into_iter().map(|u| u.binding));
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::actions::{DuplicateItems, NewFile, NewFolder};
    use gpui_kit::{Action as _, Keystroke, NoAction, TestAppContext};
    use serde_json::json;

    fn action_names(bindings: &[KeyBinding]) -> Vec<(Keystroke, &'static str)> {
        bindings.iter().map(|b| (b.keystrokes()[0].inner().clone(), b.action().name())).collect()
    }

    fn key(source: &'static str) -> Keystroke {
        Keystroke::parse(source).unwrap()
    }

    fn scope(bindings: &[KeyBinding]) -> Vec<Option<String>> {
        bindings.iter().map(|b| b.predicate().map(|p| p.to_string())).collect()
    }

    #[gpui_kit::test]
    fn a_sample_parses_and_each_bad_entry_is_skipped_with_a_message(cx: &mut TestAppContext) {
        let sample = json!([
            {"key": "cmd-d", "action": "wayfold::NewFolder", "context": "FileBrowser"},
            {"key": "f7", "action": "NewFile"},
            {"key": "f8", "action": "NoAction"},
            {"key": "cmd-g", "action": "NoSuchAction"},
            {"key": "cmd-nope-x", "action": "NewFolder"},
            {"key": "", "action": "NewFolder"},
            {"action": "NewFolder"},
            {"key": "cmd-j", "action": "NewFolder", "context": "FileBrowser &&"},
            "cmd-k",
            {"key": "cmd-y", "action": "ui::Confirm"},
            {"key": "cmd-u", "action": "NewFolder", "contxt": "FileBrowser"}
        ]);
        let (user, problems) = cx.update(|cx| parse(sample.as_array().unwrap(), cx));
        let everywhere: Vec<bool> = user.iter().map(|u| u.everywhere).collect();
        let bindings: Vec<KeyBinding> = user.into_iter().map(|u| u.binding).collect();

        assert_eq!(
            action_names(&bindings),
            [(key("cmd-d"), "wayfold::NewFolder"), (key("f7"), "wayfold::NewFile"), (key("f8"), NoAction.name())]
        );
        assert_eq!(scope(&bindings), [Some("FileBrowser".into()), Some("Workspace".into()), Some("Workspace".into())]);
        assert_eq!(everywhere, [false, true, true]);
        assert_eq!(problems.len(), 8, "{problems:?}");
        assert_eq!(problems[0], "keymap.json entry 4: unknown action \"NoSuchAction\"");
        assert_eq!(problems[1], "keymap.json entry 5: unknown key \"cmd-nope-x\"");
        assert_eq!(problems[2], "keymap.json entry 6: the key is empty");
        assert!(problems[3].starts_with("keymap.json entry 7: missing field `key`"), "{}", problems[3]);
        assert!(problems[4].starts_with("keymap.json entry 8: invalid context \"FileBrowser &&\""), "{}", problems[4]);
        assert!(problems[5].starts_with("keymap.json entry 9: "), "{}", problems[5]);
        assert_eq!(problems[6], "keymap.json entry 10: action \"ui::Confirm\" needs parameters, which keymap.json does not support");
        assert!(problems[7].starts_with("keymap.json entry 11: unknown field `contxt`"), "{}", problems[7]);
    }

    #[test]
    fn a_user_binding_replaces_defaults_of_its_keys_in_its_context_or_everywhere_but_no_action_guards() {
        let defaults = || {
            vec![
                KeyBinding::new("cmd-d", DuplicateItems, Some("FileBrowser")),
                KeyBinding::new("cmd-d", DuplicateItems, Some("Shelf")),
                KeyBinding::new("cmd-d", NoAction, Some("Terminal")),
                KeyBinding::new("cmd-shift-n", NewFolder, Some("Workspace")),
            ]
        };
        let user = |context: &str, everywhere| vec![UserBinding { binding: KeyBinding::new("cmd-d", NewFile, Some(context)), everywhere }];

        let in_browser = apply_over(defaults(), user("FileBrowser", false));
        let kept: Vec<_> = in_browser.iter().map(|b| b.action().name()).zip(scope(&in_browser)).collect();
        assert_eq!(
            kept,
            [
                (DuplicateItems.name(), Some("Shelf".into())),
                (NoAction.name(), Some("Terminal".into())),
                (NewFolder.name(), Some("Workspace".into())),
                (NewFile.name(), Some("FileBrowser".into())),
            ]
        );

        let everywhere = apply_over(defaults(), user("Workspace", true));
        assert_eq!(
            action_names(&everywhere),
            [(key("cmd-d"), NoAction.name()), (key("cmd-shift-n"), NewFolder.name()), (key("cmd-d"), NewFile.name())]
        );
    }
}

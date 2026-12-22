//! Every user command is a GPUI action, so the keymap, menus, context menus and the
//! command palette dispatch the same thing.

use crate::app::keymap;
use crate::app::settings_model::{KeyPreset, Settings, app_display_name};
use gpui_kit::{App, Global, KeyBinding, Menu, MenuItem, NoAction, OsAction, SharedString, actions};
use std::path::PathBuf;

actions!(
    wayfold,
    [
        // Navigation (N01/N06)
        GoBack,
        GoForward,
        GoUp,
        GoHome,
        GoToPath,
        CompletePath,
        FocusPath,
        Refresh,
        OpenCommandPalette,
        ClearFolderHistory,
        // RD-19, no default key (RD-Q4)
        GoToOverview,
        // Workspace (N03)
        NewTab,
        NewWindow,
        CloseTab,
        NextTab,
        PrevTab,
        // TB-01
        MoveTabLeft,
        MoveTabRight,
        // NW-105 follow-up (T-453)
        MoveTabToOtherPane,
        ToggleSplit,
        FocusOtherPane,
        // RD-15, no default keys (RD-Q4)
        SwapPanes,
        SameFolderInOtherPane,
        // Saved workspaces (FW-30)
        SaveWorkspace,
        SwitchWorkspace,
        RenameWorkspace,
        DeleteWorkspace,
        // Window menu (T-382), handled app-wide in `windows::init`
        MinimizeWindow,
        ZoomWindow,
        ToggleFullScreen,
        // Views (N02/N04)
        ViewIcons,
        ViewList,
        ViewColumns,
        ToggleHidden,
        ToggleSystem,
        SortByName,
        SortBySize,
        SortByKind,
        SortByModified,
        ToggleGroupByKind,
        ToggleFolderGroups,
        ToggleFoldersGroup,
        ToggleFilesGroup,
        ToggleExtensions,
        ToggleFoldersFirst,
        ToggleSizeColumn,
        ToggleKindColumn,
        ToggleModifiedColumn,
        ToggleAllSizes,
        // TH-19 modes (R15), app-wide
        ModeGlide,
        ModeFrame,
        ModeStack,
        // TH-20/21: Frame's reference and its wipe slider (R16), no default keys
        PinReference,
        ToggleWipe,
        // NW-41/42 (T-364), no default keys
        ToggleAgentFilter,
        ShowAgentChanges,
        // Selection (N05)
        SelectAll,
        SelectNext,
        SelectPrev,
        ExtendNext,
        ExtendPrev,
        SelectFirst,
        SelectLast,
        ExtendFirst,
        ExtendLast,
        SelectPageDown,
        SelectPageUp,
        ExtendPageDown,
        ExtendPageUp,
        SelectLeft,
        SelectRight,
        SelectByPattern,
        // Clipboard and files (F01/F02/F05)
        CopyItems,
        CutItems,
        PasteItems,
        PasteAndVerify,
        PasteIntoFolder,
        CopyToOtherPane,
        MoveToOtherPane,
        MoveOrCopyTo,
        CopyTo,
        ClearClipboard,
        CopyPath,
        CopyQuotedPath,
        CopyFileUrl,
        CopyRelativePath,
        CopyName,
        OpenItems,
        OpenInNewTab,
        OpenInNewWindow,
        OpenWith,
        Share,
        OpenInEditor,
        OpenInTerminal,
        RevealOriginal,
        ShowInEnclosingFolder,
        OpenContextMenu,
        RenameItem,
        NewFolder,
        NewFile,
        DuplicateItems,
        TrashItems,
        MakeAlias,
        Undo,
        BatchRename,
        // Panels
        ToggleSidebar,
        ToggleActionsBar,
        TogglePreview,
        TogglePreviewMode,
        ClosePanels,
        ToggleTerminal,
        ToggleQueue,
        GetInfo,
        // Search (S01/S02)
        Search,
        // Favorites, tags, network (v0.3, R01)
        AddFavorite,
        EditTags,
        ConnectToServer,
        EjectVolume,
        // Shelf (FW-17)
        AddToShelf,
        CopyShelfHere,
        MoveShelfHere,
        ClearShelf,
        UndoShelf,
        // Sidebar section headings (T19)
        MoveSectionUp,
        MoveSectionDown,
        // Core tools (F07/F08/P04)
        CompareFolders,
        AnalyzeDiskUsage,
        CreateArchive,
        ExtractArchive,
        Checksum,
        EditPermissions,
        // App
        ToggleTheme,
        ToggleShellIntegration,
        About,
        OpenSettings,
        ShowShortcuts,
        ShowWelcome,
        Quit,
    ]
);

pub const WORKSPACE: &str = "Workspace";
pub const BROWSER: &str = "FileBrowser";
/// The file list's key context while split view is on (adds the `split` identifier).
pub const BROWSER_SPLIT: &str = "FileBrowser split";
pub const PATH_INPUT: &str = "PathInput";
pub const SIDEBAR: &str = "Sidebar";
pub const SIDEBAR_HEADING: &str = "SidebarHeading";
/// The sidebar shelf while it has focus (Cmd+Z undoes its last remove or Clear).
pub const SHELF: &str = "Shelf";
/// The move/copy-to dialog (FW-19): ⌥Return runs the other mode.
pub const MOVE_TO: &str = "MoveTo";

/// The bindings gpui-kit's components made before [`bind_keys`] first ran; [`rebind_keys`] restores
/// them after clearing the keymap, which has no way to remove single bindings. Every app binding
/// must therefore go through [`bind_keys`]: a binding added any other way after the first call is
/// neither captured here nor rebound, so the next [`rebind_keys`] drops it.
struct ComponentBindings(Vec<KeyBinding>);

impl Global for ComponentBindings {}

/// The default bindings plus the chosen preset's (FW-26), overridden by the user's `keymap.json` (FW-25).
pub fn bind_keys(cx: &mut App) {
    if !cx.has_global::<ComponentBindings>() {
        let components = cx.key_bindings().borrow().bindings().cloned().collect();
        cx.set_global(ComponentBindings(components));
    }
    let w = Some(WORKSPACE);
    let b = Some(BROWSER);
    let mut defaults = vec![
        KeyBinding::new("cmd-[", GoBack, w),
        KeyBinding::new("cmd-]", GoForward, w),
        KeyBinding::new("cmd-up", GoUp, w),
        KeyBinding::new("cmd-shift-h", GoHome, w),
        KeyBinding::new("cmd-shift-g", GoToPath, w),
        KeyBinding::new("cmd-l", FocusPath, w),
        KeyBinding::new("cmd-r", Refresh, w),
        KeyBinding::new("cmd-k", OpenCommandPalette, w),
        KeyBinding::new("cmd-t", NewTab, w),
        KeyBinding::new("cmd-n", NewWindow, w),
        KeyBinding::new("cmd-w", CloseTab, w),
        KeyBinding::new("ctrl-tab", NextTab, w),
        KeyBinding::new("ctrl-shift-tab", PrevTab, w),
        // TB-01: as in Firefox; Fn+Ctrl+Shift+Up/Down on Mac keyboards.
        KeyBinding::new("ctrl-shift-pageup", MoveTabLeft, w),
        KeyBinding::new("ctrl-shift-pagedown", MoveTabRight, w),
        KeyBinding::new("cmd-shift-d", ToggleSplit, w),
        KeyBinding::new("cmd-alt-right", FocusOtherPane, w),
        KeyBinding::new("cmd-alt-left", FocusOtherPane, w),
        KeyBinding::new("cmd-1", ViewIcons, w),
        KeyBinding::new("cmd-2", ViewList, w),
        KeyBinding::new("cmd-3", ViewColumns, w),
        // TH-Q11: the modes on ⌃⌘1–3 in every preset.
        KeyBinding::new("ctrl-cmd-1", ModeGlide, w),
        KeyBinding::new("ctrl-cmd-2", ModeFrame, w),
        KeyBinding::new("ctrl-cmd-3", ModeStack, w),
        KeyBinding::new("cmd-shift-.", ToggleHidden, w),
        KeyBinding::new("cmd-f", Search, w),
        KeyBinding::new("cmd-ctrl-s", ToggleSidebar, w),
        KeyBinding::new("f4", ToggleTerminal, w),
        KeyBinding::new("cmd-alt-t", ToggleQueue, w),
        KeyBinding::new("cmd-shift-n", NewFolder, w),
        KeyBinding::new("cmd-alt-n", NewFile, w),
        KeyBinding::new("cmd-i", GetInfo, w),
        KeyBinding::new("cmd-shift-r", BatchRename, w),
        KeyBinding::new("cmd-alt-c", CopyPath, w),
        KeyBinding::new("cmd-ctrl-t", EditTags, w),
        KeyBinding::new("cmd-shift-k", ConnectToServer, w),
        KeyBinding::new("cmd-shift-m", MoveOrCopyTo, w),
        KeyBinding::new("cmd-e", EjectVolume, w),
        KeyBinding::new("cmd-,", OpenSettings, w),
        // Browser-focused only, so inputs and the terminal keep these keys.
        KeyBinding::new("cmd-a", SelectAll, b),
        // A plain key on the German layout; type-select never sees it (bindings run first).
        KeyBinding::new("+", SelectByPattern, b),
        // Shift folds into the symbol (shift-/ on US, shift-ß on German): "?" matches both layouts.
        KeyBinding::new("?", ShowShortcuts, b),
        KeyBinding::new("down", SelectNext, b),
        KeyBinding::new("up", SelectPrev, b),
        KeyBinding::new("shift-down", ExtendNext, b),
        KeyBinding::new("shift-up", ExtendPrev, b),
        KeyBinding::new("home", SelectFirst, b),
        KeyBinding::new("end", SelectLast, b),
        KeyBinding::new("shift-home", ExtendFirst, b),
        KeyBinding::new("shift-end", ExtendLast, b),
        // Fn+Down/Up on Mac keyboards.
        KeyBinding::new("pagedown", SelectPageDown, b),
        KeyBinding::new("pageup", SelectPageUp, b),
        KeyBinding::new("shift-pagedown", ExtendPageDown, b),
        KeyBinding::new("shift-pageup", ExtendPageUp, b),
        KeyBinding::new("left", SelectLeft, b),
        KeyBinding::new("right", SelectRight, b),
        KeyBinding::new("cmd-c", CopyItems, b),
        KeyBinding::new("cmd-x", CutItems, b),
        KeyBinding::new("cmd-v", PasteItems, b),
        // ⌘O before and after ⌘↓: the native menu shows the first binding, hints (`key_for`) the last.
        KeyBinding::new("cmd-o", OpenItems, b),
        KeyBinding::new("cmd-down", OpenItems, b),
        KeyBinding::new("cmd-o", OpenItems, b),
        KeyBinding::new("enter", RenameItem, b),
        KeyBinding::new("cmd-d", DuplicateItems, b),
        KeyBinding::new("cmd-backspace", TrashItems, b),
        KeyBinding::new("cmd-ctrl-a", MakeAlias, b),
        KeyBinding::new("cmd-z", Undo, b),
        KeyBinding::new("space", TogglePreview, b),
        // FW-12: the context menu from the keyboard.
        KeyBinding::new("shift-f10", OpenContextMenu, b),
        KeyBinding::new("ctrl-enter", OpenContextMenu, b),
        KeyBinding::new("escape", ClosePanels, b),
        KeyBinding::new("tab", CompletePath, Some(PATH_INPUT)),
        // FW-03: in split view Tab in the list jumps to the other pane; Shift-Tab still cycles focus.
        KeyBinding::new("tab", FocusOtherPane, Some("FileBrowser && split")),
        KeyBinding::new("cmd-alt-shift-left", MoveTabToOtherPane, Some("FileBrowser && split")),
        KeyBinding::new("cmd-alt-shift-right", MoveTabToOtherPane, Some("FileBrowser && split")),
        // T-288: no focus cycling inside the terminal; its on_key_down sends Tab/Shift-Tab to the shell.
        KeyBinding::new("tab", NoAction, Some("Terminal")),
        KeyBinding::new("shift-tab", NoAction, Some("Terminal")),
        // T-680: ⌘↑/⌘↓ scroll the terminal (its on_key_down). ⌘↑ would run the Workspace's GoUp; ⌘↓ has only a
        // Browser binding (OpenItems), so its guard just keeps the pair safe from a future Workspace binding.
        KeyBinding::new("cmd-up", NoAction, Some("Terminal")),
        KeyBinding::new("cmd-down", NoAction, Some("Terminal")),
        KeyBinding::new("alt-up", MoveSectionUp, Some(SIDEBAR_HEADING)),
        KeyBinding::new("alt-down", MoveSectionDown, Some(SIDEBAR_HEADING)),
        KeyBinding::new("cmd-z", Undo, Some(SHELF)),
        // Return is a dialog's default button wherever the focus is, as on macOS; gpui-component would press the
        // focused button, which is Cancel when a confirm dialog opens. Space presses the focused one.
        KeyBinding::new("enter", gpui_kit::base::actions::Confirm { secondary: false }, Some("DialogContent")),
        KeyBinding::new("alt-enter", gpui_kit::base::actions::Confirm { secondary: true }, Some(MOVE_TO)),
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-m", MinimizeWindow, None),
        KeyBinding::new("ctrl-cmd-f", ToggleFullScreen, None),
    ];
    let preset = cx.try_global::<Settings>().map_or_else(KeyPreset::default, |s| s.key_preset);
    defaults.extend(preset_bindings(preset));
    let (user, problems) = keymap::load(cx);
    cx.bind_keys(keymap::apply_over(defaults, user));
    cx.set_global(keymap::KeymapProblems(problems));
}

/// The keys a preset adds to the defaults. Commander's Tab pane switch is a default for every preset.
fn preset_bindings(preset: KeyPreset) -> Vec<KeyBinding> {
    match preset {
        KeyPreset::Finder => Vec::new(),
        // FW-Q1: F5/F6 copy/move to the other pane in split view; RD-Q5: in a single pane they open the dialogs.
        KeyPreset::Commander => vec![
            KeyBinding::new("f5", CopyToOtherPane, Some("FileBrowser && split")),
            KeyBinding::new("f6", MoveToOtherPane, Some("FileBrowser && split")),
            KeyBinding::new("f5", CopyTo, Some("FileBrowser && !split")),
            KeyBinding::new("f6", MoveOrCopyTo, Some("FileBrowser && !split")),
            KeyBinding::new("f7", NewFolder, Some(BROWSER)),
            KeyBinding::new("f8", TrashItems, Some(BROWSER)),
        ],
    }
}

/// Binds every key again, e.g. after the preset changed, and refreshes the menus' key equivalents.
pub fn rebind_keys(cx: &mut App) {
    let components = cx.global::<ComponentBindings>().0.clone();
    cx.clear_key_bindings();
    cx.bind_keys(components);
    bind_keys(cx);
    set_menus(cx);
}

/// Stores `preset` and binds its keys at once.
pub fn choose_key_preset(preset: KeyPreset, cx: &mut App) {
    Settings::update(cx, |s| s.key_preset = preset);
    rebind_keys(cx);
}

/// The View menu items the frontmost window has on, by action name; `set_menus` shows them checked.
/// The native menu takes the state only when it is built, so the window rebuilds it when this changes.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct ViewChecks(pub Vec<&'static str>);

impl Global for ViewChecks {}

impl ViewChecks {
    fn item<A: gpui_kit::Action>(&self, label: &'static str, action: A) -> MenuItem {
        let on = self.0.contains(&action.name());
        MenuItem::action(label, action).checked(on)
    }
}

pub fn set_menus(cx: &mut App) {
    let checks = cx.try_global::<ViewChecks>().cloned().unwrap_or_default();
    cx.set_menus(vec![
        Menu {
            name: "WayFold".into(),
            items: vec![
                MenuItem::action("About WayFold", About),
                MenuItem::separator(),
                MenuItem::action("Settings…", OpenSettings),
                MenuItem::separator(),
                MenuItem::action("Quit WayFold", Quit),
            ],
            disabled: false,
        },
        Menu {
            name: "File".into(),
            items: vec![
                MenuItem::action("New Window", NewWindow),
                MenuItem::action("New Tab", NewTab),
                MenuItem::action("New Folder", NewFolder),
                MenuItem::action("New File", NewFile),
                MenuItem::separator(),
                MenuItem::action("Save Workspace…", SaveWorkspace),
                MenuItem::action("Switch Workspace…", SwitchWorkspace),
                MenuItem::action("Rename Workspace…", RenameWorkspace),
                MenuItem::action("Delete Workspace…", DeleteWorkspace),
                MenuItem::separator(),
                MenuItem::action("Open", OpenItems),
                MenuItem::action("Open With…", OpenWith),
                MenuItem::action("Share…", Share),
                MenuItem::action("Show Original", RevealOriginal),
                MenuItem::separator(),
                MenuItem::action("Rename", RenameItem),
                MenuItem::action("Batch Rename…", BatchRename),
                MenuItem::action("Duplicate", DuplicateItems),
                MenuItem::action("Make Alias", MakeAlias),
                MenuItem::action("Move or Copy to…", MoveOrCopyTo),
                MenuItem::action("Copy to…", CopyTo),
                MenuItem::action("Move to Trash", TrashItems),
                MenuItem::separator(),
                MenuItem::action("Get Info", GetInfo),
                MenuItem::action("Tags…", EditTags),
                MenuItem::action("Add to Favorites", AddFavorite),
                MenuItem::separator(),
                MenuItem::action("Compress / Create Archive…", CreateArchive),
                MenuItem::action("Extract Archive…", ExtractArchive),
                MenuItem::separator(),
                MenuItem::action("Eject", EjectVolume),
                MenuItem::separator(),
                MenuItem::action("Move Tab Left", MoveTabLeft),
                MenuItem::action("Move Tab Right", MoveTabRight),
                MenuItem::action("Move Tab to Other Pane", MoveTabToOtherPane),
                MenuItem::action("Close Tab", CloseTab),
            ],
            disabled: false,
        },
        Menu {
            name: "Edit".into(),
            items: vec![
                MenuItem::os_action("Undo", Undo, OsAction::Undo),
                MenuItem::separator(),
                MenuItem::os_action("Cut", CutItems, OsAction::Cut),
                MenuItem::os_action("Copy", CopyItems, OsAction::Copy),
                MenuItem::os_action("Paste", PasteItems, OsAction::Paste),
                MenuItem::action("Paste and Verify", PasteAndVerify),
                MenuItem::action("Copy Path", CopyPath),
                MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
                MenuItem::action("Select by Pattern…", SelectByPattern),
                MenuItem::separator(),
                MenuItem::action("Search…", Search),
            ],
            disabled: false,
        },
        Menu {
            name: "View".into(),
            items: vec![
                checks.item("as Icons", ViewIcons),
                checks.item("as List", ViewList),
                checks.item("as Columns", ViewColumns),
                MenuItem::separator(),
                checks.item("Glide", ModeGlide),
                checks.item("Frame", ModeFrame),
                checks.item("Stack", ModeStack),
                checks.item("Pin Reference", PinReference),
                checks.item("Compare with Slider", ToggleWipe),
                MenuItem::separator(),
                checks.item("Sort by Name", SortByName),
                checks.item("Sort by Size", SortBySize),
                checks.item("Sort by Kind", SortByKind),
                checks.item("Sort by Date Modified", SortByModified),
                checks.item("Group by Kind", ToggleGroupByKind),
                checks.item("Folders First", ToggleFoldersFirst),
                MenuItem::separator(),
                checks.item("Show/Hide File Extensions", ToggleExtensions),
                checks.item("Show/Hide Size Column", ToggleSizeColumn),
                checks.item("Show/Hide Kind Column", ToggleKindColumn),
                checks.item("Show/Hide Modified Column", ToggleModifiedColumn),
                checks.item("Calculate All Sizes", ToggleAllSizes),
                checks.item("Changed While an Agent Ran", ToggleAgentFilter),
                MenuItem::action("Refresh", Refresh),
                MenuItem::separator(),
                checks.item("Show/Hide Hidden Files", ToggleHidden),
                checks.item("Show/Hide System Files", ToggleSystem),
                MenuItem::separator(),
                checks.item("Show/Hide Sidebar", ToggleSidebar),
                checks.item("Show/Hide Actions Bar", ToggleActionsBar),
                checks.item("Split View", ToggleSplit),
                MenuItem::action("Go to Other Pane", FocusOtherPane),
                MenuItem::action("Swap Panes", SwapPanes),
                MenuItem::action("Show This Folder in Other Pane", SameFolderInOtherPane),
                checks.item("Preview", TogglePreview),
                checks.item("Preview in Window / Side Pane", TogglePreviewMode),
                checks.item("Terminal", ToggleTerminal),
                checks.item("Transfers", ToggleQueue),
                MenuItem::action("Command Palette", OpenCommandPalette),
            ],
            disabled: false,
        },
        Menu {
            name: "Go".into(),
            items: vec![
                MenuItem::action("Back", GoBack),
                MenuItem::action("Forward", GoForward),
                MenuItem::action("Enclosing Folder", GoUp),
                MenuItem::action("Home", GoHome),
                MenuItem::action("Overview", GoToOverview),
                MenuItem::action("Go to Folder…", GoToPath),
                MenuItem::separator(),
                MenuItem::action("Connect to Server…", ConnectToServer),
            ],
            disabled: false,
        },
        Menu {
            name: "Tools".into(),
            items: vec![
                MenuItem::action("Compare Folders…", CompareFolders),
                MenuItem::action("Analyze Disk Usage…", AnalyzeDiskUsage),
                MenuItem::action("Checksum…", Checksum),
                MenuItem::action("Permissions…", EditPermissions),
                MenuItem::action("Agent Changes…", ShowAgentChanges),
            ],
            disabled: false,
        },
        // gpui makes the menu named "Window" the app's windows menu: macOS adds the window list itself.
        Menu {
            name: "Window".into(),
            items: vec![
                MenuItem::action("Minimize", MinimizeWindow),
                MenuItem::action("Zoom", ZoomWindow),
                MenuItem::separator(),
                MenuItem::action("Enter Full Screen", ToggleFullScreen),
            ],
            disabled: false,
        },
        Menu {
            name: "Help".into(),
            items: vec![MenuItem::action("Welcome…", ShowWelcome), MenuItem::action("Keyboard Shortcuts", ShowShortcuts)],
            disabled: false,
        },
    ]);
}

/// FW-09: `Open in <Editor>` and `Open in <Terminal>` for the apps set in Settings, with their
/// context-menu icon; an unset app has no entry. Shared by the palette and the context menus.
/// `ssh_label` (T-390, a remote tab): the terminal entry opens WayFold's own ssh session instead,
/// so it carries that label and shows without a terminal app.
pub fn external_app_commands(
    settings: &Settings,
    ssh_label: Option<String>,
) -> Vec<(SharedString, &'static str, Box<dyn gpui_kit::Action>)> {
    let entry = |app: &Option<PathBuf>, icon: &'static str, action: Box<dyn gpui_kit::Action>| {
        app.as_deref().map(|app| (SharedString::from(format!("Open in {}", app_display_name(app))), icon, action))
    };
    let terminal = match ssh_label {
        Some(label) => Some((label.into(), "square-terminal", Box::new(OpenInTerminal) as Box<dyn gpui_kit::Action>)),
        None => entry(&settings.external_terminal, "square-terminal", Box::new(OpenInTerminal)),
    };
    [entry(&settings.external_editor, "code-xml", Box::new(OpenInEditor)), terminal].into_iter().flatten().collect()
}

/// Palette entries: label and action, in display order.
pub fn palette_commands() -> Vec<(&'static str, Box<dyn gpui_kit::Action>)> {
    vec![
        ("Go to Folder…", Box::new(GoToPath)),
        ("Enclosing Folder", Box::new(GoUp)),
        ("Go to Overview", Box::new(GoToOverview)),
        ("Clear Folder History", Box::new(ClearFolderHistory)),
        ("Search", Box::new(Search)),
        ("Select by Pattern…", Box::new(SelectByPattern)),
        ("New Tab", Box::new(NewTab)),
        ("New Window", Box::new(NewWindow)),
        ("Close Tab", Box::new(CloseTab)),
        ("Move Tab Left", Box::new(MoveTabLeft)),
        ("Move Tab Right", Box::new(MoveTabRight)),
        ("Move Tab to Other Pane", Box::new(MoveTabToOtherPane)),
        ("Minimize Window", Box::new(MinimizeWindow)),
        ("Zoom Window", Box::new(ZoomWindow)),
        ("Toggle Full Screen", Box::new(ToggleFullScreen)),
        ("Toggle Split View", Box::new(ToggleSplit)),
        ("Go to Other Pane", Box::new(FocusOtherPane)),
        ("Swap Panes", Box::new(SwapPanes)),
        ("Show This Folder in Other Pane", Box::new(SameFolderInOtherPane)),
        ("Save Workspace…", Box::new(SaveWorkspace)),
        ("Switch Workspace…", Box::new(SwitchWorkspace)),
        ("Rename Workspace…", Box::new(RenameWorkspace)),
        ("Delete Workspace…", Box::new(DeleteWorkspace)),
        ("View as Icons", Box::new(ViewIcons)),
        ("View as List", Box::new(ViewList)),
        ("View as Columns", Box::new(ViewColumns)),
        ("Mode: Glide", Box::new(ModeGlide)),
        ("Mode: Frame", Box::new(ModeFrame)),
        ("Mode: Stack", Box::new(ModeStack)),
        ("Pin or Unpin Reference", Box::new(PinReference)),
        ("Compare Reference with Slider", Box::new(ToggleWipe)),
        ("Show/Hide Hidden Files", Box::new(ToggleHidden)),
        ("Show/Hide System Files", Box::new(ToggleSystem)),
        ("Sort by Name", Box::new(SortByName)),
        ("Sort by Size", Box::new(SortBySize)),
        ("Sort by Kind", Box::new(SortByKind)),
        ("Sort by Date Modified", Box::new(SortByModified)),
        ("Group by Kind", Box::new(ToggleGroupByKind)),
        ("Toggle Folders First", Box::new(ToggleFoldersFirst)),
        ("Collapse/Expand Folders Group", Box::new(ToggleFoldersGroup)),
        ("Collapse/Expand Files Group", Box::new(ToggleFilesGroup)),
        ("Show/Hide File Extensions", Box::new(ToggleExtensions)),
        ("Show/Hide Size Column", Box::new(ToggleSizeColumn)),
        ("Show/Hide Kind Column", Box::new(ToggleKindColumn)),
        ("Show/Hide Modified Column", Box::new(ToggleModifiedColumn)),
        ("Calculate All Sizes", Box::new(ToggleAllSizes)),
        ("Filter: Changed While an Agent Ran", Box::new(ToggleAgentFilter)),
        ("Agent Changes…", Box::new(ShowAgentChanges)),
        ("Copy", Box::new(CopyItems)),
        ("Cut", Box::new(CutItems)),
        ("Paste", Box::new(PasteItems)),
        ("Paste and Verify", Box::new(PasteAndVerify)),
        ("Copy to Other Pane…", Box::new(CopyToOtherPane)),
        ("Move to Other Pane…", Box::new(MoveToOtherPane)),
        ("Move or Copy to…", Box::new(MoveOrCopyTo)),
        ("Copy to…", Box::new(CopyTo)),
        ("Clear Clipboard", Box::new(ClearClipboard)),
        ("Copy Path", Box::new(CopyPath)),
        ("Copy Quoted Path", Box::new(CopyQuotedPath)),
        ("Copy File URL", Box::new(CopyFileUrl)),
        ("Copy Relative Path", Box::new(CopyRelativePath)),
        ("Copy Name", Box::new(CopyName)),
        ("Open", Box::new(OpenItems)),
        ("Open in New Window", Box::new(OpenInNewWindow)),
        ("Open With…", Box::new(OpenWith)),
        ("Share…", Box::new(Share)),
        ("Show Original", Box::new(RevealOriginal)),
        ("Rename", Box::new(RenameItem)),
        ("Batch Rename…", Box::new(BatchRename)),
        ("New Folder", Box::new(NewFolder)),
        ("New File", Box::new(NewFile)),
        ("Duplicate", Box::new(DuplicateItems)),
        ("Make Alias", Box::new(MakeAlias)),
        ("Move to Trash", Box::new(TrashItems)),
        ("Undo", Box::new(Undo)),
        ("Get Info / Folder Size", Box::new(GetInfo)),
        ("Tags…", Box::new(EditTags)),
        ("Add to Favorites", Box::new(AddFavorite)),
        ("Add to Shelf", Box::new(AddToShelf)),
        ("Shelf: Copy Here", Box::new(CopyShelfHere)),
        ("Shelf: Move Here", Box::new(MoveShelfHere)),
        ("Clear Shelf", Box::new(ClearShelf)),
        ("Shelf: Undo", Box::new(UndoShelf)),
        ("Toggle Sidebar", Box::new(ToggleSidebar)),
        ("Toggle Actions Bar", Box::new(ToggleActionsBar)),
        ("Toggle Preview", Box::new(TogglePreview)),
        ("Preview: Switch Window / Side Pane", Box::new(TogglePreviewMode)),
        ("Toggle Terminal", Box::new(ToggleTerminal)),
        ("Toggle Transfers", Box::new(ToggleQueue)),
        ("Connect to Server…", Box::new(ConnectToServer)),
        ("Eject", Box::new(EjectVolume)),
        ("Compare Folders…", Box::new(CompareFolders)),
        ("Analyze Disk Usage…", Box::new(AnalyzeDiskUsage)),
        ("Create Archive…", Box::new(CreateArchive)),
        ("Extract Archive…", Box::new(ExtractArchive)),
        ("Checksum…", Box::new(Checksum)),
        ("Permissions…", Box::new(EditPermissions)),
        ("Refresh", Box::new(Refresh)),
        ("About WayFold", Box::new(About)),
        ("Settings…", Box::new(OpenSettings)),
        ("Keyboard Shortcuts", Box::new(ShowShortcuts)),
        ("Welcome…", Box::new(ShowWelcome)),
        ("Toggle Light/Dark Theme", Box::new(ToggleTheme)),
        ("Terminal: Enable/Disable Shell Integration (folder sync)", Box::new(ToggleShellIntegration)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::Action as _;

    fn labels(settings: &Settings, ssh_label: Option<&str>) -> Vec<(String, &'static str)> {
        external_app_commands(settings, ssh_label.map(String::from))
            .into_iter()
            .map(|(label, _, action)| (label.to_string(), action.name()))
            .collect()
    }

    #[test]
    fn fw09_external_app_commands_are_hidden_until_an_app_is_set() {
        assert!(labels(&Settings::default(), None).is_empty());

        let editor_only = Settings { external_editor: Some("/Applications/Visual Studio Code.app".into()), ..Settings::default() };
        assert_eq!(labels(&editor_only, None), [("Open in Visual Studio Code".to_string(), OpenInEditor.name())]);

        let both = Settings { external_terminal: Some("/Applications/Utilities/Terminal.app".into()), ..editor_only };
        assert_eq!(labels(&both, None)[1], ("Open in Terminal".to_string(), OpenInTerminal.name()));
    }

    #[test]
    fn t390_a_remote_tab_offers_its_ssh_session_with_or_without_a_terminal_app() {
        let ssh = [("SSH to NAS".to_string(), OpenInTerminal.name())];
        assert_eq!(labels(&Settings::default(), Some("SSH to NAS")), ssh);
        let terminal = Settings { external_terminal: Some("/Applications/iTerm.app".into()), ..Settings::default() };
        assert_eq!(labels(&terminal, Some("SSH to NAS")), ssh);
    }
}

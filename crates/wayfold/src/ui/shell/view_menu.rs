//! T-536: the View menu shows which of its options the frontmost window has on.

use crate::app::actions::*;
use crate::app::settings_model::{Mode, Settings};
use crate::app::state::{SortKey, ViewMode};
use crate::ui::browser::shows_column;
use crate::ui::shell::workspace::Workspace;
use gpui_kit::{Action, Context, Window};

impl Workspace {
    /// Rebuilds the menus when this window is the frontmost one and its View menu state changed
    /// (render calls it, so every change that repaints is seen).
    pub(crate) fn sync_view_menu(&self, window: &Window, cx: &mut Context<Self>) {
        if !window.is_window_active() {
            return;
        }
        let checks = self.view_checks(window, cx);
        if cx.try_global::<ViewChecks>() != Some(&checks) {
            cx.set_global(checks);
            // Not while the window draws: the native menu is rebuilt once the frame is done.
            cx.defer(set_menus);
        }
    }

    fn view_checks(&self, window: &Window, cx: &Context<Self>) -> ViewChecks {
        let t = self.tab();
        let mode = cx.global::<Settings>().mode;
        let column = |name| shows_column(self, self.active_pane, name, window, cx);
        let on: [(bool, &dyn Action); 29] = [
            (t.view == ViewMode::Icons, &ViewIcons),
            (t.view == ViewMode::List, &ViewList),
            (t.view == ViewMode::Columns, &ViewColumns),
            (mode == Mode::Glide, &ModeGlide),
            (mode == Mode::Frame, &ModeFrame),
            (mode == Mode::Stack, &ModeStack),
            (self.pin.is_some(), &PinReference),
            (self.wiping(), &ToggleWipe),
            (t.sort.key == SortKey::Name, &SortByName),
            (t.sort.key == SortKey::Size, &SortBySize),
            (t.sort.key == SortKey::Kind, &SortByKind),
            (t.sort.key == SortKey::Modified, &SortByModified),
            (t.sort.group_kind, &ToggleGroupByKind),
            (self.prefs.folders_first, &ToggleFoldersFirst),
            (self.prefs.show_extensions, &ToggleExtensions),
            (column("Size"), &ToggleSizeColumn),
            (column("Kind"), &ToggleKindColumn),
            (column("Modified"), &ToggleModifiedColumn),
            (self.all_sizes_on(&t.location), &ToggleAllSizes),
            (self.agent_watch.filter, &ToggleAgentFilter),
            (self.filters.show_hidden, &ToggleHidden),
            (self.filters.show_system, &ToggleSystem),
            (!self.prefs.sidebar_hidden, &ToggleSidebar),
            (!self.prefs.actions_bar_minimized, &ToggleActionsBar),
            (self.panes.len() > 1, &ToggleSplit),
            (self.preview_open, &TogglePreview),
            (self.prefs.preview_window, &TogglePreviewMode),
            (self.terminal_open, &ToggleTerminal),
            (self.queue_open, &ToggleQueue),
        ];
        ViewChecks(on.into_iter().filter(|(on, _)| *on).map(|(_, action)| action.name()).collect())
    }
}

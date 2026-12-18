//! Mouse input in the terminal panel: reports to a program that tracks the mouse, else selection
//! (click, drag, Shift-click, autoscroll beyond the grid) and the wheel.

use std::time::Duration;

use super::{TerminalPanel, line_height, terminal_font_size};
use gpui_kit::*;
use wayfold_core::terminal::{KeyMods, MouseInput, MouseMode, MouseTracking, PointerButton, SelectKind, encode_key, encode_mouse};

/// How often a selection drag outside the grid scrolls the scrollback.
const AUTOSCROLL_TICK: Duration = Duration::from_millis(50);

impl TerminalPanel {
    /// The visible cell under `position` (clamped to the grid) and whether it is the cell's right half;
    /// past the right edge it is the last cell's right half.
    fn cell_at(&self, position: Point<Pixels>, cx: &App) -> (usize, usize, bool) {
        let (bounds, cell_width) = self.grid_geometry.get();
        let line_height = line_height(terminal_font_size(cx));
        let cell_width = cell_width.max(px(1.));
        let x = (position.x - bounds.origin.x).max(px(0.)) / cell_width;
        let y = (position.y - bounds.origin.y).max(px(0.)) / line_height;
        let last_row = (bounds.size.height / line_height).floor().max(1.) as usize - 1;
        let last_col = (bounds.size.width / cell_width).floor().max(1.) as usize - 1;
        let row = (y as usize).min(last_row);
        if x as usize > last_col {
            return (row, last_col, true);
        }
        (row, x as usize, x.fract() >= 0.5)
    }

    /// The selection point under `position`: as in Terminal.app, above the grid is the start of the
    /// top line and below it the end of the bottom line.
    fn selection_cell_at(&self, position: Point<Pixels>, cx: &App) -> (usize, usize, bool) {
        let (bounds, _) = self.grid_geometry.get();
        if position.y < bounds.top() {
            (0, 0, false)
        } else if position.y >= bounds.bottom() {
            self.cell_at(point(bounds.right(), position.y), cx)
        } else {
            self.cell_at(position, cx)
        }
    }

    /// The active program's mouse mode when it gets the mouse: it tracks the mouse and Shift is not
    /// held (Shift keeps the mouse for selecting, as in Terminal.app and iTerm).
    fn program_mouse(&self, modifiers: Modifiers) -> Option<MouseMode> {
        let mode = self.tabs.get(self.active)?.session.mouse_mode();
        (mode.tracking != MouseTracking::Off && !modifiers.shift).then_some(mode)
    }

    /// Writes the mouse report for `input`; a move is reported only when it reaches another cell.
    fn send_mouse(&mut self, input: MouseInput, position: Point<Pixels>, modifiers: Modifiers, mode: MouseMode, cx: &App) {
        let (row, col, _) = self.cell_at(position, cx);
        if self.reported_cell.replace((row, col)) == Some((row, col)) && matches!(input, MouseInput::Move(_)) {
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let mods = KeyMods { control: modifiers.control, alt: modifiers.alt, ..KeyMods::default() };
        if let Some(bytes) = encode_mouse(input, row, col, mods, mode) {
            tab.write(bytes);
        }
    }

    pub(super) fn on_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let program = self.program_mouse(event.modifiers);
        match (program, pointer_button(event.button)) {
            (Some(mode), Some(button)) => {
                self.focus_handle.focus(window, cx);
                self.reported_presses[button as usize] = true;
                self.send_mouse(MouseInput::Press(button), event.position, event.modifiers, mode, cx);
            }
            (None, Some(PointerButton::Left)) => self.start_selection(event, window, cx),
            _ => {}
        }
    }

    fn start_selection(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
        let (row, col, right_half) = self.selection_cell_at(event.position, cx);
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        if event.modifiers.shift && tab.session.has_selection() {
            tab.session.select_extend(row, col, right_half);
        } else {
            let kind = match event.click_count {
                0 | 1 => SelectKind::Cells,
                2 => SelectKind::Words,
                _ => SelectKind::Lines,
            };
            tab.session.select_start(row, col, right_half, kind);
        }
        self.selecting = true;
        self.drag_position = event.position;
        cx.notify();
    }

    /// A release ends a selection drag; it is reported exactly when its press was, whatever the
    /// modifiers are now.
    pub(super) fn on_mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.button == MouseButton::Left {
            self.selecting = false;
        }
        let Some(button) = pointer_button(event.button) else {
            return;
        };
        if !std::mem::take(&mut self.reported_presses[button as usize]) {
            return;
        }
        if let Some(mode) = self.tabs.get(self.active).map(|tab| tab.session.mouse_mode()) {
            self.send_mouse(MouseInput::Release(button), event.position, event.modifiers, mode, cx);
        }
    }

    /// A release outside the terminal ends a drag that started in it; other releases there are not ours.
    pub(super) fn on_mouse_up_out(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        let reported = pointer_button(event.button).is_some_and(|button| self.reported_presses[button as usize]);
        if reported || (self.selecting && event.button == MouseButton::Left) {
            self.on_mouse_up(event, window, cx);
        }
    }

    /// Mouse reports while the pointer is over the terminal; a selection drag has its own window-wide listener.
    pub(super) fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.selecting {
            return;
        }
        if let Some(mode) = self.program_mouse(event.modifiers) {
            let button = event.pressed_button.and_then(pointer_button);
            self.send_mouse(MouseInput::Move(button), event.position, event.modifiers, mode, cx);
        }
    }

    /// Extends the selection anywhere in the window; above or below the grid a timer scrolls on.
    pub(super) fn on_selection_drag(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.pressed_button != Some(MouseButton::Left) {
            self.selecting = false;
            return;
        }
        self.drag_position = event.position;
        self.extend_selection_to_drag(cx);
        if !self.autoscrolling && self.lines_beyond_grid(cx) != 0 {
            self.autoscrolling = true;
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(AUTOSCROLL_TICK).await;
                    if !this.update(cx, |this, cx| this.autoscroll(cx)).unwrap_or(false) {
                        break;
                    }
                }
            })
            .detach();
        }
    }

    fn extend_selection_to_drag(&self, cx: &mut Context<Self>) {
        let (row, col, right_half) = self.selection_cell_at(self.drag_position, cx);
        if let Some(tab) = self.tabs.get(self.active) {
            tab.session.select_extend(row, col, right_half);
            cx.notify();
        }
    }

    /// How far the drag is above (positive) or below (negative) the grid, in lines, rounded up.
    fn lines_beyond_grid(&self, cx: &App) -> i32 {
        let (bounds, _) = self.grid_geometry.get();
        let line_height = line_height(terminal_font_size(cx));
        let y = self.drag_position.y;
        if y < bounds.top() {
            ((bounds.top() - y) / line_height) as i32 + 1
        } else if y >= bounds.bottom() {
            -(((y - bounds.bottom()) / line_height) as i32 + 1)
        } else {
            0
        }
    }

    /// One autoscroll tick, faster the farther the drag is from the grid; `false` ends the timer.
    /// At the end of the scrollback (or the live screen) the tick changes nothing, so nothing redraws.
    fn autoscroll(&mut self, cx: &mut Context<Self>) -> bool {
        let lines = if self.selecting { self.lines_beyond_grid(cx) } else { 0 };
        let Some(tab) = self.tabs.get(self.active).filter(|_| lines != 0) else {
            self.autoscrolling = false;
            return false;
        };
        if tab.session.scroll(lines) {
            self.extend_selection_to_drag(cx);
        }
        true
    }

    /// The wheel goes to a program that tracks the mouse; on the alternate screen without tracking
    /// it sends arrow keys, so `less` and `man` scroll; otherwise it scrolls the scrollback.
    pub(super) fn on_scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let line_height = line_height(terminal_font_size(cx));
        self.scroll_remainder += event.delta.pixel_delta(line_height).y / line_height;
        let lines = self.scroll_remainder.trunc();
        if lines == 0. {
            return;
        }
        self.scroll_remainder -= lines;
        let (up, count) = (lines > 0., lines.abs() as usize);
        if let Some(mode) = self.program_mouse(event.modifiers) {
            let wheel = if up { MouseInput::WheelUp } else { MouseInput::WheelDown };
            for _ in 0..count {
                self.send_mouse(wheel, event.position, event.modifiers, mode, cx);
            }
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        if tab.session.mouse_mode().alternate_scroll {
            let arrow = encode_key(if up { "up" } else { "down" }, None, KeyMods::default(), tab.session.app_cursor());
            tab.write(arrow.unwrap_or_default().repeat(count));
        } else {
            tab.session.scroll(lines as i32);
            cx.notify();
        }
    }
}

fn pointer_button(button: MouseButton) -> Option<PointerButton> {
    match button {
        MouseButton::Left => Some(PointerButton::Left),
        MouseButton::Middle => Some(PointerButton::Middle),
        MouseButton::Right => Some(PointerButton::Right),
        MouseButton::Navigate(_) => None,
    }
}

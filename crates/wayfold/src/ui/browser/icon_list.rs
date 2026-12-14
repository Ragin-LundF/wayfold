//! T-544: the icon view scrolls a gpui `list` rather than a `uniform_list`, as a group heading line is far lower than a
//! line of tiles. Scrolls go by line index and the known line heights, so they hold before a line was ever drawn.

use crate::ui::browser::file_groups::IconLine;
use gpui_kit::{ListAlignment, ListOffset, ListState, Pixels, ScrollStrategy, UniformListScrollHandle, px};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// One tab's icon list: its scroll state, the line layout it was measured for, and a scroll waiting for the next
/// draw (the list may not know the new lines yet when the cursor moves).
pub(crate) struct IconList {
    state: ListState,
    shape: RefCell<Shape>,
    pending: Cell<Option<(usize, ScrollStrategy)>>,
    /// The line the cursor tile was drawn in since the last `prepare`.
    cursor_drawn: Cell<Option<usize>>,
}

/// What the measured line heights depend on, besides each tile's content.
#[derive(Default, PartialEq)]
struct Shape {
    lines: usize,
    per_line: usize,
    headings: Vec<usize>,
    heights: LineHeights,
}

impl IconList {
    pub(crate) fn new() -> Rc<Self> {
        Rc::new(Self {
            state: ListState::new(0, ListAlignment::Top, px(200.)),
            shape: RefCell::default(),
            pending: Cell::new(None),
            cursor_drawn: Cell::new(None),
        })
    }

    pub(crate) fn state(&self) -> &ListState {
        &self.state
    }

    /// Before a draw: matches the list to `lines` and applies a waiting scroll. Another layout (text size, width,
    /// folder content) drops the measured heights but keeps the top line, and brings back a cursor tile that was in
    /// view into view at its new line (`cursor_line`, asked only then).
    pub(crate) fn prepare(&self, lines: &[IconLine], per_line: usize, heights: LineHeights, cursor_line: impl FnOnce() -> Option<usize>) {
        let headings = lines.iter().enumerate().filter(|(_, l)| matches!(l, IconLine::Group(..))).map(|(i, _)| i).collect();
        let shape = Shape { lines: lines.len(), per_line, headings, heights };
        let mut pending = self.pending.take();
        let cursor_drawn = self.cursor_drawn.take();
        if *self.shape.borrow() != shape {
            let follow_cursor = pending.is_none() && cursor_drawn.is_some_and(|line| self.shows_line(line));
            let top = self.state.logical_scroll_top();
            self.state.reset_with_uniform_height(lines.len(), heights.tiles);
            self.state.scroll_to(top);
            *self.shape.borrow_mut() = shape;
            if follow_cursor {
                pending = cursor_line().map(|line| (line, ScrollStrategy::Nearest));
            }
        }
        if let Some((line, strategy)) = pending {
            self.scroll_now(line, strategy);
        }
    }

    /// Notes that the cursor tile is drawn in `line`.
    pub(crate) fn cursor_drawn_in(&self, line: usize) {
        self.cursor_drawn.set(Some(line));
    }

    /// Whether `line` lay at least partly in the viewport at the last layout.
    fn shows_line(&self, line: usize) -> bool {
        let viewport = self.state.viewport_bounds();
        self.state.bounds_for_item(line).is_some_and(|b| b.bottom() > viewport.top() && b.top() < viewport.bottom())
    }

    pub(crate) fn scroll_to_line(&self, line: usize, strategy: ScrollStrategy) {
        self.pending.set(Some((line, strategy)));
    }

    /// Scrolls by line index and the known line heights: the list's own pixel sums count lines it has not drawn yet
    /// at a guess.
    fn scroll_now(&self, line: usize, strategy: ScrollStrategy) {
        let viewport = self.viewport_height();
        let top = match strategy {
            ScrollStrategy::Center => self.top_with_room_above(line, (viewport - self.line_height(line)) / 2.),
            ScrollStrategy::Top => ListOffset { item_ix: line, offset_in_item: px(0.) },
            _ => {
                let top = self.state.logical_scroll_top();
                if viewport <= px(0.) || line < top.item_ix || (line == top.item_ix && top.offset_in_item > px(0.)) {
                    ListOffset { item_ix: line, offset_in_item: px(0.) }
                } else if self.bottom_below(top, line, viewport) {
                    self.top_with_room_above(line + 1, viewport)
                } else {
                    return;
                }
            }
        };
        self.state.scroll_to(top);
    }

    /// The scroll top that leaves `room` above the top of `line` (or starts at the first line).
    fn top_with_room_above(&self, mut line: usize, mut room: Pixels) -> ListOffset {
        while room > px(0.) && line > 0 {
            line -= 1;
            let height = self.line_height(line);
            if height >= room {
                return ListOffset { item_ix: line, offset_in_item: height - room };
            }
            room -= height;
        }
        ListOffset { item_ix: line, offset_in_item: px(0.) }
    }

    /// Whether the bottom of `line` lies below a viewport of `viewport` that starts at `top`.
    fn bottom_below(&self, top: ListOffset, line: usize, viewport: Pixels) -> bool {
        let mut bottom = -top.offset_in_item;
        for i in top.item_ix..=line {
            bottom += self.line_height(i);
            if bottom > viewport {
                return true;
            }
        }
        false
    }

    /// The height of the list's viewport at its last layout (0 before one).
    pub(crate) fn viewport_height(&self) -> Pixels {
        self.state.viewport_bounds().size.height
    }

    /// The height of `line` in the current layout: as measured once drawn (a clipboard mark makes a line taller),
    /// else the known height of its kind.
    pub(crate) fn line_height(&self, line: usize) -> Pixels {
        if let Some(bounds) = self.state.bounds_for_item(line) {
            return bounds.size.height;
        }
        let shape = self.shape.borrow();
        if shape.headings.contains(&line) { shape.heights.heading } else { shape.heights.tiles }
    }
}

/// The heights of the icon view's lines: a group heading, and a line of tiles without a clipboard mark.
#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) struct LineHeights {
    pub(crate) heading: Pixels,
    pub(crate) tiles: Pixels,
}

/// The handle that scrolls a tab's cursor row into view: the icon list, or the uniform list of the list and
/// columns views.
pub(crate) enum TabScroll {
    Uniform(UniformListScrollHandle),
    Icons(Rc<IconList>),
}

impl TabScroll {
    pub(crate) fn scroll_to_item(&self, ix: usize, strategy: ScrollStrategy) {
        match self {
            Self::Uniform(handle) => handle.scroll_to_item(ix, strategy),
            Self::Icons(list) => list.scroll_to_line(ix, strategy),
        }
    }
}

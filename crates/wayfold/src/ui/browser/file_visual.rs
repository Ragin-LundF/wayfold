//! File visuals in rows and tiles (R7): the folder illustration and a page with the file's extension label.

use crate::ui::browser::entry_icon;
use crate::ui::shell::theme::Palette;
use gpui_kit::base::TestTextExt as _;
use gpui_kit::component::{Sizable as _, h_flex};
use gpui_kit::*;
use std::sync::Arc;
use wayfold_core::fs::{Entry, Kind};

/// Full-colour SVGs: `img` renders them as RGBA (`svg()` would paint a one-colour mask).
const FOLDER: &str = "illustrations/folder.svg";
const PAGE: &str = "illustrations/page.svg";

/// The visual of `e` in a square of `size` pt: an image file's `thumbnail` once decoded, the folder illustration, a
/// page with its extension label, or the symlink glyph, so a link stays apart from what it points to.
pub fn entry_visual(e: &Entry, size: f32, thumbnail: Option<Arc<RenderImage>>, p: &Palette) -> AnyElement {
    let slot = div().flex_none().size(px(size));
    if let Some(image) = thumbnail {
        let name = e.name.to_string_lossy().into_owned();
        // A square layout box: `img` lays out with the picture's own aspect ratio unless one is set, which made a
        // portrait page taller than the slot, over the name below (T-544). `Contain` keeps the picture's aspect.
        let picture =
            img(image).size_full().aspect_square().object_fit(ObjectFit::Contain).debug_selector(move || format!("thumbnail-{name}"));
        return slot.child(picture).into_any_element();
    }
    match e.kind {
        Kind::Dir => slot.child(img(FOLDER).size_full()).into_any_element(),
        Kind::Symlink { to_dir, .. } => {
            let glyph = entry_icon(e).with_size(px(size * 0.8));
            slot.flex().items_center().justify_center().child(glyph.text_color(if to_dir { p.accent } else { p.muted })).into_any_element()
        }
        Kind::File | Kind::Other => slot.relative().child(img(PAGE).size_full()).children(extension_label(e, size)).into_any_element(),
    }
}

/// The page's label, e.g. "PDF": native text, so it stays sharp at every size. Files without an extension get none.
fn extension_label(e: &Entry, size: f32) -> Option<Div> {
    let ext = e.extension();
    if ext.is_empty() {
        return None;
    }
    let label: SharedString = ext.chars().take(4).collect::<String>().to_uppercase().into();
    let text = size * 0.3;
    let pill = div()
        .px(px(text * 0.3))
        .rounded(px(2.))
        .bg(label_color(e))
        .text_color(gpui_kit::white())
        .text_size(px(text))
        .line_height(px(text * 1.2))
        .font_weight(FontWeight::BOLD)
        .child(label.clone())
        .test_text(label);
    // The pill may overhang the narrow page, as on macOS document icons.
    Some(h_flex().absolute().left(px(-size)).right(px(-size)).bottom(px(size * 0.14)).justify_center().child(pill))
}

/// PDF red, archives ochre, all others slate (R7). The page is white in every theme, so the colours are fixed;
/// each keeps 4.5:1 with the white label text.
fn label_color(e: &Entry) -> Hsla {
    let [pdf, archive, other] = LABEL_COLORS;
    rgb(match e.kind_label() {
        "PDF" => pdf,
        "Archive" => archive,
        _ => other,
    })
    .into()
}

const LABEL_COLORS: [u32; 3] = [0xb42318, 0x8a5a00, 0x4a5568];

#[cfg(test)]
mod tests {
    use super::LABEL_COLORS;
    use wayfold_core::color::contrast_ratio;

    #[test]
    fn every_label_colour_keeps_white_text_readable() {
        for c in LABEL_COLORS {
            assert!(contrast_ratio(c, 0xffffff) >= 4.5, "{c:06x}");
        }
    }
}

//! The app's asset source: our own assets (TH-04) first, then the bundled Lucide catalog.
//! Everything is compiled into the binary, so the app never reads `design/` or the Cargo cache.

use std::borrow::Cow;

use crate::app::settings_model::Theme;
use gpui_kit::assets::AllAssets;
use gpui_kit::{AssetSource, Result, SharedString};

/// Asset path and bytes. `art/folds.svg` is the master the JPEGs are baked from by
/// `scripts/render-artwork.sh`; it is not needed at run time.
const OWN: &[(&str, &[u8])] = &[
    ("mark.svg", include_bytes!("../assets/mark.svg")),
    ("illustrations/folder.svg", include_bytes!("../assets/illustrations/folder.svg")),
    ("illustrations/page.svg", include_bytes!("../assets/illustrations/page.svg")),
    ("illustrations/contours-a.svg", include_bytes!("../assets/illustrations/contours-a.svg")),
    ("illustrations/contours-b.svg", include_bytes!("../assets/illustrations/contours-b.svg")),
    ("art/glacier.jpg", include_bytes!("../assets/art/glacier.jpg")),
    ("art/ink.jpg", include_bytes!("../assets/art/ink.jpg")),
    ("art/linen.jpg", include_bytes!("../assets/art/linen.jpg")),
    ("art/jade.jpg", include_bytes!("../assets/art/jade.jpg")),
    ("art/dusk.jpg", include_bytes!("../assets/art/dusk.jpg")),
    ("art/graphite.jpg", include_bytes!("../assets/art/graphite.jpg")),
];

/// The window background artwork of a theme (TH-05), one JPEG per theme (TH-Q19).
pub fn artwork(theme: Theme) -> &'static str {
    match theme {
        Theme::Glacier => "art/glacier.jpg",
        Theme::Ink => "art/ink.jpg",
        Theme::Linen => "art/linen.jpg",
        Theme::Jade => "art/jade.jpg",
        Theme::Dusk => "art/dusk.jpg",
        Theme::Graphite => "art/graphite.jpg",
    }
}

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match OWN.iter().find(|(name, _)| *name == path) {
            Some((_, bytes)) => Ok(Some(Cow::Borrowed(bytes))),
            None => AllAssets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut names = AllAssets.list(path)?;
        names.extend(OWN.iter().filter(|(name, _)| name.starts_with(path)).map(|(name, _)| SharedString::new_static(name)));
        Ok(names)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loads(path: &str) -> bool {
        Assets.load(path).ok().flatten().is_some_and(|bytes| !bytes.is_empty())
    }

    #[test]
    fn every_theme_has_its_artwork() {
        for theme in Theme::ALL {
            let path = artwork(theme);
            assert!(loads(path), "missing {path}");
        }
    }

    #[test]
    fn own_assets_load_and_are_listed() {
        for (path, _) in OWN {
            assert!(loads(path), "missing {path}");
        }
        let own_illustrations = OWN.iter().filter(|(name, _)| name.starts_with("illustrations/")).count();
        assert_eq!(Assets.list("illustrations/").unwrap().len(), own_illustrations);
    }

    /// The file rows draw the illustrations with `img`, which must keep their colours (`svg()` paints a mask).
    #[test]
    fn illustrations_render_in_colour_through_img() {
        let renderer = gpui_kit::SvgRenderer::new(std::sync::Arc::new(Assets));
        for path in ["illustrations/folder.svg", "illustrations/page.svg"] {
            let image = renderer.render_single_frame(&Assets.load(path).unwrap().unwrap(), 1.).expect(path);
            let coloured = image.as_bytes(0).unwrap().chunks(4).any(|bgra| bgra[3] == 255 && (bgra[0] != bgra[1] || bgra[1] != bgra[2]));
            assert!(coloured, "{path} renders without colour");
        }
    }

    /// The glyphs of the design guide's placement table (section 2, "Interface glyphs").
    #[test]
    fn lucide_glyphs_of_the_new_ui_fall_back_to_the_bundle() {
        let glyphs = "panel-left chevron-down search columns-2 panel-right palette ellipsis folder x plus layout-grid \
            list columns-3 list-filter chevron-left chevron-right pencil sliders-horizontal chart-pie settings keyboard \
            folder-plus tags command terminal maximize-2 info pin pin-off scan layers";
        for glyph in glyphs.split_whitespace() {
            assert!(loads(&format!("icons/{glyph}.svg")), "missing icon {glyph}");
        }
        assert!(Assets.load("icons/no-such-glyph.svg").is_err());
    }
}

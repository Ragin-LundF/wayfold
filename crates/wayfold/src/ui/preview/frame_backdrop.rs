//! TH-21 (R16, design guide "Frame"): a soft glow of the staged image behind Frame's stage. It is derived from the
//! row thumbnail (96 px) on the thumbnails pool: scaled down to a few pixels and blurred there, then stretched by the
//! GPU, so the UI thread never blurs. Shown only over the background artwork, like the prototype's `.stage:before`.

use crate::ui::browser::thumbnails::ThumbKey;
use crate::ui::shell::workspace::Workspace;
use gpui_kit::*;
use image::{Frame, RgbaImage, imageops};
use std::sync::Arc;
use wayfold_core::fs::Entry;
use wayfold_core::pool;

/// Width of the blurred image in pixels; the GPU's linear scaling does the rest of the softening.
const BACKDROP_PX: u32 = 24;
const BLUR_SIGMA: f32 = 2.;

pub(crate) struct Backdrop {
    key: ThumbKey,
    image: Option<Arc<RenderImage>>,
    /// Dropped with a newer backdrop, which drops the blur's result.
    _task: Task<()>,
}

impl Workspace {
    /// The backdrop of `e`, once its thumbnail and then its blur are done; asks for both on the way.
    pub(crate) fn frame_backdrop(&mut self, e: &Entry, cx: &mut Context<Self>) -> Option<Arc<RenderImage>> {
        let key = (e.path.clone(), e.modified, e.size);
        if let Some(backdrop) = self.backdrop.as_ref().filter(|b| b.key == key) {
            return backdrop.image.clone();
        }
        let thumb = self.thumbnail(e, cx)?;
        if let Some(old) = self.backdrop.take().and_then(|b| b.image) {
            // Deferred: inside a window's update `drop_image` cannot reach that window's atlas.
            cx.defer(move |cx| cx.drop_image(old, None));
        }
        let size = thumb.size(0);
        let bytes = thumb.as_bytes(0).map(<[u8]>::to_vec);
        let (width, height) = (u32::try_from(size.width.0).unwrap_or(0), u32::try_from(size.height.0).unwrap_or(0));
        let fut = pool::thumbnails().run(move || soften(bytes?, width, height));
        let task = cx.spawn({
            let key = key.clone();
            async move |this, cx| {
                let Some(Some(pixels)) = fut.await else { return };
                let image = Arc::new(RenderImage::new(vec![Frame::new(pixels)]));
                this.update(cx, |w, cx| match &mut w.backdrop {
                    Some(b) if b.key == key => {
                        b.image = Some(image);
                        cx.notify();
                    }
                    _ => cx.drop_image(image, None),
                })
                .ok();
            }
        });
        self.backdrop = Some(Backdrop { key, image: None, _task: task });
        None
    }
}

/// The thumbnail's pixels (BGRA, kept as they are) scaled down and blurred.
fn soften(pixels: Vec<u8>, width: u32, height: u32) -> Option<RgbaImage> {
    if width == 0 || height == 0 {
        return None;
    }
    let thumb = RgbaImage::from_raw(width, height, pixels)?;
    let small_h = (BACKDROP_PX * height / width).max(1);
    let small = imageops::resize(&thumb, BACKDROP_PX, small_h, imageops::FilterType::Triangle);
    Some(imageops::blur(&small, BLUR_SIGMA))
}

/// Behind a stage `stage`: the backdrop over its top three quarters, faint, as in the prototype.
pub(crate) fn behind(stage: AnyElement, backdrop: Option<Arc<RenderImage>>) -> AnyElement {
    let Some(image) = backdrop else { return stage };
    div()
        .relative()
        .w_full()
        .child(
            img(image)
                .debug_selector(|| "frame-backdrop".into())
                .absolute()
                .top_0()
                .left_0()
                .w_full()
                .h(relative(0.75))
                .rounded(px(12.))
                .opacity(0.37),
        )
        .child(stage)
        .into_any_element()
}

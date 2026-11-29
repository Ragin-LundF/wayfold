//! 3D models in the preview (T-252): ModelIO reads the file (STL, OBJ, PLY, USD) on a worker into a
//! SceneKit scene, which shows in Apple's own `SCNView`. The user rotates (drag), zooms (scroll or
//! pinch) and pans with SceneKit's built-in camera control.
//!
//! The scene is prepared off the main thread: the model is centered, scaled to a unit sphere so one
//! fixed camera fits every model; an STL (Z-up, no materials) is also turned upright and painted a
//! neutral grey.
//!
//! Ownership: both types hold `Retained` (+1) references and release them on drop. Dropping the view
//! detaches its scene, so the model's memory goes with it.

use crate::pool::CancelToken;
use objc2::rc::Retained;
use objc2::{AnyThread as _, MainThreadMarker};
use objc2_app_kit::NSColor;
use objc2_foundation::NSURL;
use objc2_model_io::MDLAsset;
use objc2_scene_kit::{
    SCNBoundingVolume as _, SCNCamera, SCNCameraProjectionDirection, SCNLightingModelBlinn, SCNNode, SCNScene, SCNSceneRenderer as _,
    SCNTransaction, SCNVector3, SCNView,
};
use std::ffi::c_void;
use std::path::Path;
use std::ptr::NonNull;
use std::sync::{Mutex, PoisonError};

/// Larger files are refused (shown as a normal preview): ModelIO and SceneKit each keep a full copy
/// of the mesh in memory, and reading takes seconds.
pub const MAX_MODEL_BYTES: u64 = 200 * 1024 * 1024;

/// The camera's distance from the model's center, in units of the model's bounding-sphere radius:
/// the whole model fits SceneKit's default 60° field of view (1 / sin 30° = 2) with a margin, on the
/// axis the field of view applies to (see `projection_direction`).
const CAMERA_DISTANCE: f64 = 2.3;

/// One model parse at a time: arrowing through big files would otherwise parse several at once, each
/// holding its whole mesh in memory.
static OPENING: Mutex<()> = Mutex::new(());

/// The colour of an STL model.
const NEUTRAL_GREY: f64 = 0.62;

/// A model SceneKit can show, prepared for the preview.
pub struct ModelScene {
    scene: Retained<SCNScene>,
    camera: Retained<SCNNode>,
}

// SAFETY: SceneKit lets a scene be built on a background thread as long as no renderer shows it
// meanwhile (Apple's own pattern for loading scenes). Built on a worker, then handed whole to the
// main thread, with no use on two threads at once. Not `Sync` on purpose.
unsafe impl Send for ModelScene {}

impl ModelScene {
    /// Reads `path` unless `cancel` fires while it waits for an earlier open. Blocking (parses the
    /// whole file); call on a worker.
    pub fn open(path: &Path, cancel: &CancelToken) -> Result<Self, String> {
        let _one_at_a_time = OPENING.lock().unwrap_or_else(PoisonError::into_inner);
        if cancel.is_cancelled() {
            return Err("Not wanted any more".into());
        }
        let asset = read_asset(path)?;
        let is_stl = path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("stl"));
        Self::from_asset(&asset, is_stl)
    }

    fn from_asset(asset: &MDLAsset, is_stl: bool) -> Result<Self, String> {
        // SAFETY: a live asset; the new scene is shown by no renderer yet.
        let scene = unsafe { SCNScene::sceneWithMDLAsset(asset) };
        let camera = frame_model(&scene, is_stl)?;
        Ok(Self { scene, camera })
    }
}

fn read_asset(path: &Path) -> Result<Retained<MDLAsset>, String> {
    let len = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if len > MAX_MODEL_BYTES {
        return Err("Too big for a 3D preview".into());
    }
    let url = NSURL::from_file_path(path).ok_or("Invalid model path")?;
    // SAFETY: `url` is a valid file URL. A file ModelIO cannot parse gives an empty asset.
    let asset = unsafe { MDLAsset::initWithURL(MDLAsset::alloc(), &url) };
    // SAFETY: a plain property read on a live asset.
    if unsafe { asset.count() } == 0 {
        return Err("No model in this file".into());
    }
    Ok(asset)
}

/// The axis SceneKit's field of view applies to: the narrower one, so the model fits both ways.
fn projection_direction(width: f64, height: f64) -> SCNCameraProjectionDirection {
    if width < height { SCNCameraProjectionDirection::Horizontal } else { SCNCameraProjectionDirection::Vertical }
}

/// Moves the scene's content under a node that centers and scales it (an STL also turned upright and
/// painted grey), and adds a camera looking at it; returns the camera's node.
fn frame_model(scene: &SCNScene, is_stl: bool) -> Result<Retained<SCNNode>, String> {
    // SAFETY: plain SceneKit calls on a scene no renderer shows (see `ModelScene::open`). The changes
    // go into one explicit transaction: a worker thread has no run loop to commit an implicit one.
    unsafe {
        SCNTransaction::begin();
        let framed = place_model_and_camera(scene, is_stl);
        SCNTransaction::commit();
        framed
    }
}

/// The body of `frame_model`, inside its transaction.
fn place_model_and_camera(scene: &SCNScene, is_stl: bool) -> Result<Retained<SCNNode>, String> {
    // SAFETY: see `frame_model`.
    unsafe {
        let root = scene.rootNode();
        let (mut min, mut max) = (SCNVector3 { x: 0., y: 0., z: 0. }, SCNVector3 { x: 0., y: 0., z: 0. });
        let has_bounds = root.getBoundingBoxMin_max(&mut min, &mut max);
        let (dx, dy, dz) = (max.x - min.x, max.y - min.y, max.z - min.z);
        let radius = (dx * dx + dy * dy + dz * dz).sqrt() / 2.;
        if !has_bounds || !radius.is_finite() || radius <= 0. {
            return Err("No model in this file".into());
        }
        let model = SCNNode::node();
        for child in root.childNodes() {
            child.removeFromParentNode();
            model.addChildNode(&child);
        }
        model.setPosition(SCNVector3 { x: -(min.x + max.x) / 2., y: -(min.y + max.y) / 2., z: -(min.z + max.z) / 2. });
        let upright = SCNNode::node();
        upright.setScale(SCNVector3 { x: 1. / radius, y: 1. / radius, z: 1. / radius });
        if is_stl {
            paint_grey(&model);
            // Z-up (CAD and slicers) to SceneKit's Y-up: the model stands instead of lying.
            upright.setEulerAngles(SCNVector3 { x: -std::f64::consts::FRAC_PI_2, y: 0., z: 0. });
        }
        upright.addChildNode(&model);
        root.addChildNode(&upright);

        let camera = SCNCamera::camera();
        camera.setAutomaticallyAdjustsZRange(true);
        let camera_node = SCNNode::node();
        camera_node.setCamera(Some(&camera));
        camera_node.setPosition(SCNVector3 { x: 0., y: 0., z: CAMERA_DISTANCE });
        root.addChildNode(&camera_node);
        Ok(camera_node)
    }
}

/// Paints every geometry under `node` a matte neutral grey: ModelIO gives an STL, which has no
/// materials, a white physically based one that looks flat under the view's default light.
fn paint_grey(node: &SCNNode) {
    // SAFETY: plain SceneKit calls on a scene no renderer shows (see `ModelScene::open`).
    unsafe {
        if let Some(geometry) = node.geometry() {
            let grey = NSColor::colorWithSRGBRed_green_blue_alpha(NEUTRAL_GREY, NEUTRAL_GREY, NEUTRAL_GREY, 1.);
            for material in geometry.materials() {
                material.setLightingModelName(SCNLightingModelBlinn);
                material.diffuse().setContents(Some(grey.as_ref()));
            }
        }
        for child in node.childNodes() {
            paint_grey(&child);
        }
    }
}

/// SceneKit's view for one model, with camera control and default lighting.
pub struct ModelView(Retained<SCNView>);

impl ModelView {
    /// A view of `model` on the theme background `rgb` (0–1 sRGB). `None` off the main thread:
    /// AppKit views exist on the main thread only (tests run on other threads).
    pub fn new(model: ModelScene, rgb: [f64; 3]) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        // SAFETY: `mtm` proves the main thread; the view is set up by plain property writes, and the
        // scene and camera come whole from `ModelScene` (no other thread holds them).
        let view = unsafe {
            let view = SCNView::new(mtm);
            view.setBackgroundColor(&NSColor::colorWithSRGBRed_green_blue_alpha(rgb[0], rgb[1], rgb[2], 1.));
            view.setAutoenablesDefaultLighting(true);
            view.setAllowsCameraControl(true);
            view.setScene(Some(&model.scene));
            view.setPointOfView(Some(&model.camera));
            view
        };
        Some(Self(view))
    }

    /// Fits the model to a view `width` × `height` points: the field of view goes on the narrower
    /// axis, so a tall, narrow side pane does not clip a wide model left and right.
    pub fn fit(&self, width: f64, height: f64) {
        let direction = projection_direction(width, height);
        // SAFETY: main thread (see `Drop`); plain property reads and a write on the live camera.
        unsafe {
            let Some(camera) = self.0.pointOfView().and_then(|node| node.camera()) else { return };
            if camera.projectionDirection() != direction {
                camera.setProjectionDirection(direction);
            }
        }
    }

    /// The `NSView` pointer, for a host that embeds it in a window (it retains the view itself).
    pub fn as_ns_view(&self) -> NonNull<c_void> {
        NonNull::from(&*self.0).cast()
    }
}

impl Drop for ModelView {
    /// Lets the scene go now: the host may keep the view alive a little longer (autorelease, detach).
    fn drop(&mut self) {
        // SAFETY: `self` exists only on the main thread (see `new`) and is not `Send`.
        unsafe { self.0.setScene(None) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tetrahedron lying on the XY plane with its tip up in Z, as CAD exports it.
    const TETRAHEDRON: &str = "solid tip
facet normal 0 0 -1
 outer loop
  vertex 0 0 0
  vertex 10 0 0
  vertex 0 10 0
 endloop
endfacet
facet normal 0 -1 0
 outer loop
  vertex 0 0 0
  vertex 0 0 20
  vertex 10 0 0
 endloop
endfacet
facet normal -1 0 0
 outer loop
  vertex 0 0 0
  vertex 0 10 0
  vertex 0 0 20
 endloop
endfacet
facet normal 1 1 1
 outer loop
  vertex 10 0 0
  vertex 0 0 20
  vertex 0 10 0
 endloop
endfacet
endsolid tip
";

    /// The bounds of everything in the scene, in scene coordinates.
    fn scene_bounds(model: &ModelScene) -> (SCNVector3, SCNVector3) {
        let zero = SCNVector3 { x: 0., y: 0., z: 0. };
        let (mut min, mut max) = (zero, zero);
        // SAFETY: a plain read on a scene no renderer shows.
        assert!(unsafe { model.scene.rootNode().getBoundingBoxMin_max(&mut min, &mut max) });
        (min, max)
    }

    #[test]
    fn an_ascii_stl_opens_centered_upright_and_unit_sized() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("tip.STL");
        std::fs::write(&path, TETRAHEDRON).unwrap();

        let model = ModelScene::open(&path, &CancelToken::new()).expect("a valid STL opens");
        let (min, max) = scene_bounds(&model);
        // The unit is half the diagonal of the 10 × 10 × 20 box; its 20 (Z) now runs along Y (up).
        let r = (10f64 * 10. + 10. * 10. + 20. * 20.).sqrt() / 2.;
        let expected = [(-5. / r, 5. / r), (-10. / r, 10. / r), (-5. / r, 5. / r)];
        for ((lo, hi), (want_lo, want_hi)) in [(min.x, max.x), (min.y, max.y), (min.z, max.z)].into_iter().zip(expected) {
            assert!((lo - want_lo).abs() < 1e-3 && (hi - want_hi).abs() < 1e-3, "bounds {min:?} … {max:?}");
        }
        // Upright, not upside down: the tip (Z = 20 in the file) points up.
        let tip = scene_position(&model, SCNVector3 { x: 0., y: 0., z: 20. });
        assert!((tip.y - 10. / r).abs() < 1e-3, "tip at {tip:?}");
    }

    /// Where the mesh point `p` (file coordinates) ends up in the scene.
    fn scene_position(model: &ModelScene, p: SCNVector3) -> SCNVector3 {
        // SAFETY: plain reads on a scene no renderer shows. Root → upright → model → the mesh's node.
        unsafe {
            let root = model.scene.rootNode();
            let mut node = root.clone();
            for _ in 0..3 {
                node = node.childNodes().firstObject().expect("the framing nodes");
            }
            node.convertPosition_toNode(p, Some(&root))
        }
    }

    #[test]
    fn an_open_cancelled_while_waiting_for_another_does_not_parse() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("tip.stl");
        std::fs::write(&path, TETRAHEDRON).unwrap();
        let cancel = CancelToken::new();

        let earlier_open = OPENING.lock().unwrap();
        let waiting = std::thread::spawn({
            let cancel = cancel.clone();
            move || ModelScene::open(&path, &cancel).err()
        });
        cancel.cancel();
        drop(earlier_open);

        assert_eq!(waiting.join().unwrap().as_deref(), Some("Not wanted any more"));
    }

    #[test]
    fn dropping_a_model_releases_it() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("tip.stl");
        std::fs::write(&path, TETRAHEDRON).unwrap();

        let (scene, asset) = objc2::rc::autoreleasepool(|_| {
            let asset = read_asset(&path).unwrap();
            let model = ModelScene::from_asset(&asset, true).unwrap();
            let weak = (objc2::rc::Weak::from_retained(&model.scene), objc2::rc::Weak::from_retained(&asset));
            drop((model, asset));
            weak
        });

        assert!(scene.load().is_none(), "the scene is still alive");
        assert!(asset.load().is_none(), "the asset is still alive");
    }

    #[test]
    fn the_field_of_view_goes_on_the_narrower_axis() {
        assert_eq!(projection_direction(300., 800.), SCNCameraProjectionDirection::Horizontal);
        assert_eq!(projection_direction(800., 300.), SCNCameraProjectionDirection::Vertical);
        assert_eq!(projection_direction(500., 500.), SCNCameraProjectionDirection::Vertical);
    }

    #[test]
    fn broken_empty_and_missing_files_are_refused() {
        let t = tempfile::tempdir().unwrap();
        let broken = t.path().join("broken.stl");
        std::fs::write(&broken, b"not really a model").unwrap();
        let empty = t.path().join("empty.stl");
        std::fs::write(&empty, b"").unwrap();

        assert_eq!(ModelScene::open(&broken, &CancelToken::new()).err().as_deref(), Some("No model in this file"));
        assert_eq!(ModelScene::open(&empty, &CancelToken::new()).err().as_deref(), Some("No model in this file"));
        assert!(ModelScene::open(&t.path().join("missing.stl"), &CancelToken::new()).is_err());
    }

    #[test]
    fn files_above_the_cap_are_refused_unread() {
        let t = tempfile::tempdir().unwrap();
        let huge = t.path().join("huge.stl");
        // Sparse: no disk space is used.
        std::fs::File::create(&huge).unwrap().set_len(MAX_MODEL_BYTES + 1).unwrap();

        assert_eq!(ModelScene::open(&huge, &CancelToken::new()).err().as_deref(), Some("Too big for a 3D preview"));
    }
}

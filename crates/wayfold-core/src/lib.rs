//! Wayfold core: everything that does not need GPUI. The UI crate renders snapshots of
//! state built from these types and never performs I/O itself.

pub mod archive;
pub mod color;
pub mod compare;
pub mod diskusage;
pub mod frecency;
pub mod fs;
pub mod net;
pub mod ops;
pub mod overview;
pub mod path_text;
pub mod platform;
pub mod pool;
pub mod preview;
pub mod search;
pub mod servers;
pub mod shelf;
pub mod storage;
pub mod terminal;

//! Wayfold core: everything that does not need GPUI. The UI crate renders snapshots of
//! state built from these types and never performs I/O itself.

pub mod archive;
pub mod background;
pub mod changes;
pub mod checksum;
pub mod color;
pub mod compare;
pub mod diskusage;
pub mod duplicates;
pub mod frecency;
pub mod fs;
pub mod git;
pub mod net;
pub mod ops;
pub mod overview;
pub mod path_text;
pub mod perms;
pub mod platform;
pub mod pool;
pub mod preview;
pub mod search;
pub mod servers;
pub mod sftp;
pub mod shelf;
pub mod storage;
pub mod terminal;

//! Wayfold core: everything that does not need GPUI. The UI crate renders snapshots of
//! state built from these types and never performs I/O itself.

pub mod archive;
pub mod changes;
pub mod color;
pub mod fs;
pub mod git;
pub mod ops;
pub mod path_text;
pub mod perms;
pub mod platform;
pub mod pool;
pub mod preview;
pub mod remote;
pub mod search;
pub mod sftp;
pub mod store;
pub mod terminal;
pub mod tools;

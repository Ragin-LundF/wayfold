//! Read-only filesystem access: entries, progressive listing, volumes, watching.
//!
//! Remote (SFTP) locations are virtual paths under `/.wayfold-sftp/<id>/` (see [`virtual_path`]). Only
//! [`list_dir`] and [`stat_entry`] route them to their connection; any other `std::fs` use on a virtual
//! path fails with `NotFound`, so features that need a local file must be switched off for them.

pub mod cloud;
mod list;
mod resolve;
pub mod size;
pub mod tags;
mod vfs;
mod volumes;

pub use list::{BATCH, list_dir, stat_entry};
pub use resolve::resolve_links;
pub use vfs::{
    FileSystem, Meta, NewFile, connected_fs, display_path, is_virtual, parent_dir, register_remote, same_connection, split_virtual,
    unregister_remote, virtual_path,
};
pub use volumes::{
    Mount, free_space_at, free_spaces, is_mount_point, is_network_path, mount_at, mount_of, mounts, refresh_mounts, use_fixed_mounts,
};

use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::io;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    File,
    Dir,
    /// Symlink; `to_dir` is whether its (existing) target is a directory.
    Symlink {
        to_dir: bool,
        broken: bool,
    },
    Other,
}

/// Hidden and system classification are independent filters (N04).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Visibility {
    Normal,
    /// Dot-prefixed name.
    Hidden,
    /// macOS `UF_HIDDEN` flag on a non-dot name (e.g. ~/Library, /private).
    System,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub name: OsString,
    pub kind: Kind,
    /// Logical size for files and symlinks; `None` for folders (computed on demand).
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
    pub visibility: Visibility,
    /// Stat failure, shown instead of hiding the entry.
    pub error: Option<String>,
    /// Finder tags (v0.3), read from `com.apple.metadata:_kMDItemUserTags`.
    pub tags: Vec<tags::Tag>,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        matches!(self.kind, Kind::Dir | Kind::Symlink { to_dir: true, .. })
    }

    pub fn display_name(&self) -> String {
        self.name.to_string_lossy().into_owned()
    }

    /// Extension in lowercase, empty when none.
    pub fn extension(&self) -> String {
        self.path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
    }

    /// Short human kind label for the Kind column.
    pub fn kind_label(&self) -> &'static str {
        match self.kind {
            Kind::Dir => "Folder",
            Kind::Symlink { broken: true, .. } => "Broken alias",
            Kind::Symlink { to_dir: true, .. } => "Folder alias",
            Kind::Symlink { .. } => "Alias",
            Kind::Other => "Special",
            Kind::File => kind_for_extension(&self.extension()),
        }
    }
}

pub fn kind_for_extension(ext: &str) -> &'static str {
    match ext {
        "md" | "markdown" => "Markdown",
        "pdf" => "PDF",
        "html" | "htm" => "HTML",
        "csv" | "tsv" => "CSV",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tiff" | "heic" | "svg" => "Image",
        "zip" | "tar" | "gz" | "tgz" | "zst" | "7z" | "rar" | "xz" | "bz2" => "Archive",
        "rs" | "kt" | "java" | "js" | "ts" | "py" | "c" | "h" | "cpp" | "go" | "swift" | "sh" | "toml" | "json" | "yaml" | "yml"
        | "xml" | "css" => "Code",
        "txt" | "log" | "" => "Text",
        "app" => "Application",
        "dmg" | "iso" => "Disk image",
        "mp3" | "wav" | "flac" | "m4a" | "aac" => "Audio",
        "mp4" | "mov" | "mkv" | "avi" | "webm" => "Video",
        _ => "Document",
    }
}

/// Unit base of formatted sizes: 1000 (KB, like Finder) or 1024 (KiB).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SizeBase {
    #[default]
    Decimal,
    Binary,
}

/// Process-wide base for `format_size`; set only by the app's settings.
static BINARY_SIZES: AtomicBool = AtomicBool::new(false);

pub fn set_size_base(base: SizeBase) {
    BINARY_SIZES.store(base == SizeBase::Binary, Ordering::Relaxed);
}

pub fn size_base() -> SizeBase {
    if BINARY_SIZES.load(Ordering::Relaxed) { SizeBase::Binary } else { SizeBase::Decimal }
}

/// Human-readable size in the process-wide base (`set_size_base`).
pub fn format_size(n: u64) -> String {
    format_size_with(n, size_base())
}

/// Human-readable size: two decimals for giga, one for kilo and mega, plain bytes below kilo.
pub fn format_size_with(n: u64, base: SizeBase) -> String {
    let (k, [kilo, mega, giga]) = match base {
        SizeBase::Decimal => (1000.0, ["KB", "MB", "GB"]),
        SizeBase::Binary => (1024.0, ["KiB", "MiB", "GiB"]),
    };
    let f = n as f64;
    if f >= k * k * k {
        format!("{:.2} {giga}", f / (k * k * k))
    } else if f >= k * k {
        format!("{:.1} {mega}", f / (k * k))
    } else if f >= k {
        format!("{:.1} {kilo}", f / k)
    } else {
        format!("{n} B")
    }
}

/// Opens a regular file for reading; anything else is `InvalidInput`.
pub(crate) fn open_regular(path: &Path) -> io::Result<std::fs::File> {
    // O_NONBLOCK: a FIFO swapped in after the caller's checks opens at once instead of waiting for a
    // writer, and the type check below refuses it. Regular files ignore the flag.
    let f = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(path)?;
    if !f.metadata()?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a regular file"));
    }
    Ok(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_size_follows_the_process_base() {
        // The only test that sets the process-wide base; it is reset before the asserts below.
        set_size_base(SizeBase::Binary);
        let binary = format_size(1536);
        set_size_base(SizeBase::Decimal);
        assert_eq!(binary, "1.5 KiB");
        assert_eq!(format_size(999), "999 B");
        assert_eq!(format_size(4200), "4.2 KB");
        assert_eq!(format_size(2_450_000), "2.5 MB");
        assert_eq!(format_size(8_500_000_000), "8.50 GB");
    }

    #[test]
    fn decimal_base_switches_units_at_powers_of_1000() {
        let d = |n| format_size_with(n, SizeBase::Decimal);
        assert_eq!([d(999), d(1000), d(1023), d(1024)], ["999 B", "1.0 KB", "1.0 KB", "1.0 KB"]);
        assert_eq!([d(1536), d(1_000_000), d(1 << 30)], ["1.5 KB", "1.0 MB", "1.07 GB"]);
    }

    #[test]
    fn binary_base_switches_units_at_powers_of_1024_with_iec_labels() {
        let b = |n| format_size_with(n, SizeBase::Binary);
        assert_eq!([b(999), b(1000), b(1023), b(1024)], ["999 B", "1000 B", "1023 B", "1.0 KiB"]);
        assert_eq!([b(1536), b(1_000_000), b(1 << 20), b(1 << 30)], ["1.5 KiB", "976.6 KiB", "1.0 MiB", "1.00 GiB"]);
    }
}

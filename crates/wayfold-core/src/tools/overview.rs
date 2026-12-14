//! RD-18: the data of the Overview page: folders to jump back into, files used lately and how full each
//! volume is. Functions that touch the disk block; the UI calls them on a worker.

use crate::fs::{Mount, format_size, is_network_path};
use crate::platform::spotlight;
use crate::pool::CancelToken;
use crate::store::frecency::Frecency;
use std::collections::HashSet;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Folder cards "Jump back in" shows at most.
pub const JUMP_BACK_IN: usize = 8;
/// Files "Recent files" shows at most.
pub const RECENT_FILES: usize = 12;
/// "Recent files" looks back this many days (RD-Q6).
pub const RECENT_DAYS: u32 = 7;
/// Spotlight hits read at most before sorting: bounds the date reads on a busy week.
const MAX_HITS: usize = 1000;

/// A file from "Recent files". `last_used` is `None` when its date cannot be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentFile {
    pub path: PathBuf,
    pub last_used: Option<SystemTime>,
}

/// Up to `limit` visited folders that still exist, the latest first and each once: the session's
/// `recents` (newest first) lead, the folder history fills up. Stats each local candidate until `limit`
/// exist; one on a network share counts as existing unchecked, so an offline share stalls nothing.
pub fn jump_back_in(recents: &[PathBuf], frecency: &Frecency, limit: usize) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    recents
        .iter()
        .map(PathBuf::as_path)
        .chain(frecency.latest_first())
        .filter(|p| seen.insert(*p) && (is_network_path(p) || p.is_dir()))
        .take(limit)
        .map(Path::to_path_buf)
        .collect()
}

/// The Spotlight query for files (not folders) last used within the past `days` days.
pub fn recent_files_query(days: u32) -> String {
    format!(r#"kMDItemLastUsedDate >= $time.today(-{days}) && kMDItemContentType != "public.folder""#)
}

/// The files under `home` used within the past `RECENT_DAYS` days, newest first, at most `RECENT_FILES`,
/// none inside hidden folders. Err when Spotlight is unavailable.
pub fn recent_files(home: &Path, cancel: &CancelToken) -> Result<Vec<RecentFile>, String> {
    let mut hits = Vec::new();
    spotlight::run(&recent_files_query(RECENT_DAYS), home, cancel, MAX_HITS, |batch| {
        hits.extend(batch);
        true
    })?;
    Ok(newest_shown(hits, home, last_used))
}

/// The `RECENT_FILES` newest of `hits` by `last_used` (undated last), leaving out those inside hidden
/// folders below `home`.
fn newest_shown(hits: Vec<PathBuf>, home: &Path, last_used: impl Fn(&Path) -> Option<SystemTime>) -> Vec<RecentFile> {
    let mut files: Vec<RecentFile> = hits
        .into_iter()
        .filter(|path| !in_hidden_folder(path, home))
        .map(|path| RecentFile { last_used: last_used(&path), path })
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.last_used));
    files.truncate(RECENT_FILES);
    files
}

fn in_hidden_folder(path: &Path, home: &Path) -> bool {
    let below_home = path.strip_prefix(home).unwrap_or(path);
    below_home
        .parent()
        .is_some_and(|folders| folders.components().any(|c| matches!(c, Component::Normal(name) if name.as_bytes().starts_with(b"."))))
}

/// When the file was last opened, from the date macOS keeps for Spotlight's `kMDItemLastUsedDate`:
/// a `timespec` (seconds, nanoseconds; little-endian) in the `com.apple.lastuseddate#PS` attribute.
fn last_used(path: &Path) -> Option<SystemTime> {
    let cpath = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut buf = [0u8; 16];
    // SAFETY: valid C strings and a buffer of the length passed; a larger value fails with ERANGE.
    let n = unsafe { libc::getxattr(cpath.as_ptr(), c"com.apple.lastuseddate#PS".as_ptr(), buf.as_mut_ptr().cast(), buf.len(), 0, 0) };
    if n != 16 {
        return None;
    }
    let (secs, nanos) = buf.split_at(8);
    let secs = u64::try_from(i64::from_le_bytes(secs.try_into().ok()?)).ok()?;
    let nanos = u32::try_from(i64::from_le_bytes(nanos.try_into().ok()?)).ok()?;
    UNIX_EPOCH.checked_add(Duration::new(secs, nanos))
}

/// How full `mount` is (0 empty, 1 full) and "412.00 GB free of 994.66 GB"; `None` when the volume
/// reports no sizes.
pub fn usage(mount: &Mount) -> Option<(f32, String)> {
    let (free, total) = (mount.free?, mount.total?);
    if total == 0 {
        return None;
    }
    let used = total.saturating_sub(free) as f64 / total as f64;
    Some((used as f32, format!("{} free of {}", format_size(free), format_size(total))))
}

/// NW-03: the Overview's heading for the local `hour` (0..24): "Good morning, Ada" from 5 to 11,
/// afternoon from 12 to 17, evening otherwise; without a name, no comma.
pub fn greeting(hour: u32, first_name: Option<&str>) -> String {
    let part = match hour {
        5..=11 => "morning",
        12..=17 => "afternoon",
        _ => "evening",
    };
    match first_name {
        Some(name) => format!("Good {part}, {name}"),
        None => format!("Good {part}"),
    }
}

/// The first word of an account's full name; `None` when it has none.
pub fn first_name(full: &str) -> Option<String> {
    full.split_whitespace().next().map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folders(root: &Path, names: &[&str]) -> Vec<PathBuf> {
        names
            .iter()
            .map(|n| {
                let p = root.join(n);
                std::fs::create_dir_all(&p).unwrap();
                p
            })
            .collect()
    }

    #[test]
    fn jump_back_in_puts_recents_first_then_history_once_each_and_skips_missing_folders() {
        let dir = tempfile::tempdir().unwrap();
        let [a, b, c, d] = folders(dir.path(), &["a", "b", "c", "d"]).try_into().unwrap();
        let gone = dir.path().join("gone");
        let mut history = Frecency::default();
        for p in [&a, &b, &gone, &c] {
            history.record(p);
        }

        let shown = jump_back_in(&[d.clone(), b.clone()], &history, JUMP_BACK_IN);

        assert_eq!(shown, [d, b, c, a]);
    }

    #[test]
    fn jump_back_in_stops_at_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let recents = folders(dir.path(), &["a", "b", "c"]);
        assert_eq!(jump_back_in(&recents, &Frecency::default(), 2), recents[..2]);
    }

    #[test]
    fn recent_files_query_asks_for_files_used_in_the_past_days() {
        assert_eq!(recent_files_query(7), r#"kMDItemLastUsedDate >= $time.today(-7) && kMDItemContentType != "public.folder""#);
    }

    #[test]
    fn recent_files_are_newest_first_capped_and_skip_hidden_folders() {
        let home = Path::new("/Users/someone");
        let day = |n: u64| UNIX_EPOCH + Duration::from_secs(n * 86_400);
        let mut hits: Vec<PathBuf> = (1..=13).map(|n| home.join(format!("Documents/f{n}.txt"))).collect();
        hits.push(home.join(".cache/newest.txt"));
        hits.push(home.join("Code/.git/HEAD"));
        hits.push(home.join("undated.txt"));
        let date = |p: &Path| {
            let name = p.file_stem()?.to_str()?;
            if name == "undated" { None } else { Some(day(name.trim_start_matches('f').parse().unwrap_or(99))) }
        };

        let shown: Vec<String> =
            newest_shown(hits, home, date).into_iter().map(|f| f.path.strip_prefix(home).unwrap().to_string_lossy().into_owned()).collect();

        let expected: Vec<String> = (2..=13).rev().map(|n| format!("Documents/f{n}.txt")).collect();
        assert_eq!(shown, expected, "hidden folders never show; f1 and the undated file fall off the cap");
    }

    #[test]
    fn last_used_reads_the_date_macos_keeps_for_spotlight() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("note.txt");
        std::fs::write(&file, "x").unwrap();
        assert_eq!(last_used(&file), None, "a file never opened has no date");

        let mut value = 1_700_000_000i64.to_le_bytes().to_vec();
        value.extend(500i64.to_le_bytes());
        let cpath = std::ffi::CString::new(file.as_os_str().as_bytes()).unwrap();
        // SAFETY: valid C strings and a buffer of the length passed.
        let r = unsafe { libc::setxattr(cpath.as_ptr(), c"com.apple.lastuseddate#PS".as_ptr(), value.as_ptr().cast(), value.len(), 0, 0) };
        assert_eq!(r, 0);

        assert_eq!(last_used(&file), Some(UNIX_EPOCH + Duration::new(1_700_000_000, 500)));
    }

    #[test]
    fn usage_gives_the_used_share_and_free_text_and_nothing_without_sizes() {
        let mount = |free, total| Mount {
            path: "/Volumes/Disk".into(),
            fs_type: "apfs".into(),
            source: "/dev/disk9".into(),
            local: true,
            user_visible: true,
            ejectable: true,
            free,
            total,
        };
        let gb = 1_000_000_000;

        let (used, text) = usage(&mount(Some(250 * gb), Some(1000 * gb))).expect("sizes known");
        assert!((used - 0.75).abs() < 1e-6, "used share {used}");
        assert_eq!(text, format!("{} free of {}", format_size(250 * gb), format_size(1000 * gb)));

        assert_eq!(usage(&mount(None, Some(gb))), None);
        assert_eq!(usage(&mount(Some(gb), None)), None);
        assert_eq!(usage(&mount(Some(0), Some(0))), None, "a volume of size 0 has no share");
    }

    #[test]
    fn greeting_follows_the_hour_boundaries() {
        let part = |hour| greeting(hour, None);
        for (hour, expected) in [
            (0, "Good evening"),
            (4, "Good evening"),
            (5, "Good morning"),
            (11, "Good morning"),
            (12, "Good afternoon"),
            (17, "Good afternoon"),
            (18, "Good evening"),
            (23, "Good evening"),
        ] {
            assert_eq!(part(hour), expected, "hour {hour}");
        }
        assert_eq!(greeting(9, Some("Ada")), "Good morning, Ada");
    }

    #[test]
    fn first_name_is_the_first_word_of_the_full_name() {
        assert_eq!(first_name("Ada Lovelace").as_deref(), Some("Ada"));
        assert_eq!(first_name("  Grace ").as_deref(), Some("Grace"));
        assert_eq!(first_name(""), None);
        assert_eq!(first_name("   "), None);
    }
}

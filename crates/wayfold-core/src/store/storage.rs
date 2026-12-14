//! Preferences, session and favorites as small JSON files written atomically
//! (temp file + fsync + rename) in ~/Library/Application Support/Wayfold.

use serde::{Deserialize, Deserializer, Serialize, Serializer, de::DeserializeOwned};
use std::fs;
use std::io::{self, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

pub fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("WAYFOLD_DATA_DIR") {
        return PathBuf::from(d);
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/tmp"));
    home.join("Library/Application Support/Wayfold")
}

/// Load `name.json`, falling back to `T::default()` when missing or unreadable. An unreadable file
/// is first moved aside to `name.broken.json` (replacing an older one), so the next save of the
/// defaults cannot overwrite what the user had.
pub fn load<T: DeserializeOwned + Default>(name: &str) -> T {
    load_in(&data_dir(), name)
}

/// Like `load`, from a dir resolved by the caller.
pub fn load_in<T: DeserializeOwned + Default>(dir: &Path, name: &str) -> T {
    let path = dir.join(format!("{name}.json"));
    match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
            let backup = dir.join(format!("{name}.broken.json"));
            // Under WRITING and only if unchanged: a save that landed since the read must not be moved aside.
            let _one_at_a_time = WRITING.lock().unwrap_or_else(|e| e.into_inner());
            if fs::read(&path).ok().as_deref() != Some(&bytes[..]) {
                return T::default();
            }
            match fs::rename(&path, &backup) {
                Ok(()) => tracing::warn!("ignoring unreadable {}: {e}; kept it as {}", path.display(), backup.display()),
                Err(re) => tracing::warn!("ignoring unreadable {}: {e}; keeping a backup failed: {re}", path.display()),
            }
            T::default()
        }),
        Err(_) => T::default(),
    }
}

pub fn save<T: Serialize>(name: &str, value: &T) -> io::Result<()> {
    save_in(&data_dir(), name, value)
}

/// Like `save`, into a dir resolved by the caller (e.g. on the UI thread before handing off to a pool).
pub fn save_in<T: Serialize>(dir: &Path, name: &str, value: &T) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let bytes = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
    write_atomic(&dir.join(format!("{name}.json")), &bytes)
}

/// Order for background saves: taken on the caller's thread when the value changes, so a worker
/// that runs late cannot overwrite a newer snapshot of the same file with an older one.
pub struct SaveTicket {
    dir: PathBuf,
    name: String,
    n: u64,
}

static NEXT_TICKET: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
static LATEST: std::sync::Mutex<Vec<(PathBuf, u64)>> = std::sync::Mutex::new(Vec::new());
static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn latest() -> std::sync::MutexGuard<'static, Vec<(PathBuf, u64)>> {
    LATEST.lock().unwrap_or_else(|e| e.into_inner())
}

/// A ticket for saving `name` in `dir`; it supersedes every earlier ticket for that file.
pub fn ticket(dir: &Path, name: &str) -> SaveTicket {
    let n = NEXT_TICKET.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = dir.join(format!("{name}.json"));
    let mut latest = latest();
    match latest.iter_mut().find(|(p, _)| *p == path) {
        Some(entry) => entry.1 = n,
        None => latest.push((path, n)),
    }
    SaveTicket { dir: dir.to_path_buf(), name: name.to_owned(), n }
}

/// Saves `value` unless a newer ticket for the same file exists (its save then wins). Writes run
/// one at a time, so the newest snapshot is always the last one renamed into place.
pub fn save_if_latest<T: Serialize>(ticket: &SaveTicket, value: &T) -> io::Result<()> {
    let _one_at_a_time = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let path = ticket.dir.join(format!("{}.json", ticket.name));
    if latest().iter().any(|(p, n)| *p == path && *n != ticket.n) {
        return Ok(());
    }
    save_in(&ticket.dir, &ticket.name, value)
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    // Unique per call: two saves of the same file at once must not share (and tear) one temp file.
    let tmp = path.with_extension(format!("tmp-{}-{}", std::process::id(), crate::ops::next_id()));
    let result = (|| {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        // Every call has its own temp name, so a failed save (e.g. disk full) must not leave it behind.
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Serde helper keeping paths byte-exact (non-UTF-8 names survive a round trip).
pub mod path_bytes {
    use super::*;

    #[derive(Serialize, Deserialize)]
    #[serde(untagged)]
    enum Repr {
        Text(String),
        Bytes(Vec<u8>),
    }

    pub fn serialize<S: Serializer>(p: &Path, s: S) -> Result<S::Ok, S::Error> {
        match p.to_str() {
            Some(t) => Repr::Text(t.to_owned()),
            None => Repr::Bytes(p.as_os_str().as_bytes().to_vec()),
        }
        .serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<PathBuf, D::Error> {
        Ok(match Repr::deserialize(d)? {
            Repr::Text(t) => PathBuf::from(t),
            Repr::Bytes(b) => PathBuf::from(std::ffi::OsString::from_vec(b)),
        })
    }
}

/// Same as `path_bytes` for `Vec<PathBuf>`.
pub mod paths_bytes {
    use super::*;

    #[derive(Serialize, Deserialize)]
    struct P(#[serde(with = "path_bytes")] PathBuf);

    pub fn serialize<S: Serializer>(v: &[PathBuf], s: S) -> Result<S::Ok, S::Error> {
        v.iter().map(|p| P(p.clone())).collect::<Vec<_>>().serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<PathBuf>, D::Error> {
        Ok(Vec::<P>::deserialize(d)?.into_iter().map(|p| p.0).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    #[derive(Serialize, Deserialize, Default, PartialEq, Debug)]
    struct S {
        #[serde(with = "path_bytes")]
        p: PathBuf,
    }

    #[test]
    fn non_utf8_paths_round_trip() {
        let p = PathBuf::from(OsString::from_vec(vec![b'/', b'a', 0xff, b'b']));
        let json = serde_json::to_string(&S { p: p.clone() }).unwrap();
        assert_eq!(serde_json::from_str::<S>(&json).unwrap().p, p);
        let json = serde_json::to_string(&S { p: "/tmp/x".into() }).unwrap();
        assert_eq!(json, r#"{"p":"/tmp/x"}"#);
    }

    #[test]
    fn a_broken_file_loads_as_default_and_is_kept_as_a_backup_that_later_saves_leave_alone() {
        let t = tempfile::tempdir().unwrap();
        let broken = b"{\"light_theme\": tru";
        fs::write(t.path().join("settings.broken.json"), b"older backup").unwrap();
        fs::write(t.path().join("settings.json"), broken).unwrap();

        assert_eq!(load_in::<S>(t.path(), "settings"), S::default());
        let backup = t.path().join("settings.broken.json");
        assert_eq!(fs::read(&backup).unwrap(), broken, "the backup holds the original bytes, replacing the older one");
        assert!(!t.path().join("settings.json").exists());

        save_in(t.path(), "settings", &S { p: "/tmp/x".into() }).unwrap();
        assert_eq!(fs::read(&backup).unwrap(), broken, "a later save does not touch the backup");
        assert_eq!(load_in::<S>(t.path(), "settings").p, PathBuf::from("/tmp/x"));
        assert_eq!(load_in::<S>(t.path(), "missing"), S::default());
        assert!(!t.path().join("missing.broken.json").exists(), "a missing file leaves no backup");
    }

    #[test]
    fn atomic_write_replaces() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("a.json");
        write_atomic(&f, b"1").unwrap();
        write_atomic(&f, b"2").unwrap();
        assert_eq!(fs::read(&f).unwrap(), b"2");
        assert_eq!(fs::read_dir(t.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_late_save_of_an_older_ticket_does_not_overwrite_a_newer_one() {
        let t = tempfile::tempdir().unwrap();
        let older = ticket(t.path(), "settings");
        let newer = ticket(t.path(), "settings");
        save_if_latest(&newer, &2).unwrap();
        save_if_latest(&older, &1).unwrap(); // the worker of the older change ran last
        assert_eq!(fs::read_to_string(t.path().join("settings.json")).unwrap(), "2");
        let other = ticket(t.path(), "session"); // tickets are per file
        save_if_latest(&other, &3).unwrap();
        assert_eq!(fs::read_to_string(t.path().join("session.json")).unwrap(), "3");
    }

    #[test]
    fn concurrent_writes_of_one_file_all_succeed_and_leave_one_whole_file() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("prefs.json");
        let payloads: Vec<Vec<u8>> = (0..8u8).map(|i| vec![b'a' + i; 64 * 1024]).collect();
        std::thread::scope(|s| {
            for p in &payloads {
                let f = &f;
                s.spawn(move || (0..20).for_each(|_| write_atomic(f, p).unwrap()));
            }
        });
        assert!(payloads.contains(&fs::read(&f).unwrap()), "the file holds one writer's whole payload");
        assert_eq!(fs::read_dir(t.path()).unwrap().count(), 1, "no temp file left behind");
    }
}

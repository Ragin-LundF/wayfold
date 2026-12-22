use super::*;
use crate::ops::{ItemOutcome, duplicate, test_env, undo};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

fn req(mode: TransferMode, sources: &[&Path], dest: &Path) -> TransferRequest {
    TransferRequest {
        mode,
        sources: sources.iter().map(|p| p.to_path_buf()).collect(),
        dest_dir: dest.to_path_buf(),
        verify: Verify::Off,
        names: None,
    }
}

/// Slow enough that even 2 MiB (32 chunks) outlasts the 100 ms progress interval on an idle Mac.
fn slow() -> Tuning {
    Tuning { chunk: 64 << 10, chunk_delay: Duration::from_millis(8), ..Tuning::default() }
}

/// Collects events until the final state, calling `on` for each one.
fn drain(h: &TransferHandle, mut on: impl FnMut(&TransferEvent, &TransferHandle)) -> Vec<TransferEvent> {
    let mut all = Vec::new();
    loop {
        let e = h.events.recv_blocking().expect("worker ended without a final state");
        on(&e, h);
        let last = matches!(e, TransferEvent::State(s) if s.is_final());
        all.push(e);
        if last {
            return all;
        }
    }
}

fn final_state(events: &[TransferEvent]) -> TransferState {
    match events.last() {
        Some(TransferEvent::State(s)) => *s,
        other => panic!("no final state: {other:?}"),
    }
}

fn items(events: &[TransferEvent]) -> Vec<&ItemResult> {
    events.iter().filter_map(|e| if let TransferEvent::Item(r) = e { Some(r) } else { None }).collect()
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    v.sort();
    v
}

fn big_file(path: &Path, len: usize) -> Vec<u8> {
    let data: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
    fs::write(path, &data).unwrap();
    data
}

fn is_root() -> bool {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() == 0 }
}

#[test]
fn f03_symlinks_copied_as_links_broken_links_and_cycles() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let dir = s.path().join("dir");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("file"), b"data").unwrap();
    symlink("file", dir.join("link")).unwrap();
    symlink("missing", dir.join("broken")).unwrap();
    symlink(".", dir.join("cycle")).unwrap();

    let ev = drain(&start_transfer(req(TransferMode::Copy, &[&dir], d.path())), |_, _| {});
    assert_eq!(final_state(&ev), TransferState::Completed, "{ev:?}");
    let out = d.path().join("dir");
    assert_eq!(fs::read(out.join("file")).unwrap(), b"data");
    assert_eq!(fs::read_link(out.join("link")).unwrap(), Path::new("file"));
    assert_eq!(fs::read_link(out.join("broken")).unwrap(), Path::new("missing"));
    assert_eq!(fs::read_link(out.join("cycle")).unwrap(), Path::new("."));
    assert!(ev.contains(&TransferEvent::Totals { bytes: 4, items: 5 }));
    assert_eq!(names(d.path()), vec!["dir"], "no temp left");
}

#[test]
fn f03_same_volume_move_is_a_rename_and_undoable() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let a = s.path().join("a.txt");
    fs::write(&a, b"a").unwrap();
    let ev = drain(&start_transfer(req(TransferMode::Move, &[&a], d.path())), |_, _| {});
    assert_eq!(final_state(&ev), TransferState::Completed);
    assert!(ev.contains(&TransferEvent::Moved(vec![a.clone()])));
    let undo_action = ev.iter().find_map(|e| if let TransferEvent::Undo(u) = e { Some(u.clone()) } else { None }).unwrap();
    assert!(!a.exists());
    assert!(matches!(undo(&undo_action)[0].outcome, ItemOutcome::Done(_)));
    assert_eq!(fs::read(&a).unwrap(), b"a");
}

#[test]
fn f03_rejects_folder_into_itself_and_missing_source() {
    test_env();
    let s = tempfile::tempdir().unwrap();
    let dir = s.path().join("dir");
    fs::create_dir_all(dir.join("sub")).unwrap();
    let missing = s.path().join("gone");
    let ev = drain(&start_transfer(req(TransferMode::Move, &[&dir, &missing], &dir.join("sub"))), |_, _| {});
    assert_eq!(final_state(&ev), TransferState::Failed);
    assert!(items(&ev).iter().all(|r| matches!(r.outcome, ItemOutcome::Failed(_))));
    assert!(dir.join("sub").is_dir());

    let ev = drain(&start_transfer(req(TransferMode::Copy, &[&dir], &dir.join("sub"))), |_, _| {});
    assert_eq!(final_state(&ev), TransferState::Failed);
    assert!(matches!(&items(&ev)[0].outcome, ItemOutcome::Failed(why) if why.contains("inside itself")), "{ev:?}");
    assert!(!dir.join("sub/dir").exists());
}

#[test]
fn f03_conflicts_skip_keep_both_replace_apply_to_remaining() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let srcs: Vec<_> = ["a", "b", "c"].iter().map(|n| s.path().join(n)).collect();
    for p in &srcs {
        fs::write(p, b"new").unwrap();
        fs::write(d.path().join(p.file_name().unwrap()), b"old").unwrap();
    }
    let answers = [
        ConflictResolution { action: ConflictAction::Skip, apply_to_remaining: false },
        ConflictResolution { action: ConflictAction::KeepBoth, apply_to_remaining: false },
        ConflictResolution { action: ConflictAction::Replace, apply_to_remaining: false },
    ];
    let mut asked = 0;
    let refs: Vec<&Path> = srcs.iter().map(|p| p.as_path()).collect();
    let ev = drain(&start_transfer(req(TransferMode::Copy, &refs, d.path())), |e, h| {
        if matches!(e, TransferEvent::Conflict { .. }) {
            h.resolve(answers[asked]);
            asked += 1;
        }
    });
    assert_eq!(final_state(&ev), TransferState::Completed, "{ev:?}");
    assert_eq!(fs::read(d.path().join("a")).unwrap(), b"old", "skip");
    assert_eq!(fs::read(d.path().join("b")).unwrap(), b"old", "keep both keeps the existing");
    assert_eq!(fs::read(d.path().join("b 2")).unwrap(), b"new");
    assert_eq!(fs::read(d.path().join("c")).unwrap(), b"new", "replace");
    assert!(ev.contains(&TransferEvent::State(TransferState::WaitingConflict)));

    // Apply to remaining: one question for three conflicts; the replaced files went to the trash.
    let mut asked = 0;
    let ev = drain(&start_transfer(req(TransferMode::Copy, &refs, d.path())), |e, h| {
        if matches!(e, TransferEvent::Conflict { .. }) {
            asked += 1;
            h.resolve(ConflictResolution { action: ConflictAction::KeepBoth, apply_to_remaining: true });
        }
    });
    assert_eq!(final_state(&ev), TransferState::Completed);
    assert_eq!(asked, 1);
    assert!(d.path().join("c 2").exists());
}

#[test]
fn f03_existing_target_race_asks_again_and_never_overwrites() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = s.path().join("big");
    let data = big_file(&src, 2 << 20);
    let target = d.path().join("big");
    let mut created = false;
    let h = start_with(req(TransferMode::Copy, &[&src], d.path()), slow());
    let ev = drain(&h, |e, h| match e {
        TransferEvent::Progress { .. } if !created => {
            fs::write(&target, b"intruder").unwrap(); // appears after planning, during the copy
            created = true;
        }
        TransferEvent::Conflict { .. } => h.resolve(ConflictResolution { action: ConflictAction::Skip, apply_to_remaining: false }),
        _ => {}
    });
    assert!(created);
    assert!(ev.iter().any(|e| matches!(e, TransferEvent::Conflict { .. })), "{ev:?}");
    assert_eq!(fs::read(&target).unwrap(), b"intruder");
    assert_eq!(fs::read(&src).unwrap(), data);
    assert_eq!(names(d.path()), vec!["big"], "temp copy removed");
}

#[test]
fn f03_cancel_mid_file_keeps_source_and_removes_temp() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = s.path().join("big");
    let data = big_file(&src, 4 << 20);
    let h = start_with(req(TransferMode::Move, &[&src], d.path()), Tuning { force_copy: true, ..slow() });
    let ev = drain(&h, |e, h| {
        if let TransferEvent::Progress { bytes_done, .. } = e
            && *bytes_done > 0
        {
            h.cancel();
        }
    });
    assert_eq!(final_state(&ev), TransferState::Cancelled);
    assert_eq!(fs::read(&src).unwrap(), data);
    assert!(names(d.path()).is_empty(), "{:?}", names(d.path()));
    assert!(ev.contains(&TransferEvent::Moved(vec![])), "cut mark stays");
}

#[test]
fn f03_cross_volume_move_failure_preserves_source() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let dir = s.path().join("dir");
    fs::create_dir(&dir).unwrap();
    big_file(&dir.join("f1"), 300_000);
    let file = s.path().join("file");
    big_file(&file, 300_000);
    let tuning = Tuning { force_copy: true, fail_write_after: Some(100_000), ..Tuning::default() };
    let ev = drain(&start_with(req(TransferMode::Move, &[&dir, &file], d.path()), tuning), |_, _| {});
    assert_eq!(final_state(&ev), TransferState::Failed);
    assert_eq!(fs::read(dir.join("f1")).unwrap().len(), 300_000);
    assert_eq!(fs::read(&file).unwrap().len(), 300_000);
    // Per-item outcome: the folder is published with what succeeded (nothing), never a partial file.
    assert_eq!(names(d.path()), vec!["dir"], "no temp and no target for the failed file");
    assert!(names(&d.path().join("dir")).is_empty());
    let failed: Vec<_> = items(&ev).iter().filter(|r| matches!(r.outcome, ItemOutcome::Failed(_))).map(|r| r.path.clone()).collect();
    assert_eq!(failed, vec![dir.join("f1"), dir.clone(), file.clone()]);
    assert!(ev.contains(&TransferEvent::Moved(vec![])));
}

#[test]
fn f03_cross_volume_move_copies_metadata_then_removes_source() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let dir = s.path().join("dir");
    fs::create_dir_all(dir.join("sub")).unwrap();
    let f = dir.join("sub/f");
    fs::write(&f, b"x").unwrap();
    fs::set_permissions(&f, fs::Permissions::from_mode(0o640)).unwrap();
    let old = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    fs::File::options().write(true).open(&f).unwrap().set_modified(old).unwrap();

    let tuning = Tuning { force_copy: true, ..Tuning::default() };
    let ev = drain(&start_with(req(TransferMode::Move, &[&dir], d.path()), tuning), |_, _| {});
    assert_eq!(final_state(&ev), TransferState::Completed, "{ev:?}");
    assert!(!dir.exists());
    assert!(ev.contains(&TransferEvent::Moved(vec![dir.clone()])));
    let md = fs::metadata(d.path().join("dir/sub/f")).unwrap();
    assert_eq!(md.modified().unwrap(), old);
    assert_eq!(md.permissions().mode() & 0o777, 0o640);
}

#[test]
fn f03_permission_denied_is_reported_per_item() {
    if is_root() {
        return;
    }
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let dir = s.path().join("dir");
    let locked = dir.join("locked");
    fs::create_dir_all(&locked).unwrap();
    fs::write(dir.join("ok.txt"), b"ok").unwrap();
    fs::write(locked.join("secret"), b"").unwrap();
    let unreadable = s.path().join("unreadable.txt");
    fs::write(&unreadable, b"x").unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();

    let ev = drain(&start_transfer(req(TransferMode::Copy, &[&dir, &unreadable], d.path())), |_, _| {});
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();

    assert_eq!(final_state(&ev), TransferState::Failed);
    let failed: Vec<_> = items(&ev).into_iter().filter(|r| matches!(r.outcome, ItemOutcome::Failed(_))).map(|r| r.path.clone()).collect();
    assert_eq!(failed, vec![locked.clone(), unreadable.clone()]);
    assert_eq!(fs::read(d.path().join("dir/ok.txt")).unwrap(), b"ok", "the rest of the folder is copied");
    assert_eq!(names(d.path()), vec!["dir"]);
}

#[test]
fn f03_pause_and_resume() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = s.path().join("big");
    let data = big_file(&src, 4 << 20);
    let h = start_with(req(TransferMode::Copy, &[&src], d.path()), slow());
    let mut paused_at = None;
    let ev = drain(&h, |e, h| match e {
        TransferEvent::Progress { bytes_done, .. } if paused_at.is_none() && *bytes_done > 0 => h.pause(),
        TransferEvent::State(TransferState::Paused) => {
            let before = h.events.len();
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(h.events.len(), before, "no progress while paused");
            paused_at = Some(());
            h.resume();
        }
        _ => {}
    });
    assert!(paused_at.is_some());
    let states: Vec<_> = ev.iter().filter_map(|e| if let TransferEvent::State(s) = e { Some(*s) } else { None }).collect();
    assert!(states.windows(2).any(|w| w == [TransferState::Paused, TransferState::Running]), "{states:?}");
    assert_eq!(final_state(&ev), TransferState::Completed);
    assert_eq!(fs::read(d.path().join("big")).unwrap(), data);
}

#[test]
fn f03_byte_progress_within_one_large_file() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = s.path().join("large");
    let len = 64 << 20;
    big_file(&src, len);
    let tuning = Tuning { chunk: 1 << 20, chunk_delay: Duration::from_millis(5), ..Tuning::default() };
    let ev = drain(&start_with(req(TransferMode::Copy, &[&src], d.path()), tuning), |_, _| {});
    assert_eq!(final_state(&ev), TransferState::Completed);
    let partial: Vec<u64> = ev
        .iter()
        .filter_map(|e| match e {
            TransferEvent::Progress { bytes_done, current, .. } if *bytes_done > 0 && *bytes_done < len as u64 => {
                assert_eq!(current, &src);
                Some(*bytes_done)
            }
            _ => None,
        })
        .collect();
    assert!(partial.len() >= 2, "{partial:?}");
    assert!(partial.windows(2).all(|w| w[0] < w[1]));
    // Coalesced: far fewer events than the 64 chunks.
    assert!(partial.len() < 20, "{}", partial.len());
}

#[test]
fn f02_duplicate_uses_copy_names() {
    test_env();
    let s = tempfile::tempdir().unwrap();
    let a = s.path().join("a.txt");
    fs::write(&a, b"a").unwrap();
    for _ in 0..2 {
        assert_eq!(final_state(&drain(&duplicate(s.path(), vec![a.clone()]), |_, _| {})), TransferState::Completed);
    }
    assert_eq!(names(s.path()), vec!["a copy 2.txt", "a copy.txt", "a.txt"]);
}

/// Disk full on a real second volume (also exercises a real cross-volume move). Creates and
/// ejects a 16 MB RAM disk with `hdiutil`/`diskutil`; run with `--ignored`.
///
/// Manual checks (not automatable here): unplug a USB volume during a paste (expect Failed
/// items, source intact, UI responsive); paste a 10 GB synthetic fixture
/// (`mkfile 10g`) and keep navigating while it runs.
#[test]
#[ignore]
fn f02_disk_full_on_ram_disk_preserves_source() {
    use std::process::Command;
    test_env();
    let out = Command::new("hdiutil").args(["attach", "-nomount", "ram://32768"]).output().unwrap();
    let dev = String::from_utf8(out.stdout).unwrap().trim().to_owned();
    let ok = Command::new("diskutil").args(["erasevolume", "HFS+", "WayfoldFull", &dev]).status().unwrap();
    assert!(ok.success());
    let vol = Path::new("/Volumes/WayfoldFull");
    let s = tempfile::tempdir().unwrap();
    let src = s.path().join("too-big");
    let data = big_file(&src, 32 << 20);

    let ev = drain(&start_transfer(req(TransferMode::Move, &[&src], vol)), |_, _| {});
    let leftovers: Vec<_> = names(vol).into_iter().filter(|n| n.starts_with(crate::ops::journal::TEMP_PREFIX) || n == "too-big").collect();
    Command::new("hdiutil").args(["detach", &dev, "-force"]).status().unwrap();

    assert_eq!(final_state(&ev), TransferState::Failed, "{ev:?}");
    assert_eq!(fs::read(&src).unwrap(), data);
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[test]
fn f03_not_enough_free_space_fails_before_copying() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let sparse = s.path().join("sparse");
    // 1 PB logical size, no blocks allocated (APFS sparse file).
    fs::File::create(&sparse).unwrap().set_len(1 << 50).unwrap();
    let ev = drain(&start_transfer(req(TransferMode::Copy, &[&sparse], d.path())), |_, _| {});
    assert_eq!(final_state(&ev), TransferState::Failed);
    assert_eq!(items(&ev)[0].path, d.path());
    assert!(names(d.path()).is_empty());
}

fn replace_all(e: &TransferEvent, h: &TransferHandle) {
    if matches!(e, TransferEvent::Conflict { .. }) {
        h.resolve(ConflictResolution { action: ConflictAction::Replace, apply_to_remaining: true });
    }
}

fn set_flags(p: &Path, flags: u32) {
    let c = crate::ops::cstr(p).unwrap();
    // SAFETY: valid NUL-terminated path.
    assert_eq!(unsafe { libc::lchflags(c.as_ptr(), flags) }, 0, "{}", std::io::Error::last_os_error());
}

fn flags(p: &Path) -> u32 {
    use std::os::macos::fs::MetadataExt;
    fs::symlink_metadata(p).unwrap().st_flags()
}

/// Runs a worker on this thread with a fixed id, so tests know its temp names.
fn run_worker(id: &str, r: TransferRequest, tuning: Tuning) -> Vec<TransferEvent> {
    let (tx, rx) = async_channel::unbounded();
    super::worker::Worker::new(id.into(), r, tx, Arc::new(Control::default()), tuning).run();
    std::iter::from_fn(|| rx.try_recv().ok()).collect()
}

#[test]
fn f03_replace_publish_failure_puts_the_existing_item_back() {
    test_env();
    for (mode, force_copy) in [(TransferMode::Copy, false), (TransferMode::Move, true), (TransferMode::Move, false)] {
        let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let src = s.path().join("a");
        fs::write(&src, b"new").unwrap();
        fs::write(d.path().join("a"), b"old").unwrap();
        let tuning = Tuning { fail_publish: true, force_copy, ..Tuning::default() };
        let ev = drain(&start_with(req(mode, &[&src], d.path()), tuning), replace_all);
        assert_eq!(final_state(&ev), TransferState::Failed, "{mode:?} {ev:?}");
        assert_eq!(fs::read(d.path().join("a")).unwrap(), b"old", "{mode:?}: the existing item is back");
        assert_eq!(fs::read(&src).unwrap(), b"new", "{mode:?}: the source is kept");
        assert_eq!(names(d.path()), vec!["a"], "{mode:?}: no temp left");
    }
}

#[test]
fn f03_move_falling_back_to_copy_after_exdev_asks_once() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = s.path().join("a");
    fs::write(&src, b"new").unwrap();
    fs::write(d.path().join("a"), b"old").unwrap();
    let tuning = Tuning { exdev_once: true.into(), ..Tuning::default() };
    let mut asked = 0;
    let ev = drain(&start_with(req(TransferMode::Move, &[&src], d.path()), tuning), |e, h| {
        if matches!(e, TransferEvent::Conflict { .. }) {
            asked += 1;
            h.resolve(ConflictResolution { action: ConflictAction::Replace, apply_to_remaining: false });
        }
    });
    assert_eq!(final_state(&ev), TransferState::Completed, "{ev:?}");
    assert_eq!(asked, 1, "{ev:?}");
    assert_eq!(fs::read(d.path().join("a")).unwrap(), b"new");
    assert!(!src.exists());
}

#[test]
fn f03_replace_refuses_target_that_contains_the_source_via_a_link() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = s.path().join("a/a");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("f"), b"data").unwrap();
    // The destination is the source's grandparent, reached through a link: the lexical check misses it.
    let dest = d.path().join("link");
    symlink(s.path(), &dest).unwrap();
    let ev = drain(&start_transfer(req(TransferMode::Move, &[&src], &dest)), replace_all);
    assert_eq!(final_state(&ev), TransferState::Failed, "{ev:?}");
    assert_eq!(fs::read(src.join("f")).unwrap(), b"data");
    let refused = ItemOutcome::Failed("cannot replace a folder that contains the item".into());
    assert!(items(&ev).iter().any(|r| r.path == src && r.outcome == refused), "{ev:?}");
}

#[test]
fn f03_top_level_already_exists_from_copy_is_reported() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = s.path().join("a");
    fs::write(&src, b"x").unwrap();
    fs::create_dir(d.path().join(format!("{}fixed-0", crate::ops::journal::TEMP_PREFIX))).unwrap();
    let ev = run_worker("fixed", req(TransferMode::Copy, &[&src], d.path()), Tuning::default());
    assert_eq!(final_state(&ev), TransferState::Failed, "{ev:?}");
    assert!(items(&ev).iter().any(|r| r.path == src && matches!(r.outcome, ItemOutcome::Failed(_))));
}

#[test]
fn f03_locked_and_read_only_copies_are_cleaned_up_after_failure() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let ro = s.path().join("dir/ro");
    fs::create_dir_all(&ro).unwrap();
    let f = ro.join("f");
    fs::write(&f, b"x").unwrap();
    set_flags(&f, libc::UF_IMMUTABLE);
    fs::set_permissions(&ro, fs::Permissions::from_mode(0o555)).unwrap();
    let tuning = Tuning { fail_publish: true, ..Tuning::default() };
    let ev = drain(&start_with(req(TransferMode::Copy, &[&s.path().join("dir")], d.path()), tuning), |_, _| {});
    assert_eq!(final_state(&ev), TransferState::Failed);
    assert!(names(d.path()).is_empty(), "temp removed: {:?}", names(d.path()));
    set_flags(&f, 0);
    fs::set_permissions(&ro, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn f03_locked_item_is_published_and_stays_locked() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = s.path().join("locked");
    fs::write(&src, b"x").unwrap();
    set_flags(&src, libc::UF_IMMUTABLE);
    let ev = drain(&start_transfer(req(TransferMode::Copy, &[&src], d.path())), |_, _| {});
    let target = d.path().join("locked");
    let target_flags = fs::symlink_metadata(&target).map(|_| flags(&target));
    set_flags(&src, 0);
    if target_flags.is_ok() {
        set_flags(&target, 0);
    }
    assert_eq!(final_state(&ev), TransferState::Completed, "{ev:?}");
    assert_ne!(target_flags.unwrap() & libc::UF_IMMUTABLE, 0);
}

fn verified(events: &[TransferEvent]) -> Vec<VerifyProblem> {
    let mut v: Vec<_> = events.iter().filter_map(|e| if let TransferEvent::Verified(p) = e { Some(p.clone()) } else { None }).collect();
    assert_eq!(v.len(), 1, "exactly one Verified event: {events:?}");
    v.remove(0)
}

fn truncate_a_remove_b(to: &Path) {
    fs::write(to.join("a"), b"short").unwrap();
    fs::remove_file(to.join("b")).unwrap();
}

#[test]
fn fw23_size_mismatch_and_missing_target_are_reported() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let dir = s.path().join("dir");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("a"), b"the full content").unwrap();
    fs::write(dir.join("b"), b"b").unwrap();
    fs::write(dir.join("c"), b"c").unwrap();
    let r = TransferRequest { verify: Verify::Size, ..req(TransferMode::Copy, &[&dir], d.path()) };
    let tuning = Tuning { before_verify: Some(truncate_a_remove_b), ..Tuning::default() };
    let ev = drain(&start_with(r, tuning), |_, _| {});
    assert_eq!(final_state(&ev), TransferState::Failed, "{ev:?}");
    let to = d.path().join("dir");
    let mut problems = verified(&ev);
    problems.sort_by_key(|p| format!("{p:?}"));
    assert_eq!(problems, vec![VerifyProblem::Mismatch(to.join("a")), VerifyProblem::Missing(to.join("b"))]);
    assert!(matches!(&items(&ev)[0].outcome, ItemOutcome::Failed(why) if why.contains("2 item(s) failed verification")), "{ev:?}");
}

#[test]
fn fw23_move_keeps_source_when_verify_fails() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = s.path().join("a");
    big_file(&src, 100_000);
    let r = TransferRequest { verify: Verify::Size, ..req(TransferMode::Move, &[&src], d.path()) };
    let tuning = Tuning { force_copy: true, before_verify: Some(|to| fs::write(to, b"cut").unwrap()), ..Tuning::default() };
    let ev = drain(&start_with(r, tuning), |_, _| {});
    assert_eq!(final_state(&ev), TransferState::Failed, "{ev:?}");
    assert_eq!(verified(&ev), vec![VerifyProblem::Mismatch(d.path().join("a"))]);
    assert_eq!(fs::read(&src).unwrap().len(), 100_000, "the source is kept");
    assert!(ev.contains(&TransferEvent::Moved(vec![])), "cut mark stays");
}

/// Same size, other bytes: only a checksum notices.
fn flip_first_byte(to: &Path) {
    let mut data = fs::read(to).unwrap();
    data[0] ^= 0xff;
    fs::write(to, data).unwrap();
}

#[test]
fn fw23_checksum_finds_same_size_corruption_that_size_misses() {
    test_env();
    for (verify, expected) in [(Verify::Size, TransferState::Completed), (Verify::Checksum, TransferState::Failed)] {
        let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let src = s.path().join("a");
        big_file(&src, 10_000);
        let r = TransferRequest { verify, ..req(TransferMode::Copy, &[&src], d.path()) };
        let ev = drain(&start_with(r, Tuning { before_verify: Some(flip_first_byte), ..Tuning::default() }), |_, _| {});
        assert_eq!(final_state(&ev), expected, "{verify:?} {ev:?}");
        assert_eq!(verified(&ev).is_empty(), verify == Verify::Size, "{verify:?}");
    }
}

#[test]
fn fw23_verified_move_removes_source_and_writes_journal_entry() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let dir = s.path().join("dir");
    fs::create_dir(&dir).unwrap();
    big_file(&dir.join("f"), 50_000);
    let r = TransferRequest { verify: Verify::Checksum, ..req(TransferMode::Move, &[&dir], d.path()) };
    let ev = drain(&start_with(r, Tuning { force_copy: true, ..Tuning::default() }), |_, _| {});
    assert_eq!(final_state(&ev), TransferState::Completed, "{ev:?}");
    assert!(verified(&ev).is_empty());
    assert!(!dir.exists());
    assert_eq!(fs::read(d.path().join("dir/f")).unwrap().len(), 50_000);

    let journal = fs::read_to_string(crate::store::storage::data_dir().join("journal.jsonl")).unwrap();
    let records: Vec<serde_json::Value> = journal.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    let intent = records
        .iter()
        .find(|r| r["t"] == "intent" && r["op"] == "verify" && r["from"] == dir.to_str().unwrap())
        .expect("verify intent in the journal");
    assert!(records.iter().any(|r| r["t"] == "done" && r["id"] == intent["id"]), "verify done record");
}

#[test]
fn fw23_verify_off_sends_no_verified_event() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = s.path().join("a");
    fs::write(&src, b"a").unwrap();
    let ev = drain(&start_transfer(req(TransferMode::Copy, &[&src], d.path())), |_, _| {});
    assert_eq!(final_state(&ev), TransferState::Completed);
    assert!(!ev.iter().any(|e| matches!(e, TransferEvent::Verified(_))));
}

fn cut_a(to: &Path) {
    fs::write(to.join("a"), b"cut").unwrap();
}

#[test]
fn fw23_folder_move_with_one_bad_child_keeps_the_whole_source() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let dir = s.path().join("dir");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("a"), b"the full content").unwrap();
    fs::write(dir.join("b"), b"b").unwrap();
    let r = TransferRequest { verify: Verify::Size, ..req(TransferMode::Move, &[&dir], d.path()) };
    let ev = drain(&start_with(r, Tuning { force_copy: true, before_verify: Some(cut_a), ..Tuning::default() }), |_, _| {});
    assert_eq!(final_state(&ev), TransferState::Failed, "{ev:?}");
    assert_eq!(verified(&ev), vec![VerifyProblem::Mismatch(d.path().join("dir/a"))]);
    assert_eq!(names(&dir), vec!["a", "b"], "the good child stays too");
    assert_eq!(fs::read(dir.join("a")).unwrap(), b"the full content");
}

#[test]
fn fw23_move_falling_back_to_copy_after_exdev_is_verified() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = s.path().join("a");
    big_file(&src, 10_000);
    let r = TransferRequest { verify: Verify::Size, ..req(TransferMode::Move, &[&src], d.path()) };
    let tuning = Tuning { exdev_once: true.into(), before_verify: Some(|to| fs::write(to, b"cut").unwrap()), ..Tuning::default() };
    let ev = drain(&start_with(r, tuning), |_, _| {});
    assert_eq!(final_state(&ev), TransferState::Failed, "{ev:?}");
    assert_eq!(verified(&ev), vec![VerifyProblem::Mismatch(d.path().join("a"))]);
    assert_eq!(fs::read(&src).unwrap().len(), 10_000, "the source is kept");
}

#[test]
fn fw23_keep_both_verifies_the_final_name() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = s.path().join("a");
    big_file(&src, 10_000);
    fs::write(d.path().join("a"), b"old").unwrap();
    let r = TransferRequest { verify: Verify::Size, ..req(TransferMode::Copy, &[&src], d.path()) };
    let tuning = Tuning { before_verify: Some(|to| fs::write(to, b"cut").unwrap()), ..Tuning::default() };
    let ev = drain(&start_with(r, tuning), |e, h| {
        if matches!(e, TransferEvent::Conflict { .. }) {
            h.resolve(ConflictResolution { action: ConflictAction::KeepBoth, apply_to_remaining: false });
        }
    });
    assert_eq!(final_state(&ev), TransferState::Failed, "{ev:?}");
    let problems = verified(&ev);
    let [VerifyProblem::Mismatch(target)] = problems.as_slice() else { panic!("{problems:?}") };
    assert_ne!(target, &d.path().join("a"));
    assert_eq!(target.parent(), Some(d.path()));
    assert_eq!(fs::read(target).unwrap(), b"cut", "the new copy was checked");
    assert_eq!(fs::read(d.path().join("a")).unwrap(), b"old");
}

#[test]
fn fw23_no_verified_event_when_nothing_was_copied() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = s.path().join("a");
    fs::write(&src, b"a").unwrap();
    let missing_dest = d.path().join("missing");
    for (r, expected) in [
        (req(TransferMode::Copy, &[&src], &missing_dest), TransferState::Failed),
        (req(TransferMode::Move, &[&src], d.path()), TransferState::Completed),
    ] {
        let ev = drain(&start_transfer(TransferRequest { verify: Verify::Checksum, ..r }), |_, _| {});
        assert_eq!(final_state(&ev), expected, "{ev:?}");
        assert!(!ev.iter().any(|e| matches!(e, TransferEvent::Verified(_))), "{ev:?}");
    }
}

#[test]
fn fw23_cancel_during_verify_stops_it_and_keeps_the_move_source() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = s.path().join("a");
    fs::write(&src, b"a").unwrap();
    let r = TransferRequest { verify: Verify::Checksum, ..req(TransferMode::Move, &[&src], d.path()) };
    // Only this test uses these: the hook parks the worker in verify until the test has cancelled.
    static REACHED: AtomicBool = AtomicBool::new(false);
    static GO: AtomicBool = AtomicBool::new(false);
    fn park(_: &Path) {
        REACHED.store(true, Ordering::SeqCst);
        while !GO.load(Ordering::SeqCst) {
            std::thread::yield_now();
        }
    }
    let tuning = Tuning { force_copy: true, before_verify: Some(park), ..Tuning::default() };
    let h = start_with(r, tuning);
    while !REACHED.load(Ordering::SeqCst) {
        std::thread::yield_now();
    }
    h.cancel();
    GO.store(true, Ordering::SeqCst);
    let ev = drain(&h, |_, _| {});
    assert_eq!(final_state(&ev), TransferState::Cancelled, "{ev:?}");
    assert!(!ev.iter().any(|e| matches!(e, TransferEvent::Verified(_))), "{ev:?}");
    let why = format!("copied to {}, but not verified (cancelled); the original was kept", d.path().join("a").display());
    let reported = items(&ev).iter().any(|r| r.path == src && r.outcome == ItemOutcome::Failed(why.clone()));
    assert!(reported, "the published copy is reported: {ev:?}");
    assert_eq!(fs::read(&src).unwrap(), b"a", "the source is kept");
}

fn answer(action: ConflictAction, apply_to_remaining: bool) -> ConflictResolution {
    ConflictResolution { action, apply_to_remaining }
}

/// Files below `dir`, relative, sorted (folders only as the path of their files).
fn tree(dir: &Path) -> Vec<String> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) {
        for e in fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(base, &p, out);
            } else {
                out.push(p.strip_prefix(base).unwrap().to_string_lossy().into_owned());
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

fn write_all(dir: &Path, files: &[(&str, &str)]) {
    for (rel, data) in files {
        let p = dir.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, data).unwrap();
    }
}

#[test]
fn fw27_copy_merge_keeps_both_sides_and_clashing_files_follow_the_answer() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (src, dst) = (s.path().join("dir"), d.path().join("dir"));
    let replaced = format!("old replaced {}", d.path().display());
    write_all(&src, &[("src_only", "s"), ("skip", "new"), ("replace", "new"), ("sub/src_sub", "s"), ("sub/clash", "new")]);
    write_all(&dst, &[("dst_only", "d"), ("skip", "old"), ("replace", &replaced), ("sub/dst_sub", "d"), ("sub/clash", "old")]);
    let mut asked = Vec::new();
    let r = TransferRequest { verify: Verify::Checksum, ..req(TransferMode::Copy, &[&src], d.path()) };
    let ev = drain(&start_transfer(r), |e, h| {
        let TransferEvent::Conflict { source, .. } = e else { return };
        let name = source.strip_prefix(&src).unwrap().to_string_lossy().into_owned();
        h.resolve(match name.as_str() {
            "" => answer(ConflictAction::Merge, false),
            "skip" => answer(ConflictAction::Skip, false),
            "replace" => answer(ConflictAction::Replace, false),
            _ => answer(ConflictAction::KeepBoth, false),
        });
        asked.push(name);
    });
    assert_eq!(final_state(&ev), TransferState::Completed, "{ev:?}");
    asked.sort();
    assert_eq!(asked, ["", "replace", "skip", "sub/clash"], "the clashing subfolder merges without asking");
    assert_eq!(tree(&dst), ["dst_only", "replace", "skip", "src_only", "sub/clash", "sub/clash 2", "sub/dst_sub", "sub/src_sub"]);
    assert_eq!(fs::read(dst.join("skip")).unwrap(), b"old");
    assert_eq!(fs::read(dst.join("replace")).unwrap(), b"new");
    assert_eq!(fs::read(dst.join("sub/clash 2")).unwrap(), b"new");
    let trash = crate::store::storage::data_dir().join("test-trash");
    assert!(
        fs::read_dir(trash).unwrap().any(|e| fs::read(e.unwrap().path()).is_ok_and(|b| b == replaced.as_bytes())),
        "replaced file is in the trash"
    );
    assert_eq!(tree(&src).len(), 5, "a copy keeps the source");
    assert!(ev.contains(&TransferEvent::Verified(vec![])), "merged files are verified");
    assert!(!items(&ev).iter().any(|r| matches!(r.outcome, ItemOutcome::Done(_))), "merged items report no done: {ev:?}");
    let top = items(&ev).into_iter().find(|r| r.path == src).unwrap();
    assert!(matches!(&top.outcome, ItemOutcome::Skipped(why) if why.contains("partly merged")), "one item was skipped: {top:?}");
    assert_eq!(names(d.path()), ["dir"], "no temp left");
}

#[test]
fn fw27_move_merge_leaves_no_empty_source_folders() {
    test_env();
    for force_copy in [false, true] {
        let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (src, dst) = (s.path().join("dir"), d.path().join("dir"));
        write_all(&src, &[("a", "a"), ("sub/b", "b"), ("sub/deeper/c", "c"), ("new_sub/d", "d")]);
        write_all(&dst, &[("x", "x"), ("sub/y", "y")]);
        let h = start_with(req(TransferMode::Move, &[&src], d.path()), Tuning { force_copy, ..Tuning::default() });
        let mut asked = 0;
        let ev = drain(&h, |e, h| {
            if matches!(e, TransferEvent::Conflict { .. }) {
                asked += 1;
                h.resolve(answer(ConflictAction::Merge, false));
            }
        });
        assert_eq!(final_state(&ev), TransferState::Completed, "force_copy {force_copy}: {ev:?}");
        assert_eq!(asked, 1);
        assert_eq!(tree(&dst), ["a", "new_sub/d", "sub/b", "sub/deeper/c", "sub/y", "x"]);
        assert!(!src.exists(), "force_copy {force_copy}: emptied source folders are removed");
        assert!(ev.iter().any(|e| matches!(e, TransferEvent::Moved(m) if m.contains(&src))));
        assert!(!ev.iter().any(|e| matches!(e, TransferEvent::Undo(_))), "a merge is not undoable");
        assert_eq!(names(d.path()), ["dir"], "no temp left");
    }
}

#[test]
fn fw27_move_merge_keeps_only_skipped_items_at_the_source() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (src, dst) = (s.path().join("dir"), d.path().join("dir"));
    write_all(&src, &[("sub/keep", "new"), ("sub/moved", "m"), ("other/e", "e")]);
    write_all(&dst, &[("sub/keep", "old")]);
    let ev = drain(&start_transfer(req(TransferMode::Move, &[&src], d.path())), |e, h| {
        let TransferEvent::Conflict { source, .. } = e else { return };
        h.resolve(answer(if source == &src { ConflictAction::Merge } else { ConflictAction::Skip }, false));
    });
    assert_eq!(final_state(&ev), TransferState::Completed, "skips are no failure: {ev:?}");
    assert_eq!(tree(&src), ["sub/keep"]);
    assert_eq!(names(&src), ["sub"], "the emptied folder is gone");
    assert_eq!(tree(&dst), ["other/e", "sub/keep", "sub/moved"]);
    assert_eq!(fs::read(dst.join("sub/keep")).unwrap(), b"old");
    let top = items(&ev).into_iter().find(|r| r.path == src).unwrap();
    assert!(matches!(&top.outcome, ItemOutcome::Skipped(why) if why.contains("partly merged")), "{top:?}");
}

#[test]
fn fw27_merge_for_remaining_applies_only_to_folders() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    write_all(s.path(), &[("a/one", "1"), ("b/two", "2"), ("b/clash", "new"), ("file", "new")]);
    write_all(d.path(), &[("a/x", "x"), ("b/y", "y"), ("b/clash", "old"), ("file", "old")]);
    let sources = [s.path().join("a"), s.path().join("b"), s.path().join("file")];
    let refs: Vec<&Path> = sources.iter().map(|p| p.as_path()).collect();
    let mut asked = Vec::new();
    let ev = drain(&start_transfer(req(TransferMode::Copy, &refs, d.path())), |e, h| {
        let TransferEvent::Conflict { source, .. } = e else { return };
        asked.push(source.clone());
        // Merge answered for a file conflict skips it.
        h.resolve(answer(ConflictAction::Merge, true));
    });
    assert_eq!(final_state(&ev), TransferState::Completed, "{ev:?}");
    assert_eq!(asked, [sources[0].clone(), s.path().join("b/clash"), sources[2].clone()], "folder b merges without asking");
    assert_eq!(tree(d.path()), ["a/one", "a/x", "b/clash", "b/two", "b/y", "file"]);
    assert_eq!(fs::read(d.path().join("file")).unwrap(), b"old");
    let skipped = items(&ev).into_iter().filter(|r| matches!(&r.outcome, ItemOutcome::Skipped(w) if w.contains("only folders"))).count();
    assert_eq!(skipped, 2);
}

#[test]
fn fw27_merge_never_writes_through_a_linked_subfolder_on_the_target() {
    test_env();
    for (mode, force_copy) in [(TransferMode::Copy, false), (TransferMode::Move, false), (TransferMode::Move, true)] {
        let (s, d, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (src, dst) = (s.path().join("dir"), d.path().join("dir"));
        write_all(&src, &[("sub/a", "a")]);
        fs::create_dir(&dst).unwrap();
        symlink(other.path(), dst.join("sub")).unwrap();
        let mut asked = Vec::new();
        let h = start_with(req(mode, &[&src], d.path()), Tuning { force_copy, ..Tuning::default() });
        let ev = drain(&h, |e, h| {
            let TransferEvent::Conflict { source, .. } = e else { return };
            asked.push(source.clone());
            // Merge for all: the linked subfolder must still not be merged into.
            h.resolve(answer(ConflictAction::Merge, true));
        });
        assert_eq!(asked, [src.clone(), src.join("sub")], "{mode:?}/{force_copy}: the link raises a normal conflict");
        assert!(names(other.path()).is_empty(), "{mode:?}/{force_copy}: nothing written through the link");
        assert_eq!(fs::read_link(dst.join("sub")).unwrap(), other.path(), "the link stays");
        assert_eq!(fs::read(src.join("sub/a")).unwrap(), b"a", "the source item stays");
        assert_eq!(final_state(&ev), TransferState::Completed, "{ev:?}");
    }
}

/// Every path below `dir`, relative, folders included, sorted.
fn all_paths(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = walkdir(dir).into_iter().map(|p| p.strip_prefix(dir).unwrap().to_string_lossy().into_owned()).collect();
    out.sort();
    out
}

fn walkdir(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for e in fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if fs::symlink_metadata(&p).unwrap().is_dir() {
            out.extend(walkdir(&p));
        }
        out.push(p);
    }
    out
}

#[test]
fn fw27_cancel_mid_merge_move_keeps_every_unmoved_item_at_the_source() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (src, dst) = (s.path().join("dir"), d.path().join("dir"));
    const LEN: usize = 2 << 20;
    let files = ["a", "b", "sub/c", "sub/d", "sub/deeper/e"];
    let mut data = Vec::new();
    for f in files {
        fs::create_dir_all(src.join(f).parent().unwrap()).unwrap();
        data.push(big_file(&src.join(f), LEN));
    }
    write_all(&dst, &[("x", "x"), ("sub/y", "y"), ("sub/deeper/z", "z")]);
    let h = start_with(req(TransferMode::Move, &[&src], d.path()), Tuning { force_copy: true, ..slow() });
    let ev = drain(&h, |e, h| match e {
        TransferEvent::Conflict { .. } => h.resolve(answer(ConflictAction::Merge, false)),
        // Cancel after the first file moved, inside a later one.
        TransferEvent::Progress { bytes_done, .. } if *bytes_done > LEN as u64 + (LEN as u64 / 2) => h.cancel(),
        _ => {}
    });
    assert_eq!(final_state(&ev), TransferState::Cancelled, "{ev:?}");
    let (mut at_src, mut at_dst) = (0, 0);
    for f in files {
        let (s_has, d_has) = (src.join(f).exists(), dst.join(f).exists());
        assert!(s_has != d_has, "{f} is in exactly one place (src {s_has}, dst {d_has})");
        let path = if s_has { src.join(f) } else { dst.join(f) };
        assert_eq!(fs::read(&path).unwrap().len(), LEN, "{f} complete");
        (at_src, at_dst) = (at_src + usize::from(s_has), at_dst + usize::from(d_has));
    }
    assert!(at_dst >= 1 && at_src >= 1, "cancelled mid-merge: {at_dst} moved, {at_src} kept");
    assert!(!all_paths(d.path()).iter().any(|p| p.contains(crate::ops::journal::TEMP_PREFIX)), "{:?}", all_paths(d.path()));
    assert!(!ev.iter().any(|e| matches!(e, TransferEvent::Moved(m) if m.contains(&src))), "the source folder is not marked moved");
}

#[test]
fn fw27_a_mixed_transfer_keeps_undo_for_its_plain_items() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    write_all(s.path(), &[("first", "1"), ("dir/a", "a"), ("last", "2")]);
    write_all(d.path(), &[("dir/x", "x")]);
    let sources = [s.path().join("first"), s.path().join("dir"), s.path().join("last")];
    let refs: Vec<&Path> = sources.iter().map(|p| p.as_path()).collect();
    let ev = drain(&start_transfer(req(TransferMode::Move, &refs, d.path())), |e, h| {
        if matches!(e, TransferEvent::Conflict { .. }) {
            h.resolve(answer(ConflictAction::Merge, false));
        }
    });
    assert_eq!(final_state(&ev), TransferState::Completed, "{ev:?}");
    let undone: Vec<_> = ev
        .iter()
        .filter_map(|e| if let TransferEvent::Undo(UndoAction::Renamed(r)) = e { Some(r) } else { None })
        .flatten()
        .map(|r| r.from.clone())
        .collect();
    assert_eq!(undone, [sources[0].clone(), sources[2].clone()], "plain items stay undoable, merged ones are not");
}

#[test]
fn fw27_copy_merge_with_a_skipped_item_reports_partly_merged() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (src, dst) = (s.path().join("dir"), d.path().join("dir"));
    write_all(&src, &[("clash", "new"), ("new", "n")]);
    write_all(&dst, &[("clash", "old")]);
    let ev = drain(&start_transfer(req(TransferMode::Copy, &[&src], d.path())), |e, h| {
        let TransferEvent::Conflict { source, .. } = e else { return };
        h.resolve(answer(if source == &src { ConflictAction::Merge } else { ConflictAction::Skip }, false));
    });
    assert_eq!(final_state(&ev), TransferState::Completed, "{ev:?}");
    assert_eq!(tree(&dst), ["clash", "new"]);
    let top: Vec<_> = items(&ev).into_iter().filter(|r| r.path == src).collect();
    assert_eq!(top.len(), 1, "{top:?}");
    assert!(
        matches!(&top[0].outcome, ItemOutcome::Skipped(why) if why.contains("partly merged") && why.contains("not undoable")),
        "{top:?}"
    );
}

#[test]
fn fw27_move_merge_reports_an_unremovable_source_folder_once() {
    test_env();
    if is_root() {
        return;
    }
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let parent = s.path().join("locked");
    let src = parent.join("dir");
    write_all(&src, &[("a", "a")]);
    write_all(d.path(), &[("dir/x", "x")]);
    // Items can leave `dir`, but `dir` itself cannot leave its read-only parent.
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o555)).unwrap();
    let ev = drain(&start_transfer(req(TransferMode::Move, &[&src], d.path())), |e, h| {
        if matches!(e, TransferEvent::Conflict { .. }) {
            h.resolve(answer(ConflictAction::Merge, false));
        }
    });
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(tree(d.path()), ["dir/a", "dir/x"]);
    let top: Vec<_> = items(&ev).into_iter().filter(|r| r.path == src).collect();
    assert_eq!(top.len(), 1, "reported once: {top:?}");
    assert!(matches!(&top[0].outcome, ItemOutcome::Failed(why) if why.contains("could not be removed")), "{top:?}");
}

#[test]
fn fw27_merge_keeps_the_targets_ds_store_without_asking() {
    test_env();
    for mode in [TransferMode::Copy, TransferMode::Move] {
        let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (src, dst) = (s.path().join("dir"), d.path().join("dir"));
        write_all(&src, &[(".DS_Store", "src"), ("a", "a"), ("sub/.DS_Store", "src"), ("sub/b", "b")]);
        write_all(&dst, &[(".DS_Store", "dst"), ("sub/.DS_Store", "dst")]);
        let mut asked = 0;
        let ev = drain(&start_transfer(req(mode, &[&src], d.path())), |e, h| {
            if matches!(e, TransferEvent::Conflict { .. }) {
                asked += 1;
                h.resolve(answer(ConflictAction::Merge, false));
            }
        });
        assert_eq!(final_state(&ev), TransferState::Completed, "{mode:?}: {ev:?}");
        assert_eq!(asked, 1, "{mode:?}: only the folder itself is asked about");
        assert_eq!(tree(&dst), [".DS_Store", "a", "sub/.DS_Store", "sub/b"]);
        assert_eq!(fs::read(dst.join(".DS_Store")).unwrap(), b"dst");
        assert_eq!(fs::read(dst.join("sub/.DS_Store")).unwrap(), b"dst");
        assert_eq!(src.exists(), mode == TransferMode::Copy, "{mode:?}: a move removes the source folder");
        assert!(items(&ev).iter().all(|r| matches!(r.outcome, ItemOutcome::Done(_))), "{mode:?}: {ev:?}");
    }
}

fn undo_actions(events: &[TransferEvent]) -> Vec<&UndoAction> {
    events.iter().filter_map(|e| if let TransferEvent::Undo(u) = e { Some(u) } else { None }).collect()
}

fn copied_paths(events: &[TransferEvent]) -> Vec<std::path::PathBuf> {
    match undo_actions(events)[..] {
        [] => vec![],
        [UndoAction::Copied(items)] => items.iter().map(|i| i.path.clone()).collect(),
        ref other => panic!("expected at most one Copied undo: {other:?}"),
    }
}

#[test]
fn t370_copy_of_a_file_and_a_folder_is_one_undo_that_trashes_both() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (file, dir) = (s.path().join("file"), s.path().join("dir"));
    fs::write(&file, b"f").unwrap();
    write_all(&dir, &[("a", "a"), ("sub/b", "b")]);
    let r = TransferRequest { verify: Verify::Size, ..req(TransferMode::Copy, &[&file, &dir], d.path()) };
    let ev = drain(&start_transfer(r), |_, _| {});
    assert_eq!(final_state(&ev), TransferState::Completed, "{ev:?}");
    assert_eq!(copied_paths(&ev), vec![d.path().join("file"), d.path().join("dir")]);
    let pos = |f: fn(&TransferEvent) -> bool| ev.iter().position(f).unwrap();
    assert!(pos(|e| matches!(e, TransferEvent::Undo(_))) < pos(|e| matches!(e, TransferEvent::Verified(_))));

    let results = undo(undo_actions(&ev)[0]);
    assert!(results.iter().all(|r| matches!(r.outcome, ItemOutcome::Done(_))), "{results:?}");
    assert!(names(d.path()).is_empty(), "both copies left for the Trash");
    assert!(file.exists() && dir.join("sub/b").exists(), "the sources are untouched");
}

#[test]
fn t370_only_new_copies_are_recorded_never_skip_replace_merge_or_problems() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    for name in ["skip", "replace", "keep"] {
        fs::write(s.path().join(name), b"new").unwrap();
        fs::write(d.path().join(name), b"old").unwrap();
    }
    write_all(&s.path().join("merge"), &[("in", "x")]);
    fs::create_dir(d.path().join("merge")).unwrap();
    let srcs = ["skip", "replace", "keep", "merge", "plain"].map(|n| s.path().join(n));
    fs::write(&srcs[4], b"plain").unwrap();
    let refs: Vec<&Path> = srcs.iter().map(|p| p.as_path()).collect();
    let ev = drain(&start_transfer(req(TransferMode::Copy, &refs, d.path())), |e, h| {
        if let TransferEvent::Conflict { source, .. } = e {
            let action = match source.file_name().unwrap().to_str().unwrap() {
                "skip" => ConflictAction::Skip,
                "replace" => ConflictAction::Replace,
                "keep" => ConflictAction::KeepBoth,
                _ => ConflictAction::Merge,
            };
            h.resolve(answer(action, false));
        }
    });
    assert_eq!(final_state(&ev), TransferState::Completed, "{ev:?}");
    assert_eq!(copied_paths(&ev), vec![d.path().join("keep 2"), d.path().join("plain")], "Keep both is recorded under its new name");
}

#[test]
fn t370_copies_with_a_verify_failure_or_a_failed_child_record_nothing() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = s.path().join("a");
    fs::write(&src, b"content").unwrap();
    let r = TransferRequest { verify: Verify::Size, ..req(TransferMode::Copy, &[&src], d.path()) };
    let ev = drain(&start_with(r, Tuning { before_verify: Some(|to| fs::write(to, b"cut").unwrap()), ..Tuning::default() }), |_, _| {});
    assert_eq!(final_state(&ev), TransferState::Failed, "{ev:?}");
    assert!(undo_actions(&ev).is_empty(), "{ev:?}");

    if is_root() {
        return;
    }
    let dir = s.path().join("dir");
    write_all(&dir, &[("ok", "ok"), ("locked/x", "x")]);
    fs::set_permissions(dir.join("locked"), fs::Permissions::from_mode(0o000)).unwrap();
    let ev = drain(&start_transfer(req(TransferMode::Copy, &[&dir], d.path())), |_, _| {});
    fs::set_permissions(dir.join("locked"), fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(final_state(&ev), TransferState::Failed, "{ev:?}");
    assert!(d.path().join("dir/ok").exists(), "the folder is published with what could be copied");
    assert!(undo_actions(&ev).is_empty(), "a copy with a failed child is not undoable: {ev:?}");
}

#[test]
fn t370_an_edit_while_verifying_is_not_taken_as_the_copied_state() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = s.path().join("a");
    fs::write(&src, b"content").unwrap();
    let r = TransferRequest { verify: Verify::Size, ..req(TransferMode::Copy, &[&src], d.path()) };
    // The size stays, so verify passes; only the mtime shows the edit.
    let touch = |to: &Path| fs::File::options().write(true).open(to).unwrap().set_modified(std::time::SystemTime::UNIX_EPOCH).unwrap();
    let ev = drain(&start_with(r, Tuning { before_verify: Some(touch), ..Tuning::default() }), |_, _| {});
    assert_eq!(final_state(&ev), TransferState::Completed, "{ev:?}");
    assert_eq!(copied_paths(&ev), vec![d.path().join("a")]);
    let results = undo(undo_actions(&ev)[0]);
    assert!(matches!(&results[0].outcome, ItemOutcome::Failed(why) if why.contains("changed")), "{results:?}");
    assert!(d.path().join("a").exists(), "the edited copy is not trashed");
}

#[test]
fn t370_a_cancelled_copy_records_nothing() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = s.path().join("big");
    big_file(&src, 4 << 20);
    let h = start_with(req(TransferMode::Copy, &[&src], d.path()), slow());
    let ev = drain(&h, |e, h| {
        if matches!(e, TransferEvent::Progress { bytes_done, .. } if *bytes_done > 0) {
            h.cancel();
        }
    });
    assert_eq!(final_state(&ev), TransferState::Cancelled);
    assert!(undo_actions(&ev).is_empty(), "{ev:?}");
}

#[test]
fn t370_a_copy_over_the_stamp_cap_records_nothing() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (small, big) = (s.path().join("small"), s.path().join("big"));
    write_all(&small, &[("a", "a")]);
    write_all(&big, &[("a", "a"), ("b", "b")]);
    // `small` has 2 entries, `big` 3.
    let ev =
        drain(&start_with(req(TransferMode::Copy, &[&small, &big], d.path()), Tuning { stamp_max: 2, ..Tuning::default() }), |_, _| {});
    assert_eq!(final_state(&ev), TransferState::Completed, "{ev:?}");
    assert_eq!(copied_paths(&ev), vec![d.path().join("small")]);
}

#[test]
fn t370_a_cross_volume_move_is_recorded_and_moves_back_unless_the_target_changed() {
    test_env();
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (a, b, keep) = (s.path().join("a"), s.path().join("b"), s.path().join("keep"));
    for p in [&a, &b, &keep] {
        fs::write(p, b"src").unwrap();
    }
    fs::write(d.path().join("keep"), b"old").unwrap();
    let forced = || Tuning { force_copy: true, ..Tuning::default() };
    let h = start_with(req(TransferMode::Move, &[&a, &b, &keep], d.path()), forced());
    let ev = drain(&h, |e, h| {
        if matches!(e, TransferEvent::Conflict { .. }) {
            h.resolve(answer(ConflictAction::KeepBoth, false));
        }
    });
    assert_eq!(final_state(&ev), TransferState::Completed, "{ev:?}");
    let [UndoAction::MovedAcross(items)] = &undo_actions(&ev)[..] else { panic!("one MovedAcross undo: {ev:?}") };
    let pairs: Vec<_> = items.iter().map(|i| (i.from.clone(), i.to.clone())).collect();
    assert_eq!(pairs, vec![(a.clone(), d.path().join("a")), (b.clone(), d.path().join("b"))], "the Keep-both move is not recorded");
    assert_eq!(items[0].identity, crate::ops::identity(&d.path().join("a")).unwrap());

    // `b` is replaced at the target after the move: only `a` goes back.
    fs::remove_file(d.path().join("b")).unwrap();
    fs::write(d.path().join("b"), b"other").unwrap();
    let (requests, refused) = crate::ops::move_back_requests(items, Verify::Off);
    assert_eq!(refused.iter().map(|r| r.path.clone()).collect::<Vec<_>>(), vec![d.path().join("b")]);
    assert_eq!(requests, vec![req(TransferMode::Move, &[&d.path().join("a")], s.path())]);
    let ev = drain(&start_with(requests[0].clone(), forced()), |_, _| {});
    assert_eq!(final_state(&ev), TransferState::Completed, "{ev:?}");
    assert_eq!(fs::read(&a).unwrap(), b"src");
    assert!(!d.path().join("a").exists() && !b.exists());
}

#[test]
fn t370_a_cross_volume_folder_move_whose_source_cannot_be_removed_records_nothing() {
    test_env();
    if is_root() {
        return;
    }
    let (s, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let src = s.path().join("dir");
    write_all(&src, &[("a", "a")]);
    fs::set_permissions(&src, fs::Permissions::from_mode(0o555)).unwrap();
    let ev = drain(&start_with(req(TransferMode::Move, &[&src], d.path()), Tuning { force_copy: true, ..Tuning::default() }), |_, _| {});
    fs::set_permissions(&src, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(final_state(&ev), TransferState::Failed, "{ev:?}");
    assert!(src.join("a").exists() && d.path().join("dir/a").exists(), "{ev:?}");
    assert!(undo_actions(&ev).is_empty(), "a move that left its source is not undoable: {ev:?}");
}

#[test]
fn a_sync_copy_with_a_server_path_fails_without_starting() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("a.txt");
    fs::write(&src, b"a").unwrap();
    let dest = crate::fs::virtual_path("me@h:22", Path::new("/up"));
    let r = TransferRequest { names: Some(vec!["a.txt".into()]), ..req(TransferMode::Copy, &[&src], &dest) };
    let ev = drain(&start_transfer(r), |_, _| {});
    assert_eq!(final_state(&ev), TransferState::Failed, "{ev:?}");
    let why = "Sync works only with folders on this Mac or a mounted volume.";
    assert_eq!(items(&ev).iter().map(|r| &r.outcome).collect::<Vec<_>>(), [&ItemOutcome::Failed(why.into())]);
}

#[test]
fn folder_sync_unsupported_is_told_apart_from_real_errors() {
    let unsupported = |code| super::worker::sync_unsupported(&std::io::Error::from_raw_os_error(code));
    for code in [libc::ENOTSUP, libc::EOPNOTSUPP, libc::EINVAL] {
        assert!(unsupported(code), "{code}");
    }
    for code in [libc::EIO, libc::ENOSPC, libc::EDQUOT, libc::EACCES, libc::ENOENT] {
        assert!(!unsupported(code), "{code}");
    }
    assert!(!super::worker::sync_unsupported(&std::io::Error::other("no os code")));
}

#[test]
fn a_failed_folder_sync_is_skipped_only_on_a_network_volume() {
    let skippable = |code, flags| super::worker::folder_sync_skippable(&std::io::Error::from_raw_os_error(code), flags);
    let local = libc::MNT_LOCAL as u32;
    assert!(skippable(libc::ENOTSUP, 0), "network volume without folder sync");
    assert!(!skippable(libc::ENOTSUP, local), "a local volume never skips");
    assert!(!skippable(libc::EIO, 0), "a real error on a network volume still fails");
}

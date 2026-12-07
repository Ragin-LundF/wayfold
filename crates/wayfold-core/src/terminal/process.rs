//! Who holds a session's terminal (T3): the PTY's foreground process, found through the PTY and
//! the macOS `proc_*` calls, so agent detection needs no shell integration.

use std::ffi::OsString;
use std::fs::File;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::Arc;

/// The leader of the PTY's foreground process group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForegroundProcess {
    pub pid: libc::pid_t,
    /// File name of the executable, e.g. `claude` or `zsh`.
    pub name: String,
    /// `None` when macOS does not tell (process gone, no permission). Physical path: temp folders
    /// show as `/private/var/…`.
    pub cwd: Option<PathBuf>,
}

/// Asks a session's PTY for its foreground process. Cheap to clone and `Send`, so it can be polled
/// on a worker while the session itself stays on the UI thread. Each call costs a few syscalls,
/// about 20 to 400 µs in the T1 spike, but the kernel builds the paths on demand and may wait on a
/// hung network share holding the cwd or executable: never call it on the UI thread. The worker
/// drops its clone when the session ends, since a live clone keeps the PTY master open.
#[derive(Clone)]
pub struct ForegroundQuery(pub(super) Arc<File>);

impl ForegroundQuery {
    /// `pty` is a descriptor of the session's PTY master of its own; it stays open while a clone lives.
    pub(super) fn new(pty: File) -> Self {
        Self(Arc::new(pty))
    }

    /// `None` when nobody holds the terminal or the leader is already gone.
    pub fn foreground(&self) -> Option<ForegroundProcess> {
        let pid = foreground_pgrp(&self.0)?;
        let path = executable_path(pid)?;
        let name = path.file_name()?.to_string_lossy().into_owned();
        Some(ForegroundProcess { pid, name, cwd: working_dir(pid) })
    }
}

/// The PTY's foreground process group, `None` when there is none.
pub(super) fn foreground_pgrp(pty: &File) -> Option<libc::pid_t> {
    // SAFETY: tcgetpgrp on an open descriptor; it only reads.
    let pgrp = unsafe { libc::tcgetpgrp(pty.as_raw_fd()) };
    (pgrp > 0).then_some(pgrp)
}

fn executable_path(pid: libc::pid_t) -> Option<PathBuf> {
    // PROC_PIDPATHINFO_MAXSIZE (4096) is the size proc_pidpath documents as always enough.
    let mut buf = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer is valid for its full length, which is what we pass; proc_pidpath writes at
    // most that many bytes and returns the path length, or 0 / -1 when the process is gone or not ours.
    let len = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    let len = usize::try_from(len).ok().filter(|&len| len > 0 && len <= buf.len())?;
    Some(PathBuf::from(OsString::from_vec(buf[..len].to_vec())))
}

fn working_dir(pid: libc::pid_t) -> Option<PathBuf> {
    // SAFETY: proc_vnodepathinfo holds only integers and byte arrays, so all zeroes is a valid value.
    let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
    // The whole struct (2352 bytes); the kernel answers nothing to a smaller buffer (seen in T1).
    let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
    // SAFETY: `info` is valid for `size` bytes; proc_pidinfo writes at most that and returns the
    // number of bytes written, 0 or -1 on error. Anything short of the full struct is treated as an error.
    let written = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDVNODEPATHINFO, 0, (&raw mut info).cast(), size) };
    if written != size {
        return None;
    }
    // The path is NUL-terminated inside its fixed buffer; a missing NUL ends at the buffer's end.
    let bytes: Vec<u8> = info.pvi_cdir.vip_path.as_flattened().iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
    (!bytes.is_empty()).then(|| PathBuf::from(OsString::from_vec(bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vanished_process_has_no_path_or_cwd() {
        // The highest pid macOS hands out is 99998, so this one never exists.
        assert_eq!(executable_path(99_999_999), None);
        assert_eq!(working_dir(99_999_999), None);
    }
}

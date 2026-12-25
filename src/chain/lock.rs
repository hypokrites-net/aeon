// SPDX-License-Identifier: BSD-3-Clause
//! One writer of a state dir at a time, across every Aeon. The system lets
//! go of the lock when its process ends in any way.
//!
//! The lock is on the file of records itself, not on one of its own: Windows
//! gives an app from a package a private copy of every file it makes below
//! the user's data folder, so that two programs could each hold "the" lock.
//! For the same reason [`split`] looks whether all files are the same ones
//! that other programs see.

use super::Log;
use std::fs::{self, File};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

pub(super) struct Lock(File);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = system::unlock(&self.0);
    }
}

/// Wait for the lock, or say why there is none.
pub(super) fn take(root: &Path, wait: Duration) -> Result<Lock, String> {
    let name = Log::Records.name();
    let until = Instant::now() + wait;
    let mut pause = Duration::from_millis(1);
    let mut refused = 0;
    loop {
        match open(&root.join(name)).map(|f| (system::try_lock(&f), f)) {
            Ok((Ok(true), file)) => return Ok(Lock(file)),
            Ok((Ok(false), _)) => {}
            Ok((Err(e), _)) => return Err(format!("this folder cannot lock files ({e})")),
            // A scanner may have the file open for a moment.
            Err(e) if refused == 5 => return Err(format!("{name}: {e}")),
            Err(_) => refused += 1,
        }
        if Instant::now() >= until {
            return Err(format!(
                "another program held the chain's lock for {} s",
                wait.as_secs()
            ));
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(20));
    }
}

/// Open a file of records, which is made when there is none.
pub(super) fn open(path: &Path) -> io::Result<File> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)
}

#[cfg(not(windows))]
mod system {
    use std::fs::{File, TryLockError};
    use std::io;

    pub fn try_lock(file: &File) -> io::Result<bool> {
        match file.try_lock() {
            Ok(()) => Ok(true),
            Err(TryLockError::WouldBlock) => Ok(false),
            Err(TryLockError::Error(e)) => Err(e),
        }
    }

    pub fn unlock(file: &File) -> io::Result<()> {
        file.unlock()
    }
}

/// On Windows a lock keeps others from reading and writing what it covers:
/// this one covers one byte far behind the end of any file.
#[cfg(windows)]
#[allow(unsafe_code)]
mod system {
    use std::fs::File;
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{ERROR_IO_PENDING, ERROR_LOCK_VIOLATION};
    use windows_sys::Win32::Storage::FileSystem::{
        LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx, UnlockFileEx,
    };
    use windows_sys::Win32::System::IO::OVERLAPPED;

    fn far() -> OVERLAPPED {
        let mut at = OVERLAPPED::default();
        at.Anonymous.Anonymous.OffsetHigh = 0x4000_0000;
        at
    }

    pub fn try_lock(file: &File) -> io::Result<bool> {
        let flags = LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY;
        let mut at = far();
        // SAFETY: the handle is open for the whole call, which does not wait,
        // so that `at` is not used behind it.
        if unsafe { LockFileEx(file.as_raw_handle(), flags, 0, 1, 0, &mut at) } != 0 {
            return Ok(true);
        }
        let e = io::Error::last_os_error();
        match e.raw_os_error().map(|n| n as u32) {
            Some(ERROR_LOCK_VIOLATION | ERROR_IO_PENDING) => Ok(false),
            _ => Err(e),
        }
    }

    pub fn unlock(file: &File) -> io::Result<()> {
        let mut at = far();
        // SAFETY: as above.
        match unsafe { UnlockFileEx(file.as_raw_handle(), 0, 1, 0, &mut at) } {
            0 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        }
    }
}

/// Whether Windows shows this program, as one from a package, its own copy
/// of the file at `path`, going by where the file really is.
fn own_copy(really: &Path) -> bool {
    let path = really.to_string_lossy().to_ascii_lowercase();
    path.contains("\\packages\\") && path.contains("\\localcache\\")
}

/// Why this program cannot see the whole chain: some of its files are a
/// private copy and others are not. None when all are the one or the other.
pub(super) fn split<'a>(files: impl Iterator<Item = (&'a str, &'a Path)>) -> Option<String> {
    if cfg!(not(windows)) {
        return None;
    }
    split_by(files.filter_map(|(name, path)| Some((name, own_copy(&path.canonicalize().ok()?)))))
}

fn split_by<'a>(files: impl Iterator<Item = (&'a str, bool)>) -> Option<String> {
    let (own, shared): (Vec<_>, Vec<_>) = files.partition(|(_, own)| *own);
    let ((own, _), _) = (own.first()?, shared.first()?);
    Some(format!(
        "Windows gives this app its own copy of {own}, and not of the other files, so that it \
         does not see the whole chain: run Aeon from a terminal"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_private_copy_of_some_files_is_no_whole_chain() {
        let real = Path::new(r"\\?\C:\Users\u\AppData\Local\.aeon\events.jsonl");
        let copy = Path::new(
            r"\\?\C:\Users\u\AppData\Local\Packages\App_x\LocalCache\Local\.aeon\events.jsonl",
        );
        assert!(!own_copy(real) && own_copy(copy));
        let split = |files: &[(&'static str, bool)]| split_by(files.iter().copied());
        assert_eq!(split(&[("a", false), ("b", false)]), None);
        assert_eq!(split(&[("a", true), ("b", true)]), None);
        assert!(
            split(&[("a", false), ("b", true)])
                .unwrap()
                .contains("copy of b")
        );
    }

    #[test]
    fn the_lock_keeps_other_writers_out_and_readers_and_older_writers_in() {
        use std::io::Write;
        let root = crate::scratch::test_dir("chain-lock");
        let held = take(&root, Duration::ZERO).unwrap();
        assert!(take(&root, Duration::ZERO).is_err());
        // An Aeon from before the chain knows no lock: its line gets in.
        let path = root.join(Log::Records.name());
        let mut old = File::options().append(true).open(&path).unwrap();
        old.write_all(b"{}\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "{}\n");
        drop(held);
        drop(take(&root, Duration::ZERO).unwrap());
    }
}

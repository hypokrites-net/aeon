// SPDX-License-Identifier: BSD-3-Clause
//! Writing a file anew, and changing one that other programs use too.
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// An error that names the file or folder it came from, of the same kind.
pub(crate) fn at(path: &Path, e: io::Error) -> io::Error {
    io::Error::new(e.kind(), format!("{}: {e}", path.display()))
}

/// Put `bytes` in the place of `path` in one step: a reader meets the old file
/// or the new one, never a part of it. What fails leaves the old file.
pub(crate) fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    replace_with(path, |file| file.write_all(bytes))
}

/// The same for a file that only its owner may open.
pub(crate) fn replace_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    put(path, crate::sign::private_new, |file| file.write_all(bytes))
}

/// The same with a `write` that may refuse, or that copies a long file.
pub(crate) fn replace_with(
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    put(path, |new| File::create_new(new), write)
}

fn put(
    path: &Path,
    make: impl Fn(&Path) -> io::Result<File>,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| at(dir, e))?;
    }
    let done = loop {
        let mut new = path.as_os_str().to_owned();
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        new.push(format!(".{}-{count}.tmp", std::process::id()));
        let new = PathBuf::from(new);
        let mut file = match make(&new) {
            // Left by a killed process that had this number.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            made => made.map_err(|e| at(path, e))?,
        };
        let written = write(&mut file).and_then(|()| file.sync_all());
        drop(file);
        let done = written.and_then(|()| while_held(|| fs::rename(&new, path)));
        if done.is_err() {
            let _ = fs::remove_file(&new);
        }
        break done;
    };
    done.map_err(|e| at(path, e))
}

/// Windows refuses for the moment: access denied (5), or a sharing or lock
/// violation (32, 33), which have no error kind of their own.
fn held(e: &io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32 | 33))
}

/// How long a file that Windows refuses is asked for again. On a busy
/// machine one rename was refused for 0.8 s.
const HELD: Duration = Duration::from_secs(5);

/// Open, read or replace a file with `act`, again while another process or
/// another rename has it.
pub(crate) fn while_held<T>(act: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    held_for(HELD, act)
}

/// The same for so long, where somebody waits for the answer.
pub(crate) fn held_for<T>(most: Duration, mut act: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let start = Instant::now();
    loop {
        match act() {
            Err(e) if held(&e) && start.elapsed() < most => {
                std::thread::sleep(Duration::from_millis(5));
            }
            done => return done,
        }
    }
}

/// The right to change `path`, held through `PATH.lock` by one program at a
/// time from before it reads the file until it has replaced it.
pub(crate) fn change(path: &Path) -> io::Result<crate::HeldLock> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut lock = path.as_os_str().to_owned();
    lock.push(".lock");
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let mut file = File::options();
        let file = file.create(true).truncate(false).write(true).open(&lock)?;
        if let Some(held) = crate::HeldLock::try_new(file)? {
            return Ok(held);
        }
        if Instant::now() >= until {
            let busy = io::Error::new(io::ErrorKind::WouldBlock, "another program changes it");
            return Err(at(path, busy));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The files in `dir`, by name.
    fn names(dir: &Path) -> Vec<String> {
        let files = fs::read_dir(dir).unwrap();
        let mut names: Vec<_> = files
            .map(|f| f.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_file_is_replaced_whole_and_nothing_else_stays() {
        let dir = crate::scratch::test_dir("files-whole");
        let path = dir.join("new/a.json");
        replace(&path, b"one, which is longer").unwrap();
        replace(&path, b"two").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        replace_private(&path, b"three").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"three");
        assert_eq!(names(&dir.join("new")), ["a.json"]);
    }

    /// Whatever fails on the way, the old file stays, and it alone.
    #[test]
    fn a_failure_leaves_the_old_file_and_names_it() {
        let dir = crate::scratch::test_dir("files-failure");
        let path = dir.join("a.json");
        fs::write(&path, "old").unwrap();
        let full = |file: &mut File| {
            file.write_all(b"ha")?;
            Err(io::Error::from(io::ErrorKind::StorageFull))
        };
        let e = replace_with(&path, full).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::StorageFull);
        assert!(e.to_string().contains("a.json: "), "{e}");
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(names(&dir), ["a.json"]);
    }

    /// The new file is on the disk before it takes the place of the old one:
    /// what can't be flushed replaces nothing.
    #[test]
    fn a_file_that_cannot_be_flushed_replaces_nothing() {
        let dir = crate::scratch::test_dir("files-flush");
        let path = dir.join("a.json");
        fs::write(&path, "old").unwrap();
        // Windows flushes no file that is open for reading only, and Linux no
        // device without a disk.
        #[cfg(windows)]
        let other = path.clone();
        #[cfg(unix)]
        let other = PathBuf::from("/dev/null");
        let done = replace_with(&path, |file| {
            *file = File::open(&other)?;
            Ok(())
        });
        assert!(done.is_err());
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(names(&dir), ["a.json"]);
    }

    /// Two that write at once each have a file of their own, and what a killed
    /// process left under such a name is no hindrance.
    #[test]
    fn writers_at_once_do_not_meet() {
        let dir = crate::scratch::test_dir("files-writers");
        let path = dir.join("a.json");
        replace_with(&path, |file| {
            file.write_all(b"outer")?;
            replace(&path, b"inner")?;
            assert_eq!(fs::read(&path)?, b"inner");
            Ok(())
        })
        .unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"outer");
        let left = std::cell::Cell::new(true);
        let make = |new: &Path| {
            if left.replace(false) {
                fs::write(new, "left").unwrap();
            }
            File::create_new(new)
        };
        put(&path, make, |file| file.write_all(b"after")).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"after");
    }

    #[test]
    fn a_private_file_is_its_owners_alone() {
        let dir = crate::scratch::test_dir("files-private");
        let path = dir.join("a.json");
        fs::write(&path, "for all").unwrap();
        replace_private(&path, b"mine").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        #[cfg(windows)]
        {
            let file = File::open(&path).unwrap();
            assert!(!crate::sign::others_may_read(&file).unwrap());
        }
        assert_eq!(fs::read(&path).unwrap(), b"mine");
    }

    /// Windows replaces no file that another program has open.
    #[cfg(windows)]
    #[test]
    fn a_file_that_is_read_is_replaced_when_the_reader_is_done() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = crate::scratch::test_dir("files-held");
        let path = dir.join("a.json");
        fs::write(&path, "old").unwrap();
        let mut open = File::options();
        let file = open.read(true).share_mode(1).open(&path).unwrap();
        let reader = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(file);
        });
        replace(&path, b"new").unwrap();
        reader.join().unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
    }

    /// A refusal is for good on Linux: it is not asked again.
    #[cfg(unix)]
    #[test]
    fn a_refusal_does_not_wait() {
        let mut asked = 0;
        let refused = while_held(|| {
            asked += 1;
            Err::<(), _>(io::Error::from_raw_os_error(13))
        });
        assert_eq!(refused.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(asked, 1);
    }
}

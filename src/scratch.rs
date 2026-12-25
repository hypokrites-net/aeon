// SPDX-License-Identifier: BSD-3-Clause
//! What Aeon and its tests put in the system's temp folder. A folder made
//! here goes when its guard is dropped, also after an error or a panic; a
//! process that was killed leaves its own behind, and [`sweep`] removes
//! those at a later start. No other source names the temp folder
//! (tests/temp_folder.rs).
use std::{
    ffi::OsStr,
    fs, io,
    ops::Deref,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime},
};

/// How often, and how long apart, a removal is tried: on Windows a file that
/// a scanner or an ending process still has open cannot go yet.
const TRIES: u32 = 250;
const WAIT: Duration = Duration::from_millis(20);

/// A leftover younger than this stays.
const OLD: Duration = Duration::from_secs(86_400);

/// The folders the program makes: `aeon-<kind>-<pid>-<number>`.
const KINDS: [&str; 5] = ["verify", "visible", "grade", "tester", "book"];

/// A folder in the temp folder, removed with all it holds when dropped.
/// Declare it before what opens files in it: that is dropped first then.
#[derive(Debug)]
pub struct Scratch(PathBuf);

impl Scratch {
    /// A new folder of this process, of one of the [`KINDS`].
    pub(crate) fn new(kind: &str) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            match Self::named(&format!("{kind}-{}-{n}", std::process::id())) {
                // Left by a killed process that had this number.
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                made => return made,
            }
        }
    }

    /// The new folder `aeon-<name>`; an error when there is one.
    pub(crate) fn named(name: &str) -> io::Result<Self> {
        let path = file(&format!("aeon-{name}"));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}

impl Deref for Scratch {
    type Target = PathBuf;
    fn deref(&self) -> &PathBuf {
        &self.0
    }
}

impl AsRef<Path> for Scratch {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<OsStr> for Scratch {
    fn as_ref(&self) -> &OsStr {
        self.0.as_os_str()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        for _ in 0..TRIES {
            // "Not found" may also be said of an entry that is just going.
            if fs::remove_dir_all(&self.0).is_ok() || self.0.symlink_metadata().is_err() {
                return;
            }
            std::thread::sleep(WAIT);
        }
    }
}

/// A folder that nobody makes.
pub(crate) fn nowhere() -> PathBuf {
    file("aeon-nowhere")
}

/// A new, empty folder for a test, which holds its guard to its end.
#[doc(hidden)]
pub fn test_dir(name: &str) -> Scratch {
    let plain = |c: char| if c.is_ascii_alphanumeric() { c } else { '_' };
    let name: String = name.chars().map(plain).collect();
    Scratch::new(&format!("test-{name}")).unwrap()
}

/// Copy a folder of fixtures with all it holds.
#[doc(hidden)]
pub fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let path = entry.unwrap().path();
        let to = to.join(path.file_name().unwrap());
        if path.is_dir() {
            copy_tree(&path, &to);
        } else {
            fs::copy(&path, &to).unwrap();
        }
    }
}

/// The path of the file `name` in the temp folder.
pub(crate) fn file(name: &str) -> PathBuf {
    std::env::temp_dir().join(name)
}

/// What a stop file holds: the word, and the process that asks.
pub(crate) fn stop_text(pid: u32) -> String {
    format!("stop\n{pid}\n")
}

/// Remove what killed processes of Aeon left in the temp folder, beside the
/// caller's work: the folder may hold very many entries.
pub fn sweep() {
    sweep_beside(file(""));
}

fn sweep_beside(dir: PathBuf) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        if let Ok(machine) = crate::run::condition::machine() {
            let lives = |pid| machine.procs.contains_key(&pid);
            sweep_in(&dir, SystemTime::now(), &lives);
        }
    })
}

/// The process a folder of the program is named after, None for any other
/// name. A benchmark attempt is `aeon-bench-<time>-<pid>-<task>-<trial>`.
pub(crate) fn maker(name: &str) -> Option<u32> {
    let (kind, rest) = name.strip_prefix("aeon-")?.split_once('-')?;
    let (first, second) = rest.split_once('-')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let pid = match kind {
        "bench" => {
            second
                .split_once('-')
                .filter(|(_, task)| digits(first) && !task.is_empty())?
                .0
        }
        _ if KINDS.contains(&kind) && digits(second) => first,
        _ => return None,
    };
    digits(pid).then(|| pid.parse().ok())?
}

/// The process that wrote a stop file, None when it is no such file.
fn asker(name: &str, path: &Path) -> Option<u32> {
    name.strip_prefix("aeon-stop-")?;
    let text = crate::bounded::read_text(path, 32).ok()?;
    let pid = text
        .strip_prefix("stop\n")?
        .strip_suffix('\n')?
        .parse()
        .ok()?;
    (text == stop_text(pid)).then_some(pid)
}

/// Remove from `dir` what the program made there, when it is older than a day
/// at `now`, its process no longer lives and it belongs to this user. Links
/// are neither followed nor removed.
fn sweep_in(dir: &Path, now: SystemTime, lives: &dyn Fn(u32) -> bool) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str().filter(|n| n.starts_with("aeon-")) else {
            continue;
        };
        let path = entry.path();
        let Ok(meta) = path.symlink_metadata() else {
            continue;
        };
        let age = meta
            .modified()
            .ok()
            .and_then(|t| now.duration_since(t).ok());
        if age.is_none_or(|age| age <= OLD) || !own(&meta) {
            continue;
        }
        let gone = |pid: Option<u32>| pid.is_some_and(|pid| !lives(pid));
        if meta.is_dir() && gone(maker(name)) {
            let _ = fs::remove_dir_all(&path);
        } else if meta.is_file() && gone(asker(name, &path)) {
            let _ = fs::remove_file(&path);
        }
    }
}

/// Whether the entry is this user's: on Linux all users share the folder.
#[cfg(unix)]
fn own(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    fs::metadata("/proc/self").is_ok_and(|me| me.uid() == meta.uid())
}

#[cfg(not(unix))]
fn own(_: &fs::Metadata) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No process has this number.
    const GONE: u32 = u32::MAX - 5;

    fn link_dir(to: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        std::os::unix::fs::symlink(to, link).unwrap();
        // Windows asks for a right that not every user has.
        #[cfg(windows)]
        return std::os::windows::fs::symlink_dir(to, link).is_ok();
        #[cfg(unix)]
        true
    }

    #[test]
    fn a_folder_goes_with_its_guard_also_after_a_panic() {
        let dir = test_dir("guard: a/b");
        let path = dir.to_path_buf();
        assert_eq!(path.parent(), file("x").parent());
        assert_eq!(file("x"), std::env::temp_dir().join("x"));
        let name = path.file_name().unwrap().to_str().unwrap();
        let start = format!("aeon-test-guard__a_b-{}-", std::process::id());
        assert!(name.starts_with(&start), "{name}");
        fs::create_dir_all(dir.join("a/b")).unwrap();
        fs::write(dir.join("a/b/c"), "x").unwrap();
        drop(dir);
        assert!(!path.exists());

        let caught = std::panic::catch_unwind(|| {
            let dir = test_dir("panic");
            fs::write(dir.join("a"), "x").unwrap();
            std::panic::panic_any(dir.to_path_buf());
        });
        let path = caught.unwrap_err().downcast::<PathBuf>().unwrap();
        assert!(!path.exists());
    }

    /// What cannot go yet is tried again: a file open without sharing on
    /// Windows, a folder that may not be changed elsewhere.
    #[test]
    fn a_removal_waits_for_what_is_still_held() {
        let dir = test_dir("held");
        let path = dir.to_path_buf();
        let inner = dir.join("inner");
        fs::create_dir(&inner).unwrap();
        fs::write(inner.join("a"), "x").unwrap();
        #[cfg(windows)]
        let release = {
            use std::os::windows::fs::OpenOptionsExt;
            let mut open = fs::OpenOptions::new();
            let held = open.read(true).share_mode(0).open(inner.join("a"));
            let held = held.unwrap();
            move || drop(held)
        };
        #[cfg(unix)]
        let release = {
            use std::os::unix::fs::PermissionsExt;
            let mode = |mode| fs::Permissions::from_mode(mode);
            fs::set_permissions(&inner, mode(0o500)).unwrap();
            move || fs::set_permissions(&inner, mode(0o700)).unwrap()
        };
        let holder = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            release();
        });
        drop(dir);
        assert!(!path.exists());
        let _ = holder.join();
    }

    #[test]
    fn a_folder_is_never_shared_with_a_leftover() {
        let first = test_dir("taken");
        let name = first.file_name().unwrap().to_str().unwrap();
        let (start, n) = name.rsplit_once('-').unwrap();
        let start = start.strip_prefix("aeon-").unwrap();
        let n: u64 = n.parse().unwrap();
        let left: Vec<_> = (n + 1..n + 60)
            .map(|n| Scratch::named(&format!("{start}-{n}")).unwrap())
            .collect();
        let new = test_dir("taken");
        assert!(left.iter().all(|dir| **dir != *new));

        let taken = Scratch::named(&format!("{start}-{}", n + 1));
        assert_eq!(taken.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert!(left[0].is_dir());
    }

    #[test]
    fn only_names_of_the_program_name_a_maker() {
        for kind in KINDS {
            assert_eq!(maker(&format!("aeon-{kind}-7-0")), Some(7), "{kind}");
        }
        assert_eq!(maker("aeon-bench-1700-7-a-task-1"), Some(7));
        for name in [
            "verify-7-0",
            "aeon-verify-7",
            "aeon-verify-7-",
            "aeon-verify--7",
            "aeon-verify-7-x",
            "aeon-verify-x-7",
            "aeon-verify-7-0-1",
            "aeon-verify-+7-0",
            "aeon-verify-7-+0",
            "aeon-verify-99999999999-0",
            "aeon-verify-name-7-0",
            "aeon-test-7-0",
            "aeon-prompt-7-0",
            "aeon-stop-7-0",
            "aeon-bench-1700-7",
            "aeon-bench-1700-7-",
            "aeon-bench-x-7-a-1",
            "aeon-bench-1700-x-a-1",
        ] {
            assert_eq!(maker(name), None, "{name}");
        }
    }

    #[test]
    fn only_old_leftovers_of_gone_processes_are_swept() {
        let base = test_dir("sweep");
        let (temp, outside) = (base.join("temp"), base.join("outside"));
        fs::create_dir_all(&temp).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("keep"), "x").unwrap();
        let folder = |name: &str| {
            fs::create_dir_all(temp.join(name).join("sub")).unwrap();
            fs::write(temp.join(name).join("sub/a"), "x").unwrap();
        };
        let left = ["aeon-verify-7-0", "aeon-bench-1700-7-task-1"];
        let kept = [
            "aeon-verify-8-0",
            "aeon-bench-1700-8-task-1",
            "aeon-test-x-7-0",
            "aeon-prompt-7-0",
            "other-7-0",
            "aeon-stop-folder",
        ];
        left.iter().chain(&kept).for_each(|name| folder(name));
        // A link in a leftover goes, what it names stays.
        link_dir(&outside, &temp.join("aeon-verify-7-0/link"));
        let linked = link_dir(&outside, &temp.join("aeon-grade-7-9"));
        let files = [
            ("aeon-stop-r7", "stop\n7\n", false),
            ("aeon-stop-r8", "stop\n8\n", true),
            ("aeon-stop-old", "stop\n", true),
            ("aeon-stop-other", "stop\n7\nmore\n", true),
            ("aeon-stop-zero", "stop\n07\n", true),
            ("aeon-grade-7-1", "stop\n7\n", true),
            ("other-stop-r7", "stop\n7\n", true),
        ];
        for (name, text, _) in files {
            fs::write(temp.join(name), text).unwrap();
        }
        let names = || {
            let entries = fs::read_dir(&temp).unwrap();
            let names = entries.map(|e| e.unwrap().file_name().into_string().unwrap());
            names.collect::<std::collections::BTreeSet<_>>()
        };
        let all = names();
        let lives = |pid| pid == 8;
        let times = all.iter().map(|name| {
            let meta = temp.join(name).symlink_metadata().unwrap();
            meta.modified().unwrap()
        });
        let (first, last) = (times.clone().min().unwrap(), times.max().unwrap());
        for young in [SystemTime::UNIX_EPOCH, last, first + OLD] {
            sweep_in(&temp, young, &lives);
            assert_eq!(names(), all);
        }
        sweep_in(&temp, last + OLD + Duration::from_secs(1), &lives);
        let mut expected: std::collections::BTreeSet<_> =
            kept.iter().map(|name| name.to_string()).collect();
        let stay = files.iter().filter(|f| f.2);
        expected.extend(stay.map(|f| f.0.to_string()));
        if linked {
            expected.insert("aeon-grade-7-9".into());
        }
        assert_eq!(names(), expected);
        assert!(outside.join("keep").is_file());
        assert!(temp.join("aeon-verify-8-0/sub/a").is_file());
        sweep_in(&temp.join("absent"), last, &lives);
    }

    /// With the clock and the processes of this machine.
    #[test]
    fn a_sweep_beside_the_work_asks_the_machine() {
        let dir = test_dir("beside");
        let day = Duration::from_secs(86_400);
        for (name, pid, age) in [
            ("aeon-stop-gone", GONE, 2 * day),
            ("aeon-stop-young", GONE, day / 2),
            ("aeon-stop-lives", std::process::id(), 2 * day),
        ] {
            fs::write(dir.join(name), stop_text(pid)).unwrap();
            let file = fs::OpenOptions::new().write(true).open(dir.join(name));
            file.unwrap().set_modified(SystemTime::now() - age).unwrap();
        }
        sweep_beside(dir.to_path_buf()).join().unwrap();
        assert!(!dir.join("aeon-stop-gone").exists());
        assert!(dir.join("aeon-stop-young").exists());
        assert!(dir.join("aeon-stop-lives").exists());
    }

    /// All users of a Linux machine share its temp folder.
    #[cfg(unix)]
    #[test]
    fn an_entry_of_another_user_is_not_ours() {
        use std::os::unix::fs::MetadataExt;
        let dir = test_dir("own");
        let mine = fs::metadata(&dir).unwrap();
        assert!(own(&mine));
        let init = fs::metadata("/proc/1").unwrap();
        assert_eq!(own(&init), init.uid() == mine.uid());
    }
}

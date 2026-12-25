// SPDX-License-Identifier: BSD-3-Clause
//! Whether this Aeon has the rights of the system (administrator on Windows;
//! root, or the capability that admin mode needs, on Linux), and what it
//! then leaves alone. This is the one place that decides it: everything else
//! asks here, and tests answer in its place.
//!
//! An Aeon with the rights starts no other program and answers no request of
//! another process: a program of the normal account could have changed
//! either, and would get the rights that way. One command at a time can say
//! otherwise, with `--with-rights` on its own command line and nowhere else.
#![allow(unsafe_code)]
use std::{
    io,
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

/// The flag of a command that may start a program with the rights. No
/// setting and no variable stands in for it.
pub const FLAG: &str = "--with-rights";
/// What a figure says that a program would have to be started for.
pub const NOT_READ: &str = "not read while Aeon has administrator rights";
/// Why a program was not started.
pub const NOT_STARTED: &str = "Aeon has administrator rights and starts no other program";
/// What the live view says once.
pub const ALONE: &str = "With administrator rights Aeon starts no tool and answers no other program: that waits for a normal Aeon";

static ALLOWED: AtomicBool = AtomicBool::new(false);

/// Whether this process has the rights of the system.
pub fn held() -> bool {
    #[cfg(test)]
    if let Some((held, _)) = testing::pretended() {
        return held;
    }
    static HELD: OnceLock<bool> = OnceLock::new();
    *HELD.get_or_init(of_system)
}

fn of_system() -> bool {
    #[cfg(windows)]
    return crate::run::deep::elevated();
    #[cfg(target_os = "linux")]
    return std::fs::read_to_string("/proc/self/status").is_ok_and(|s| status_says(&s));
    #[cfg(not(any(windows, target_os = "linux")))]
    false
}

/// What Linux says of a process in `/proc/<pid>/status`: its effective user
/// is root, or it may listen to the kernel's process events (CAP_NET_ADMIN),
/// which is what admin mode needs.
#[cfg(any(target_os = "linux", test))]
pub fn status_says(status: &str) -> bool {
    let line = |name: &str| status.lines().find_map(|l| l.strip_prefix(name));
    let effective = line("Uid:").and_then(|ids| ids.split_whitespace().nth(1));
    effective == Some("0") || crate::observe::netlink::can_listen(status)
}

/// The command line of this very command said `--with-rights`.
pub fn allow() {
    ALLOWED.store(true, Ordering::Release);
}

fn allowed() -> bool {
    #[cfg(test)]
    if let Some((_, allowed)) = testing::pretended() {
        return allowed;
    }
    ALLOWED.load(Ordering::Acquire)
}

/// Whether a program may be started now. With the rights none is, unless the
/// command line of this command allowed it.
pub fn may_start() -> io::Result<()> {
    match held() && !allowed() {
        true => Err(io::Error::new(io::ErrorKind::PermissionDenied, NOT_STARTED)),
        false => Ok(()),
    }
}

/// Which user's files a process writes.
pub trait Ids {
    /// The effective user: 0 is root.
    fn effective(&self) -> u32;
    /// Give up root's groups and write files as this user and group from
    /// here on. An error when the system did not do it.
    fn write_as(&mut self, uid: u32, gid: u32) -> io::Result<()>;
}

/// As root on a ledger folder that is somebody else's (`sudo -E`): every file
/// made from here on is its owner's, and every file is opened as its owner
/// would open it. The system does that itself, so no file is given away
/// afterwards and no link in the folder leads root anywhere. `folder` gives
/// the user and group of the folder, or of the nearest one above it that is
/// there. Ok(true) when the owner was taken; an error when it could not be:
/// then nothing may be written.
pub fn write_as_owner(
    ids: &mut impl Ids,
    folder: impl FnOnce() -> io::Result<(u32, u32)>,
) -> io::Result<bool> {
    // A normal user, also one with a capability, writes its own files.
    if ids.effective() != 0 {
        return Ok(false);
    }
    match folder()? {
        // Root's own ledger.
        (0, _) => Ok(false),
        (uid, gid) => ids.write_as(uid, gid).map(|()| true),
    }
}

/// The user and group of this folder; where it is not there yet, of the
/// nearest folder above it that is.
#[cfg(unix)]
pub fn owner_of(dir: &std::path::Path) -> io::Result<(u32, u32)> {
    use std::os::unix::fs::MetadataExt;
    let found = dir.ancestors().find_map(|d| std::fs::metadata(d).ok());
    let found = found.ok_or(io::ErrorKind::NotFound)?;
    Ok((found.uid(), found.gid()))
}

/// The ids of this process.
#[cfg(target_os = "linux")]
pub struct System;

#[cfg(target_os = "linux")]
impl Ids for System {
    fn effective(&self) -> u32 {
        // SAFETY: a plain call that cannot fail.
        unsafe { libc::geteuid() }
    }

    fn write_as(&mut self, uid: u32, gid: u32) -> io::Result<()> {
        // SAFETY: plain calls with plain numbers. The ids for files are those
        // of the calling thread and of the threads it starts later, so this
        // runs before the first thread.
        unsafe {
            if libc::setgroups(0, std::ptr::null()) != 0 {
                return Err(io::Error::last_os_error());
            }
            libc::setfsgid(gid);
            libc::setfsuid(uid);
            // Neither says whether it worked; asked again, each names what
            // is in force.
            if libc::setfsgid(gid) as u32 != gid || libc::setfsuid(uid) as u32 != uid {
                return Err(io::Error::other("the system kept root's ids for files"));
            }
        }
        Ok(())
    }
}

/// Called first of all, before any file is opened and any thread started.
/// An error is a sentence for the user: Aeon then ends without writing.
pub fn enter() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        let folder = || owner_of(&crate::history::storage::state_dir()?);
        write_as_owner(&mut System, folder).map_err(|e| {
            format!("started as root, Aeon could not write the ledger as its owner ({e}): nothing is opened. Start it without sudo")
        })?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod testing {
    use std::cell::Cell;

    thread_local! {
        static PRETENDED: Cell<Option<(bool, bool)>> = const { Cell::new(None) };
    }

    pub(super) fn pretended() -> Option<(bool, bool)> {
        PRETENDED.get()
    }

    /// While it lives, this thread's Aeon has the rights or has none, and
    /// its command line allowed starts or did not.
    pub(crate) struct Pretend(Option<(bool, bool)>);

    pub(crate) fn pretend(held: bool, allowed: bool) -> Pretend {
        Pretend(PRETENDED.replace(Some((held, allowed))))
    }

    impl Drop for Pretend {
        fn drop(&mut self) {
            PRETENDED.set(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{testing::pretend, *};

    #[test]
    fn with_the_rights_no_program_is_started_unless_the_command_said_so() {
        {
            let _normal = pretend(false, false);
            assert!(!held());
            may_start().unwrap();
        }
        {
            let _rights = pretend(true, false);
            assert!(held());
            let why = may_start().unwrap_err();
            assert_eq!(why.kind(), io::ErrorKind::PermissionDenied);
            assert_eq!(why.to_string(), NOT_STARTED);
        }
        let _flagged = pretend(true, true);
        assert!(held());
        may_start().unwrap();
    }

    #[test]
    fn linux_says_root_or_the_capability_of_the_events() {
        let status = |uid: &str, caps: &str| {
            format!("Name:\taeon\nUid:\t{uid}\nGid:\t1000\t1000\t1000\t1000\nCapEff:\t{caps}\n")
        };
        // The effective user is the second number.
        assert!(status_says(&status("1000\t0\t0\t0", "0000000000000000")));
        assert!(!status_says(&status(
            "0\t1000\t1000\t1000",
            "0000000000000000"
        )));
        // A normal user with CAP_NET_ADMIN (bit 12) alone.
        assert!(status_says(&status(
            "1000\t1000\t1000\t1000",
            "0000000000001000"
        )));
        assert!(!status_says(&status(
            "1000\t1000\t1000\t1000",
            "0000000000000fff"
        )));
        assert!(!status_says(""));
    }

    /// Made-up ids: what was asked of the system.
    struct Fake {
        effective: u32,
        asked: Vec<(u32, u32)>,
        refuses: bool,
    }

    impl Ids for Fake {
        fn effective(&self) -> u32 {
            self.effective
        }
        fn write_as(&mut self, uid: u32, gid: u32) -> io::Result<()> {
            self.asked.push((uid, gid));
            match self.refuses {
                true => Err(io::Error::other("kept")),
                false => Ok(()),
            }
        }
    }

    fn fake(effective: u32) -> Fake {
        Fake {
            effective,
            asked: Vec::new(),
            refuses: false,
        }
    }

    #[test]
    fn root_on_another_users_ledger_writes_as_its_owner() {
        // sudo -E: root, and the folder is the user's.
        let mut root = fake(0);
        assert!(write_as_owner(&mut root, || Ok((1000, 1001))).unwrap());
        assert_eq!(root.asked, [(1000, 1001)]);
        // sudo without -E: root's own ledger stays root's.
        let mut root = fake(0);
        assert!(!write_as_owner(&mut root, || Ok((0, 0))).unwrap());
        assert!(root.asked.is_empty());
        // A normal user is asked nothing, and the folder is not even looked at.
        let mut user = fake(1000);
        let unasked = || -> io::Result<(u32, u32)> { panic!("looked at the folder") };
        assert!(!write_as_owner(&mut user, unasked).unwrap());
        assert!(user.asked.is_empty());
    }

    #[test]
    fn when_the_owner_cannot_be_taken_that_is_an_error_and_nothing_is_written() {
        let mut root = fake(0);
        root.refuses = true;
        let why = write_as_owner(&mut root, || Ok((1000, 1000))).unwrap_err();
        assert_eq!(why.to_string(), "kept");
        // Nobody can say whose folder it is: no guess.
        let mut root = fake(0);
        let unknown = || Err(io::ErrorKind::NotFound.into());
        assert!(write_as_owner(&mut root, unknown).is_err());
        assert!(root.asked.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_is_not_there_yet_has_the_owner_of_the_one_above() {
        use std::os::unix::fs::MetadataExt;
        let dir = crate::scratch::test_dir("rights-owner");
        let mine = std::fs::metadata(&*dir).unwrap();
        let later = dir.join("not").join("there").join("yet");
        assert_eq!(owner_of(&later).unwrap(), (mine.uid(), mine.gid()));
        assert_eq!(owner_of(&dir).unwrap(), (mine.uid(), mine.gid()));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn this_process_says_who_it_is() {
        // No test runs as root: the system is asked, and nothing is changed.
        let me = System.effective();
        assert_ne!(me, 0, "the tests are not for root");
        let unasked = || -> io::Result<(u32, u32)> { panic!("looked at the folder") };
        assert!(!write_as_owner(&mut System, unasked).unwrap());
    }
}

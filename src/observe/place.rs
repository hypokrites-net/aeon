// SPDX-License-Identifier: BSD-3-Clause
//! Where this program is installed, for admin mode: the system's question
//! gives the rights to the program file it is shown, so Aeon puts it only
//! when that file, its folder and every folder above can be changed by
//! administrators alone (root on Linux). Elsewhere another program of the
//! account could change the file between two questions and get the rights
//! with the next one.
//!
//! The check is a reminder for an honest install, not a defence: a changed
//! program would leave it out. It is strict where it cannot tell: whatever
//! it does not know counts as open.
use std::path::{Path, PathBuf};

/// Which of the three was looked at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// The program file.
    File,
    /// The folder it is in: a file put there may be loaded with it.
    Folder,
    /// A folder above that one.
    Above,
}

/// Why the question is not put.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Open {
    /// Who can change this part could not be read, or it is not a place
    /// with rights at all (a network drive, a disk without them).
    Unknown(Part),
    /// Others than administrators can change this part.
    Others(Part),
}

/// The one sentence F12 says: why not, and how to install it so.
pub fn sentence(open: Open) -> String {
    let (Open::Unknown(part) | Open::Others(part)) = open;
    let what = match part {
        Part::File => "its program file",
        Part::Folder => "the folder it is in",
        Part::Above => "a folder above it",
    };
    let why = match open {
        Open::Unknown(_) => format!("who can change {what} could not be read"),
        Open::Others(_) if cfg!(windows) => format!("{what} can be changed without them"),
        Open::Others(_) => format!("{what} can be changed by others than root"),
    };
    let how = match cfg!(windows) {
        true => {
            "from an administrator terminal copy aeon.exe into a folder of its own under Program Files and start it there"
        }
        false => {
            "as root put aeon where only root can write, such as /usr/local/bin, and start it there"
        }
    };
    let rights = match cfg!(windows) {
        true => "administrator rights",
        false => "root's rights",
    };
    format!(
        "Admin mode asks for {rights} only for an Aeon that nobody else can change, and {why}: {how}"
    )
}

/// The parts of a path from the file up to the root.
fn parts(file: &Path) -> impl Iterator<Item = (Part, &Path)> {
    let part = |at: usize| match at {
        0 => Part::File,
        1 => Part::Folder,
        _ => Part::Above,
    };
    file.ancestors()
        .enumerate()
        .map(move |(at, p)| (part(at), p))
}

/// Whether this program is installed where administrators alone can change
/// it: then its file, by the resolved path that was checked, which is the
/// one to start. The error is the sentence for the user.
pub fn of_this_program() -> Result<PathBuf, String> {
    let unknown = sentence(Open::Unknown(Part::File));
    let file = std::env::current_exe().map_err(|_| unknown.clone())?;
    // Links and junctions resolved: what is checked is what would run,
    // however this Aeon was started.
    let file = std::fs::canonicalize(file).map_err(|_| unknown)?;
    of(&file).and_then(|()| beside(&file)).map_err(sentence)?;
    Ok(file)
}

/// Files beside the program that Windows may load with it.
const BESIDE: usize = 512;

/// On Windows a library beside a program is loaded with it, and so is what
/// a folder named after the program holds: whatever lies in the program's
/// folder must be as closed as the program. Other systems load nothing
/// from there.
fn beside(file: &Path) -> Result<(), Open> {
    if !cfg!(windows) {
        return Ok(());
    }
    let unknown = Open::Unknown(Part::Folder);
    let folder = file.parent().ok_or(unknown)?;
    let entries = std::fs::read_dir(folder).map_err(|_| unknown)?;
    for (at, entry) in entries.enumerate() {
        // More than a program's own folder holds: not looked through.
        if at >= BESIDE {
            return Err(unknown);
        }
        let path = entry.map_err(|_| unknown)?.path();
        os::closed(Part::File, &path).map_err(|open| match open {
            Open::Others(_) => Open::Others(Part::Folder),
            Open::Unknown(_) => unknown,
        })?;
    }
    Ok(())
}

/// The same for any file, by its resolved path.
pub fn of(file: &Path) -> Result<(), Open> {
    for (part, path) in parts(file) {
        os::closed(part, path)?;
    }
    Ok(())
}

#[cfg(unix)]
mod os {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    /// Root's, and neither its group nor others may write.
    pub(super) fn judge(part: Part, uid: u32, mode: u32) -> Result<(), Open> {
        match uid == 0 && mode & 0o022 == 0 {
            true => Ok(()),
            false => Err(Open::Others(part)),
        }
    }

    pub(super) fn closed(part: Part, path: &Path) -> Result<(), Open> {
        // Not through a link: the resolved path has none.
        let meta = std::fs::symlink_metadata(path).map_err(|_| Open::Unknown(part))?;
        if meta.file_type().is_symlink() {
            return Err(Open::Unknown(part));
        }
        judge(part, meta.uid(), meta.mode())
    }
}

#[cfg(windows)]
mod os {
    #![allow(unsafe_code)]
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null_mut;
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{
            ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, Authorization::*, DACL_SECURITY_INFORMATION,
            GetAce, OWNER_SECURITY_INFORMATION, PSID,
        },
    };

    /// Administrators, the system itself, and the installer of Windows.
    const TRUSTED: [&str; 3] = [
        "S-1-5-32-544",
        "S-1-5-18",
        "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
    ];

    /// One entry of who may do what.
    #[derive(Clone, Copy, Debug)]
    pub(super) struct Ace {
        /// 0 allows, 1 denies; any other kind is not known here.
        pub kind: u8,
        /// For what is made inside only, not for this file or folder.
        pub inherit_only: bool,
        pub mask: u32,
        /// For administrators, the system or the installer of Windows.
        pub trusted: bool,
    }

    const DELETE: u32 = 0x0001_0000;
    const WRITE_DAC: u32 = 0x0004_0000;
    const WRITE_OWNER: u32 = 0x0008_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const GENERIC_ALL: u32 = 0x1000_0000;
    /// Write data, or add a file.
    const WRITE_DATA: u32 = 0x2;
    /// Append data, or add a folder.
    const APPEND_DATA: u32 = 0x4;
    const WRITE_EA: u32 = 0x10;
    const DELETE_CHILD: u32 = 0x40;
    const WRITE_ATTRIBUTES: u32 = 0x100;

    /// What nobody else may have on this part: every right that changes
    /// it. For a file the low bits are its data, for a folder what is
    /// added to it and taken out of it. One is let pass, above the
    /// program's folder only: a new folder there harms nothing, and every
    /// user may make one at the root of a disk of Windows.
    fn forbidden(part: Part) -> u32 {
        let all = DELETE
            | WRITE_DAC
            | WRITE_OWNER
            | GENERIC_WRITE
            | GENERIC_ALL
            | WRITE_DATA
            | APPEND_DATA
            | WRITE_EA
            | WRITE_ATTRIBUTES
            | DELETE_CHILD;
        match part {
            Part::File | Part::Folder => all,
            Part::Above => all & !APPEND_DATA,
        }
    }

    /// `aces` None: there is no list, and so everybody may do everything.
    pub(super) fn judge(part: Part, owner_trusted: bool, aces: Option<&[Ace]>) -> Result<(), Open> {
        let Some(aces) = aces else {
            return Err(Open::Others(part));
        };
        // The owner may always change who may do what.
        if !owner_trusted {
            return Err(Open::Others(part));
        }
        for ace in aces {
            match ace.kind {
                // A denial takes away, never gives.
                1 => {}
                0 if ace.inherit_only || ace.trusted => {}
                0 if ace.mask & forbidden(part) == 0 => {}
                0 => return Err(Open::Others(part)),
                _ => return Err(Open::Unknown(part)),
            }
        }
        Ok(())
    }

    fn sid_text(sid: PSID) -> Option<String> {
        let mut text = null_mut();
        // SAFETY: a valid SID from the descriptor that is still held; the
        // text is freed here.
        unsafe {
            if ConvertSidToStringSidW(sid, &mut text) == 0 || text.is_null() {
                return None;
            }
            let len = (0..256).find(|&i| *text.add(i) == 0);
            let said =
                len.map(|len| String::from_utf16_lossy(std::slice::from_raw_parts(text, len)));
            LocalFree(text.cast());
            said
        }
    }

    fn trusted(sid: PSID) -> bool {
        !sid.is_null() && sid_text(sid).is_some_and(|s| TRUSTED.contains(&s.as_str()))
    }

    pub(super) fn closed(part: Part, path: &Path) -> Result<(), Open> {
        let unknown = Open::Unknown(part);
        // A plain path on a drive with a letter; nothing over the network.
        let text = path.to_str().ok_or(unknown)?;
        let plain = text.strip_prefix(r"\\?\").unwrap_or(text);
        let bytes = plain.as_bytes();
        if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || &bytes[1..3] != b":\\" {
            return Err(unknown);
        }
        let wide: Vec<u16> = Path::new(plain)
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect();
        let (mut owner, mut dacl): (PSID, *mut ACL) = (null_mut(), null_mut());
        let mut descriptor = null_mut();
        // SAFETY: a nul-ended path and out pointers that live for the call;
        // the descriptor is freed below, after the last use of what points
        // into it.
        let code = unsafe {
            GetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                &mut dacl,
                null_mut(),
                &mut descriptor,
            )
        };
        if code != 0 || descriptor.is_null() {
            return Err(unknown);
        }
        let read = || -> Result<Option<Vec<Ace>>, Open> {
            if dacl.is_null() {
                return Ok(None);
            }
            // SAFETY: the list is inside the descriptor, which is held; each
            // entry starts with a header that says its kind, and the two
            // kinds read here have the mask and then the SID.
            unsafe {
                let mut aces = Vec::new();
                for at in 0..u32::from((*dacl).AceCount) {
                    let mut ace = null_mut();
                    if GetAce(dacl, at, &mut ace) == 0 || ace.is_null() {
                        return Err(unknown);
                    }
                    let header = &*ace.cast::<ACE_HEADER>();
                    let known = header.AceType <= 1
                        && usize::from(header.AceSize) >= size_of::<ACCESS_ALLOWED_ACE>();
                    let body = ace.cast::<ACCESS_ALLOWED_ACE>();
                    aces.push(Ace {
                        kind: if known { header.AceType } else { u8::MAX },
                        inherit_only: header.AceFlags & 0x8 != 0,
                        mask: if known { (*body).Mask } else { 0 },
                        trusted: known && trusted((&raw mut (*body).SidStart).cast()),
                    });
                }
                Ok(Some(aces))
            }
        };
        let judged = read().and_then(|aces| judge(part, trusted(owner), aces.as_deref()));
        // SAFETY: allocated by the call above, freed once.
        unsafe { LocalFree(descriptor.cast()) };
        judged
    }
}

#[cfg(not(any(unix, windows)))]
mod os {
    use super::*;
    pub(super) fn closed(part: Part, _: &Path) -> Result<(), Open> {
        Err(Open::Unknown(part))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sentence_says_why_not_and_how_to_install_it() {
        let said = sentence(Open::Others(Part::Folder));
        assert!(said.starts_with("Admin mode asks for "), "{said}");
        assert!(
            said.contains("the folder it is in can be changed"),
            "{said}"
        );
        let how = match cfg!(windows) {
            true => "under Program Files",
            false => "/usr/local/bin",
        };
        assert!(said.contains(how), "{said}");
        let said = sentence(Open::Unknown(Part::Above));
        assert!(
            said.contains("who can change a folder above it could not be read"),
            "{said}"
        );
        // One sentence, one line.
        assert!(!said.contains('\n') && !said.contains(". "), "{said}");
    }

    #[test]
    fn a_path_is_its_file_its_folder_and_the_folders_above() {
        let file = Path::new("a").join("b").join("aeon");
        let all: Vec<_> = parts(&file).map(|(part, _)| part).collect();
        let above = Part::Above;
        assert_eq!(all, [Part::File, Part::Folder, above, above]);
    }

    /// Where the tests run, the account can write: no question from there.
    #[test]
    fn a_program_in_a_folder_of_the_account_is_open() {
        let dir = crate::scratch::test_dir("place-open");
        let file = dir.join(crate::install::NAME);
        std::fs::write(&file, b"not a program").unwrap();
        let file = std::fs::canonicalize(&file).unwrap();
        assert!(matches!(of(&file), Err(Open::Others(_))), "{:?}", of(&file));
        // This very test program, too.
        assert!(of_this_program().is_err());
        // Beside a program on Windows lies what is loaded with it: what
        // the account can change there opens the folder.
        match cfg!(windows) {
            true => assert_eq!(beside(&file), Err(Open::Others(Part::Folder))),
            false => assert_eq!(beside(&file), Ok(())),
        }
        // What is not there cannot be read.
        let missing = file.with_file_name("missing");
        assert_eq!(of(&missing), Err(Open::Unknown(Part::File)));
    }

    #[cfg(unix)]
    #[test]
    fn only_roots_own_without_other_writers_is_closed() {
        use os::judge;
        assert_eq!(judge(Part::File, 0, 0o100755), Ok(()));
        assert_eq!(judge(Part::Above, 0, 0o40755), Ok(()));
        assert_eq!(judge(Part::Above, 0, 0o40555), Ok(()));
        // A user's own file, however closed.
        assert_eq!(
            judge(Part::File, 1000, 0o100700),
            Err(Open::Others(Part::File))
        );
        // Root's, but its group or everybody may write.
        let folder = Err(Open::Others(Part::Folder));
        assert_eq!(judge(Part::Folder, 0, 0o40775), folder);
        assert_eq!(judge(Part::Folder, 0, 0o42775), folder);
        assert_eq!(judge(Part::Folder, 0, 0o41777), folder);
        assert_eq!(judge(Part::Folder, 0, 0o40757), folder);
    }

    /// The system's own programs are installed as the check asks.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_program_of_the_system_is_closed() {
        let found = ["/usr/bin/env", "/bin/sh"]
            .into_iter()
            .find_map(|file| std::fs::canonicalize(file).ok());
        let file = found.expect("no program of the system");
        assert_eq!(of(&file), Ok(()), "{}", file.display());
    }

    #[cfg(windows)]
    mod windows {
        use super::super::os::{Ace, judge};
        use super::*;

        const READ: u32 = 0x0012_00a9;
        const MODIFY: u32 = 0x0013_01bf;
        const FULL: u32 = 0x001f_01ff;

        fn ace(mask: u32, trusted: bool) -> Ace {
            Ace {
                kind: 0,
                inherit_only: false,
                mask,
                trusted,
            }
        }

        /// As a folder under Program Files: administrators and the system
        /// write, users read, and what is made inside is its maker's.
        fn installed() -> Vec<Ace> {
            let inherit = Ace {
                inherit_only: true,
                ..ace(FULL, false)
            };
            vec![
                ace(FULL, true),
                ace(MODIFY, true),
                ace(READ, false),
                inherit,
            ]
        }

        #[test]
        fn what_only_administrators_write_is_closed() {
            for part in [Part::File, Part::Folder, Part::Above] {
                assert_eq!(judge(part, true, Some(&installed())), Ok(()));
            }
        }

        #[test]
        fn any_other_writer_opens_it() {
            for part in [Part::File, Part::Folder, Part::Above] {
                let open = Err(Open::Others(part));
                // No list at all: everybody may do everything.
                assert_eq!(judge(part, true, None), open);
                // The owner may always change the list.
                assert_eq!(judge(part, false, Some(&installed())), open);
                for mask in [
                    MODIFY,
                    FULL,
                    0x2,
                    0x40,
                    0x0001_0000,
                    0x0004_0000,
                    0x0008_0000,
                ] {
                    let mut aces = installed();
                    aces.push(ace(mask, false));
                    assert_eq!(judge(part, true, Some(&aces)), open, "{mask:#x}");
                }
                // The generic words mean the same.
                for mask in [0x4000_0000, 0x1000_0000] {
                    let aces = [ace(mask, false)];
                    assert_eq!(judge(part, true, Some(&aces)), open, "{mask:#x}");
                }
                // A kind of entry that is not known here is not guessed.
                let strange = Ace {
                    kind: 9,
                    ..ace(0, false)
                };
                let unknown = Err(Open::Unknown(part));
                assert_eq!(judge(part, true, Some(&[strange])), unknown);
                // A denial gives nothing.
                let denial = Ace {
                    kind: 1,
                    ..ace(FULL, false)
                };
                assert_eq!(judge(part, true, Some(&[denial])), Ok(()));
            }
        }

        #[test]
        fn a_new_folder_harms_only_beside_the_program() {
            // Every user may make a folder at the root of a disk.
            let aces = [ace(FULL, true), ace(READ | 0x4, false)];
            assert_eq!(judge(Part::Above, true, Some(&aces)), Ok(()));
            // Beside the program it could hold what is loaded with it.
            let folder = Err(Open::Others(Part::Folder));
            assert_eq!(judge(Part::Folder, true, Some(&aces)), folder);
            let file = Err(Open::Others(Part::File));
            assert_eq!(judge(Part::File, true, Some(&aces)), file);
            // Nothing else is let pass there, attributes neither.
            for more in [0x10, 0x100] {
                let aces = [ace(READ | more, false)];
                let above = Err(Open::Others(Part::Above));
                assert_eq!(judge(Part::Above, true, Some(&aces)), above);
                assert_eq!(judge(Part::Folder, true, Some(&aces)), folder);
            }
        }

        /// Windows' own programs are installed as the check asks: read
        /// from this computer, which changes nothing.
        #[test]
        fn a_program_of_windows_is_closed() {
            let root = std::env::var_os("SystemRoot").expect("SystemRoot");
            let file = Path::new(&root).join("System32").join("ntdll.dll");
            let file = std::fs::canonicalize(file).unwrap();
            assert_eq!(of(&file), Ok(()), "{}", file.display());
        }
    }
}

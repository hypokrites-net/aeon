// SPDX-License-Identifier: BSD-3-Clause
//! What Windows does for a software key: encryption for the account, and a
//! folder for the account alone.
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::Path;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_CANCELLED, GENERIC_ALL, GENERIC_READ, GENERIC_WRITE, HANDLE,
    INVALID_HANDLE_VALUE, LocalFree,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    GetNamedSecurityInfoW, GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_PROMPT_ON_UNPROTECT, CRYPTPROTECT_PROMPTSTRUCT,
    CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, GetAce, GetTokenInformation,
    INHERIT_ONLY_ACE, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
    TOKEN_GROUPS, TOKEN_INFORMATION_CLASS, TOKEN_QUERY, TOKEN_USER, TokenGroups, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    CREATE_NEW, CreateDirectoryW, CreateFileW, DELETE, FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY,
    FILE_ATTRIBUTE_NORMAL, FILE_DELETE_CHILD, FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_DATA,
    READ_CONTROL, WRITE_DAC, WRITE_OWNER,
};
use windows_sys::Win32::System::Console::ReadConsoleW;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use zeroize::{Zeroize, Zeroizing};

/// The keys typed on the console of this process, as UTF-8.
pub struct Console {
    input: std::fs::File,
    rest: Zeroizing<Vec<u8>>,
    /// The first half of a letter that Windows gives in two.
    half: Option<u16>,
}

impl Console {
    pub fn open() -> io::Result<Self> {
        let input = std::fs::File::options()
            .read(true)
            .write(true)
            .open("CONIN$")?;
        Ok(Self {
            input,
            rest: Zeroizing::new(Vec::with_capacity(4)),
            half: None,
        })
    }
}

impl io::Read for Console {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.rest.is_empty() {
            let (mut unit, mut read) = (0u16, 0);
            // SAFETY: room for the one unit that is asked for.
            let ok = unsafe {
                ReadConsoleW(
                    self.input.as_raw_handle(),
                    (&raw mut unit).cast(),
                    1,
                    &mut read,
                    null(),
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            if read == 0 {
                return Ok(0);
            }
            let units: Vec<u16> = self.half.take().into_iter().chain([unit]).collect();
            match char::decode_utf16(units).next() {
                Some(Ok(letter)) => {
                    let mut bytes = [0; 4];
                    // Backwards, to be taken from the end.
                    let bytes = letter.encode_utf8(&mut bytes).as_bytes();
                    self.rest.extend(bytes.iter().rev());
                }
                _ if (0xd800..0xdc00).contains(&unit) => self.half = Some(unit),
                _ => {}
            }
        }
        let mut n = 0;
        for to in out.iter_mut() {
            let Some(byte) = self.rest.pop() else { break };
            *to = byte;
            n += 1;
        }
        Ok(n)
    }
}

pub(crate) fn wide(text: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

/// The person closed the question of Windows.
pub const SAID_NO: &str = "not signed";

/// Bound to what it is encrypted for: no other data of the account is taken
/// for a key.
const FOR: &[u8] = b"aeon-key/1";

fn blob(bytes: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr().cast_mut(),
    }
}

/// The encryption for the account that runs this.
pub(super) trait Account {
    /// Encrypt for this account, to be opened without a question.
    fn protect(&self, bytes: &[u8]) -> Result<Zeroizing<Vec<u8>>, String>;

    /// Open it. `prompt` is what Windows asks for a key of a person that an
    /// older Aeon made ([`super::keeper::PROMPT`]); no new one is made so.
    fn unprotect(&self, bytes: &[u8], prompt: Option<&str>) -> Result<Zeroizing<Vec<u8>>, String>;
}

/// DPAPI. No unit test comes here.
pub(super) struct Dpapi;

/// With a prompt Windows asks the person, else it must not. `what` it should do
/// is said when it does not.
fn call(
    what: &str,
    bytes: &[u8],
    prompt: Option<&str>,
    work: impl Fn(
        *const CRYPT_INTEGER_BLOB,
        *const CRYPT_INTEGER_BLOB,
        *const CRYPTPROTECT_PROMPTSTRUCT,
        u32,
        *mut CRYPT_INTEGER_BLOB,
    ) -> i32,
) -> Result<Zeroizing<Vec<u8>>, String> {
    let (data, extra) = (blob(bytes), blob(FOR));
    let text = prompt.map(|t| wide(t.replace(char::is_control, " ")));
    let ask = text.as_ref().map(|text| CRYPTPROTECT_PROMPTSTRUCT {
        cbSize: size_of::<CRYPTPROTECT_PROMPTSTRUCT>() as u32,
        dwPromptFlags: CRYPTPROTECT_PROMPT_ON_UNPROTECT,
        hwndApp: null_mut(),
        szPrompt: text.as_ptr(),
    });
    let (ask, flags) = match &ask {
        Some(ask) => (ask as *const _, 0),
        None => (null(), CRYPTPROTECT_UI_FORBIDDEN),
    };
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    if work(&data, &extra, ask, flags, &mut out) == 0 {
        let e = io::Error::last_os_error();
        if e.raw_os_error() == Some(ERROR_CANCELLED as i32) {
            return Err(SAID_NO.into());
        }
        return Err(format!("Windows did not {what}: {e}"));
    }
    // SAFETY: on success Windows gives this many bytes there, for the caller
    // to free.
    let bytes = unsafe { std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize) };
    let kept = Zeroizing::new(bytes.to_vec());
    bytes.zeroize();
    // SAFETY: as above; nothing points there any more.
    unsafe { LocalFree(out.pbData.cast()) };
    Ok(kept)
}

impl Account for Dpapi {
    fn protect(&self, bytes: &[u8]) -> Result<Zeroizing<Vec<u8>>, String> {
        let what = "encrypt the key for this account";
        call(what, bytes, None, |data, extra, ask, flags, out| {
            // SAFETY: every pointer is to something that lives through the call.
            unsafe { CryptProtectData(data, null(), extra, null(), ask, flags, out) }
        })
    }

    fn unprotect(&self, bytes: &[u8], prompt: Option<&str>) -> Result<Zeroizing<Vec<u8>>, String> {
        call(
            "open the key",
            bytes,
            prompt,
            |data, extra, ask, flags, out| {
                // SAFETY: as in `protect`; the description is not asked for.
                unsafe { CryptUnprotectData(data, null_mut(), extra, null(), ask, flags, out) }
            },
        )
    }
}

/// What the token of this process says, aligned for the pointers in it.
fn token(class: TOKEN_INFORMATION_CLASS) -> io::Result<Vec<u64>> {
    let mut token: HANDLE = null_mut();
    // SAFETY: the pseudo handle of this process is always valid.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // A token holds at most 1024 groups; each takes less than 100 bytes.
    let mut out = vec![0u64; 16 << 10];
    let mut len = 0;
    // SAFETY: the buffer is as long as it says.
    let read = unsafe {
        GetTokenInformation(
            token,
            class,
            out.as_mut_ptr().cast::<c_void>(),
            size_of_val(&out[..]) as u32,
            &mut len,
        )
    };
    let read = if read == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(out)
    };
    // SAFETY: opened above, closed once.
    unsafe { CloseHandle(token) };
    read
}

/// An account or group as Windows writes it.
///
/// # Safety
/// `sid` is one of Windows, valid for the length of the call.
pub(crate) unsafe fn named(sid: PSID) -> io::Result<String> {
    let mut text: *mut u16 = null_mut();
    // SAFETY: as the caller says.
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a text of Windows ends with a zero; it is freed once.
    unsafe {
        let len = (0..).take_while(|i| *text.add(*i) != 0).count();
        let out = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        LocalFree(text.cast());
        Ok(out)
    }
}

/// This account, as a text.
pub fn account() -> io::Result<String> {
    let user = token(TokenUser)?;
    // SAFETY: Windows filled in a TOKEN_USER, whose account lies in the same
    // buffer.
    unsafe { named((*user.as_ptr().cast::<TOKEN_USER>()).User.Sid) }
}

/// The groups of this account, also those that only count when it is
/// elevated.
fn groups() -> io::Result<Vec<String>> {
    let data = token(TokenGroups)?;
    let all = data.as_ptr().cast::<TOKEN_GROUPS>();
    // SAFETY: Windows filled in a TOKEN_GROUPS with so many entries, whose
    // names lie in the same buffer.
    unsafe {
        let first =
            (&raw const (*all).Groups).cast::<windows_sys::Win32::Security::SID_AND_ATTRIBUTES>();
        (0..(*all).GroupCount as usize)
            .map(|i| named((*first.add(i)).Sid))
            .collect()
    }
}

/// The group that Windows makes the owner of what an elevated program makes.
const ADMINISTRATORS: &str = "S-1-5-32-544";

/// Whether `path` belongs to this account.
pub fn owned(path: &Path) -> io::Result<bool> {
    let name = wide(path);
    let (mut owner, mut descriptor): (PSID, PSECURITY_DESCRIPTOR) = (null_mut(), null_mut());
    // SAFETY: the name ends with a zero; the result is freed below.
    let failed = unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut descriptor,
        )
    };
    if failed != 0 {
        return Err(io::Error::from_raw_os_error(failed as i32));
    }
    // SAFETY: the owner lies in the descriptor, which is freed once after.
    let owner = unsafe {
        let owner = named(owner);
        LocalFree(descriptor);
        owner?
    };
    Ok(owner == account()? || owner == ADMINISTRATORS && groups()?.contains(&owner))
}

/// Make something with these rights, as Windows writes them in a text.
pub(crate) fn with_rights<T>(
    rights: &str,
    make: impl FnOnce(&SECURITY_ATTRIBUTES) -> io::Result<T>,
) -> io::Result<T> {
    let rights = wide(rights);
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: the text ends with a zero; the result is freed below.
    let made = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            rights.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        )
    };
    if made == 0 {
        return Err(io::Error::last_os_error());
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let done = make(&attributes);
    // SAFETY: made above, freed once.
    unsafe { LocalFree(descriptor) };
    done
}

/// Make a folder that only this account may open, with all that comes into it.
pub fn private_dir(path: &Path) -> io::Result<()> {
    dir_with_rights(path, &format!("D:P(A;OICI;FA;;;{})", account()?))
}

pub(super) fn dir_with_rights(path: &Path, rights: &str) -> io::Result<()> {
    with_rights(rights, |attributes| {
        let path = wide(path);
        // SAFETY: both live through the call.
        match unsafe { CreateDirectoryW(path.as_ptr(), attributes) } {
            0 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        }
    })
}

/// Make a new file that only this account may open, to be written.
pub fn private_file(path: &Path) -> io::Result<File> {
    new_file(path, &format!("D:P(A;;FA;;;{})", account()?))
}

pub fn new_file(path: &Path, rights: &str) -> io::Result<File> {
    with_rights(rights, |attributes| {
        let path = wide(path);
        // SAFETY: both live through the call; no other file is named.
        let file = unsafe {
            CreateFileW(
                path.as_ptr(),
                GENERIC_WRITE | READ_CONTROL,
                0,
                attributes,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            )
        };
        if file == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: opened above, and from here on the file's own.
        Ok(unsafe { File::from_raw_handle(file) })
    })
}

/// The right to change who may do what.
const TAKES: u32 = GENERIC_ALL | WRITE_DAC | WRITE_OWNER;

/// Whether anybody may read `file`, or give themselves the right to, beside
/// this account, the system and the administrators, who can read everything.
/// What can't be judged counts as yes.
pub fn others_may_read(file: &File) -> io::Result<bool> {
    others_may(file, FILE_READ_DATA | GENERIC_READ | TAKES)
}

/// The same for making, changing and deleting files in a folder.
pub fn others_may_write(dir: &Path) -> io::Result<bool> {
    use std::os::windows::fs::OpenOptionsExt;
    let mut open = File::options();
    // Without this flag no folder is opened.
    open.access_mode(READ_CONTROL)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
    let writes = FILE_ADD_FILE | FILE_ADD_SUBDIRECTORY | FILE_DELETE_CHILD | DELETE;
    others_may(&open.open(dir)?, writes | GENERIC_WRITE | TAKES)
}

fn others_may(file: &File, what: u32) -> io::Result<bool> {
    const SYSTEM: &str = "S-1-5-18";
    /// Whoever owns the file, who is looked at as well.
    const OWNER: &str = "S-1-3-4";
    /// The types of an entry that allows and of one that forbids.
    const ALLOWS: u8 = 0;
    const FORBIDS: u8 = 1;
    let me = account()?;
    let known = |sid: PSID| -> io::Result<bool> {
        // SAFETY: the callers' accounts lie in the descriptor, freed below.
        let who = unsafe { named(sid)? };
        Ok(who == me || [SYSTEM, ADMINISTRATORS, OWNER].contains(&&*who))
    };
    let (mut owner, mut list): (PSID, *mut ACL) = (null_mut(), null_mut());
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: the file is open; what comes back is freed below.
    let error = unsafe {
        GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut list,
            null_mut(),
            &mut descriptor,
        )
    };
    if error != 0 {
        return Err(io::Error::from_raw_os_error(error as i32));
    }
    let look = || -> io::Result<bool> {
        // Without a list everybody may do everything.
        if owner.is_null() || list.is_null() || !known(owner)? {
            return Ok(true);
        }
        // SAFETY: Windows gave a list, which lives until it is freed below.
        let count = unsafe { (*list).AceCount };
        for i in 0..u32::from(count) {
            let mut entry: *mut c_void = null_mut();
            // SAFETY: the list has this entry.
            if unsafe { GetAce(list, i, &mut entry) } == 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: every entry starts with this.
            let head = unsafe { *entry.cast::<ACE_HEADER>() };
            if u32::from(head.AceFlags) & INHERIT_ONLY_ACE != 0 {
                continue;
            }
            match head.AceType {
                ALLOWS => {}
                FORBIDS => continue,
                _ => return Ok(true),
            }
            let allowed = entry.cast::<ACCESS_ALLOWED_ACE>();
            // SAFETY: an entry of this type has a mask and an account at its end.
            let (mask, sid) = unsafe { ((*allowed).Mask, (&raw mut (*allowed).SidStart).cast()) };
            if mask & what != 0 && !known(sid)? {
                return Ok(true);
            }
        }
        Ok(false)
    };
    let found = look();
    // SAFETY: Windows made it above; nothing points there any more.
    unsafe { LocalFree(descriptor) };
    found
}

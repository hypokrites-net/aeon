// SPDX-License-Identifier: BSD-3-Clause
//! The calls to the key store of Windows and to its service for the security
//! chip. What they are for, and whether an answer is good, is decided in
//! [`super::platform`]; no unit test comes here.
#![allow(unsafe_code)]

use super::platform::{How, Set, Store};
use super::tpm2::{LONGEST, Talk};
use super::windows::wide;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_PAD_PKCS1, BCRYPT_PKCS1_PADDING_INFO, MS_PLATFORM_CRYPTO_PROVIDER,
    NCRYPT_IMPL_HARDWARE_FLAG, NCRYPT_IMPL_TYPE_PROPERTY, NCRYPT_SILENT_FLAG, NCRYPT_UI_POLICY,
    NCRYPT_UI_POLICY_PROPERTY, NCRYPT_USE_CONTEXT_PROPERTY, NCRYPT_WINDOW_HANDLE_PROPERTY,
    NCryptCreatePersistedKey, NCryptDeleteKey, NCryptExportKey, NCryptFinalizeKey,
    NCryptFreeObject, NCryptGetProperty, NCryptOpenKey, NCryptOpenStorageProvider,
    NCryptSetProperty, NCryptSignHash,
};
use windows_sys::Win32::System::Console::GetConsoleWindow;
use windows_sys::Win32::System::TpmBaseServices::{
    TBS_COMMAND_LOCALITY_ZERO, TBS_COMMAND_PRIORITY_NORMAL, TBS_CONTEXT_PARAMS2,
    TBS_CONTEXT_PARAMS2_0, TBS_CONTEXT_VERSION_TWO, TPM_DEVICE_INFO, Tbsi_Context_Create,
    Tbsi_GetDeviceInfo, Tbsip_Context_Close, Tbsip_Submit_Command,
};

/// No property, public key or signature that is asked for is longer.
const ROOM: usize = 2048;

pub(super) struct Windows;

/// A provider or a key.
struct Handle(usize);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: Windows gave it, and it is freed once.
        unsafe { NCryptFreeObject(self.0) };
    }
}

fn good(status: i32) -> Result<(), u32> {
    match status {
        0 => Ok(()),
        code => Err(code as u32),
    }
}

fn provider() -> Result<Handle, u32> {
    let mut handle = 0;
    // SAFETY: the name ends with a zero, and there is room for the handle.
    good(unsafe { NCryptOpenStorageProvider(&mut handle, MS_PLATFORM_CRYPTO_PROVIDER, 0) })?;
    Ok(Handle(handle))
}

/// An open key. It goes before its provider.
struct Key(Handle, #[allow(dead_code)] Handle);

fn open(label: &str, flags: u32) -> Result<Key, u32> {
    let (provider, label) = (provider()?, wide(label));
    let mut key = 0;
    // SAFETY: as above.
    good(unsafe { NCryptOpenKey(provider.0, &mut key, label.as_ptr(), 0, flags) })?;
    Ok(Key(Handle(key), provider))
}

fn set(of: &Handle, property: *const u16, bytes: &[u8]) -> Result<(), u32> {
    let len = bytes.len() as u32;
    // SAFETY: the name ends with a zero, and `bytes` are as many as it says.
    good(unsafe { NCryptSetProperty(of.0, property, bytes.as_ptr(), len, 0) })
}

/// Put the questions of Windows before the terminal, when there is one: some
/// providers ask nothing without a window to belong to.
fn before_the_terminal(of: &Handle) {
    // SAFETY: it takes nothing and gives a window or none.
    let window = unsafe { GetConsoleWindow() } as usize;
    if window != 0 {
        let _ = set(of, NCRYPT_WINDOW_HANDLE_PROPERTY, &window.to_ne_bytes());
    }
}

/// What a call writes into the room it is given, cut to the length it says.
fn filled(call: impl FnOnce(*mut u8, u32, *mut u32) -> i32) -> Result<Vec<u8>, u32> {
    // Aligned for what has pointers in it.
    let mut room = [0u64; ROOM / 8];
    let mut len = 0;
    good(call(room.as_mut_ptr().cast(), ROOM as u32, &mut len))?;
    let bytes = room.iter().flat_map(|n| n.to_ne_bytes());
    Ok(bytes.take(len as usize).collect())
}

fn number(of: &Handle, property: *const u16, at: usize) -> Result<u32, u32> {
    // SAFETY: the name ends with a zero, and the room is as long as it says.
    let read =
        filled(|out, room, len| unsafe { NCryptGetProperty(of.0, property, out, room, len, 0) })?;
    let bytes = read.get(at..at + 4).and_then(|b| b.try_into().ok());
    // NTE_BAD_DATA.
    bytes.map(u32::from_le_bytes).ok_or(0x8009_0005)
}

impl Store for Windows {
    fn version(&self) -> Result<u32, u32> {
        let mut info = TPM_DEVICE_INFO {
            structVersion: 1,
            ..TPM_DEVICE_INFO::default()
        };
        let size = size_of::<TPM_DEVICE_INFO>() as u32;
        // SAFETY: `info` is as long as it says.
        match unsafe { Tbsi_GetDeviceInfo(size, (&raw mut info).cast()) } {
            0 => Ok(info.tpmVersion),
            code => Err(code),
        }
    }

    fn chip(&self) -> Result<Box<dyn Talk>, u32> {
        let params = TBS_CONTEXT_PARAMS2 {
            version: TBS_CONTEXT_VERSION_TWO,
            // includeTpm20
            Anonymous: TBS_CONTEXT_PARAMS2_0 { asUINT32: 1 << 2 },
        };
        let mut context = null_mut();
        // SAFETY: the version says which of the two forms `params` has.
        match unsafe { Tbsi_Context_Create((&raw const params).cast(), &mut context) } {
            0 => Ok(Box::new(Tbs(context))),
            code => Err(code),
        }
    }

    fn hardware(&self) -> Result<bool, u32> {
        let kind = number(&provider()?, NCRYPT_IMPL_TYPE_PROPERTY, 0)?;
        Ok(kind & NCRYPT_IMPL_HARDWARE_FLAG != 0)
    }

    fn create(&self, algorithm: &str, label: &str, all: &[Set]) -> Result<(), u32> {
        let (provider, algorithm, label) = (provider()?, wide(algorithm), wide(label));
        let mut key = 0;
        // SAFETY: both names end with a zero, and there is room for the
        // handle. Without a flag a key that is there is not replaced.
        good(unsafe {
            NCryptCreatePersistedKey(
                provider.0,
                &mut key,
                algorithm.as_ptr(),
                label.as_ptr(),
                0,
                0,
            )
        })?;
        let key = Handle(key);
        for one in all {
            match one {
                Set::Number(name, n) => set(&key, wide(name).as_ptr(), &n.to_le_bytes())?,
                Set::Prompt(flags, title, name, text) => {
                    before_the_terminal(&key);
                    let [title, name, text] = [title, name, text].map(wide);
                    let policy = NCRYPT_UI_POLICY {
                        dwVersion: 1,
                        dwFlags: *flags,
                        pszCreationTitle: title.as_ptr(),
                        pszFriendlyName: name.as_ptr(),
                        pszDescription: text.as_ptr(),
                    };
                    // SAFETY: plain numbers and pointers without gaps; the
                    // three texts live through the call.
                    let bytes = unsafe {
                        std::slice::from_raw_parts(
                            (&raw const policy).cast::<u8>(),
                            size_of::<NCRYPT_UI_POLICY>(),
                        )
                    };
                    set(&key, NCRYPT_UI_POLICY_PROPERTY, bytes)?;
                }
            }
        }
        // SAFETY: the key was created above and not finished yet.
        good(unsafe { NCryptFinalizeKey(key.0, 0) })
    }

    fn number(&self, label: &str, property: &str) -> Result<u32, u32> {
        // The flags of a prompt stand behind its version.
        let at = if property == super::platform::PROMPT {
            4
        } else {
            0
        };
        let key = open(label, NCRYPT_SILENT_FLAG)?;
        number(&key.0, wide(property).as_ptr(), at)
    }

    fn public(&self, label: &str, form: &str) -> Result<Vec<u8>, u32> {
        let key = open(label, NCRYPT_SILENT_FLAG)?;
        let form = wide(form);
        // SAFETY: the form ends with a zero, and the room is as long as it
        // says.
        filled(|out, room, len| unsafe {
            NCryptExportKey(key.0.0, 0, form.as_ptr(), null(), out, room, len, 0)
        })
    }

    fn sign(&self, label: &str, how: &How, digests: &[[u8; 32]]) -> Result<Vec<Vec<u8>>, u32> {
        let silent = match how.says {
            Some(_) => 0,
            None => NCRYPT_SILENT_FLAG,
        };
        let key = open(label, silent)?;
        if let Some(says) = how.says {
            let says: Vec<u8> = wide(says).iter().flat_map(|u| u.to_le_bytes()).collect();
            before_the_terminal(&key.0);
            // A provider that shows no text asks all the same.
            let _ = set(&key.0, NCRYPT_USE_CONTEXT_PROPERTY, &says);
        }
        let hash = wide("SHA256");
        let padding = BCRYPT_PKCS1_PADDING_INFO {
            pszAlgId: hash.as_ptr(),
        };
        let (padding, flags) = match how.rsa {
            true => ((&raw const padding).cast::<c_void>(), BCRYPT_PAD_PKCS1),
            false => (null(), 0),
        };
        let one = |digest: &[u8; 32]| {
            // SAFETY: all of it lives through the call, and the room is as
            // long as it says.
            filled(|out, room, len| unsafe {
                NCryptSignHash(
                    key.0.0,
                    padding,
                    digest.as_ptr(),
                    32,
                    out,
                    room,
                    len,
                    flags | silent,
                )
            })
        };
        digests.iter().map(one).collect()
    }

    fn delete(&self, label: &str) -> Result<(), u32> {
        let key = open(label, NCRYPT_SILENT_FLAG)?;
        // SAFETY: when it succeeds it frees the handle too.
        good(unsafe { NCryptDeleteKey(key.0.0, NCRYPT_SILENT_FLAG) })?;
        std::mem::forget(key.0);
        Ok(())
    }
}

/// A connection to the chip through the service of Windows.
struct Tbs(*mut c_void);

impl Drop for Tbs {
    fn drop(&mut self) {
        // SAFETY: opened once, closed once.
        unsafe { Tbsip_Context_Close(self.0) };
    }
}

impl Talk for Tbs {
    fn send(&mut self, command: &[u8]) -> Result<Vec<u8>, String> {
        let mut out = vec![0; LONGEST];
        let mut len = LONGEST as u32;
        // SAFETY: both are as long as they say.
        let status = unsafe {
            Tbsip_Submit_Command(
                self.0,
                TBS_COMMAND_LOCALITY_ZERO,
                TBS_COMMAND_PRIORITY_NORMAL,
                command.as_ptr(),
                command.len() as u32,
                out.as_mut_ptr(),
                &mut len,
            )
        };
        if status != 0 {
            return Err(super::platform::say(status));
        }
        out.truncate(len as usize);
        Ok(out)
    }
}

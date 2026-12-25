// SPDX-License-Identifier: BSD-3-Clause
//! The parts under Windows, by calls that any user may make: the firmware's
//! tables, and the devices that Windows counts to the computer itself. What
//! hangs on a dock or a USB port is in a container of its own there.
#![allow(unsafe_code)]
use super::super::windows::{ask, opened, solid};
use super::{Parts, SILENT, disk, from_tables, named, tables};
use std::ptr;
use windows_sys::Wdk::System::SystemServices::RtlGetVersion;
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_GETIDLIST_FILTER_CLASS, CM_GETIDLIST_FILTER_PRESENT,
    CM_Get_DevNode_PropertyW, CM_Get_Device_ID_List_SizeW, CM_Get_Device_ID_ListW,
    CM_Get_Device_Interface_List_SizeW, CM_Get_Device_Interface_ListW, CM_LOCATE_DEVNODE_NORMAL,
    CM_Locate_DevNodeW, CR_SUCCESS,
};
use windows_sys::Win32::Devices::Properties::{
    DEVPKEY_Device_DeviceDesc, DEVPKEY_Device_FriendlyName, DEVPKEY_Device_InLocalMachineContainer,
};
use windows_sys::Win32::Foundation::DEVPROPKEY;
use windows_sys::Win32::Storage::FileSystem::{BusTypeFileBackedVirtual, BusTypeVirtual};
use windows_sys::Win32::System::Ioctl::{
    DISK_GEOMETRY_EX, GUID_DEVINTERFACE_DISK, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX,
    IOCTL_STORAGE_QUERY_PROPERTY, STORAGE_PROPERTY_QUERY,
};
use windows_sys::Win32::System::SystemInformation::{GetSystemFirmwareTable, OSVERSIONINFOEXW};

/// The classes of devices, as Windows names them.
const DISPLAY: &str = "{4d36e968-e325-11ce-bfc1-08002be10318}";
const NET: &str = "{4d36e972-e325-11ce-bfc1-08002be10318}";
const DISK: &str = "{4d36e967-e325-11ce-bfc1-08002be10318}";

pub(super) fn read() -> Parts {
    let mut parts = Parts::default();
    let firmware = firmware();
    // Eight bytes about the tables stand before them.
    from_tables(&mut parts, &tables(firmware.get(8..).unwrap_or_default()));
    parts.list("gpus", names(DISPLAY), SILENT);
    parts.list("nics", names(NET), SILENT);
    let disks = own(DISK);
    let disks = disks.iter().filter_map(|(id, _)| one_disk(id)).collect();
    parts.list("disks", disks, SILENT);
    parts.text("os", version(), SILENT);
    parts
}

fn firmware() -> Vec<u8> {
    const TABLES: u32 = u32::from_be_bytes(*b"RSMB");
    // SAFETY: without a buffer the call only tells how much it needs.
    let need = unsafe { GetSystemFirmwareTable(TABLES, 0, ptr::null_mut(), 0) };
    let mut out = vec![0; need as usize];
    // SAFETY: the buffer is as long as it says.
    let got = unsafe { GetSystemFirmwareTable(TABLES, 0, out.as_mut_ptr(), need) };
    out.truncate(got as usize);
    out
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// The texts of a list in which each ends with 0.
fn split(list: &[u16]) -> Vec<String> {
    let all = list.split(|c| *c == 0).filter(|t| !t.is_empty());
    all.map(String::from_utf16_lossy).collect()
}

/// The devices of a class that are there and belong to the computer itself,
/// with their handles.
fn own(class: &str) -> Vec<(String, u32)> {
    const FLAGS: u32 = CM_GETIDLIST_FILTER_CLASS | CM_GETIDLIST_FILTER_PRESENT;
    let class = wide(class);
    let mut need = 0;
    // SAFETY: the class ends with 0 and outlives the call.
    let code = unsafe { CM_Get_Device_ID_List_SizeW(&mut need, class.as_ptr(), FLAGS) };
    let mut list = vec![0; need as usize];
    // SAFETY: the buffer is as long as it says.
    if code != CR_SUCCESS
        || unsafe { CM_Get_Device_ID_ListW(class.as_ptr(), list.as_mut_ptr(), need, FLAGS) }
            != CR_SUCCESS
    {
        return Vec::new();
    }
    let node = |id: String| {
        let mut node = 0;
        let name = wide(&id);
        // SAFETY: the name ends with 0 and outlives the call.
        let code =
            unsafe { CM_Locate_DevNodeW(&mut node, name.as_ptr(), CM_LOCATE_DEVNODE_NORMAL) };
        (code == CR_SUCCESS && !made_by_a_program(&id)).then_some((id, node))
    };
    let inside = |node| {
        let said = property(node, &DEVPKEY_Device_InLocalMachineContainer);
        said.is_none_or(|said| said.first() != Some(&0))
    };
    let all = split(&list).into_iter().filter_map(node);
    all.filter(|(_, node)| inside(*node)).collect()
}

fn made_by_a_program(id: &str) -> bool {
    let bus = id.split('\\').next().unwrap_or_default();
    ["ROOT", "SWD", "BTH", "HTREE"]
        .iter()
        .any(|made| bus.eq_ignore_ascii_case(made))
}

fn property(node: u32, key: &DEVPROPKEY) -> Option<Vec<u8>> {
    let (mut kind, mut buf) = (0, vec![0; 1024]);
    let mut size = buf.len() as u32;
    // SAFETY: the buffer is as long as it says, and all outlive the call.
    let code =
        unsafe { CM_Get_DevNode_PropertyW(node, key, &mut kind, buf.as_mut_ptr(), &mut size, 0) };
    buf.truncate(size as usize);
    (code == CR_SUCCESS).then_some(buf)
}

fn name(node: u32) -> Option<String> {
    let keys = [DEVPKEY_Device_FriendlyName, DEVPKEY_Device_DeviceDesc];
    let bytes = keys.iter().find_map(|key| property(node, key))?;
    let units = bytes.as_chunks::<2>().0.iter();
    let units: Vec<_> = units.map(|two| u16::from_le_bytes(*two)).collect();
    named(split(&units).first()?)
}

fn names(class: &str) -> Vec<String> {
    let all = own(class);
    all.iter()
        .filter_map(|(_, node)| name(*node))
        .map(plain)
        .collect()
}

/// Windows puts a number behind the name of a second one, and gives it by
/// the order in which they came.
fn plain(name: String) -> String {
    match name.rsplit_once(" #") {
        Some((front, n)) if n.bytes().all(|b| b.is_ascii_digit()) => front.to_owned(),
        _ => name,
    }
}

fn one_disk(id: &str) -> Option<String> {
    let id = wide(id);
    let (kind, there) = (
        &GUID_DEVINTERFACE_DISK,
        CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
    );
    let mut need = 0;
    // SAFETY: the texts end with 0 and outlive the call.
    let code = unsafe { CM_Get_Device_Interface_List_SizeW(&mut need, kind, id.as_ptr(), there) };
    let mut list = vec![0; need as usize];
    // SAFETY: the buffer is as long as it says.
    let code = code
        | unsafe {
            CM_Get_Device_Interface_ListW(kind, id.as_ptr(), list.as_mut_ptr(), need, there)
        };
    let path = split(&list)
        .into_iter()
        .next()
        .filter(|_| code == CR_SUCCESS)?;
    let device = opened(&path)?;
    // StorageDeviceProperty is 0, as the rest of the question.
    let question = [0; size_of::<STORAGE_PROPERTY_QUERY>()];
    let answer: Answer = ask(&device, IOCTL_STORAGE_QUERY_PROPERTY, &question)?;
    let size: DISK_GEOMETRY_EX = ask(&device, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &[])?;
    let name = described(&answer.0)?;
    let bytes = u64::try_from(size.DiskSize).ok().filter(|n| *n > 0)?;
    Some(disk(name, solid(&device), bytes))
}

/// Room for a STORAGE_DEVICE_DESCRIPTOR and the texts behind it.
struct Answer([u8; 1024]);

impl Default for Answer {
    fn default() -> Self {
        Self([0; 1024])
    }
}

/// The maker and product of a disk. None for one that can be taken out or is
/// a file. Where its serial number would stand is not looked at.
fn described(answer: &[u8]) -> Option<Option<String>> {
    const REMOVABLE: usize = 10;
    const MAKER: usize = 12;
    const PRODUCT: usize = 16;
    const BUS: usize = 28;
    let number = |at: usize| {
        let bytes = answer.get(at..at + 4)?;
        Some(u32::from_le_bytes(bytes.try_into().ok()?))
    };
    let bus = number(BUS)? as i32;
    if answer.get(REMOVABLE)? != &0 || [BusTypeVirtual, BusTypeFileBackedVirtual].contains(&bus) {
        return None;
    }
    let text = |at| {
        let from = number(at).filter(|from| *from > 0)? as usize;
        let text = answer.get(from..)?.split(|b| *b == 0).next()?;
        named(&String::from_utf8_lossy(text))
    };
    Some(super::made(text(MAKER), text(PRODUCT)))
}

fn version() -> Option<String> {
    let mut v = OSVERSIONINFOEXW {
        dwOSVersionInfoSize: size_of::<OSVERSIONINFOEXW>() as u32,
        ..Default::default()
    };
    // SAFETY: the call takes the longer structure by the size it names.
    let code = unsafe { RtlGetVersion(ptr::from_mut(&mut v).cast()) };
    (code == 0).then(|| {
        let (major, minor, build) = (v.dwMajorVersion, v.dwMinorVersion, v.dwBuildNumber);
        let name = match (v.wProductType, major, build) {
            (1, 10, 22_000..) => "Windows 11".to_owned(),
            (1, ..) => format!("Windows {major}"),
            _ => "Windows Server".to_owned(),
        };
        format!("{name} {major}.{minor}.{build}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_disk_has_a_name_and_no_serial_number() {
        let mut answer = vec![0; 40];
        for (at, text) in [(12, "Acme"), (16, "Fast 4T  "), (24, "SERIAL-1")] {
            let from = answer.len() as u32;
            answer[at..at + 4].copy_from_slice(&from.to_le_bytes());
            answer.extend(text.bytes().chain([0]));
        }
        assert_eq!(described(&answer), Some(Some("Acme Fast 4T".into())));
        answer[28] = BusTypeFileBackedVirtual as u8;
        assert_eq!(described(&answer), None, "a file");
        answer[28] = 17;
        answer[10] = 1;
        assert_eq!(described(&answer), None, "it can be taken out");
        assert_eq!(described(&answer[..20]), None);
    }

    #[test]
    fn what_a_program_makes_is_no_part() {
        assert!(made_by_a_program(r"ROOT\VMS_MP\0000"));
        assert!(made_by_a_program(r"SWD\WireGuard\{x}"));
        assert!(!made_by_a_program(r"PCI\VEN_8086&DEV_1572\1"));
        assert_eq!(plain("Net 9 #2".into()), "Net 9");
        assert_eq!(plain("Net #x".into()), "Net #x");
        assert_eq!(split(&wide("ab\0c\0")), ["ab", "c"]);
    }
}

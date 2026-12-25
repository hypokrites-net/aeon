// SPDX-License-Identifier: BSD-3-Clause
//! The parts under Linux, from /proc and /sys, which every user may read.
//! Only the tables with the memory modules are the administrator's.
use super::super::linux::{SECTOR, field, lent, own};
use super::{Parts, SILENT, disk, made, modules, named, tables};
use crate::linux::ProcSource;
use std::collections::BTreeMap;
use std::io;

/// A smaller disk that a host lends is part of how it runs its guests, and
/// changes with that.
const LENT_LEAST: u64 = 16 << 30;

const ADMIN: &str = "only an administrator may read it";

/// `firmware`: its tables, as they were read.
pub(super) fn read(files: &impl ProcSource, firmware: io::Result<Vec<u8>>) -> Parts {
    let mut parts = Parts::default();
    let text = |path: &str| files.read(path).ok();
    let dmi = |name| named(&text(&format!("/sys/class/dmi/id/{name}"))?);
    parts.text(
        "system",
        made(dmi("sys_vendor"), dmi("product_name")),
        SILENT,
    );
    parts.text(
        "board",
        made(dmi("board_vendor"), dmi("board_name")),
        SILENT,
    );
    parts.text("bios", dmi("bios_version"), SILENT);
    processors(&mut parts, &text("cpuinfo").unwrap_or_default());
    let gb = field(&text("meminfo").unwrap_or_default(), "MemTotal");
    let gb = gb.map(|kb| kb.div_ceil(1 << 20).into());
    parts.set("memory_gb", gb, SILENT);
    let why = match &firmware {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => ADMIN,
        _ => SILENT,
    };
    let firmware = firmware.unwrap_or_default();
    parts.list("memory", modules(&tables(&firmware)).0, why);
    parts.list("gpus", graphics(files), SILENT);
    parts.list("disks", disks(files), SILENT);
    parts.list("nics", adapters(files), SILENT);
    let name = text("/etc/os-release").unwrap_or_default();
    let name = name.lines().find_map(|l| l.strip_prefix("PRETTY_NAME="));
    let name = name.and_then(|n| named(n.trim().trim_matches(['"', '\''])));
    // Its first two numbers: the rest changes with every repair.
    let kernel = text("/proc/sys/kernel/osrelease").unwrap_or_default();
    let kernel: Vec<_> = kernel.trim().splitn(3, '.').take(2).collect();
    let kernel = kernel.join(".");
    let os = name.map(|name| match kernel.is_empty() {
        true => name,
        false => format!("{name}, Linux {kernel}"),
    });
    parts.text("os", os, SILENT);
    parts
}

fn processors(parts: &mut Parts, cpuinfo: &str) {
    let (mut threads, mut chips) = (0_u64, BTreeMap::new());
    for one in cpuinfo.split("\n\n") {
        let of = |name: &str| {
            let mut lines = one.lines().filter_map(|l| l.split_once(':'));
            lines
                .find(|(key, _)| key.trim() == name)
                .map(|l| l.1.trim())
        };
        if of("processor").is_none() {
            continue;
        }
        threads += 1;
        let cores = of("cpu cores").and_then(|n| n.parse::<u64>().ok());
        let chip = (of("model name").and_then(named), cores);
        chips.insert(of("physical id").unwrap_or("0"), chip);
    }
    let names = chips.values().filter_map(|c| c.0.clone()).collect();
    parts.list("cpu", names, SILENT);
    let cores: Option<Vec<u64>> = chips.values().map(|c| c.1).collect();
    let cores = cores.map(|all| all.iter().sum::<u64>());
    parts.set("cores", cores.filter(|n| *n > 0).map(Into::into), SILENT);
    parts.set("threads", (threads > 0).then(|| threads.into()), SILENT);
}

/// Whether what lies at this place of /sys/devices can be taken off: behind
/// USB, or behind a slot whose devices the kernel calls removable.
fn removable(files: &impl ProcSource, path: &str) -> bool {
    path.split('/').any(|part| {
        let address = part.split([':', '.']).collect::<Vec<_>>();
        part.starts_with("usb")
            || matches!(address[..], [a, _, _, _] if a.len() == 4)
                && files
                    .read(&format!("/sys/bus/pci/devices/{part}/removable"))
                    .is_ok_and(|said| said.trim() == "removable")
    })
}

/// The maker and the number of a device on the PCI bus: its name would need
/// a list that not every system has.
fn numbered(files: &impl ProcSource, folder: &str) -> Option<String> {
    let of = |name| {
        let text = files.read(&format!("{folder}/{name}")).ok()?;
        let text = text.trim().strip_prefix("0x")?;
        (text.len() == 4).then(|| text.to_owned())
    };
    let (maker, number) = (of("vendor")?, of("device")?);
    let name = match maker.as_str() {
        "10de" => "NVIDIA",
        "1002" => "AMD",
        "8086" => "Intel",
        "10ec" => "Realtek",
        "14e4" => "Broadcom",
        "15b3" => "Mellanox",
        "14c3" => "MediaTek",
        "17cb" => "Qualcomm",
        "1414" => "Microsoft",
        "1af4" => "virtio",
        _ => "PCI",
    };
    Some(format!("{name} {maker}:{number}"))
}

fn graphics(files: &impl ProcSource) -> Vec<String> {
    const PCI: &str = "/sys/bus/pci/devices";
    let all = files.list(PCI).unwrap_or_default();
    let mut out: Vec<_> = all
        .iter()
        .map(|name| format!("{PCI}/{name}"))
        .filter(|at| {
            let class = files.read(&format!("{at}/class"));
            class.is_ok_and(|class| class.starts_with("0x03"))
        })
        .filter(|at| !removable(files, &files.link(at).unwrap_or_else(|_| at.clone())))
        .filter_map(|at| numbered(files, &at))
        .collect();
    out.sort();
    // A guest sees one graphics chip as often as its host cares to.
    out.dedup_by(|a, b| a == b && a.starts_with("Microsoft"));
    out
}

fn disks(files: &impl ProcSource) -> Vec<String> {
    const BLOCK: &str = "/sys/block";
    let one = |name: String| {
        let at = format!("{BLOCK}/{name}");
        let of = |file| files.read(&format!("{at}/{file}")).ok();
        let bytes = of("size")?.trim().parse::<u64>().ok()? * SECTOR;
        let model = of("device/model").unwrap_or_default();
        let lent = lent(&name, &model);
        let card = of("device/type").is_some_and(|kind| kind.trim() == "SD");
        let off = of("removable").is_some_and(|n| n.trim() == "1") || card;
        let off = off || removable(files, &files.link(&at).unwrap_or_default());
        if off || bytes == 0 || lent && bytes < LENT_LEAST {
            return None;
        }
        let turns = of("queue/rotational").filter(|_| !lent);
        let solid = turns.map(|t| t.trim() == "0");
        Some(disk(named(&model), solid, bytes))
    };
    own(files, BLOCK).into_iter().filter_map(one).collect()
}

fn adapters(files: &impl ProcSource) -> Vec<String> {
    const NET: &str = "/sys/class/net";
    let one = |name: String| {
        let at = format!("{NET}/{name}");
        if removable(files, &files.link(&at).unwrap_or_default()) {
            return None;
        }
        // One that is not on the PCI bus is known by its driver.
        let driver = || {
            let driver = files.link(&format!("{at}/device/driver")).ok()?;
            named(driver.rsplit('/').next()?)
        };
        numbered(files, &format!("{at}/device")).or_else(driver)
    };
    own(files, NET).into_iter().filter_map(one).collect()
}

#[cfg(test)]
mod tests {
    use super::super::MISSING;
    use super::*;
    use crate::machine::linux::tests::Fake;
    use serde_json::{Value, json};

    const CPUINFO: &str = "processor\t: 0\nmodel name\t: Chip 9\nphysical id\t: 0\ncpu cores\t: 2\n\n\
        processor\t: 1\nmodel name\t: Chip 9\nphysical id\t: 0\ncpu cores\t: 2\n\n\
        processor\t: 2\nmodel name\t: Chip 9\nphysical id\t: 1\ncpu cores\t: 2\n\n";

    /// A made-up computer. Files that hold a serial number or an address are
    /// there to be read by mistake.
    fn server() -> Fake {
        let dmi = "/sys/class/dmi/id";
        let files: Vec<(String, &str)> = [
            ("sys_vendor", "Acme\n"),
            ("product_name", "Rack 7\n"),
            ("product_serial", "SERIAL-1\n"),
            ("board_vendor", "Acme\n"),
            ("board_name", "Default string\n"),
            ("bios_version", "2.4\n"),
        ]
        .map(|(name, text)| (format!("{dmi}/{name}"), text))
        .into_iter()
        .chain(
            [
                ("cpuinfo", CPUINFO),
                ("meminfo", "MemTotal:  131000000 kB\n"),
                ("/etc/os-release", "NAME=x\nPRETTY_NAME=\"Some Linux 9\"\n"),
                ("/proc/sys/kernel/osrelease", "6.18.5-9-generic\n"),
                ("/proc/sys/kernel/hostname", "SECRET-NAME\n"),
                ("/sys/bus/pci/devices/0000:01:00.0/class", "0x030000\n"),
                ("/sys/bus/pci/devices/0000:01:00.0/vendor", "0x10de\n"),
                ("/sys/bus/pci/devices/0000:01:00.0/device", "0x2c18\n"),
                ("/sys/bus/pci/devices/0000:05:00.0/class", "0x030000\n"),
                ("/sys/bus/pci/devices/0000:05:00.0/vendor", "0x1002\n"),
                ("/sys/bus/pci/devices/0000:05:00.0/device", "0x0001\n"),
                ("/sys/bus/pci/devices/0000:05:00.0/removable", "removable\n"),
                ("/sys/bus/pci/devices/0000:02:00.0/class", "0x020000\n"),
                ("/sys/block/nvme0n1/size", "7814037168\n"),
                ("/sys/block/nvme0n1/removable", "0\n"),
                ("/sys/block/nvme0n1/queue/rotational", "0\n"),
                ("/sys/block/nvme0n1/device/model", "Fast 4T   \n"),
                ("/sys/block/nvme0n1/device/serial", "SERIAL-2\n"),
                ("/sys/block/sda/size", "1000\n"),
                ("/sys/block/sda/removable", "0\n"),
                ("/sys/block/sda/device/model", "Stick\n"),
                ("/sys/block/sdb/size", "1000\n"),
                ("/sys/block/sdb/device/model", "Virtual Disk\n"),
                ("/sys/block/sdc/size", "5000000000\n"),
                ("/sys/block/sdc/device/model", "Dock Disk\n"),
                ("/sys/block/loop0/size", "1000\n"),
                ("/sys/class/net/eth0/device/vendor", "0x8086\n"),
                ("/sys/class/net/eth0/device/device", "0x1572\n"),
                ("/sys/class/net/eth0/address", "02:00:5e:10:20:30\n"),
                ("/sys/class/net/usb0/device/vendor", "0x0bda\n"),
                ("/sys/class/net/docker0/address", "02:42:00:00:00:01\n"),
            ]
            .map(|(name, text)| (name.to_owned(), text)),
        )
        .collect();
        let files: Vec<_> = files.iter().map(|(a, b)| (a.as_str(), *b)).collect();
        let links = [
            (
                "/sys/block/nvme0n1",
                "../devices/pci0000:00/0000:03:00.0/nvme",
            ),
            ("/sys/block/nvme0n1/device", "x"),
            (
                "/sys/block/sda",
                "../devices/pci0000:00/0000:00:14.0/usb1/1-1/sda",
            ),
            ("/sys/block/sda/device", "x"),
            ("/sys/block/sdb/device", "x"),
            (
                "/sys/block/sdc",
                "../devices/pci0000:00/0000:05:00.0/ata1/sdc",
            ),
            ("/sys/block/sdc/device", "x"),
            ("/sys/class/net/eth0/device", "x"),
            (
                "/sys/class/net/usb0",
                "../../devices/pci0000:00/usb2/2-1/net/usb0",
            ),
            ("/sys/class/net/usb0/device", "x"),
            ("/sys/class/net/vm0", "../../devices/vmbus/net/vm0"),
            ("/sys/class/net/vm0/device", "x"),
            (
                "/sys/class/net/vm0/device/driver",
                "../../bus/drivers/hv_netvsc",
            ),
        ];
        Fake::new(&files, &links)
    }

    #[test]
    fn parts_are_read_and_nothing_private() {
        let no = || Err(io::ErrorKind::PermissionDenied.into());
        let all = read(&server(), no()).hardware();
        let want = json!({
            "system": "Acme Rack 7", "board": "Acme", "bios": "2.4",
            "cpu": ["Chip 9", "Chip 9"], "cores": 4, "threads": 3,
            "memory_gb": 125, "memory": null, "gpus": ["NVIDIA 10de:2c18"],
            "disks": ["Fast 4T SSD 4001 GB"],
            "nics": ["Intel 8086:1572", "hv_netvsc"],
            "os": "Some Linux 9, Linux 6.18",
            "missing": {"memory": ADMIN},
        });
        assert_eq!(all, want);
        let bytes = super::super::tests::firmware();
        let all = read(&server(), Ok(bytes)).hardware();
        assert_eq!(all["memory"][0], "16 GB MM-32-X at 5600");
        assert_eq!(all[MISSING], Value::Null);
        assert!(!all.to_string().contains("SERIAL"), "{all}");
    }

    #[test]
    fn a_system_that_shows_nothing_gives_reasons() {
        let all = read(&Fake::default(), Err(io::ErrorKind::NotFound.into())).hardware();
        for part in super::super::PARTS {
            assert_eq!(all[part], Value::Null, "{part}");
            assert_eq!(all[MISSING][part], SILENT, "{part}");
        }
    }
}

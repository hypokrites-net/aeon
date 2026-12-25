// SPDX-License-Identifier: BSD-3-Clause
//! What this computer is made of: its system, board, firmware, processors,
//! memory, graphics, disks, network adapters and operating system.
//!
//! Only names, sizes and counts are read. The places of the firmware's tables
//! and of the devices' answers that hold a serial number, an asset tag or an
//! address are never looked at, and neither are the names of the computer and
//! its users. What can be taken off (a dock, a USB disk) and what only a
//! program makes (a virtual adapter) is no part of the computer.

#[cfg(any(target_os = "linux", test))]
mod linux;
#[cfg(windows)]
mod windows;

use serde_json::{Map, Value, json};

/// The parts, as they are named everywhere. A list has one line for each.
pub(crate) const PARTS: [&str; 12] = [
    "system",
    "board",
    "bios",
    "cpu",
    "cores",
    "threads",
    "memory_gb",
    "memory",
    "gpus",
    "disks",
    "nics",
    "os",
];
/// Where the reasons stand for those that are null.
pub(crate) const MISSING: &str = "missing";

const SILENT: &str = "the system does not tell it";

#[derive(Default)]
pub(crate) struct Parts {
    known: Map<String, Value>,
    missing: Map<String, Value>,
}

impl Parts {
    fn set(&mut self, part: &'static str, value: Option<Value>, why: &str) {
        // An empty list is no answer: every computer has one of each.
        let value = value.filter(|v| v.as_array().is_none_or(|all| !all.is_empty()));
        if value.is_none() {
            self.missing.insert(part.into(), why.into());
        }
        self.known.insert(part.into(), value.unwrap_or(Value::Null));
    }

    fn text(&mut self, part: &'static str, value: Option<String>, why: &str) {
        self.set(part, value.map(Value::from), why);
    }

    /// In the same order each time, whatever order the system has.
    fn list(&mut self, part: &'static str, mut all: Vec<String>, why: &str) {
        all.sort();
        self.set(part, Some(json!(all)), why);
    }

    /// The parts as a record holds them.
    pub fn hardware(mut self) -> Value {
        for part in PARTS {
            if !self.known.contains_key(part) {
                self.set(part, None, SILENT);
            }
        }
        if !self.missing.is_empty() {
            self.known.insert(MISSING.into(), self.missing.into());
        }
        self.known.into()
    }
}

/// The parts of this computer now.
pub(crate) fn read() -> Value {
    #[cfg(windows)]
    let parts = windows::read();
    #[cfg(target_os = "linux")]
    let parts = linux::read(
        &crate::live::proc::Proc,
        std::fs::read("/sys/firmware/dmi/tables/DMI"),
    );
    #[cfg(not(any(windows, target_os = "linux")))]
    let parts = Parts::default();
    parts.hardware()
}

/// A name without what makers leave in it when they have none.
fn named(text: &str) -> Option<String> {
    const EMPTY: [&str; 9] = [
        "to be filled by o.e.m.",
        "default string",
        "not specified",
        "not available",
        "unknown",
        "none",
        "n/a",
        "system product name",
        "system manufacturer",
    ];
    let plain = |c: char| if c.is_control() { ' ' } else { c };
    let text: String = text.chars().map(plain).collect();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let text: String = text.chars().take(120).collect();
    let none = text.is_empty() || EMPTY.contains(&text.to_ascii_lowercase().as_str());
    (!none).then_some(text)
}

/// A maker and what they call it. Some put their name into both.
fn made(maker: Option<String>, name: Option<String>) -> Option<String> {
    match (maker, name) {
        (Some(maker), Some(name)) if !name.starts_with(&maker) => Some(format!("{maker} {name}")),
        (maker, name) => name.or(maker),
    }
}

/// One structure of the firmware's tables (SMBIOS, DMTF DSP0134).
struct Table<'a> {
    kind: u8,
    data: &'a [u8],
    texts: Vec<&'a [u8]>,
}

impl Table<'_> {
    fn number(&self, at: usize, bytes: usize) -> Option<u64> {
        let bytes = self.data.get(at..at + bytes)?;
        let number = bytes.iter().rev().fold(0, |n, b| n << 8 | u64::from(*b));
        Some(number)
    }

    /// The text whose number stands at `at`.
    fn text(&self, at: usize) -> Option<String> {
        let number = usize::from(*self.data.get(at)?);
        let text = self.texts.get(number.checked_sub(1)?)?;
        named(&String::from_utf8_lossy(text))
    }
}

fn tables(mut bytes: &[u8]) -> Vec<Table<'_>> {
    let mut out = Vec::new();
    while let [kind, length, ..] = *bytes {
        let length = usize::from(length);
        if length < 4 || length > bytes.len() {
            break;
        }
        let (data, rest) = bytes.split_at(length);
        // Texts end with 0, and one more ends them all.
        let Some(end) = rest.windows(2).position(|two| two == [0, 0]) else {
            break;
        };
        out.push(Table {
            kind,
            data,
            texts: rest[..end].split(|b| *b == 0).collect(),
        });
        bytes = &rest[end + 2..];
    }
    out
}

/// The memory modules, and the gigabytes of all.
fn modules(tables: &[Table]) -> (Vec<String>, u64) {
    let (mut all, mut sum) = (Vec::new(), 0);
    for t in tables.iter().filter(|t| t.kind == 17) {
        // An empty place has 0, one that is not known all bits set.
        let mb = match t.number(0x0c, 2) {
            None | Some(0 | 0xffff) => continue,
            Some(0x7fff) => t.number(0x1c, 4).unwrap_or(0) & 0x7fff_ffff,
            Some(kb) if kb & 0x8000 != 0 => (kb & 0x7fff) / 1024,
            Some(mb) => mb,
        };
        sum += mb;
        let mut line = match mb % 1024 {
            0 => format!("{} GB", mb / 1024),
            _ => format!("{mb} MB"),
        };
        if let Some(part) = t.text(0x1a) {
            line += &format!(" {part}");
        }
        // As it runs, else as it could.
        let speed = |at| t.number(at, 2).filter(|n| !matches!(n, 0 | 0xffff));
        if let Some(speed) = speed(0x20).or_else(|| speed(0x15)) {
            line += &format!(" at {speed}");
        }
        all.push(line);
    }
    (all, sum.div_ceil(1024))
}

/// What the tables say of the whole computer, for a system that shows them
/// to everybody.
#[cfg(any(windows, test))]
fn from_tables(parts: &mut Parts, tables: &[Table]) {
    let first = |kind| tables.iter().find(|t| t.kind == kind);
    let both = |kind| first(kind).and_then(|t| made(t.text(4), t.text(5)));
    parts.text("system", both(1), SILENT);
    parts.text("board", both(2), SILENT);
    parts.text("bios", first(0).and_then(|t| t.text(5)), SILENT);
    // Central processors in a socket that is not empty.
    let cpus: Vec<_> = tables
        .iter()
        .filter(|t| t.kind == 4 && t.number(5, 1) == Some(3))
        .filter(|t| t.number(0x18, 1).is_some_and(|status| status & 0x40 != 0))
        .collect();
    let names = cpus.iter().filter_map(|t| t.text(0x10)).collect();
    parts.list("cpu", names, SILENT);
    let count = |small, large| {
        let one = |t: &&Table| match t.number(small, 1)? {
            0 => None,
            0xff => t.number(large, 2),
            n => Some(n),
        };
        let all: Option<Vec<u64>> = cpus.iter().map(one).collect();
        let sum = all.filter(|all| !all.is_empty())?.iter().sum::<u64>();
        Some(sum.into())
    };
    parts.set("cores", count(0x23, 0x2a), SILENT);
    parts.set("threads", count(0x25, 0x2e), SILENT);
    let (all, gb) = modules(tables);
    parts.set("memory_gb", (gb > 0).then(|| gb.into()), SILENT);
    parts.list("memory", all, SILENT);
}

/// Bytes as the makers of disks count them.
fn gigabytes(bytes: u64) -> String {
    format!("{} GB", (bytes + 500_000_000) / 1_000_000_000)
}

fn disk(name: Option<String>, solid: Option<bool>, bytes: u64) -> String {
    let kind = match solid {
        Some(true) => " SSD",
        Some(false) => " HDD",
        None => "",
    };
    let name = name.unwrap_or_else(|| "disk".into());
    format!("{name}{kind} {}", gigabytes(bytes))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// A structure with these numbers and texts.
    pub(in crate::machine) fn table(
        kind: u8,
        length: u8,
        numbers: &[(usize, &[u8])],
        texts: &[&str],
    ) -> Vec<u8> {
        let mut out = vec![0; length.into()];
        (out[0], out[1]) = (kind, length);
        for (at, bytes) in numbers {
            out[*at..at + bytes.len()].copy_from_slice(bytes);
        }
        for text in texts {
            out.extend(text.bytes());
            out.push(0);
        }
        out.push(0);
        if texts.is_empty() {
            out.push(0);
        }
        out
    }

    /// A made-up computer: every table that can hold a serial number or a
    /// tag has one.
    pub(in crate::machine) fn firmware() -> Vec<u8> {
        let module = |size: u16, large: u32| {
            table(
                17,
                0x28,
                &[
                    (0x0c, &size.to_le_bytes()),
                    (0x15, &6400_u16.to_le_bytes()),
                    (0x17, &[1, 2, 3, 4]),
                    (0x1c, &large.to_le_bytes()),
                    (0x20, &5600_u16.to_le_bytes()),
                ],
                &["Memo", "SERIAL-M", "TAG-M", "MM-32-X  "],
            )
        };
        [
            table(0, 0x18, &[(4, &[1, 2])], &["Firm", "1.2.3"]),
            table(
                1,
                0x1b,
                &[(4, &[1, 2, 0, 3]), (8, &[0xee; 16])],
                &["Acme", "Tower 9", "SERIAL-S"],
            ),
            table(
                2,
                0x0f,
                &[(4, &[1, 2, 0, 3])],
                &["Acme", "Acme B1", "SERIAL-B"],
            ),
            table(
                4,
                0x30,
                &[
                    (5, &[3]),
                    (0x10, &[1]),
                    (0x18, &[0x41]),
                    (0x20, &[2]),
                    (0x23, &[8]),
                    (0x25, &[16]),
                ],
                &["Chip 9 @ 3 GHz", "SERIAL-C"],
            ),
            // An empty socket and an empty place for memory.
            table(4, 0x30, &[(5, &[3]), (0x10, &[1])], &["Nothing"]),
            module(0, 0),
            module(16 << 10, 0),
            module(0x7fff, 64 << 10),
            table(127, 4, &[], &[]),
        ]
        .concat()
    }

    #[test]
    fn the_firmware_tells_the_parts_and_no_serial_number() {
        let bytes = firmware();
        let mut parts = Parts::default();
        from_tables(&mut parts, &tables(&bytes));
        let all = parts.hardware();
        assert_eq!(all["system"], "Acme Tower 9");
        assert_eq!(all["board"], "Acme B1");
        assert_eq!(all["bios"], "1.2.3");
        assert_eq!(all["cpu"], json!(["Chip 9 @ 3 GHz"]));
        assert_eq!((&all["cores"], &all["threads"]), (&json!(8), &json!(16)));
        assert_eq!(all["memory_gb"], 80);
        let modules = ["16 GB MM-32-X at 5600", "64 GB MM-32-X at 5600"];
        assert_eq!(all["memory"], json!(modules));
        assert_eq!(all["gpus"], Value::Null);
        assert_eq!(all[MISSING]["gpus"], SILENT);
        assert!(all[MISSING].get("cpu").is_none(), "{all}");
        let text = all.to_string();
        assert!(!text.contains("SERIAL") && !text.contains("TAG"), "{text}");
    }

    #[test]
    fn tables_that_are_cut_off_give_what_is_whole() {
        let bytes = firmware();
        for end in 0..bytes.len() {
            let found = tables(&bytes[..end]);
            assert!(found.len() < 9, "{end}");
        }
        assert_eq!(tables(&bytes).len(), 9);
    }

    #[test]
    fn a_name_that_says_nothing_is_none() {
        assert_eq!(named(" To Be Filled By O.E.M. "), None);
        assert_eq!(named("\0"), None);
        assert_eq!(named("A\t B\n").as_deref(), Some("A B"));
        assert_eq!(gigabytes(12_002_338_000_000), "12002 GB");
        assert_eq!(disk(None, Some(false), 1), "disk HDD 0 GB");
    }
}

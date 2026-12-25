// SPDX-License-Identifier: BSD-3-Clause
//! When a resource held the work up. Every limit stands in [`RULES`] with its
//! reason, and nowhere else.
use super::load::{Disk, Load, Mark, Use};
use super::{Kind, Resource};

/// What a limit is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    ProcessorBusy,
    ProcessorWaiting,
    ProcessorPressure,
    MemoryPromised,
    PagedOut,
    PagedIn,
    MemoryPressure,
    DiskBusy,
    SolidWait,
    SpinningWait,
    DiskPressure,
    AgentDisk,
    LinkFull,
    Resent,
    ResentLeast,
    ProviderWait,
    Active,
    Quiet,
    Sample,
    Gap,
    Stretch,
    StretchLeast,
    Stretches,
    Days,
    Kept,
    Fits,
    Crowded,
    BuildsLeast,
}

pub struct Rule {
    pub key: Key,
    /// As the table in the hosts manual and `--json` name it.
    pub name: &'static str,
    pub limit: f64,
    pub unit: &'static str,
    pub reason: &'static str,
}

const fn rule(
    key: Key,
    name: &'static str,
    limit: f64,
    unit: &'static str,
    reason: &'static str,
) -> Rule {
    Rule {
        key,
        name,
        limit,
        unit,
        reason,
    }
}

/// Changed limits make older records another measure: raise
/// `stretch::VERSION` with them.
#[rustfmt::skip]
pub const RULES: [Rule; 28] = [
    rule(Key::ProcessorBusy, "processor busy, from", 0.9, "of all cores", "below it a core was free, and a wait only the moment a thread needs to get one"),
    rule(Key::ProcessorWaiting, "and threads of agents waiting for a core, from", 1., "", "a full processor on which nothing waits is well used, not short"),
    rule(Key::ProcessorPressure, "or, where Linux measures it, time in which work waited for a core, from", 0.1, "of the time", "a measured share is better than a look at one moment; less is the scheduler's own doing"),
    rule(Key::MemoryPromised, "memory promised, above", 0.9, "of its limit", "Windows refuses memory at the limit, whatever is free; where Linux promises without a limit, memory and swap in use count"),
    rule(Key::PagedOut, "or memory written out to disk, from", 1e6, "bytes a second", "a system tidies up in small amounts all the time"),
    rule(Key::PagedIn, "and read back in the same moment, from", 1e6, "bytes a second", "what goes out and is needed again at once makes work wait; one of the two alone does not (Windows counts files read on demand here too)"),
    rule(Key::MemoryPressure, "or, where Linux measures it, time in which work waited for memory, from", 0.1, "of the time", "it counts only waiting that more memory would have spared"),
    rule(Key::DiskBusy, "a disk busy, from", 0.5, "of the time", "one slow answer of a disk that is mostly idle holds nothing up"),
    rule(Key::SolidWait, "and its waiting time, solid state, from", 10., "ms", "they answer within 1 ms alone and within a few ms under load; more is a queue"),
    rule(Key::SpinningWait, "and its waiting time, spinning or of unknown kind, from", 30., "ms", "turning and seeking take up to 15 ms; twice that is a queue"),
    rule(Key::DiskPressure, "and, where Linux measures it, time in which work waited for a disk, from", 0.1, "of the time", "writing in the background is slow without anybody waiting for it"),
    rule(Key::AgentDisk, "and the agents' own reading and writing, from", 1e5, "bytes a second", "a disk that agents do not use does not hold them up"),
    rule(Key::LinkFull, "while an agent waits for its provider: an adapter full, from", 0.9, "of its speed", "then the adapter is the narrow place, not the provider"),
    rule(Key::Resent, "or data sent again, from", 0.05, "of all sent", "a sound connection loses under 1 in 100; from 5 on it is slow however fast the provider is"),
    rule(Key::ResentLeast, "if so many packets were sent again, from", 10., "", "fewer are attempts to reach something that is switched off"),
    rule(Key::ProviderWait, "an agent waits for its provider when no program of it runs and it uses less than", 0.1, "of a core", "drawing an answer takes less, work of its own more"),
    rule(Key::Active, "an agent works when its processes use, from", 0.02, "of a core", "an agent that waits for its user uses less"),
    rule(Key::Quiet, "and it still works until it was quiet for", 60., "s", "a model may think for so long without a sign"),
    rule(Key::Sample, "readings, one every", 5., "s", "often enough for 120 in a stretch, seldom enough to cost under 1% of a core"),
    rule(Key::Gap, "a reading does not count when it came later than", 60., "s", "the computer slept, and nobody knows what was in between; one short of memory may delay a reading, but not for so long"),
    rule(Key::Stretch, "a stretch", 600., "s", "neighbouring seconds are alike; ten minutes are long enough to be a finding of their own"),
    rule(Key::StretchLeast, "a stretch counts with working time, from", 300., "s", "half of it, or it is not a stretch of work"),
    rule(Key::Stretches, "no grade before so many stretches", 30., "", "with fewer the grade could be any of three letters"),
    rule(Key::Days, "stretches count for", 14., "days", "the work and the computer change"),
    rule(Key::Kept, "records are kept for", 90., "days", "long enough to look back over a quarter"),
    rule(Key::Fits, "so many builds at once fit when short, up to", 0.05, "of the time", "that is AA"),
    rule(Key::Crowded, "and are too many when short, from", 0.1, "of the time", "that is no longer A"),
    rule(Key::BuildsLeast, "a number of builds at once says something after", 1800., "s", "a few minutes may have been one odd build"),
];

pub fn limit(key: Key) -> f64 {
    let found = RULES.iter().find(|r| r.key == key);
    found.map_or(f64::NAN, |r| r.limit)
}

/// What a reading says about one resource.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Finding {
    pub short: bool,
    /// Programs that are no agents took more of it than the agents.
    pub others: bool,
}

/// None where the resource could not be read. Only for a time in which an
/// agent worked: [`Load::working`].
pub fn judge(load: &Load) -> [Option<Finding>; 4] {
    let found = [
        processor(load),
        memory(load),
        disk(load),
        network(load).map(|short| (short, None)),
    ];
    found.map(|f| {
        f.map(|(short, others)| Finding {
            short,
            others: short && others.unwrap_or(false),
        })
    })
}

fn from(value: Option<f64>, key: Key) -> Option<bool> {
    value.map(|v| v >= limit(key))
}

/// Whether the others' part is the greater one; None when either is unknown.
fn greater(load: &Load, part: impl Fn(&Use) -> Option<f64>) -> Option<bool> {
    Some(part(&load.others)? > part(&load.agents)?)
}

type Found = Option<(bool, Option<bool>)>;

fn processor(load: &Load) -> Found {
    let full = from(load.processor, Key::ProcessorBusy)?;
    // The agents' own threads; else what the system measured for all; else
    // how many more threads want to run than there are cores.
    let waiting = from(load.agents.waiting.map(|n| n as f64), Key::ProcessorWaiting)
        .or(from(load.pressure.processor, Key::ProcessorPressure))
        .or(from(load.waiting.map(|n| n as f64), Key::ProcessorWaiting));
    let short = full && waiting?;
    Some((short, greater(load, |u| u.cores)))
}

/// Memory goes to disk and comes back: the disk's work then is memory's fault.
fn paging(load: &Load) -> Option<bool> {
    let m = &load.memory;
    let swapped = from(m.paged_out, Key::PagedOut)
        .zip(from(m.paged_in, Key::PagedIn))
        .map(|(out, back)| out && back);
    let waited = from(load.pressure.memory, Key::MemoryPressure);
    any(swapped, waited)
}

/// Whether one of two holds; None when neither is known.
fn any(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (None, None) => None,
        _ => Some(a == Some(true) || b == Some(true)),
    }
}

fn memory(load: &Load) -> Found {
    let promised = load.memory.fill.map(|f| f > limit(Key::MemoryPromised));
    let short = any(promised, paging(load))?;
    let known = load.agents.promised.and(load.others.promised);
    let others = match known {
        Some(_) => greater(load, |u| u.promised.map(|n| n as f64)),
        None => greater(load, |u| u.memory.map(|n| n as f64)),
    };
    Some((short, others))
}

/// Whether one disk is slow for its kind.
pub fn slow(disk: &Disk) -> Option<bool> {
    let wait = match disk.solid {
        Some(true) => Key::SolidWait,
        _ => Key::SpinningWait,
    };
    let busy = from(disk.busy, Key::DiskBusy)?;
    Some(busy && from(disk.wait_ms, wait).unwrap_or(false))
}

fn disk(load: &Load) -> Found {
    let known: Vec<_> = load.disks.iter().filter_map(slow).collect();
    if known.is_empty() {
        return None;
    }
    let waited = from(load.pressure.disk, Key::DiskPressure).unwrap_or(true);
    let used = from(load.agents.disk(), Key::AgentDisk).unwrap_or(true);
    let short = known.contains(&true) && waited && used && paging(load) != Some(true);
    Some((short, greater(load, Use::disk)))
}

/// Short only while an agent waits for its provider, and only by what this
/// computer can see of its own side.
fn network(load: &Load) -> Option<bool> {
    if load.adapters.is_empty() {
        return None;
    }
    if !load.at_work().any(waits_for_provider) {
        return Some(false);
    }
    let mut full = None;
    for a in &load.adapters {
        let speed = a.speed.filter(|s| *s > 0.);
        let most = a.received.zip(a.sent).map(|(r, s)| r.max(s));
        let part = most.zip(speed).map(|(bytes, speed)| bytes * 8. / speed);
        full = any(full, from(part, Key::LinkFull));
    }
    let resent = load.segments.map(|(sent, again)| {
        again >= limit(Key::ResentLeast) && again / sent.max(1.) >= limit(Key::Resent)
    });
    match load.adapters.iter().all(|a| !a.up) {
        true => Some(true),
        false => any(full, resent),
    }
}

fn waits_for_provider(tree: &super::Tree) -> bool {
    tree.working
        && tree.kind == Some(Kind::Chat)
        && tree
            .used
            .cores
            .is_some_and(|c| c < limit(Key::ProviderWait))
}

/// The disks that were slow, by name.
pub fn slow_disks(load: &Load) -> impl Iterator<Item = &str> {
    let slow = |d: &&Disk| slow(d) == Some(true);
    load.disks.iter().filter(slow).map(|d| d.name.as_str())
}

/// The table in the hosts manual.
pub fn table() -> String {
    let row = |r: &Rule| {
        let limit = match r.unit {
            u if u.starts_with("of ") && r.limit < 1. => {
                let most = (r.limit * 100.).round();
                format!("{most}% {u}")
            }
            u if u.starts_with("bytes") => format!("{} kB a second", r.limit / 1e3),
            u => format!("{} {u}", r.limit),
        };
        format!("| {} | {} | {} |\n", r.name, limit.trim(), r.reason)
    };
    RULES.iter().map(row).collect()
}

impl Mark {
    pub fn of(load: &Load) -> Self {
        let found = match load.working {
            true => judge(load),
            false => Default::default(),
        };
        let short = |r: Resource| found[r as usize].map(|f| f.short);
        Self {
            processor: short(Resource::Processor),
            memory: short(Resource::Memory),
            disk: short(Resource::Disk),
            network: short(Resource::Network),
        }
    }
}

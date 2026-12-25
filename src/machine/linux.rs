// SPDX-License-Identifier: BSD-3-Clause
//! The counters of Linux, from /proc and /sys.
use super::load::{AdapterCount, DiskCount, MemoryNow, Program, Sample};
use super::work::{Known, name_agents};
use crate::{CpuTicks, Pid, linux::ProcSource};
use std::{collections::BTreeSet, time::Duration};

/// /proc/diskstats counts in these, whatever the disk's own are.
pub(super) const SECTOR: u64 = 512;

pub struct Source<P> {
    /// Paths are below /proc; one that begins with `/` stands as it is.
    files: P,
    hz: u64,
    page: u64,
    known: Known,
    /// The processes that were seen below an agent, by number and start:
    /// they stay its own when their parent ends.
    agents: BTreeSet<(Pid, u64)>,
}

/// The number after `name` and a blank or colon, at the start of a line.
pub(super) fn field(text: &str, name: &str) -> Option<u64> {
    let mut lines = text.lines().filter_map(|l| l.strip_prefix(name));
    let rest = lines.find(|r| r.starts_with([' ', ':', '\t']))?;
    let mut words = rest.trim_start_matches(':').split_ascii_whitespace();
    words.next()?.parse().ok()
}

/// Microseconds in which some work waited.
fn waited(text: &str) -> Option<u64> {
    let line = text.lines().find(|l| l.starts_with("some "))?;
    line.split_once("total=")?.1.trim().parse().ok()
}

/// `strict`: the kernel refuses what goes beyond its limit.
fn memory(meminfo: &str, vmstat: &str, strict: bool, page: u64) -> MemoryNow {
    let bytes = |name| field(meminfo, name).map(|kb| kb * 1024);
    let total = bytes("MemTotal");
    let used = total
        .zip(bytes("MemAvailable"))
        .map(|(t, a)| t.saturating_sub(a));
    let swap = bytes("SwapTotal").zip(bytes("SwapFree"));
    let promised = bytes("Committed_AS");
    let limit = bytes("CommitLimit").filter(|_| strict);
    let part = |(n, all): (u64, u64)| (all > 0).then(|| n as f64 / all as f64);
    let full = || {
        let (swap, free) = swap.unwrap_or_default();
        part((used? + swap.saturating_sub(free), total? + swap))
    };
    MemoryNow {
        used,
        total,
        promised,
        limit,
        fill: match strict {
            true => promised.zip(limit).and_then(part),
            false => full(),
        },
        paged_out: field(vmstat, "pswpout").map(|n| n * page),
        paged_in: field(vmstat, "pswpin").map(|n| n * page),
    }
}

/// One line of /proc/diskstats for each of these disks.
fn disks(diskstats: &str, names: &BTreeSet<String>) -> Vec<DiskCount> {
    let disk = |line: &str| {
        let words: Vec<_> = line.split_ascii_whitespace().collect();
        let name = words.get(2).filter(|n| names.contains(**n))?;
        let n = |i: usize| words.get(i)?.parse::<u64>().ok();
        Some(DiskCount {
            name: (*name).to_owned(),
            solid: None,
            busy: Some(Duration::from_millis(n(12)?)),
            waited: Duration::from_millis(n(6)? + n(10)?),
            requests: n(3)? + n(7)?,
            read: n(5)? * SECTOR,
            written: n(9)? * SECTOR,
        })
    };
    diskstats.lines().filter_map(disk).collect()
}

/// Sent segments and those sent again, from /proc/net/snmp: a line of names
/// and one of numbers.
fn segments(snmp: &str) -> Option<(u64, u64)> {
    let mut lines = snmp.lines().filter_map(|l| l.strip_prefix("Tcp:"));
    let (names, numbers) = (lines.next()?, lines.next()?);
    let of = |name| {
        let at = names.split_ascii_whitespace().position(|n| n == name)?;
        numbers.split_ascii_whitespace().nth(at)?.parse().ok()
    };
    Some((of("OutSegs")?, of("RetransSegs")?))
}

/// The process of one stat line, with its name there.
fn program(pid: Pid, stat: &str, page: u64) -> Option<(String, Program)> {
    let p = crate::linux::parse_proc_stat(pid, stat)?;
    let name = stat.split_once(" (")?.1.rsplit_once(')')?;
    let resident = name.1.split_ascii_whitespace().nth(21)?;
    let program = Program {
        parent: Some(p.parent),
        start: p.start_ticks,
        cpu: p
            .user_ticks
            .zip(p.system_ticks)
            .map(|(user, system)| CpuTicks { user, system }),
        memory: resident.parse().ok().map(|n: u64| n * page),
        ..Default::default()
    };
    Some((name.0.to_owned(), program))
}

/// A disk the host lends to a virtual machine says nothing true of itself.
pub(super) fn lent(name: &str, model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    let known = ["virtual", "qemu", "vbox", "vmware"];
    name.starts_with("vd") || name.starts_with("xvd") || known.iter().any(|k| model.contains(k))
}

/// Those in a folder of /sys with a device of their own, not what is laid
/// over them.
pub(super) fn own(files: &impl ProcSource, folder: &str) -> Vec<String> {
    let all = files.list(folder).unwrap_or_default();
    let device = |n: &String| files.link(&format!("{folder}/{n}/device")).is_ok();
    all.into_iter().filter(device).collect()
}

impl<P: ProcSource> Source<P> {
    pub fn new(files: P, hz: u64, page: u64) -> Self {
        Self {
            files,
            hz,
            page,
            known: Known::default(),
            agents: BTreeSet::new(),
        }
    }

    fn text(&self, path: &str) -> Option<String> {
        self.files.read(path).ok()
    }

    fn disks(&self, sample: &mut Sample) {
        let names: BTreeSet<_> = own(&self.files, "/sys/block").into_iter().collect();
        let Some(text) = self.text("diskstats").filter(|_| !names.is_empty()) else {
            return sample.miss("disks", "/proc/diskstats or /sys/block shows none");
        };
        sample.disks = disks(&text, &names);
        for disk in &mut sample.disks {
            let of = |file| self.text(&format!("/sys/block/{}/{file}", disk.name));
            let model = of("device/model").unwrap_or_default();
            let turns = of("queue/rotational").filter(|_| !lent(&disk.name, &model));
            disk.solid = turns.map(|t| t.trim() == "0");
        }
        if sample.disks.iter().any(|d| d.solid.is_none()) {
            sample.miss(
                "a disk's kind",
                "a virtual disk does not tell what it lies on",
            );
        }
    }

    fn adapters(&self, sample: &mut Sample) {
        const NET: &str = "/sys/class/net";
        let mut names = own(&self.files, NET);
        if names.is_empty() {
            // A container has only the end of a cable to its host.
            let all = self.files.list(NET).unwrap_or_default();
            names = all.into_iter().filter(|n| n != "lo").collect();
        }
        for name in names {
            let of = |file| self.text(&format!("{NET}/{name}/{file}"));
            let bytes = |file| of(file)?.trim().parse().ok();
            let counted = bytes("statistics/rx_bytes").zip(bytes("statistics/tx_bytes"));
            let Some((received, sent)) = counted else {
                continue;
            };
            let megabits = of("speed").and_then(|t| t.trim().parse::<f64>().ok());
            sample.adapters.push(AdapterCount {
                up: of("operstate").is_none_or(|s| s.trim() != "down"),
                speed: megabits.filter(|m| *m > 0.).map(|m| m * 1e6),
                received,
                sent,
                name,
            });
        }
        if sample.adapters.is_empty() {
            sample.miss("network", "/sys/class/net shows no adapter");
        }
    }

    fn programs(&mut self, sample: &mut Sample) {
        let names = match self.files.list("") {
            Ok(names) => names,
            Err(e) => return sample.miss("programs", e),
        };
        for pid in names.iter().filter_map(|n| n.parse::<Pid>().ok()) {
            let stat = self.text(&format!("{pid}/stat"));
            let Some((name, mut p)) = stat.and_then(|s| program(pid, &s, self.page)) else {
                continue;
            };
            let files = &self.files;
            // Only the user's own programs show what they run.
            let image = || {
                let link = files.link(&format!("{pid}/exe"));
                link.unwrap_or_else(|_| name.clone())
            };
            let read = || crate::linux::any_command(files, pid);
            p.role = self.known.role(pid, p.start, p.parent, &name, image, read);
            sample.programs.insert(pid, p);
        }
        let here = |pid| sample.programs.contains_key(&pid);
        let agents = self.known.agents(here).clone();
        name_agents(&agents, sample);
        self.moved(sample);
    }

    /// Bytes read and written, of the agents' processes only: that is a file
    /// more for each.
    fn moved(&mut self, sample: &mut Sample) {
        let all = &sample.programs;
        let agents = |pid: &Pid| {
            super::load::above(all, *pid)
                .any(|(pid, p)| p.role.entry.is_some() || self.agents.contains(&(pid, p.start)))
        };
        let pids: Vec<_> = all.keys().copied().filter(agents).collect();
        self.agents = pids.iter().map(|pid| (*pid, all[pid].start)).collect();
        let mut hidden = false;
        for pid in pids {
            let text = self.text(&format!("{pid}/io"));
            let of = |name| field(text.as_deref()?, name);
            let moved = of("read_bytes").zip(of("write_bytes"));
            hidden |= moved.is_none();
            if let Some(p) = sample.programs.get_mut(&pid) {
                p.moved = moved;
            }
        }
        if hidden {
            sample.miss(
                "an agent's disk bytes",
                "Linux shows them for the user's own programs only",
            );
        }
    }

    /// Read all counters. What fails is named in `missing`.
    pub fn sample(&mut self, sample: &mut Sample) {
        let stat = self.text("stat").unwrap_or_default();
        sample.hz = self.hz;
        sample.host = crate::linux::host(&stat);
        if sample.host.total.is_none() {
            sample.miss("processor", "/proc/stat gives no times");
        }
        let running = field(&stat, "procs_running");
        let cores = u64::from(sample.host.logical_cpus);
        sample.waiting = running.map(|n| n.saturating_sub(cores));
        for (i, name) in ["cpu", "memory", "io"].into_iter().enumerate() {
            let text = self.text(&format!("pressure/{name}"));
            sample.pressure[i] = text.as_deref().and_then(waited);
        }
        if sample.pressure.contains(&None) {
            sample.miss("pressure", "this kernel does not keep /proc/pressure");
        }
        let strict = self.text("sys/vm/overcommit_memory");
        let strict = strict.is_some_and(|t| t.trim() == "2");
        let info = self.text("meminfo").unwrap_or_default();
        let paging = self.text("vmstat").unwrap_or_default();
        sample.memory = memory(&info, &paging, strict, self.page);
        if sample.memory.fill.is_none() {
            sample.miss("memory", "/proc/meminfo does not tell what is free");
        }
        if !strict {
            sample.miss(
                "the limit of promised memory",
                "Linux promises here without one; memory and swap in use are judged",
            );
        }
        sample.miss(
            "memory promised to a program",
            "Linux does not count it; memory in use is shown",
        );
        self.disks(sample);
        self.adapters(sample);
        sample.segments = self.text("net/snmp").as_deref().and_then(segments);
        self.programs(sample);
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::{Agent, Entry};
    use std::{collections::BTreeMap, io};

    /// Files and links by path, all others missing.
    #[derive(Default)]
    pub(in crate::machine) struct Fake {
        files: BTreeMap<String, String>,
        links: BTreeMap<String, String>,
    }

    impl Fake {
        pub(in crate::machine) fn new(files: &[(&str, &str)], links: &[(&str, &str)]) -> Self {
            let own = |all: &[(&str, &str)]| {
                let one = |(a, b): &(&str, &str)| ((*a).to_owned(), (*b).to_owned());
                all.iter().map(one).collect()
            };
            Self {
                files: own(files),
                links: own(links),
            }
        }
    }

    impl ProcSource for Fake {
        fn list(&self, path: &str) -> io::Result<Vec<String>> {
            let start = match path {
                "" => String::new(),
                p => format!("{p}/"),
            };
            let all = self.files.keys().chain(self.links.keys());
            let below = all.filter_map(|p| p.strip_prefix(&start));
            let names = below.filter_map(|p| p.split('/').next());
            let names: BTreeSet<_> = names.map(str::to_owned).collect();
            Ok(names.into_iter().collect())
        }
        fn read(&self, path: &str) -> io::Result<String> {
            let text = self.files.get(path).cloned();
            text.ok_or_else(|| io::ErrorKind::NotFound.into())
        }
        fn link(&self, path: &str) -> io::Result<String> {
            let to = self.links.get(path).cloned();
            to.ok_or_else(|| io::ErrorKind::NotFound.into())
        }
    }

    fn sampled(files: &[(&str, &str)], links: &[(&str, &str)]) -> Sample {
        let mut sample = Sample::default();
        Source::new(Fake::new(files, links), 100, 4096).sample(&mut sample);
        sample
    }

    /// Fields 1 to 24 of a stat line.
    fn stat(pid: u32, name: &str, parent: u32) -> String {
        format!("{pid} ({name}) S {parent} 1 1 0 -1 0 0 0 0 0 7 3 0 0 20 0 1 0 99 5000 25 0")
    }

    const MEMINFO: &str = "MemTotal: 1000 kB\nMemAvailable:   400 kB\nSwapTotal: 1000 kB\n\
        SwapFree: 800 kB\nCommitLimit: 1500 kB\nCommitted_AS: 1200 kB\n";

    #[test]
    fn the_whole_computer_is_read_from_proc_and_sys() {
        let s = sampled(
            &[
                (
                    "stat",
                    "cpu  10 0 10 70 10 0 0 0 0 0\ncpu0 1\ncpu1 1\nprocs_running 5\n",
                ),
                (
                    "pressure/cpu",
                    "some avg10=0.00 avg60=0.01 total=53\nfull total=7\n",
                ),
                ("pressure/memory", "some avg10=0.00 total=11\n"),
                ("pressure/io", "some avg10=0.00 total=12\n"),
                ("meminfo", MEMINFO),
                ("vmstat", "pswpin_x 9\npswpin 7\npswpout 81\n"),
                (
                    "diskstats",
                    " 8 0 sda 15 13 40 51 6 5 8 9 0 40 60 0 0\n 8 1 sda1 1 1 1 1 1 1 1 1 1 1 1\n",
                ),
                ("/sys/block/sda/queue/rotational", "0\n"),
                ("/sys/block/sda/device/model", "Fast One\n"),
                ("/sys/block/loop0/queue/rotational", "0\n"),
                ("/sys/class/net/eth0/statistics/rx_bytes", "100\n"),
                ("/sys/class/net/eth0/statistics/tx_bytes", "200\n"),
                ("/sys/class/net/eth0/speed", "1000\n"),
                ("/sys/class/net/eth0/operstate", "up\n"),
                ("/sys/class/net/veth1/statistics/rx_bytes", "100\n"),
                ("/sys/class/net/veth1/statistics/tx_bytes", "100\n"),
                (
                    "net/snmp",
                    "Ip: A\nIp: 1\nTcp: InSegs OutSegs RetransSegs\nTcp: 1 90 4\n",
                ),
            ],
            &[
                ("/sys/block/sda/device", "x"),
                ("/sys/class/net/eth0/device", "x"),
            ],
        );
        assert_eq!((s.host.total, s.host.non_idle), (Some(100), Some(20)));
        assert_eq!((s.host.logical_cpus, s.waiting), (2, Some(3)));
        assert_eq!(s.pressure, [Some(53), Some(11), Some(12)]);
        let m = s.memory;
        assert_eq!((m.used, m.total), (Some(600 << 10), Some(1000 << 10)));
        assert_eq!((m.promised, m.limit), (Some(1200 << 10), None));
        assert_eq!(m.fill, Some(0.4), "600 and 200 of 2000");
        assert_eq!((m.paged_in, m.paged_out), (Some(7 * 4096), Some(81 * 4096)));
        let [d] = &s.disks[..] else {
            panic!("{:?}", s.disks)
        };
        assert_eq!((d.name.as_str(), d.solid), ("sda", Some(true)));
        assert_eq!(d.busy, Some(Duration::from_millis(40)));
        assert_eq!((d.waited, d.requests), (Duration::from_millis(60), 21));
        assert_eq!((d.read, d.written), (40 * 512, 8 * 512));
        let [a] = &s.adapters[..] else {
            panic!("{:?}", s.adapters)
        };
        assert_eq!((a.name.as_str(), a.up, a.speed), ("eth0", true, Some(1e9)));
        assert_eq!((a.received, a.sent), (100, 200));
        assert_eq!(s.segments, Some((90, 4)));
        for known in ["processor", "memory", "disks", "network", "pressure"] {
            assert!(!s.missing.contains_key(known), "{known}");
        }
    }

    #[test]
    fn what_this_system_does_not_show_has_a_reason() {
        let s = sampled(&[], &[]);
        for what in ["processor", "memory", "disks", "network", "pressure"] {
            assert!(s.missing[what].len() > 10, "{what}");
        }
        assert_eq!((s.waiting, s.memory.fill), (None, None));
        assert_eq!((s.pressure, s.segments), ([None; 3], None));
    }

    #[test]
    fn a_strict_kernel_is_judged_by_its_limit() {
        let m = memory(MEMINFO, "", true, 4096);
        assert_eq!((m.limit, m.fill), (Some(1500 << 10), Some(0.8)));
        assert_eq!(m.paged_in, None);
        let files = [("meminfo", MEMINFO), ("sys/vm/overcommit_memory", "2\n")];
        assert_eq!(sampled(&files, &[]).memory.fill, Some(0.8));
        let bare = "MemTotal: 1000 kB\nMemAvailable: 400 kB\n";
        assert_eq!(memory(bare, "", false, 4096).fill, Some(0.6), "no swap");
    }

    #[test]
    fn a_virtual_disk_does_not_say_what_it_lies_on() {
        for (name, model, is) in [
            ("sda", "Virtual Disk", true),
            ("sda", "QEMU HARDDISK", true),
            ("vda", "", true),
            ("sda", "Samsung SSD", false),
            ("nvme0n1", "", false),
        ] {
            assert_eq!(lent(name, model), is, "{name} {model}");
        }
        let s = sampled(
            &[
                ("diskstats", "8 0 sda 1 1 1 1 1 1 1 1 0 1 1\n"),
                ("/sys/block/sda/queue/rotational", "1\n"),
                ("/sys/block/sda/device/model", "Virtual Disk\n"),
            ],
            &[("/sys/block/sda/device", "x")],
        );
        assert_eq!(s.disks[0].solid, None);
        assert!(s.missing.contains_key("a disk's kind"));
    }

    #[test]
    fn a_container_has_the_end_of_a_cable() {
        let s = sampled(
            &[
                ("/sys/class/net/lo/statistics/rx_bytes", "1"),
                ("/sys/class/net/lo/statistics/tx_bytes", "1"),
                ("/sys/class/net/eth0/statistics/rx_bytes", "1"),
                ("/sys/class/net/eth0/statistics/tx_bytes", "1"),
                ("/sys/class/net/eth0/operstate", "down\n"),
                ("/sys/class/net/eth0/speed", "-1\n"),
            ],
            &[],
        );
        let names: Vec<_> = s.adapters.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["eth0"]);
        assert_eq!((s.adapters[0].up, s.adapters[0].speed), (false, None));
    }

    #[test]
    fn processes_have_roles_and_agents_their_bytes() {
        let (one, claude, make) = (
            stat(1, "systemd", 0),
            stat(5, "node", 1),
            stat(6, "a) (b", 5),
        );
        let other = stat(7, "sh", 1);
        let files = [
            ("1/stat", one.as_str()),
            ("5/stat", &claude),
            ("5/cmdline", "node\0/x/@anthropic-ai/claude-code/cli.js\0"),
            ("5/io", "rchar: 9\nread_bytes: 100\nwrite_bytes: 200\n"),
            ("6/stat", &make),
            ("6/io", "read_bytes: 1\nwrite_bytes: 2\n"),
            ("7/stat", &other),
            ("7/io", "read_bytes: 3\nwrite_bytes: 4\n"),
        ];
        let links = [
            ("5/exe", "/usr/bin/node"),
            ("6/exe", "/usr/bin/make"),
            ("7/exe", "/usr/bin/sh"),
        ];
        let mut source = Source::new(Fake::new(&files, &links), 100, 4096);
        let mut s = Sample::default();
        source.sample(&mut s);
        let p = &s.programs[&5];
        assert_eq!(p.role.entry, Some(Entry::Launcher(Agent::ClaudeCode)));
        assert_eq!((p.moved, p.memory), (Some((100, 200)), Some(25 * 4096)));
        assert_eq!((p.parent, p.start), (Some(1), 99));
        assert_eq!(p.cpu.map(|c| (c.user, c.system)), Some((7, 3)));
        assert_eq!(s.agents[&5], "Claude");
        // The program tells what it is, not the name it gave itself.
        assert!(s.programs[&6].role.tool.is_some());
        assert_eq!((s.programs[&1].moved, s.programs[&7].moved), (None, None));
        assert!(!s.missing.contains_key("an agent's disk bytes"));
        // The agent ends; what it started goes to the first process.
        let given = stat(6, "a) (b", 1);
        source.files.files.remove("5/stat");
        source.files.files.insert("6/stat".into(), given.clone());
        for _ in 0..2 {
            let mut s = Sample::default();
            source.sample(&mut s);
            assert_eq!(s.programs[&6].moved, Some((1, 2)));
            assert_eq!(s.programs[&7].moved, None);
        }
        // The number begins anew: another process.
        let new = given.replace(" 99 ", " 100 ");
        source.files.files.insert("6/stat".into(), new);
        let mut s = Sample::default();
        source.sample(&mut s);
        assert_eq!(s.programs[&6].moved, None);
        source.files.files.insert("5/stat".into(), claude);
        source.files.files.remove("5/io");
        let mut s = Sample::default();
        source.sample(&mut s);
        assert!(s.missing.contains_key("an agent's disk bytes"));
    }
}

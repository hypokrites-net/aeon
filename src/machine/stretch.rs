// SPDX-License-Identifier: BSD-3-Clause
//! The records: one line for ten minutes in which agents worked. A line holds
//! seconds and shares, and no name but those of the disks (`disk 0`, `sda`).
use super::load::{Load, Use};
use super::rules::{self, Key};
use super::{Kind, Resource};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
    time::Duration,
};

pub const FILE: &str = "machine.jsonl";
/// What one figure means; a line of another version is not counted.
pub const VERSION: u32 = 1;

/// Seconds of working time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Tally {
    pub work: f64,
    /// By [`Resource`]: seconds in which it could be read, in which it was
    /// short, and of these with other programs taking more than the agents.
    pub found: [[f64; 3]; 4],
}

impl Tally {
    fn count(&mut self, seconds: f64, found: &[Option<rules::Finding>; 4]) {
        self.work += seconds;
        for (sum, found) in self.found.iter_mut().zip(found) {
            let Some(found) = found else { continue };
            for (sum, is) in sum.iter_mut().zip([true, found.short, found.others]) {
                *sum += if is { seconds } else { 0. };
            }
        }
    }

    pub fn add(&mut self, more: &Self) {
        self.work += more.work;
        for (sum, more) in self.found.iter_mut().zip(&more.found) {
            for (sum, more) in sum.iter_mut().zip(more) {
                *sum += more;
            }
        }
    }

    fn rounded(mut self) -> Self {
        let tenths = |n: &mut f64| *n = (*n * 10.).round() / 10.;
        tenths(&mut self.work);
        self.found.iter_mut().flatten().for_each(tenths);
        self
    }
}

/// What a group of programs took on average over the working time: the parts
/// of all cores and of the memory, and bytes a second read and written.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Share {
    pub processor: f64,
    pub memory: f64,
    pub disk: f64,
}

impl Share {
    fn of(used: &Use, load: &Load) -> Self {
        // As the shortage is judged: promised memory where that is known.
        let promised = used.promised.zip(load.memory.limit);
        let memory = promised.or(used.memory.zip(load.memory.total));
        let part = |(n, all): (u64, u64)| n as f64 / all.max(1) as f64;
        Self {
            processor: used.cores.unwrap_or(0.) / f64::from(load.cores.max(1)),
            memory: memory.map_or(0., part),
            disk: used.disk().unwrap_or(0.),
        }
    }

    pub fn weigh(&mut self, more: &Self, weight: f64) {
        self.processor += more.processor * weight;
        self.memory += more.memory * weight;
        self.disk += more.disk * weight;
    }

    fn rounded(self) -> Self {
        let round = |n: f64| (n * 1000.).round() / 1000.;
        Self {
            processor: round(self.processor),
            memory: round(self.memory),
            disk: self.disk.round(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Stretch {
    pub v: u32,
    /// When its ten minutes begin.
    #[serde(with = "super::when")]
    pub at: DateTime<Utc>,
    /// By the heaviest work that ran.
    pub kinds: BTreeMap<Kind, Tally>,
    /// By how many builds ran at once.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub builds: BTreeMap<u32, Tally>,
    /// Seconds in which a disk held work up, by its name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub disks: BTreeMap<String, f64>,
    pub agents: Share,
    pub others: Share,
}

impl Stretch {
    pub fn all(&self) -> Tally {
        let mut all = Tally::default();
        self.kinds.values().for_each(|t| all.add(t));
        all
    }

    fn count(&mut self, load: &Load) {
        let Some(kind) = load.kind.filter(|_| load.working) else {
            return;
        };
        let found = rules::judge(load);
        let seconds = load.seconds;
        self.kinds.entry(kind).or_default().count(seconds, &found);
        if load.builds > 0 {
            let builds = self.builds.entry(load.builds).or_default();
            builds.count(seconds, &found);
        }
        if found[Resource::Disk as usize].is_some_and(|f| f.short) {
            for disk in rules::slow_disks(load) {
                *self.disks.entry(disk.to_owned()).or_default() += seconds;
            }
        }
        self.agents.weigh(&Share::of(&load.agents, load), seconds);
        self.others.weigh(&Share::of(&load.others, load), seconds);
    }

    /// The averages of the sums, all rounded.
    fn done(mut self) -> Self {
        let work = self.all().work.max(f64::MIN_POSITIVE);
        for share in [&mut self.agents, &mut self.others] {
            let mut average = Share::default();
            average.weigh(share, 1. / work);
            *share = average.rounded();
        }
        let tallies = self.kinds.values_mut().chain(self.builds.values_mut());
        tallies.for_each(|t| *t = t.rounded());
        self.disks.values_mut().for_each(|s| *s = s.round());
        self
    }

    /// Two lines of the same ten minutes are one finding: Aeon was started
    /// anew in between, or the clock was set back.
    fn join(&mut self, more: Self) {
        let (own, new) = (self.all().work, more.all().work);
        let all = (own + new).max(f64::MIN_POSITIVE);
        for (share, more) in [
            (&mut self.agents, &more.agents),
            (&mut self.others, &more.others),
        ] {
            let mut both = Share::default();
            both.weigh(share, own / all);
            both.weigh(more, new / all);
            *share = both;
        }
        for (kind, t) in more.kinds {
            self.kinds.entry(kind).or_default().add(&t);
        }
        for (n, t) in more.builds {
            self.builds.entry(n).or_default().add(&t);
        }
        for (disk, s) in more.disks {
            *self.disks.entry(disk).or_default() += s;
        }
    }
}

/// When the ten minutes around `at` begin.
fn begin(at: DateTime<Utc>) -> DateTime<Utc> {
    let length = rules::limit(Key::Stretch) as i64;
    let past = at.timestamp().rem_euclid(length);
    DateTime::from_timestamp(at.timestamp() - past, 0).unwrap_or(at)
}

/// Gathers loads until their ten minutes are over.
#[derive(Default)]
pub struct Gather {
    open: Option<Stretch>,
}

impl Gather {
    /// Count what went on until `now`. The stretch that this ends comes back,
    /// if anybody worked in it.
    pub fn add(&mut self, load: &Load, now: DateTime<Utc>) -> Option<Stretch> {
        // It began earlier; that part belongs to where it began.
        let began = now - TimeDelta::milliseconds((load.seconds * 1e3) as i64);
        let at = begin(began);
        let ended = match &self.open {
            Some(open) if open.at != at => self.end(),
            _ => None,
        };
        let open = self.open.get_or_insert_with(|| Stretch {
            v: VERSION,
            at,
            ..Default::default()
        });
        open.count(load);
        ended
    }

    /// What there is so far.
    pub fn end(&mut self) -> Option<Stretch> {
        let open = self.open.take()?;
        (open.all().work > 0.).then(|| open.done())
    }
}

/// Add one line. A line that a crash cut off stays a line of its own.
pub fn append(state: &Path, stretch: &Stretch) -> io::Result<()> {
    fs::create_dir_all(state)?;
    let path = state.join(FILE);
    let write = || {
        let mut file = OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .open(&path)?;
        let mut line = String::new();
        if file.seek(SeekFrom::End(0))? > 0 {
            file.seek(SeekFrom::End(-1))?;
            let mut last = [0];
            file.read_exact(&mut last)?;
            if last != *b"\n" {
                line.push('\n');
            }
        }
        line += &crate::canonical::to_string(stretch)?;
        line.push('\n');
        file.write_all(line.as_bytes())
    };
    write().map_err(|e| crate::files::at(&path, e))
}

fn parse(line: &str) -> Option<Stretch> {
    let found: Stretch = serde_json::from_str(line).ok()?;
    (found.v == VERSION).then_some(found)
}

fn text(state: &Path) -> io::Result<String> {
    let path = state.join(FILE);
    match fs::read(&path) {
        Ok(bytes) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(crate::files::at(&path, e)),
    }
}

/// The stretches of the last days, by when they began. A line from a time
/// that has not come yet was written with a wrong clock.
pub fn read(state: &Path, now: DateTime<Utc>) -> io::Result<Vec<Stretch>> {
    let first = now - TimeDelta::days(rules::limit(Key::Days) as i64);
    let mut all: BTreeMap<DateTime<Utc>, Stretch> = BTreeMap::new();
    for found in text(state)?.lines().filter_map(parse) {
        if found.at <= first || found.at > now {
            continue;
        }
        match all.get_mut(&found.at) {
            Some(same) => same.join(found),
            None => {
                all.insert(found.at, found);
            }
        }
    }
    Ok(all.into_values().collect())
}

/// Take out what is older than it is kept, and what is no record.
pub fn prune(state: &Path, now: DateTime<Utc>) -> io::Result<()> {
    #[derive(Deserialize)]
    struct At {
        #[serde(with = "super::when")]
        at: DateTime<Utc>,
    }
    let first = now - TimeDelta::days(rules::limit(Key::Kept) as i64);
    let old = text(state)?;
    let young = |line: &&str| serde_json::from_str::<At>(line).is_ok_and(|l| l.at > first);
    let kept: String = old
        .lines()
        .filter(young)
        .map(|l| format!("{l}\n"))
        .collect();
    if kept == old {
        return Ok(());
    }
    crate::files::replace(&state.join(FILE), kept.as_bytes())
}

/// Whether `now` is where the clock should be after `passed`.
pub fn steady(then: DateTime<Utc>, now: DateTime<Utc>, passed: Duration) -> bool {
    let passed = TimeDelta::from_std(passed).unwrap_or(TimeDelta::MAX);
    (now - then - passed).abs() < TimeDelta::seconds(5)
}

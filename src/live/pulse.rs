// SPDX-License-Identifier: BSD-3-Clause
//! The figures that follow the chosen delay: the whole computer's processor
//! and memory use, and the processor use of the processes on screen. Reading
//! them opens those processes only; the list of all is the look's.
use super::Time;
use crate::{CpuTicks, Frame, HostSample, Lifetime, Pid};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    time::Duration,
};

/// Where they are read from.
pub(crate) trait Machine {
    fn host(&self) -> HostSample;
    /// The part of the physical memory in use, 0 to 1.
    fn memory(&self) -> Option<f64>;
    /// A process's start and its processor time; an error of the kind
    /// `NotFound` when there is none of this number.
    fn times(&self, pid: Pid) -> io::Result<(u64, Option<CpuTicks>)>;
    /// The unit of the processes' times.
    fn hz(&self) -> u64;
}

/// What a beat found.
#[derive(Debug, Default)]
pub(super) struct Beat {
    pub now: Time,
    /// Since the beat before.
    pub cpu: Option<f64>,
    pub memory: Option<f64>,
    cpus: u32,
    /// One processor's time since the beat before.
    span: Option<f64>,
    used: BTreeMap<Lifetime, u128>,
    gone: BTreeSet<Lifetime>,
}

#[derive(Default)]
pub(super) struct Pulse {
    last: Option<(Duration, HostSample)>,
    times: BTreeMap<Lifetime, CpuTicks>,
}

impl Pulse {
    /// `at` is a clock that never goes back.
    pub fn beat(&mut self, os: &impl Machine, shown: &[Lifetime], now: Time, at: Duration) -> Beat {
        let host = os.host();
        let before = self.last.replace((at, host)).filter(|(then, _)| *then < at);
        let mut beat = Beat {
            now,
            cpu: before.and_then(|(_, old)| crate::busy(old, host)),
            memory: os.memory(),
            cpus: host.logical_cpus,
            span: before.map(|(then, _)| (at - then).as_secs_f64() * os.hz() as f64),
            ..Beat::default()
        };
        let mut times = BTreeMap::new();
        for id in shown {
            match os.times(id.pid) {
                Ok((start, cpu)) if start == id.start => {
                    let old = self.times.get(id).copied();
                    if let Some(n) = crate::delta(old, cpu) {
                        beat.used.insert(*id, n);
                    }
                    times.extend(cpu.map(|cpu| (*id, cpu)));
                }
                // Its number is another's now.
                Ok(_) => drop(beat.gone.insert(*id)),
                Err(e) if e.kind() == io::ErrorKind::NotFound => drop(beat.gone.insert(*id)),
                Err(_) => {}
            }
        }
        self.times = times;
        beat
    }
}

impl Beat {
    /// The processor use of the trees it read; the others keep the look's.
    pub fn apply(&self, frame: &mut Frame) {
        let Some(span) = self.span.filter(|s| *s > 0.) else {
            return;
        };
        for (_, tree) in frame.trees.values_mut() {
            let used = |id: &Lifetime| self.used.get(id).copied();
            if !tree.members.iter().any(|m| used(m).is_some()) {
                continue;
            }
            let known = |id: &&Lifetime| used(id).is_some() || self.gone.contains(id);
            tree.cpu_ticks.known = tree.members.iter().filter(known).count();
            let ticks = tree.members.iter().filter_map(used).sum::<u128>();
            tree.cpu_ticks.value = Some(ticks);
            let cores = ticks as f64 / span;
            let share = |n: f64| (self.cpus > 0).then(|| n / f64::from(self.cpus));
            tree.cores = Some(cores);
            tree.host_share = share(cores);
            for m in &mut tree.processes {
                m.cpu_ticks = used(&m.id);
                m.host_share = m.cpu_ticks.and_then(|n| share(n as f64 / span));
            }
        }
    }
}

/// Every process on screen.
pub(super) fn shown(frame: Option<&Frame>) -> Vec<Lifetime> {
    let trees = frame.iter().flat_map(|f| f.trees.values());
    trees.flat_map(|(_, t)| &t.members).copied().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        host: HostSample,
        times: BTreeMap<Pid, (u64, Option<CpuTicks>)>,
        denied: BTreeSet<Pid>,
    }

    impl Machine for Fake {
        fn host(&self) -> HostSample {
            self.host
        }
        fn memory(&self) -> Option<f64> {
            Some(0.57)
        }
        fn times(&self, pid: Pid) -> io::Result<(u64, Option<CpuTicks>)> {
            if self.denied.contains(&pid) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            self.times
                .get(&pid)
                .copied()
                .ok_or_else(|| io::ErrorKind::NotFound.into())
        }
        fn hz(&self) -> u64 {
            100
        }
    }

    fn life(pid: Pid) -> Lifetime {
        let boot = 0;
        Lifetime {
            boot,
            pid,
            start: 1,
        }
    }

    fn cpu(user: u64) -> Option<CpuTicks> {
        Some(CpuTicks { user, system: 0 })
    }

    fn host(non_idle: u64, total: u64) -> HostSample {
        HostSample {
            non_idle: Some(non_idle),
            total: Some(total),
            logical_cpus: 4,
        }
    }

    #[test]
    fn a_beat_measures_from_the_one_before() {
        let mut os = Fake {
            host: host(1000, 5000),
            times: BTreeMap::from([(7, (1, cpu(10))), (8, (1, cpu(20)))]),
            ..Fake::default()
        };
        let mut frame = Frame::default();
        let mut tree = crate::Tree {
            members: vec![life(7), life(8)],
            ..Default::default()
        };
        let member = |pid| crate::Member {
            id: life(pid),
            ..Default::default()
        };
        tree.processes = vec![member(7), member(8)];
        frame.trees.insert(life(7), (crate::Agent::Codex, tree));
        // One that the beat was never asked about keeps what it had.
        let other = crate::Tree {
            members: vec![life(9)],
            host_share: Some(0.5),
            ..Default::default()
        };
        frame.trees.insert(life(9), (crate::Agent::Codex, other));

        let mut pulse = Pulse::default();
        let ids = [life(7), life(8)];
        let now = Time::default();
        let at = Duration::from_millis;
        let first = pulse.beat(&os, &ids, now, at(1000));
        assert_eq!((first.cpu, first.memory), (None, Some(0.57)));
        first.apply(&mut frame);
        assert_eq!(frame.trees[&life(7)].1.host_share, None);
        // Half a second: of 50 ticks of each processor 7 used 30, 8 used 10.
        os.host = host(1164, 5200);
        os.times = BTreeMap::from([(7, (1, cpu(40))), (8, (1, cpu(30)))]);
        let second = pulse.beat(&os, &ids, now, at(1500));
        assert_eq!(second.cpu, Some(0.82));
        second.apply(&mut frame);
        let tree = &frame.trees[&life(7)].1;
        assert_eq!((tree.cores, tree.host_share), (Some(0.8), Some(0.2)));
        assert_eq!(tree.cpu_ticks.known, 2);
        assert_eq!(tree.processes[0].host_share, Some(0.15));
        assert_eq!(frame.trees[&life(9)].1.host_share, Some(0.5));
        // 8 ended and its number is another's: the figure is whole all the
        // same. One that may not be read makes it a lower bound.
        os.times = BTreeMap::from([(7, (1, cpu(90))), (8, (2, cpu(999)))]);
        pulse.beat(&os, &ids, now, at(2000)).apply(&mut frame);
        let tree = &frame.trees[&life(7)].1;
        assert_eq!((tree.host_share, tree.cpu_ticks.known), (Some(0.25), 2));
        assert_eq!(tree.processes[1].host_share, None);
        os.denied.insert(8);
        pulse.beat(&os, &ids, now, at(2500)).apply(&mut frame);
        assert_eq!(frame.trees[&life(7)].1.cpu_ticks.known, 1);
        // The same moment again is no interval.
        let same = pulse.beat(&os, &ids, now, at(2500));
        assert_eq!(same.cpu, None);
        same.apply(&mut frame);
        assert_eq!(frame.trees[&life(7)].1.host_share, Some(0.0));
    }

    #[test]
    fn this_machine_answers() {
        let os = super::super::Os;
        let host = os.host();
        assert!(host.logical_cpus > 0 && host.non_idle <= host.total);
        let memory = os.memory().unwrap();
        assert!(memory > 0. && memory < 1., "{memory}");
        let (start, cpu) = os.times(std::process::id()).unwrap();
        assert!(start > 0 && cpu.is_some());
        let none = os.times(u32::MAX - 3).unwrap_err();
        assert_eq!(none.kind(), io::ErrorKind::NotFound);
    }
}

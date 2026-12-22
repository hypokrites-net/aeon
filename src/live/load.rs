// SPDX-License-Identifier: BSD-3-Clause
//! Load index per process tree (T1479): every 5 s a sample of the tree's
//! running or runnable members plus its CPU-seconds per second, smoothed
//! with Linux's 1, 5 and 15 minute decay.
use super::Time;
use crate::{Frame, Lifetime, Tree};
use std::collections::BTreeMap;

/// Seconds between samples.
pub(super) const PERIOD_S: i64 = 5;
const WINDOWS_S: [f64; 3] = [60., 300., 900.];

/// One sample of a tree: runnable members plus CPU-seconds per second.
/// None when neither was read.
pub(super) fn sample(tree: &Tree) -> Option<f64> {
    let run = tree.runnable.value.map(|n| n as f64);
    match (run, tree.cores) {
        (None, None) => None,
        (r, c) => Some(r.unwrap_or(0.) + c.unwrap_or(0.)),
    }
}

/// Fold one sample into the 1, 5 and 15 minute averages.
pub(super) fn decay(avg: [f64; 3], n: f64) -> [f64; 3] {
    let mut out = avg;
    for (a, w) in out.iter_mut().zip(WINDOWS_S) {
        let e = (-(PERIOD_S as f64) / w).exp();
        *a = *a * e + n * (1. - e);
    }
    out
}

/// The averages per live tree and the time of the last sample.
#[derive(Debug, Default)]
pub(super) struct Load {
    last: Option<Time>,
    trees: BTreeMap<Lifetime, [f64; 3]>,
}

impl Load {
    /// Sample the frame when a period has passed since the last sample.
    pub fn observe(&mut self, frame: &Frame, now: Time) {
        if self
            .last
            .is_some_and(|t| (now - t).num_seconds() < PERIOD_S)
        {
            return;
        }
        self.last = Some(now);
        self.trees.retain(|id, _| frame.trees.contains_key(id));
        for (id, (_, tree)) in &frame.trees {
            if let Some(n) = sample(tree) {
                let avg = self.trees.entry(*id).or_default();
                *avg = decay(*avg, n);
            }
        }
    }

    /// The averages per root pid.
    pub fn by_pid(&self) -> BTreeMap<u32, [f64; 3]> {
        self.trees.iter().map(|(id, a)| (id.pid, *a)).collect()
    }
}

/// `load 0.42 0.31 0.18`, or `load -` when unknown.
pub(super) fn show(load: Option<[f64; 3]>) -> String {
    match load {
        Some([a, b, c]) => format!("load {a:.2} {b:.2} {c:.2}"),
        None => "load -".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decay_follows_linux_constants() {
        let one = decay([0.; 3], 1.);
        for (got, w) in one.iter().zip([60., 300., 900.]) {
            assert!((got - (1. - f64::exp(-5. / w))).abs() < 1e-12, "{got}");
        }
        // A steady load converges on itself; the 1 minute average fastest.
        let mut avg = [0.; 3];
        for _ in 0..12 {
            avg = decay(avg, 2.);
        }
        assert!((avg[0] - 2. * (1. - f64::exp(-1.))).abs() < 1e-9, "{avg:?}");
        assert!(avg[0] > avg[1] && avg[1] > avg[2]);
        // Then it falls away when the tree goes quiet.
        let quiet = decay(avg, 0.);
        assert!((quiet[2] - avg[2] * f64::exp(-5. / 900.)).abs() < 1e-12);
        assert_eq!(show(Some([0.42, 0.31, 0.18])), "load 0.42 0.31 0.18");
        assert_eq!(show(None), "load -");
    }

    #[test]
    fn counts_runnable_members_and_cpu_every_period() {
        let id = Lifetime {
            boot: 0,
            pid: 7,
            start: 1,
        };
        let mut tree = Tree::default();
        tree.runnable.value = Some(2);
        tree.cores = Some(0.5);
        assert_eq!(sample(&tree), Some(2.5));
        assert_eq!(sample(&Tree::default()), None);
        let mut frame = Frame::default();
        frame.trees.insert(id, (crate::Agent::Codex, tree));
        let mut load = Load::default();
        let t0: Time = "2026-12-17T11:00:00Z".parse().unwrap();
        load.observe(&frame, t0);
        assert_eq!(load.by_pid()[&7], decay([0.; 3], 2.5));
        // Within the period nothing is sampled again.
        load.observe(&frame, t0 + chrono::Duration::seconds(2));
        assert_eq!(load.by_pid()[&7], decay([0.; 3], 2.5));
        load.observe(&frame, t0 + chrono::Duration::seconds(5));
        assert_eq!(load.by_pid()[&7], decay(decay([0.; 3], 2.5), 2.5));
        frame.trees.clear();
        load.observe(&frame, t0 + chrono::Duration::seconds(10));
        assert!(load.by_pid().is_empty());
    }
}

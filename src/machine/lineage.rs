// SPDX-License-Identifier: BSD-3-Clause
//! Whose a process is, also after the process that started it has ended. A
//! process once seen below an agent stays that agent's, by its number and
//! start, and so does what it starts.
use super::load::Program;
use crate::{Lifetime, Pid};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

/// One process in a list that somebody made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seen {
    pub pid: Pid,
    pub start: u64,
    pub parent: Option<Pid>,
}

/// A number alone may be given to another process.
type Id = (Pid, u64);

pub type Trees = BTreeMap<Lifetime, Vec<Pid>>;

#[derive(Default)]
pub struct Lineage {
    /// The processes of the last list, and when that was.
    last: Vec<Seen>,
    at: Duration,
    /// The tree of each living process that is in one.
    owners: BTreeMap<Id, Lifetime>,
}

impl Lineage {
    /// Add to `trees` what this list alone does not show to be in one.
    /// `between` are the lists made since the last call. A process that was
    /// in none of the lists of the last `most` is forgotten: its number may
    /// have been used again since.
    pub fn complete(
        &mut self,
        trees: &mut Trees,
        programs: &BTreeMap<Pid, Program>,
        between: &[Seen],
        at: Duration,
        most: Duration,
    ) {
        for (root, members) in trees.iter() {
            for pid in members {
                if let Some(p) = programs.get(pid) {
                    self.owners.insert((*pid, p.start), *root);
                }
            }
        }
        let now = programs.iter().map(|(&pid, p)| Seen {
            pid,
            start: p.start,
            parent: p.parent,
        });
        let now: Vec<_> = now.collect();
        if at.saturating_sub(self.at) > most {
            self.last.clear();
        }
        let mut all: BTreeMap<Pid, Vec<Seen>> = BTreeMap::new();
        for seen in self.last.iter().chain(between).chain(&now) {
            all.entry(seen.pid).or_default().push(*seen);
        }
        let mut owners = BTreeMap::new();
        for p in &now {
            let id = (p.pid, p.start);
            let Some(root) = self.owner(&all, id, &mut BTreeSet::new()) else {
                continue;
            };
            owners.insert(id, root);
            let members = trees.entry(root).or_default();
            if !members.contains(&p.pid) {
                members.push(p.pid);
            }
        }
        self.owners = owners;
        self.last = now;
        self.at = at;
    }

    #[cfg(test)]
    pub fn owns(&self, pid: Pid) -> bool {
        self.owners.keys().any(|(owned, _)| *owned == pid)
    }

    fn owner(
        &self,
        all: &BTreeMap<Pid, Vec<Seen>>,
        id: Id,
        passed: &mut BTreeSet<Id>,
    ) -> Option<Lifetime> {
        if let Some(root) = self.owners.get(&id) {
            return Some(*root);
        }
        if !passed.insert(id) || passed.len() > 256 {
            return None;
        }
        // Every parent it was seen with: Linux gives it another one when the
        // first one ends.
        let same = all.get(&id.0)?.iter().filter(|s| s.start == id.1);
        same.filter_map(|s| s.parent).find_map(|parent| {
            let older = all.get(&parent)?.iter().map(|s| s.start);
            let start = older.filter(|start| *start <= id.1).max()?;
            self.owner(all, (parent, start), passed)
        })
    }
}

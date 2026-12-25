// SPDX-License-Identifier: BSD-3-Clause
//! Who writes to the ledger, as the panels and the page tell it.
use super::{
    super::{
        Snapshot, Time,
        jobs::Pick,
        panels::{Inspected, Mood, Panel, State, Step, Writer},
        writers::{self, Host, Use},
    },
    Board, since,
};
use crate::{identity::Signed, words};
use std::cmp::Reverse;

impl Snapshot {
    /// The hosts of the ledger with the agents that write from each.
    pub(super) fn writers(&self, board: &Board) -> Vec<(Pick, Writer)> {
        let at = Panel::Ledger as usize;
        // Descending, but for the names.
        let sort = |list: &mut Vec<(&str, &Use)>| {
            list.sort_by(|(a, x), (b, y)| match board.sorts[at] {
                1 => y.records.cmp(&x.records),
                2 => y.rate(self.now).total_cmp(&x.rate(self.now)),
                3 => y.bytes.cmp(&x.bytes),
                4 => a.cmp(b),
                _ => y.last.cmp(&x.last),
            });
            if board.reverse[at] {
                list.reverse();
            }
        };
        let row = |name: String, u: &Use| {
            let active = u.active(self.now);
            let most = u.each_minute(self.now).max().unwrap_or(0).max(1);
            let samples = u.each_minute(self.now);
            Writer {
                name,
                state: State {
                    word: if active { "writing" } else { "idle" }.into(),
                    mood: if active { Mood::Works } else { Mood::Rests },
                },
                rate: u.rate(self.now),
                records: u.records,
                bytes: u.bytes as f64,
                ago: u.last.map(|t| since(self.now, t)),
                history: samples.map(|n| f64::from(n) / f64::from(most)).collect(),
                ..Writer::default()
            }
        };
        let mut hosts: Vec<_> = self
            .ledger
            .hosts
            .iter()
            .map(|(id, h)| (id.as_str(), &h.usage))
            .collect();
        sort(&mut hosts);
        let mut all = Vec::new();
        for (id, usage) in hosts {
            let writers = &self.ledger.hosts[id].writers;
            let now = writers
                .values()
                .filter(|w| w.usage.active(self.now))
                .count();
            let folded = board.folded.contains(id);
            let new = Writer {
                host: true,
                folded,
                title: format!("{now}/{} writing", writers.len()),
                key: self.host_key(usage),
                ..row(host_name(id), usage)
            };
            all.push((Pick::Host(id.to_owned()), new));
            if folded {
                continue;
            }
            let mut list: Vec<_> = writers
                .iter()
                .map(|(a, w)| (a.as_str(), &w.usage))
                .collect();
            sort(&mut list);
            let count = list.len();
            for (i, (agent, usage)) in list.into_iter().enumerate() {
                let new = Writer {
                    last: i + 1 == count,
                    title: writers[agent].tasks(self.now).join(" "),
                    ..row(writer_name(agent), usage)
                };
                all.push((Pick::Writer(id.to_owned(), agent.to_owned()), new));
            }
        }
        all
    }

    /// The machine's key that signed last on a host, in ever fewer words. The
    /// row names the host already.
    pub(super) fn host_key(&self, usage: &Use) -> Vec<String> {
        let signers = usage.signers();
        let mut signers = signers.iter().map(|(key, _)| self.ledger.signer(key));
        let machine = signers.find_map(|s| Some((s.machine()?, s.short())));
        machine.map_or(Vec::new(), |(name, print)| {
            vec![format!("key {name} · {print}"), format!("key {name}")]
        })
    }

    /// Each key that signed: whose it is, how many records, and the whole
    /// fingerprint, to look it up or compare it.
    pub(super) fn key_facts(&self, usage: &Use) -> Vec<(&'static str, String)> {
        let mut facts = Vec::new();
        for (print, key) in usage.signers() {
            facts.push(("Key", self.ledger.signer(print).line(false)));
            let last = key.last.map(|t| words::ago(since(self.now, t)));
            let last = last.map(|ago| format!(", the last {ago}"));
            let s = if key.records == 1 { "" } else { "s" };
            let last = last.unwrap_or_default();
            facts.push(("", format!("{} record{s}{last}", key.records)));
            facts.push(("", print.to_owned()));
        }
        facts
    }

    /// The ledger as a whole, in ever fewer words.
    pub(in crate::live) fn ledger_words(&self) -> Vec<String> {
        let ledger = &self.ledger;
        if ledger.files == 0 {
            return Vec::new();
        }
        let hosts = match ledger.named() {
            0 => "no host named".into(),
            1 => "1 host".into(),
            n => format!("{n} hosts"),
        };
        let size = words::gigabytes(ledger.bytes as f64);
        let rate: f64 = ledger.hosts.values().map(|h| h.usage.rate(self.now)).sum();
        let chain = &self.chained;
        vec![
            format!("{hosts} · {rate:.1}/min · {size} · {chain}"),
            format!("{hosts} · {rate:.1}/min · {size}"),
            format!("{hosts} · {size}"),
        ]
    }

    pub(super) fn inspected_writer(&self, id: &str, agent: Option<&str>) -> Inspected {
        let none = Host::default();
        let host = self.ledger.hosts.get(id).unwrap_or(&none);
        let writer = agent.and_then(|a| host.writers.get(a));
        let usage = writer.map_or(&host.usage, |w| &w.usage);
        let mut facts = vec![("Records", usage.records.to_string())];
        let rate = usage.rate(self.now);
        facts.push((
            "A minute",
            format!("{rate:.1} over the last {} minutes", writers::NOW),
        ));
        facts.push(("Size", words::gigabytes(usage.bytes as f64)));
        let when = |t: Time| {
            let ago = words::ago(since(self.now, t));
            format!("{}, {ago}", t.format("%a %d %b %H:%M UTC"))
        };
        facts.extend(usage.first.map(|t| ("First", when(t))));
        facts.extend(usage.last.map(|t| ("Last", when(t))));
        let signed = match usage.chained {
            0 => "none: from before the chain".into(),
            all => format!("{} of the chain's {all} records", usage.signed),
        };
        facts.push(("Signed", signed));
        if usage.refused > 0 {
            let s = if usage.refused == 1 { "" } else { "s" };
            facts.push(("Refused", format!("{} signature{s}", usage.refused)));
        }
        facts.extend(self.key_facts(usage));
        match writer {
            Some(writer) => {
                let tasks = writer.tasks(self.now);
                if !tasks.is_empty() {
                    facts.push(("Tasks now", tasks.join(" ")));
                }
                facts.push(("Host", host_name(id)));
            }
            None => {
                let now = host
                    .writers
                    .iter()
                    .filter(|(_, w)| w.usage.active(self.now));
                let names: Vec<_> = now.map(|(a, _)| writer_name(a)).collect();
                let names = if names.is_empty() {
                    "nobody".into()
                } else {
                    names.join(", ")
                };
                facts.push(("Writing", names));
                if host.unnamed > 0 {
                    let n = host.unnamed;
                    facts.push((
                        "Older",
                        format!("{n} of them, from before records named a host"),
                    ));
                }
                let (n, size) = (
                    self.ledger.files,
                    words::gigabytes(self.ledger.bytes as f64),
                );
                facts.push(("Ledger", format!("{size} in {n} files, {}", self.chained)));
                facts.extend(self.sealed.clone().map(|line| ("Sealed", line)));
            }
        }
        let mut newest: Vec<_> = match writer {
            Some(writer) => writer.newest.iter().map(|e| (None, e)).collect(),
            None => {
                let each = host.writers.iter();
                each.flat_map(|(a, w)| w.newest.iter().map(move |e| (Some(a), e)))
                    .collect()
            }
        };
        newest.sort_by_key(|(_, e)| Reverse((e.at, e.number)));
        newest.truncate(100);
        let line = |(agent, e): (Option<&String>, &writers::Entry)| {
            let ago = e.at.map(|t| words::largest(since(self.now, t)));
            let signed = e.signed.as_ref();
            Step {
                ago: ago.unwrap_or_default(),
                text: e.line(agent.map(|a| writer_name(a)).as_deref()),
                signed: signed.map_or(String::new(), |s| self.ledger.says(s)),
                refused: matches!(signed, Some(Signed::Refused(_))),
            }
        };
        let active = usage.active(self.now);
        let state = State {
            word: if active { "writing" } else { "idle" }.into(),
            mood: if active { Mood::Works } else { Mood::Rests },
        };
        let (word, ink) = state.shown();
        let ago = usage.last.map(|t| words::ago(since(self.now, t)));
        let why = match id.is_empty() && agent.is_none() {
            true => "Records from before hosts were named, or by an older Aeon.",
            false => "",
        };
        Inspected {
            what: if agent.is_some() { "writer" } else { "host" }.into(),
            name: agent.map_or_else(|| host_name(id), writer_name),
            state: Some((
                word,
                ink,
                ago.map(|a| format!("last {a}")).unwrap_or_default(),
            )),
            why: why.into(),
            facts,
            steps: newest.into_iter().map(line).collect(),
            steps_are: Some("Records, the newest first"),
            ..Inspected::default()
        }
    }
}

pub(in crate::live) fn host_name(id: &str) -> String {
    if id.is_empty() { "unknown host" } else { id }.to_owned()
}

pub(in crate::live) fn writer_name(agent: &str) -> String {
    if agent.is_empty() { "no agent" } else { agent }.to_owned()
}

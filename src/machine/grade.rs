// SPDX-License-Identifier: BSD-3-Clause
//! From stretches of working time to letters, with the interval that so many
//! stretches allow, and to what would help.
use super::rules::{self, Key};
use super::stretch::{Share, Stretch, Tally};
use super::{Kind, Resource};
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum Letter {
    F,
    D,
    C,
    B,
    A,
    #[serde(rename = "AA")]
    Aa,
    #[serde(rename = "AAA")]
    Aaa,
}

impl Letter {
    /// By the percent of the working time that nothing was held up.
    pub fn of(percent: f64) -> Self {
        // 95 is AA also when it was reckoned as 94.99999999999999.
        let percent = (percent * 1e6).round() / 1e6;
        match percent {
            p if p > 98. => Self::Aaa,
            p if p >= 95. => Self::Aa,
            p if p >= 90. => Self::A,
            p if p >= 80. => Self::B,
            p if p >= 70. => Self::C,
            p if p >= 60. => Self::D,
            _ => Self::F,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::F => "F",
            Self::D => "D",
            Self::C => "C",
            Self::B => "B",
            Self::A => "A",
            Self::Aa => "AA",
            Self::Aaa => "AAA",
        }
    }
}

/// Where the true share lies, 95 times in 100 (Wilson). Every stretch is one
/// finding, however many readings it holds: those within it are alike. A
/// share within a stretch varies less than a yes or no would, so this is
/// rather too wide than too narrow, also when neighbours are alike.
pub fn interval(share: f64, stretches: usize) -> (f64, f64) {
    const Z: f64 = 1.96;
    let n = stretches as f64;
    let zz = Z * Z / n;
    let middle = share + zz / 2.;
    let half = Z * (share * (1. - share) / n + zz / (4. * n)).sqrt();
    let low = (middle - half) / (1. + zz);
    let high = (middle + half) / (1. + zz);
    // At the ends the sum leaves a trace that is no share.
    let low = if share <= 0. { 0. } else { low };
    let high = if share >= 1. { 1. } else { high };
    (low.clamp(0., 1.), high.clamp(0., 1.))
}

/// How much of the working time one resource was short.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Shortage {
    /// The stretches in which it could be read for long enough.
    pub stretches: usize,
    pub short: f64,
    /// The part of the working time in which it was short and other programs
    /// took more of it than the agents.
    pub others: f64,
}

fn shortage<'a>(tallies: impl Iterator<Item = &'a Tally>, of: Resource) -> Shortage {
    let mut sum = [0.; 3];
    let mut stretches = 0;
    for t in tallies {
        let found = t.found[of as usize];
        if found[0] < rules::limit(Key::StretchLeast) {
            continue;
        }
        stretches += 1;
        for (sum, s) in sum.iter_mut().zip(found) {
            *sum += s;
        }
    }
    let known = sum[0].max(f64::MIN_POSITIVE);
    Shortage {
        stretches,
        short: (sum[1] / known).min(1.),
        others: (sum[2] / known).min(1.),
    }
}

/// A grade, or how far the measuring has come.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Verdict {
    /// Stretches of working time measured, and how many a grade needs.
    pub stretches: usize,
    pub needed: usize,
    pub grade: Option<Grade>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Grade {
    /// `B`, or `B to A` when the interval spans more than one letter.
    pub letter: String,
    /// The one of the share itself.
    pub middle: Letter,
    /// The weakest resource; None: nothing was short.
    pub weakest: Option<Resource>,
    /// `memory is short 14% of working time`.
    pub reason: String,
    /// The share of working time in which it was short, and its interval.
    pub short: f64,
    pub from: f64,
    pub to: f64,
    /// The part of `short` in which other programs took more than the agents.
    pub others: f64,
}

/// A share as it is read out.
pub fn percent(share: f64) -> String {
    match share * 100. {
        p if p > 0. && p < 1. => "under 1%".into(),
        p => format!("{p:.0}%"),
    }
}

impl Grade {
    fn of(weakest: Option<Resource>, s: Shortage) -> Self {
        let (from, to) = interval(s.short, s.stretches);
        let of = |short: f64| Letter::of(100. * (1. - short));
        let (low, high) = (of(to), of(from));
        let letter = match low == high {
            true => low.name().to_owned(),
            false => format!("{} to {}", low.name(), high.name()),
        };
        let weakest = weakest.filter(|_| s.short > 0.);
        let reason = match weakest {
            Some(r) => format!("{} is short {} of working time", r.name(), percent(s.short)),
            None => "nothing was short".into(),
        };
        Self {
            letter,
            middle: of(s.short),
            weakest,
            reason,
            short: s.short,
            from,
            to,
            others: if s.short > 0. { s.others / s.short } else { 0. },
        }
    }

    /// Which of the two held the work up.
    pub fn cause(&self) -> Option<&'static str> {
        match self.weakest? {
            Resource::Network => None,
            _ if self.others > 0.5 => Some("mostly while other programs took more than the agents"),
            _ => Some("mostly by the agents' own need"),
        }
    }
}

impl Verdict {
    fn new(stretches: usize, grade: impl FnOnce() -> Option<Grade>) -> Self {
        let needed = rules::limit(Key::Stretches) as usize;
        let grade = (stretches >= needed).then(grade).flatten();
        Self {
            stretches,
            needed,
            grade,
        }
    }

    /// `B: memory is short 14% of working time`, or `measuring, 12 of 30`.
    pub fn line(&self) -> String {
        match &self.grade {
            Some(g) => format!("{}: {}", g.letter, g.reason),
            None => format!("measuring, {} of {}", self.stretches, self.needed),
        }
    }
}

/// All that the records say.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Report {
    /// The grade of the weakest resource.
    pub computer: Verdict,
    /// Every resource by itself.
    pub resources: BTreeMap<Resource, Verdict>,
    /// The same for each kind of work.
    pub work: BTreeMap<Kind, Verdict>,
    /// How much of the working time each resource was short with so many
    /// builds at once.
    pub builds: BTreeMap<u32, Builds>,
    /// What programs took on average while agents worked.
    pub agents: Share,
    pub others: Share,
    /// What would help, by these measurements.
    pub helps: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Builds {
    pub seconds: f64,
    pub short: BTreeMap<Resource, f64>,
}

/// The weakest resource of a group of tallies, one for each stretch.
fn verdict(tallies: &[Tally]) -> (Verdict, BTreeMap<Resource, Shortage>) {
    let least = rules::limit(Key::StretchLeast);
    let stretches = tallies.iter().filter(|t| t.work >= least).count();
    let found: BTreeMap<_, _> = Resource::ALL
        .map(|r| (r, shortage(tallies.iter(), r)))
        .into();
    let enough = |s: &Shortage| s.stretches as f64 >= rules::limit(Key::Stretches);
    let known = found.iter().filter(|(_, s)| enough(s));
    let weakest = known.max_by(|a, b| a.1.short.total_cmp(&b.1.short));
    let grade = || weakest.map(|(r, s)| Grade::of(Some(*r), *s));
    (Verdict::new(stretches, grade), found)
}

pub fn report(stretches: &[Stretch]) -> Report {
    let all: Vec<_> = stretches.iter().map(Stretch::all).collect();
    let (computer, found) = verdict(&all);
    let resources = found.iter().map(|(r, s)| {
        let grade = || Some(Grade::of(Some(*r), *s));
        (*r, Verdict::new(s.stretches, grade))
    });
    let mut report = Report {
        resources: resources.collect(),
        computer,
        ..Default::default()
    };
    for kind in Kind::ALL {
        let of = stretches.iter().filter_map(|s| s.kinds.get(&kind));
        let of: Vec<_> = of.copied().collect();
        if !of.is_empty() {
            report.work.insert(kind, verdict(&of).0);
        }
    }
    let work: f64 = all.iter().map(|t| t.work).sum();
    for (s, t) in stretches.iter().zip(&all) {
        let weight = t.work / work.max(f64::MIN_POSITIVE);
        report.agents.weigh(&s.agents, weight);
        report.others.weigh(&s.others, weight);
    }
    let mut builds: BTreeMap<u32, Tally> = BTreeMap::new();
    for (n, t) in stretches.iter().flat_map(|s| &s.builds) {
        builds.entry(*n).or_default().add(t);
    }
    let of = |t: &Tally| Builds {
        seconds: t.work,
        short: Resource::ALL
            .into_iter()
            .filter(|r| t.found[*r as usize][0] >= rules::limit(Key::BuildsLeast))
            .map(|r| (r, t.found[r as usize][1] / t.found[r as usize][0]))
            .collect(),
    };
    report.builds = builds.iter().map(|(n, t)| (*n, of(t))).collect();
    report.helps = helps(&report, stretches);
    report
}

fn ordinal(n: u32) -> String {
    let end = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{end}")
}

/// How many builds at once a resource bears, where the measurements say so.
fn at_once(builds: &BTreeMap<u32, Builds>, of: Resource) -> Option<String> {
    let share = |b: &Builds| b.short.get(&of).copied();
    let known: Vec<_> = builds
        .iter()
        .filter_map(|(n, b)| Some((*n, share(b)?)))
        .collect();
    let fits = known
        .iter()
        .take_while(|(_, s)| *s <= rules::limit(Key::Fits))
        .last();
    let many = known
        .iter()
        .find(|(_, s)| *s >= rules::limit(Key::Crowded))?;
    let (n, short) = (many.0, percent(many.1));
    let name = of.name();
    Some(match fits {
        Some((fit, _)) if *fit < n => {
            let fit = match fit {
                1 => format!("1 build at a time fits in {name}"),
                fit => format!("{fit} builds at once fit in {name}"),
            };
            match n - fits?.0 {
                1 => format!("{fit}; the {} was short {short} of the time", ordinal(n)),
                _ => format!("{fit}; with {n} it was short {short} of the time"),
            }
        }
        _ if n == 1 => format!("even with 1 build at a time {name} was short {short} of the time"),
        _ => format!("with {n} builds at once {name} was short {short} of the time"),
    })
}

fn helps(report: &Report, stretches: &[Stretch]) -> Vec<String> {
    let mut helps = Vec::new();
    // Without a grade there is no advice: a few minutes show too little.
    for (r, verdict) in &report.resources {
        let Some(grade) = &verdict.grade else {
            continue;
        };
        if grade.short <= rules::limit(Key::Fits) {
            continue;
        }
        let short = percent(grade.short);
        if grade.others > 0.5 {
            helps.push(format!(
                "of the {short} that {} was short, other programs took more than the agents in {}: running them at another time would help",
                r.name(),
                percent(grade.others),
            ));
        }
        helps.extend(at_once(&report.builds, *r));
        let more = match r {
            Resource::Processor => "more cores, or fewer builds at once, would help".into(),
            Resource::Memory => "more memory, or fewer builds at once, would help".into(),
            Resource::Disk => {
                let mut disks: BTreeMap<&str, f64> = BTreeMap::new();
                for (name, s) in stretches.iter().flat_map(|s| &s.disks) {
                    *disks.entry(name).or_default() += s;
                }
                let worst = disks.into_iter().max_by(|a, b| a.1.total_cmp(&b.1));
                let name = worst.map_or("the disk", |(name, _)| name);
                format!(
                    "a faster disk in place of {name}, or work moved to another one, would help"
                )
            }
            Resource::Network => "a faster or steadier connection would help".into(),
        };
        helps.push(format!(
            "{} is short {short} of working time: {more}",
            r.name()
        ));
    }
    helps
}

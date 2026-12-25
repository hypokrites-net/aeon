// SPDX-License-Identifier: BSD-3-Clause
//! How loaded this computer is, and how well it suits the work that agents do
//! on it. Without administrator rights, without starting a program and
//! without opening a connection.
//!
//! [`start`] begins to read in the background, [`reading`] gives the newest
//! figures as plain data and never waits.
mod collect;
mod grade;
mod lineage;
#[cfg(any(target_os = "linux", test))]
mod linux;
mod load;
pub(crate) mod parts;
mod rules;
mod stretch;
#[cfg(test)]
mod tests;
mod text;
#[cfg(windows)]
mod windows;
mod work;

pub(crate) use collect::listed;
pub use collect::{Reading, Recording, leave, reading, record, start};
pub use grade::{Builds, Grade, Letter, Report, Shortage, Verdict, percent};
pub use load::{Adapter, Disk, Load, Mark, Memory, Missing, Pressure, Tree, Use};
pub use rules::{RULES, Rule, table};
pub use stretch::Share;
pub use text::{show, turn};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Resource {
    Processor,
    Memory,
    Disk,
    Network,
}

impl Resource {
    pub const ALL: [Self; 4] = [Self::Processor, Self::Memory, Self::Disk, Self::Network];

    pub fn name(self) -> &'static str {
        match self {
            Self::Processor => "processor",
            Self::Memory => "memory",
            Self::Disk => "disk",
            Self::Network => "network",
        }
    }
}

/// What agents do, the heaviest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Build,
    Benchmark,
    Test,
    Chat,
}

impl Kind {
    pub const ALL: [Self; 4] = [Self::Build, Self::Benchmark, Self::Test, Self::Chat];

    pub fn name(self) -> &'static str {
        match self {
            Self::Build => "builds",
            Self::Benchmark => "benchmarks",
            Self::Test => "tests",
            Self::Chat => "chat",
        }
    }
}

/// Times as the records write them.
mod when {
    use chrono::{DateTime, Utc};
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(at: &DateTime<Utc>, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(&crate::clock::seconds(*at))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<DateTime<Utc>, D::Error> {
        let text = String::deserialize(from)?;
        text.parse().map_err(D::Error::custom)
    }
}

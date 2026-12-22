// SPDX-License-Identifier: BSD-3-Clause
//! Aeon's own data layout. Every path here is under Aeon's state dir
//! (`history::storage::state_dir`, or a `--root` naming another state dir);
//! nothing is read from a planning tree. Data arrives through the CLI/MCP
//! (`aeon record ...`, `aeon event ...`) and the protocol events.jsonl.
use std::io;
use std::path::{Path, PathBuf};

/// The state dir: the default root of every command that reads recorded data.
pub fn root() -> io::Result<PathBuf> {
    crate::history::storage::state_dir()
}

/// Recorded ledger events (`record probe|balance|event`), one JSON line each.
pub fn ledger_dir(root: impl AsRef<Path>) -> PathBuf {
    root.as_ref().join("records")
}

/// The file `aeon record` appends to.
pub fn records_file(root: impl AsRef<Path>) -> PathBuf {
    ledger_dir(root).join("records.jsonl")
}

/// The SQLite build of the recorded ledger.
pub fn ledger_db(root: impl AsRef<Path>) -> PathBuf {
    root.as_ref().join("records.db")
}

/// The temporary file a ledger build writes before renaming it.
pub fn ledger_db_building(root: impl AsRef<Path>) -> PathBuf {
    root.as_ref().join("records.db.building")
}

/// Settings recorded with `aeon record file NAME PATH`: plans.md,
/// models.json, off.json, capabilities.json.
pub fn config_dir(root: impl AsRef<Path>) -> PathBuf {
    root.as_ref().join("config")
}

pub fn config(root: impl AsRef<Path>, name: &str) -> PathBuf {
    config_dir(root).join(name)
}

/// The market directory: prices, archives and fetched pages.
pub fn market_dir(root: impl AsRef<Path>) -> PathBuf {
    root.as_ref().join("market")
}

pub fn market_prices(root: impl AsRef<Path>) -> PathBuf {
    market_dir(root).join("prices.json")
}

/// Archived daily prices, `<date>.json`.
pub fn market_archive(root: impl AsRef<Path>) -> PathBuf {
    market_dir(root).join("archive")
}

/// Fetched market pages and the history log.
pub fn market_data(root: impl AsRef<Path>) -> PathBuf {
    market_dir(root).join("data")
}

pub fn market_history(root: impl AsRef<Path>) -> PathBuf {
    market_data(root).join("history.jsonl")
}

/// Saved public benchmark pages.
pub fn benchmarks(root: impl AsRef<Path>) -> PathBuf {
    root.as_ref().join("benchmarks")
}

/// Bench runs.
pub fn bench(root: impl AsRef<Path>) -> PathBuf {
    root.as_ref().join("bench")
}

/// Tuning calibration runs.
pub fn calibration(root: impl AsRef<Path>) -> PathBuf {
    root.as_ref().join("calibration")
}

/// Task rows recorded for prompt compiling (`<Agent>[.started].json`).
pub fn tasks(root: impl AsRef<Path>) -> PathBuf {
    root.as_ref().join("tasks")
}

/// Reports Aeon writes (hourly pages, notes, the brief text).
pub fn reports(root: impl AsRef<Path>) -> PathBuf {
    root.as_ref().join("reports")
}

/// An error that names the file or folder it came from, of the same kind.
pub(crate) fn at(path: &Path, e: io::Error) -> io::Error {
    io::Error::new(e.kind(), format!("{}: {e}", path.display()))
}

/// Names `aeon record file` accepts, and where each lands.
pub fn recordable(root: impl AsRef<Path>, name: &str) -> Option<PathBuf> {
    let root = root.as_ref();
    Some(match name {
        "plans.md" | "models.json" | "off.json" | "capabilities.json" | "effort-features.json" => {
            config(root, name)
        }
        "market-prices.json" => market_prices(root),
        "notes.md" => reports(root).join(name),
        _ => return None,
    })
}

/// The root a command uses when no `--root` is given: the state dir. Never
/// the current directory, so running from a planning checkout reads nothing
/// there.
pub fn default_root() -> PathBuf {
    root().unwrap_or_else(|_| PathBuf::from(".aeon"))
}

/// [`readings_with`] no readings but the stored ones.
#[cfg(test)]
pub(crate) fn readings(
    state: &Path,
    now: chrono::DateTime<chrono::Utc>,
) -> std::collections::BTreeMap<String, crate::agents::usage::Usage> {
    readings_with(state, now, &[])
}

/// Balance and pace per agent from the newest readings in `state`, whichever
/// store holds them ([`crate::ledger::newest`]), and in `local`, those the
/// agents keep in files of their own; empty when there are none.
pub(crate) fn readings_with(
    state: &Path,
    now: chrono::DateTime<chrono::Utc>,
    local: &[crate::sessions::Quota],
) -> std::collections::BTreeMap<String, crate::agents::usage::Usage> {
    let ledger = crate::history::storage::read_ledger_with(state, local);
    let mut rows = crate::agents::usage::rows(&ledger, now);
    if let Some(account) = crate::agents::usage::router(&ledger, now) {
        rows.insert("OpenRouter".into(), account);
    }
    rows
}

pub mod record;

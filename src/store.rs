// SPDX-License-Identifier: BSD-3-Clause
//! Aeon's own data layout. Every path here is under Aeon's state dir
//! (`history::storage::state_dir`, or a `--root` naming another state dir).
//! Data arrives through the CLI/MCP (`aeon record ...`, `aeon event ...`) and
//! the protocol events.jsonl.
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
/// models.json, off.json, capabilities.json, projects.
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

/// Names `aeon record file` accepts, and where each lands.
pub fn recordable(root: impl AsRef<Path>, name: &str) -> Option<PathBuf> {
    let root = root.as_ref();
    Some(match name {
        "plans.md" | "models.json" | "off.json" | "capabilities.json" | "effort-features.json" => {
            config(root, name)
        }
        crate::protocol::project::FILE => config(root, name),
        "market-prices.json" => market_prices(root),
        "notes.md" => reports(root).join(name),
        _ => return None,
    })
}

/// The root a command uses when no `--root` is given: the state dir, never
/// the current directory.
pub fn default_root() -> PathBuf {
    root_or(root())
}

fn root_or(root: io::Result<PathBuf>) -> PathBuf {
    root.unwrap_or_else(|e| match e.kind() {
        // Its folder is one that nobody can name now. No system makes or
        // opens a file under this name, so nothing goes anywhere else.
        io::ErrorKind::InvalidData => PathBuf::from("unknown ledger\0"),
        _ => PathBuf::from(".aeon"),
    })
}

/// Whether anything was recorded in this folder.
pub fn holds_records(root: impl AsRef<Path>) -> bool {
    let root = root.as_ref();
    let own = [root.join("events.jsonl"), ledger_dir(root), ledger_db(root)];
    own.iter().any(|path| path.exists())
}

/// [`Readings`] with no readings but the stored ones, once.
#[cfg(test)]
pub(crate) fn readings(
    state: &Path,
    now: chrono::DateTime<chrono::Utc>,
) -> std::collections::BTreeMap<String, crate::agents::usage::Usage> {
    Readings::default().at(state, now, &[])
}

/// Balance and pace per agent from the newest readings, whichever store holds
/// them ([`crate::ledger::newest`]). The records are read again only after a
/// change.
#[derive(Default)]
pub(crate) struct Readings {
    ledger: kept::Kept<crate::ledger::Ledger>,
    /// The last answer and its time.
    last: Option<(chrono::DateTime<chrono::Utc>, Rows)>,
}

type Rows = std::collections::BTreeMap<String, crate::agents::usage::Usage>;

impl Readings {
    /// `local` are those the agents keep in files of their own. Empty when
    /// there are none.
    pub fn at(
        &mut self,
        state: &Path,
        now: chrono::DateTime<chrono::Utc>,
        local: &[crate::sessions::Quota],
    ) -> Rows {
        let mut files = kept::records(state);
        files.extend(kept::database(&ledger_db(state)));
        files.push(readings::file(state));
        let with = serde_json::json!(local).to_string();
        let mut changed = false;
        let read = || {
            changed = true;
            crate::history::storage::read_ledger_with(state, local)
        };
        let ledger = self.ledger.get(files, with, read);
        // Only the pace moves with the time, by the hour.
        let near = |at: chrono::DateTime<chrono::Utc>| (0..10).contains(&(now - at).num_seconds());
        if let Some((_, rows)) = self.last.as_ref().filter(|(at, _)| !changed && near(*at)) {
            return rows.clone();
        }
        let mut rows = crate::agents::usage::rows(ledger, now);
        if let Some(account) = crate::agents::usage::router(ledger, now) {
            rows.insert("OpenRouter".into(), account);
        }
        self.last = Some((now, rows.clone()));
        rows
    }
}

pub(crate) mod kept;
pub(crate) mod readings;
pub mod record;
pub(crate) mod statusline;

// SPDX-License-Identifier: BSD-3-Clause
use super::*;
use crate::{git::LocalGit, ledger::Replay};
use chrono::Utc;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const LIMIT: u64 = 16 * 1024 * 1024;
fn bounded(file: &File) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(io::Error::other("history input exceeds 16 MiB"));
    }
    Ok(bytes)
}

pub(crate) fn optional(path: &Path) -> io::Result<Option<Value>> {
    match File::open(path) {
        Ok(f) => bounded(&f)
            .and_then(|bytes| Ok(serde_json::from_slice(&bytes)?))
            .map(Some)
            .map_err(|e| crate::files::at(path, e)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

type Days = BTreeMap<NaiveDate, Vec<Value>>;

// A newline commits a complete replacement for a day. An empty row set
// retracts a day, e.g. after a correction. Never rewrite committed bytes.
fn reconcile(file: &mut File, fresh: Days, first: NaiveDate, last: NaiveDate) -> io::Result<Value> {
    let bytes = bounded(file)?;
    let end = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let torn = end != bytes.len();
    let mut days = Days::new();
    let mut corrupt = 0usize;
    for line in bytes[..end].split_inclusive(|b| *b == b'\n') {
        let Ok(record) = serde_json::from_slice::<Value>(line) else {
            corrupt += 1;
            continue;
        };
        if record["schema"] != 1 {
            corrupt += 1;
            continue;
        }
        let Some(date) = record["date"].as_str().and_then(|s| s.parse().ok()) else {
            corrupt += 1;
            continue;
        };
        let Some(rows) = record["rows"].as_array() else {
            corrupt += 1;
            continue;
        };
        if (first..=last).contains(&date) {
            days.insert(date, rows.clone());
        }
    }
    let mut pending = Vec::new();
    for date in first.iter_days().take_while(|d| *d <= last) {
        let rows = fresh.get(&date).map(Vec::as_slice).unwrap_or_default();
        if days.get(&date).map(Vec::as_slice).unwrap_or_default() != rows {
            crate::canonical::to_writer(
                &mut pending,
                &json!({"schema":1,"date":date.to_string(),"rows":rows}),
            )?;
            pending.push(b'\n');
            days.insert(date, rows.to_vec());
        }
    }
    if (end + pending.len()) as u64 > LIMIT {
        return Err(io::Error::other(
            "history full; archive journal and rebuild",
        ));
    }
    if torn {
        file.set_len(end as u64)?;
    }
    if torn || !pending.is_empty() {
        std::io::Seek::seek(file, std::io::SeekFrom::End(0))?;
        file.write_all(&pending)?;
        file.sync_data()?;
    }
    let result: Vec<_> = days
        .into_iter()
        .filter(|(_, rows)| !rows.is_empty())
        .map(|(date, rows)| json!({"date":date.to_string(),"rows":rows}))
        .collect();
    Ok(json!({"schema":1,"torn_line_dropped":torn,"corrupt_lines":corrupt,"days":result}))
}

fn path(v: &Value) -> io::Result<PathBuf> {
    let p = Path::new(v.as_str().ok_or(io::ErrorKind::InvalidInput)?);
    if !p.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    p.canonicalize()
}
pub(crate) fn landed(
    date: impl Fn(DateTime<Utc>) -> NaiveDate,
    config: &Value,
    first: NaiveDate,
    last: NaiveDate,
) -> io::Result<BTreeMap<NaiveDate, Counts>> {
    if config.is_null() {
        return Ok(BTreeMap::new());
    }
    let mut git = LocalGit {
        executable: path(&config["executable"])?,
        trees: BTreeSet::new(),
        common_dirs: BTreeSet::new(),
    };
    for tree in config["trees"]
        .as_array()
        .ok_or(io::ErrorKind::InvalidInput)?
    {
        let root = path(tree)?;
        git.common_dirs.insert(root.join(".git").canonicalize()?);
        git.trees.insert(root);
    }
    if git.trees.is_empty() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Counts::daily_by(
        &git,
        &git.trees,
        &crate::git::authors(config),
        first,
        last,
        date,
    )
}

pub(crate) fn state_dir() -> io::Result<PathBuf> {
    state_of(crate::settings::here(), crate::settings::var)
}

/// The folder that the variable or these settings name, else the usual one.
/// An error where nobody can say which it is: no other one takes its place.
pub(crate) fn state_of(
    settings: &crate::settings::Settings,
    get: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> io::Result<PathBuf> {
    match settings.folder(&get)? {
        Some(dir) => Ok(dir),
        None => usual(&get),
    }
}

/// `.aeon` under the user's own data folder. Keep the journal and its lock
/// together.
pub(crate) fn usual(get: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> io::Result<PathBuf> {
    let base = get(if cfg!(windows) {
        "LOCALAPPDATA"
    } else {
        "HOME"
    })
    .ok_or(io::ErrorKind::NotFound)?;
    Ok(PathBuf::from(base).join(".aeon"))
}

/// `aeon history`: the ledger, prices and journal all live in the state dir.
pub fn execute(state: &Path, days: u32) -> io::Result<Value> {
    let today = crate::clock::now().date_naive();
    let mut doc = refresh(state, state, today, days)?;
    crate::chain::note(state, &mut doc);
    Ok(doc)
}

/// The recorded ledger and its file count; a state dir nothing was recorded
/// in yet holds an empty ledger.
///
/// Plan readings come from both stores: those `aeon run` and `aeon quota` put
/// into records.db are added to the event files' ([`crate::ledger::newest`]),
/// and so are the runs in Aeon's own event log ([`crate::ledger::own`]).
/// Runs that do not count are in `struck`, not in `runs` ([`crate::strike`]).
pub(crate) fn read_ledger(root: &Path) -> io::Result<(Ledger, usize)> {
    read_ledger_with_strikes(root, &*crate::strike::Strikes::load(root)?)
}

pub(crate) fn read_ledger_with_strikes(
    root: &Path,
    strikes: &crate::strike::Strikes,
) -> io::Result<(Ledger, usize)> {
    let files = crate::ledger::archive::records(&crate::store::ledger_dir(root))?;
    let mut ledger = replay(&files)?;
    crate::ledger::newest::merge_ledger(&mut ledger, root);
    crate::ledger::own::merge_ledger(&mut ledger, root);
    strikes.apply(&mut ledger);
    Ok((ledger, files.len()))
}

/// [`read_ledger`] for showing balances: a file that cannot be read is left
/// out, so it never hides the readings of the others.
pub(crate) fn read_ledger_lossy(root: &Path) -> Ledger {
    read_ledger_with(root, &[])
}

/// [`read_ledger_lossy`] with plan readings that neither store may hold.
pub(crate) fn read_ledger_with(root: &Path, more: &[crate::sessions::Quota]) -> Ledger {
    let files = crate::ledger::archive::readable(&crate::store::ledger_dir(root));
    let mut ledger = replay(&files).unwrap_or_default();
    for q in more {
        let pool = crate::ledger::Pool {
            agent: q.agent.clone(),
            window: q.window.clone(),
            resets_at: q.resets_at.clone(),
        };
        let mut event = json!(q);
        event["event"] = json!("probe");
        event["ts"] = json!(q.observed_at);
        ledger.probes.entry(pool).or_default().push(event);
    }
    crate::ledger::newest::merge_ledger(&mut ledger, root);
    ledger
}

fn replay(files: &[(String, String)]) -> io::Result<Ledger> {
    let mut replay = Replay::default();
    for (_, text) in files {
        replay.append(text.as_bytes())?;
    }
    Ok(replay.finish())
}

fn refresh(root: &Path, state: &Path, last: NaiveDate, n: u32) -> io::Result<Value> {
    if !(1..=30).contains(&n) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let first = last - chrono::Days::new((n - 1).into());
    let mut dir = fs::DirBuilder::new();
    dir.recursive(true);
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        dir.mode(0o700);
        options.mode(0o600);
    }
    dir.create(state)?;
    let mut file = crate::HeldLock::try_new(options.open(state.join("history.jsonl"))?)?
        .ok_or_else(|| io::Error::from(io::ErrorKind::WouldBlock))?;
    let config = optional(&state.join("history.json"))?.unwrap_or(json!({}));
    let (ledger, _) = read_ledger(root)?;
    let git = landed(|t| t.date_naive(), &config["git"], first, last)?;
    let mut market = BTreeMap::new();
    let archive = crate::store::market_archive(root);
    let current = optional(&crate::store::market_prices(root))?;
    for date in first.iter_days().take_while(|d| *d <= last) {
        let day = optional(&archive.join(format!("{date}.json")))?;
        if let Some(v) = day.as_ref().or(current.as_ref())
            && v["schema"] == 1
            && crate::market::supported_source(&v["source"])
            && v["date"] == date.to_string()
            && v["tier"] == "coding-standard"
            && let Some(standard) = amount(&v["standard"])
        {
            market.insert(date, standard);
        }
    }
    let fresh = aggregate(&ledger, &git, &config["agents"], &market, first, last);
    let mut report = reconcile(&mut file.0, fresh, first, last)?;
    report["malformed"] = json!(ledger.malformed);
    crate::strike::Left::of_ledger(&ledger).note(&mut report);
    report["git_configured"] = json!(!git.is_empty());
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::Git;

    struct Fixture;
    impl Git for Fixture {
        fn common(&self, _: &Path) -> io::Result<PathBuf> {
            Ok("common".into())
        }
        fn landed(&self, _: &Path, since: u64) -> io::Result<Vec<u8>> {
            assert_eq!(since, 1767225600);
            Ok(format!(
                "@{} 1767225610\0fix\n\nCoded-By: Meter\n\0\n8\t2\tsrc/x.rs\0",
                "a".repeat(40)
            )
            .into_bytes())
        }
    }
    const INPUT: &str = r#"{"event":"start","run_id":"a","agent":"Meter","task":"T1"}
{"event":"end","run_id":"a","ts":"2026-01-01T01:00:00Z","tokens":{"in":1000000,"out":1000000}}
{"event":"balance","run_id":"a","agent":"Meter","cost_usd":4}
{"event":"outcome","run_id":"a","result":"landed"}
{"event":"end","run_id":"b","agent":"Meter","task":"T1","ts":"2026-01-01T03:00:00Z","cost_usd":1,"tokens":{"in":0,"out":0}}
{"event":"outcome","run_id":"b","result":"landed"}
{"event":"end","run_id":"c","agent":"Plan","task":"T2","ts":"2026-01-01T04:00:00Z","exit":0}
{"event":"probe","agent":"Plan","window":"weekly","ts":"2026-01-01T01:00:00Z","resets_at":"2026-01-05T00:00:00Z","used_pct":5}
{"event":"probe","agent":"Plan","window":"weekly","ts":"2026-01-01T05:00:00Z","resets_at":"2026-01-05T00:00:00Z","used_pct":30}
"#;
    fn rows(input: &str, rates: Value) -> Vec<Value> {
        let d = "2026-01-01".parse().unwrap();
        let git = Counts::daily_by(
            &Fixture,
            &["a".into(), "b".into()].into(),
            &Default::default(),
            d,
            d,
            |t| t.date_naive(),
        )
        .unwrap();
        let ledger = crate::ledger::read(input.as_bytes()).unwrap();
        aggregate(&ledger, &git, &rates, &[(d, 10.)].into(), d, d)
            .remove(&d)
            .unwrap()
    }

    #[test]
    fn gemini_gpt_in_history() {
        for name in ["Gemini-AG (Claude/GPT)", "Gemini-GPT"] {
            let data = rows(
                &INPUT.replace("Meter", name),
                json!({"Gemini-AG (Claude/GPT)":{"spend_cap_usd":4}}),
            );
            let row = data.iter().find(|r| r["agent"] == "Gemini-GPT").unwrap();
            assert_eq!(row["cost_usd"], 5.);
            assert_eq!(row["spend_cap_reached"], true);
        }
    }
    #[test]
    fn landed_churn_and_distinct_tasks() {
        let r = &rows(INPUT, json!({"Meter":{"billing":"spend"}}))[0];
        assert_eq!(r["usd_per_landed_line"], 0.5);
        assert_eq!(r["usd_per_landed_task"], 5.);
        assert_eq!(r["multiple_of_market"], 0.5);
    }

    #[test]
    fn missing_rate_leaves_cost_unknown() {
        let r = &rows(INPUT, json!({}))[0];
        assert_eq!(r["agent"], "Meter");
        assert_eq!(r["cost_usd"], Value::Null);
        assert_eq!(r["usd_per_landed_task"], Value::Null);
        assert_eq!(r["usd_per_landed_line"], Value::Null);
        assert_eq!(r["usd_per_2m_tokens"], Value::Null);
        assert_eq!(r["multiple_of_market"], Value::Null);
        assert_eq!(r["spend_cap_reached"], Value::Null);
    }

    #[test]
    fn spend_cap_at_below_and_above() {
        for (cap, expected) in [(5.0, true), (6.0, false), (4.0, true)] {
            let r = &rows(INPUT, json!({"Meter":{"spend_cap_usd":cap}}))[0];
            assert_eq!(r["spend_cap_reached"], expected, "cap {cap}");
        }
    }

    #[test]
    fn incomplete_spend_below_cap_is_unknown() {
        let input = INPUT.replace("\"cost_usd\":1", "\"cost_usd\":null");
        let r = &rows(&input, json!({"Meter":{"spend_cap_usd":6}}))[0];
        assert_eq!(r["spend_cap_reached"], Value::Null);
        let r = &rows(&input, json!({"Meter":{"spend_cap_usd":4}}))[0];
        assert_eq!(r["spend_cap_reached"], true);
    }
    #[test]
    fn prorates_and_flags_both_caps() {
        let r = rows(
            INPUT,
            json!({"Plan":{"billing":"plan","monthly_usd":52,"quota_cap_points":20},"Meter":{"spend_cap_usd":4}}),
        );
        assert_eq!(r[0]["spend_cap_reached"], true);
        assert_eq!(r[1]["quota_cap_reached"], true);
        assert_eq!(r[1]["cost_usd"], 3.);
        assert_eq!(r[1]["usd_per_landed_task"], Value::Null);
    }
    #[test]
    fn missing_rate_and_incomplete_spend() {
        let r = rows(
            &INPUT.replace("\"cost_usd\":1", "\"cost_usd\":null"),
            json!({"Plan":{"billing":"plan"},"Meter":{"spend_cap_usd":3}}),
        );
        assert_eq!(r[0]["usd_per_landed_line"], Value::Null);
        assert_eq!(r[0]["spend_cap_reached"], true);
        assert_eq!(r[1]["quota_points"], 25.);
        assert_eq!(r[1]["cost_usd"], Value::Null);
    }

    /// Where the settings may name another folder that nobody can tell, there
    /// is none, and nothing can be written to what stands in its place.
    #[test]
    fn the_settings_name_the_state_folder() {
        let home = crate::scratch::test_dir("state-settings");
        let trial = crate::settings::tests::trial(&home, "[ledger]\nfolder = ~");
        assert_eq!(state_dir().unwrap(), *home);
        assert_eq!(crate::store::default_root(), *home);
        drop(trial);
        let _trial = crate::settings::tests::trial(&home, "[ledger]\nfoldr = ~");
        assert_eq!(state_dir().unwrap_err().kind(), io::ErrorKind::InvalidData);
        let nowhere = crate::store::default_root();
        assert!(fs::create_dir_all(&nowhere).is_err());
        assert!(fs::write(nowhere.join("events.jsonl"), "x").is_err());
    }

    #[test]
    fn state_precedence() -> io::Result<()> {
        let root = temp_root("state")?;
        let state = |named: Option<&str>| {
            state_of(&Default::default(), |key| match key {
                "AEON_HISTORY_DIR" => named.map(Into::into),
                "HOME" | "LOCALAPPDATA" => Some(root.clone().into_os_string()),
                _ => None,
            })
        };
        assert_eq!(state(Some("named"))?, Path::new("named"));
        // AEON_HOME is the agent registry's folder: records stay found where
        // they are when it is set.
        let home = state_of(&Default::default(), |key| match key {
            "AEON_HOME" => Some("registry".into()),
            "HOME" | "LOCALAPPDATA" => Some(root.clone().into_os_string()),
            _ => None,
        });
        assert_eq!(home?, root.join(".aeon"));
        // An empty value counts as unset.
        assert_eq!(state(Some(""))?, root.join(".aeon"));
        assert_eq!(state(None)?, root.join(".aeon"));
        assert!(!root.join(".aeon").exists());
        assert!(state_of(&Default::default(), |_| None).is_err());
        fs::remove_dir_all(root)
    }

    fn temp_root(tag: &str) -> io::Result<crate::scratch::Scratch> {
        let root = crate::scratch::test_dir(&format!("history-{tag}"));
        fs::create_dir(crate::store::ledger_dir(&root))?;
        fs::create_dir(crate::store::market_dir(&root))?;
        Ok(root)
    }

    #[test]
    fn rebuild_matches_incremental_and_repairs_tail() -> io::Result<()> {
        let root = temp_root("rebuild")?;
        fs::write(
            crate::store::market_prices(&root),
            r#"{"source":"aeon","schema":1,"tier":"coding-standard","date":"2026-01-01","standard":10}"#,
        )?;
        fs::write(crate::store::ledger_dir(&root).join("01.jsonl"), INPUT)?;
        let state = root.join("state");
        fs::create_dir(&state)?;
        fs::write(
            state.join("history.json"),
            r#"{"agents":{"Meter":{"billing":"spend"}}}"#,
        )?;
        let journal = state.join("history.jsonl");
        let d = "2026-01-01".parse().unwrap();
        let run = || refresh(&root, &state, d, 1);
        let initial = run()?;
        assert_eq!(initial["days"][0]["rows"][0]["multiple_of_market"], 0.5);
        let prefix = fs::read(&journal)?;
        fs::write(
            crate::store::ledger_dir(&root).join("02.jsonl"),
            r#"{"event":"correction","run_id":"a","cost_usd":9}"#,
        )?;
        let updated = run()?;
        assert_ne!(initial, updated);
        let clean = root.join("clean");
        fs::create_dir(&clean)?;
        fs::write(
            clean.join("history.json"),
            r#"{"agents":{"Meter":{"billing":"spend"}}}"#,
        )?;
        assert_eq!(updated, refresh(&root, &clean, d, 1)?);
        let complete = fs::read(&journal)?;
        assert!(complete.starts_with(&prefix));
        OpenOptions::new()
            .append(true)
            .open(&journal)?
            .write_all(b"{\"date\":")?;
        let repaired = run()?;
        assert_eq!(repaired["torn_line_dropped"], true);
        assert_eq!(repaired["days"], updated["days"]);
        assert_eq!(fs::read(&journal)?, complete);
        assert_eq!(run()?, updated);
        assert!(
            refresh(&root, &state, d.succ_opt().unwrap(), 1)?["days"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        fs::remove_dir_all(root)
    }

    #[test]
    fn a_packed_file_counts_like_a_live_one() -> io::Result<()> {
        let root = temp_root("packed")?;
        let dir = crate::store::ledger_dir(&root);
        fs::write(dir.join("2026-01-01.jsonl"), INPUT)?;
        fs::write(dir.join("2026-03-01.jsonl"), "{}\n")?;
        crate::ledger::db::build(&root).unwrap();
        let state = root.join("state");
        let d = "2026-01-01".parse().unwrap();
        let live = refresh(&root, &state, d, 1)?;
        let shown = read_ledger_lossy(&root).to_json();
        assert!(shown["probes"]["Plan"].is_array(), "{shown}");
        let journal = fs::read(state.join("history.jsonl"))?;
        let options = crate::ledger::archive::Options {
            older_than: 14,
            dry_run: false,
            today: "2026-03-02".parse().unwrap(),
            archived_at: "now".into(),
        };
        let done = crate::ledger::archive::run(&root, &options).unwrap();
        assert_eq!(done.ledger_files, ["2026-01-01.jsonl"]);
        assert_eq!(refresh(&root, &state, d, 1)?, live);
        assert_eq!(fs::read(state.join("history.jsonl"))?, journal);
        assert_eq!(read_ledger_lossy(&root).to_json(), shown);
        assert_eq!(read_ledger(&root)?.1, 2);
        Ok(())
    }

    #[test]
    fn corrupt_line_is_skipped_and_reported() -> io::Result<()> {
        let root = temp_root("corrupt")?;
        fs::write(
            crate::store::market_prices(&root),
            r#"{"source":"aeon","schema":1,"tier":"coding-standard","date":"2026-01-01","standard":10}"#,
        )?;
        fs::write(crate::store::ledger_dir(&root).join("01.jsonl"), INPUT)?;
        let state = root.join("state");
        let d = "2026-01-01".parse().unwrap();
        let first = refresh(&root, &state, d, 1)?;
        assert_eq!(first["corrupt_lines"], 0);
        let journal = state.join("history.jsonl");
        let good = fs::read(&journal)?;
        let mut mixed = b"not json at all\n".to_vec();
        mixed.extend_from_slice(&good);
        fs::write(&journal, mixed)?;
        let second = refresh(&root, &state, d, 1)?;
        assert_eq!(second["corrupt_lines"], 1);
        assert_eq!(second["days"], first["days"]);
        let third = refresh(&root, &state, d, 1)?;
        assert_eq!(third["corrupt_lines"], 1);
        assert_eq!(third["days"], first["days"]);
        fs::remove_dir_all(root)
    }

    #[test]
    fn cut_record_is_dropped_and_journal_repaired() -> io::Result<()> {
        let root = temp_root("cut")?;
        fs::write(
            crate::store::market_prices(&root),
            r#"{"source":"aeon","schema":1,"tier":"coding-standard","date":"2026-01-01","standard":10}"#,
        )?;
        fs::write(crate::store::ledger_dir(&root).join("01.jsonl"), INPUT)?;
        let state = root.join("state");
        fs::create_dir(&state)?;
        fs::write(state.join("history.json"), r#"{"agents":{}}"#)?;
        let journal = state.join("history.jsonl");
        // A crash cut the only record mid-line: no closing brace, no newline.
        fs::write(&journal, b"{\"schema\":1,\"date\":\"2026-01-01\",\"rows")?;
        let d = "2026-01-01".parse().unwrap();
        let report = refresh(&root, &state, d, 1)?;
        assert_eq!(report["torn_line_dropped"], true);
        assert_eq!(report["corrupt_lines"], 0);
        assert_eq!(report["days"][0]["date"], "2026-01-01");
        let repaired = fs::read(&journal)?;
        let again = refresh(&root, &state, d, 1)?;
        assert_eq!(again["torn_line_dropped"], false);
        assert_eq!(again["corrupt_lines"], 0);
        assert_eq!(again["days"], report["days"]);
        assert_eq!(fs::read(&journal)?, repaired);
        fs::remove_dir_all(root)
    }

    #[test]
    fn future_record_is_skipped_and_preserved() -> io::Result<()> {
        let root = temp_root("future")?;
        fs::write(
            crate::store::market_prices(&root),
            r#"{"source":"aeon","schema":1,"tier":"coding-standard","date":"2026-01-01","standard":10}"#,
        )?;
        fs::write(crate::store::ledger_dir(&root).join("01.jsonl"), INPUT)?;
        let state = root.join("state");
        fs::create_dir(&state)?;
        fs::write(state.join("history.json"), r#"{"agents":{}}"#)?;
        let journal = state.join("history.jsonl");
        let future = "{\"schema\":1,\"date\":\"2026-01-02\",\"rows\":[{\"agent\":\"Ghost\"}]}\n";
        fs::write(&journal, future)?;
        let d = "2026-01-01".parse().unwrap();
        let report = refresh(&root, &state, d, 1)?;
        assert_eq!(report["corrupt_lines"], 0);
        let days = report["days"].as_array().unwrap();
        assert_eq!(days.len(), 1);
        assert_eq!(days[0]["date"], "2026-01-01");
        // Committed bytes are never rewritten: the future record waits for its window.
        assert!(fs::read(&journal)?.starts_with(future.as_bytes()));
        // Once its day arrives it is re-read, found stale against the ledger, and retracted.
        let next = "2026-01-02".parse().unwrap();
        assert_eq!(refresh(&root, &state, next, 1)?["days"], json!([]));
        fs::remove_dir_all(root)
    }

    #[test]
    fn unknown_version_is_skipped_and_counted() -> io::Result<()> {
        let root = temp_root("version")?;
        let state = root.join("state");
        fs::create_dir(&state)?;
        let journal = state.join("history.jsonl");
        let unknown = b"{\"schema\":2,\"date\":\"2026-01-01\",\"rows\":[{\"agent\":\"Ghost\"}]}\n";
        fs::write(&journal, unknown)?;
        let d = "2026-01-01".parse().unwrap();
        let report = refresh(&root, &state, d, 1)?;
        assert_eq!(report["corrupt_lines"], 1);
        assert_eq!(report["days"], json!([]));
        // Skipped, so no replacement is written; counted again on every read.
        assert_eq!(fs::read(&journal)?, unknown);
        assert_eq!(refresh(&root, &state, d, 1)?["corrupt_lines"], 1);
        fs::remove_dir_all(root)
    }

    #[test]
    fn empty_store_reads_clean() -> io::Result<()> {
        let root = temp_root("empty")?;
        let state = root.join("state");
        let d = "2026-01-01".parse().unwrap();
        let report = refresh(&root, &state, d, 7)?;
        assert_eq!(report["schema"], 1);
        assert_eq!(report["torn_line_dropped"], false);
        assert_eq!(report["corrupt_lines"], 0);
        assert_eq!(report["days"], json!([]));
        assert_eq!(report["malformed"], 0);
        assert_eq!(report["git_configured"], false);
        assert_eq!(fs::read(state.join("history.jsonl"))?, b"");
        assert_eq!(refresh(&root, &state, d, 7)?, report);
        fs::remove_dir_all(root)
    }

    #[test]
    fn missing_rate_in_config_leaves_cost_unknown() -> io::Result<()> {
        let root = temp_root("no-rate")?;
        fs::write(
            crate::store::market_prices(&root),
            r#"{"source":"aeon","schema":1,"tier":"coding-standard","date":"2026-01-01","standard":10}"#,
        )?;
        fs::write(crate::store::ledger_dir(&root).join("01.jsonl"), INPUT)?;
        let state = root.join("state");
        fs::create_dir(&state)?;
        fs::write(state.join("history.json"), r#"{"agents":{}}"#)?;
        let d = "2026-01-01".parse().unwrap();
        let report = refresh(&root, &state, d, 1)?;
        let rows = report["days"][0]["rows"].as_array().unwrap();
        let meter = rows.iter().find(|r| r["agent"] == "Meter").unwrap();
        assert_eq!(meter["cost_usd"], Value::Null);
        assert_eq!(meter["usd_per_landed_task"], Value::Null);
        assert_eq!(meter["usd_per_2m_tokens"], Value::Null);
        fs::remove_dir_all(root)
    }

    #[test]
    fn history_reads_the_state_dir_and_an_empty_one_has_no_days() -> io::Result<()> {
        let state = crate::scratch::test_dir("history-state");
        // Nothing recorded yet, not even the folder.
        let empty = execute(&state, 7)?;
        assert_eq!(empty["days"], json!([]));
        let now = crate::clock::now().to_rfc3339();
        fs::create_dir(crate::store::ledger_dir(&state))?;
        fs::write(
            crate::store::records_file(&state),
            format!(
                "{}\n{}\n",
                json!({"event":"start","run_id":"a","agent":"Meter","task":"T1","ts":now}),
                json!({"event":"end","run_id":"a","ts":now,"cost_usd":4,"exit":0}),
            ),
        )?;
        let read = execute(&state, 7)?;
        assert_eq!(read["days"][0]["rows"][0]["agent"], "Meter");
        // A damaged settings file is named.
        fs::write(state.join("history.json"), "{bad")?;
        let err = execute(&state, 7).unwrap_err().to_string();
        assert!(err.contains("history.json"), "{err}");
        fs::remove_dir_all(state)
    }
}

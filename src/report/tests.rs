// SPDX-License-Identifier: BSD-3-Clause
//! The figures of the reports. Those of the hourly one for 2026-12-17T18:00Z
//! are compared with an independent program's on the same records
//! (fixtures/hourly/expected.json).

use super::hourly::{
    self, document, ledger_figures, needs_you, pacing, parse_notes, read_records, window,
};
use super::*;
use super::{gitlines, pace, value};
use chrono::{DateTime, Duration, Utc};
use serde_json::Value;
use std::path::PathBuf;

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/report/fixtures/hourly")
}
fn expected() -> Value {
    serde_json::from_str(&fs::read_to_string(fixture().join("expected.json")).unwrap()).unwrap()
}
fn until() -> DateTime<Utc> {
    "2026-12-17T18:00:00Z".parse().unwrap()
}

fn day() -> chrono::NaiveDate {
    until().date_naive()
}

struct Temp(crate::scratch::Scratch);
impl Temp {
    fn new(tag: &str) -> Self {
        let p = crate::scratch::test_dir(&format!("report-{tag}"));
        Temp(p)
    }
}
use std::fs;

/// Same shape and keys; numbers equal as f64 (Python's 2 and Rust's 2.0 agree).
fn same(a: &Value, b: &Value, path: &str) {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            assert_eq!(x.as_f64(), y.as_f64(), "{path}: {a} != {b}")
        }
        (Value::Object(x), Value::Object(y)) => {
            let mut kx: Vec<_> = x.keys().collect();
            let mut ky: Vec<_> = y.keys().collect();
            kx.sort();
            ky.sort();
            assert_eq!(kx, ky, "{path}: keys");
            for k in x.keys() {
                same(&x[k], &y[k], &format!("{path}.{k}"));
            }
        }
        (Value::Array(x), Value::Array(y)) => {
            assert_eq!(x.len(), y.len(), "{path}: length");
            for (i, (p, q)) in x.iter().zip(y).enumerate() {
                same(p, q, &format!("{path}[{i}]"));
            }
        }
        _ => assert_eq!(a, b, "{path}"),
    }
}

#[test]
fn windows_match_the_independent_ones() {
    let recs = read_records(&fixture()).unwrap().unwrap();
    let e = expected();
    same(
        &window(&recs, until() - Duration::hours(24), until()),
        &e["last_24h"],
        "last_24h",
    );
    same(
        &window(&recs, until() - Duration::hours(168), until()),
        &e["last_7d"],
        "last_7d",
    );
}

#[test]
fn ledger_figures_match_the_independent_ones() {
    let rep: Value =
        serde_json::from_str(&fs::read_to_string(fixture().join("ledger-report.json")).unwrap())
            .unwrap();
    same(
        &ledger_figures(&rep).unwrap(),
        &expected()["ledger_figures"],
        "ledger_figures",
    );
    assert!(ledger_figures(&serde_json::json!({"market": 1, "agents": []})).is_none());
    let empty =
        ledger_figures(&serde_json::json!({"market": {"tokens_per_line": {}}, "agents": []}))
            .unwrap();
    assert!(empty["tokens_per_line"].is_null());
}

#[test]
fn pacing_and_needs_you_match_the_independent_ones() {
    let recs = read_records(&fixture()).unwrap().unwrap();
    let e = expected();
    let p = pacing(&recs, until() - Duration::hours(168), until());
    same(&Value::Object(p), &e["pacing"], "pacing");
    let (headline, sections) = parse_notes(
        &fs::read_to_string(crate::store::reports(fixture()).join("notes.md")).unwrap(),
    );
    assert_eq!(headline, e["headline"].as_str().unwrap());
    let rows: Value = serde_json::to_value(needs_you(&sections["Needs you"])).unwrap();
    same(&rows, &e["needs_you"], "needs_you");
}

#[test]
fn hourly_document_sections() {
    let d = document(&fixture(), day(), until()).unwrap();
    assert_eq!(d["schema_version"], 1);
    assert_eq!(d["report"], "hourly");
    assert_eq!(d["cover"]["date"], "2026-12-17");
    assert_eq!(d["cover"]["headline"], "Ledger landed; reports next.");
    let e = expected();
    same(
        &d["cover"]["tasks_landed"],
        &e["last_24h"]["landed"],
        "cover landed",
    );
    same(&d["cover"]["usd"], &e["last_24h"]["usd"], "cover usd");
    same(
        &d["weekly"]["rating"],
        &e["last_7d"]["rating"],
        "weekly rating",
    );
    same(
        &d["weekly"]["balance_usd"],
        &e["last_7d"]["balance"],
        "weekly balance",
    );
    assert_eq!(d["weekly"]["rating_count"], 3);
    for s in ["cover", "weekly", "by_agent", "pacing", "needs_you"] {
        assert!(d[s]["stale_since"].is_null(), "{s}");
    }
    // no records.db and no git repos for the fixture: stale since the report hour
    for s in ["value", "ledger"] {
        assert_eq!(d[s]["stale_since"], "2026-12-17T18:00:00Z", "{s}");
    }
    assert_eq!(d["ledger"]["missing"], "records.db");
    assert_eq!(d["value"]["missing"], "records.db, git repos");
    let rows = d["by_agent"]["rows"].as_array().unwrap();
    let row = |a: &str| rows.iter().find(|r| r["agent"] == a).unwrap().clone();
    // runs = `end` records in the 24 hours: r3 (Grok CLI) and r4 (Gemini-AG); r1 and r2 ended earlier
    assert_eq!(row("Grok")["runs"], 1);
    assert_eq!(row("Gemini-AG")["runs"], 1);
    assert_eq!(row("Codex")["runs"], 0);
    assert_eq!(row("Gemini-AG")["agent_s"], 3000.5);
    assert_eq!(d["needs_you"]["items"][0]["code"], "D92 · reports");
    assert_eq!(d["needs_you"]["items"].as_array().unwrap().len(), 3);
}

#[test]
fn hourly_marks_missing_sources_stale() {
    let t = Temp::new("empty");
    let d = document(&t.0, day(), until()).unwrap();
    for s in [
        "cover",
        "weekly",
        "by_agent",
        "pacing",
        "needs_you",
        "value",
        "ledger",
    ] {
        assert_eq!(d[s]["stale_since"], "2026-12-17T18:00:00Z", "{s}");
    }
    assert_eq!(d["needs_you"]["missing"], "reports/notes.md");
    assert_eq!(d["cover"]["tasks_landed"], 0);
}

#[test]
fn a_day_ends_at_midnight_in_utc_and_names_the_report() {
    let t = Temp::new("day");
    let r = find("hourly").unwrap();
    let d = r.data(&t.0, Some("2026-12-17".parse().unwrap())).unwrap();
    assert_eq!(d["generated_for"], "2026-12-18T00:00:00Z");
    assert_eq!(d["cover"]["date"], "2026-12-17");
    assert!(r.html(&d).unwrap().contains("2026-12-18T00:00:00Z"));
    let before = crate::clock::today().to_string();
    let now = r.data(&t.0, None).unwrap();
    let after = crate::clock::today().to_string();
    let date = now["cover"]["date"].as_str().unwrap();
    assert!(date == before || date == after, "{date}");
}

#[test]
fn registry_and_args() {
    let names: Vec<_> = registry().iter().map(|r| r.name()).collect();
    assert_eq!(names, ["hourly", "ledger", "weekly", "agent", "usage"]);
    assert!(list().starts_with("hourly\t"));
    let a = |w: &[&str]| parse(&w.iter().map(OsString::from).collect::<Vec<_>>());
    assert_eq!(a(&["list"]), Ok(Invocation::List));
    assert!(a(&[]).is_err());
    assert!(a(&["list", "x"]).is_err());
    assert_eq!(
        a(&["hourly", "--json", "--root", "R", "--day", "2026-12-17"]),
        Ok(Invocation::Show {
            name: "hourly".into(),
            format: Format::Json,
            root: "R".into(),
            day: Some("2026-12-17".parse().unwrap()),
            of: Of::All,
        })
    );
    assert_eq!(a(&["hourly", "json"]), a(&["hourly", "--json"]));
    assert!(a(&["hourly", "json", "--json"]).is_err());
    assert!(a(&["hourly", "--day", "17-12-2026"]).is_err());
    assert!(a(&["hourly", "--root"]).is_err());
    assert!(
        render("nope", Path::new("."), None, Format::Json)
            .unwrap_err()
            .contains("hourly, ledger")
    );
    let t = Temp::new("text");
    assert!(render("hourly", &t.0, None, Format::Text).is_err());
}

#[test]
fn ledger_report_is_the_ledger_module_document() {
    let t = Temp::new("ledger");
    fs::create_dir_all(crate::store::ledger_dir(&t.0)).unwrap();
    fs::copy(
        crate::store::ledger_dir(fixture()).join("2026-12-17.jsonl"),
        crate::store::ledger_dir(&t.0).join("2026-12-17.jsonl"),
    )
    .unwrap();
    assert!(render("ledger", &t.0, None, Format::Json).is_err()); // no records.db yet
    crate::ledger::cost::build(&t.0).unwrap();
    let doc = crate::ledger::report::report(&t.0).unwrap();
    assert_eq!(
        render("ledger", &t.0, None, Format::Json).unwrap(),
        crate::canonical::text(&doc)
    );
    assert_eq!(
        render("ledger", &t.0, None, Format::Default).unwrap(),
        crate::ledger::report::text(&doc)
    );
    assert_eq!(
        render("ledger", &t.0, None, Format::Text).unwrap(),
        crate::ledger::report::text(&doc)
    );
    // the hourly report carries the same document and its figures
    let h = document(&t.0, day(), until()).unwrap();
    assert_eq!(h["ledger"]["report"], doc);
    assert!(h["ledger"]["stale_since"].is_null());
    assert_eq!(h["ledger"]["figures"], ledger_figures(&doc).unwrap());
    let _ = hourly::SCHEMA_VERSION;
}

#[test]
fn by_agent_runs_count_ended_runs_in_the_day() {
    let t = Temp::new("runs");
    fs::create_dir_all(crate::store::ledger_dir(&t.0)).unwrap();
    fs::write(
        crate::store::ledger_dir(&t.0).join("a.jsonl"),
        concat!(
            "{\"ts\":\"2026-12-16T10:00:00Z\",\"event\":\"start\",\"run_id\":\"a\",\"agent\":\"codex\"}\n",
            "{\"ts\":\"2026-12-17T10:00:00Z\",\"event\":\"end\",\"run_id\":\"a\",\"exit\":0}\n",
            "{\"ts\":\"2026-12-17T11:00:00Z\",\"event\":\"end\",\"agent\":\"Codex\",\"exit\":1}\n",
            "{\"ts\":\"2026-12-17T12:00:00Z\",\"event\":\"start\",\"run_id\":\"b\",\"agent\":\"Codex\"}\n",
        ),
    )
    .unwrap();
    let d = document(&t.0, day(), until()).unwrap();
    assert_eq!(d["by_agent"]["rows"][0]["agent"], "Codex");
    assert_eq!(d["by_agent"]["rows"][0]["runs"], 2);
}

#[test]
fn build_writes_json_and_native_hourly_html() {
    let t = Temp::new("build");
    crate::scratch::copy_tree(&fixture(), &t.0);
    let day = NaiveDate::from_ymd_opt(2026, 12, 17).unwrap();
    // Rendering needs no older page.
    let b = build::build("hourly", &t.0, Some(day)).unwrap();
    assert_eq!(b.json, t.0.join("reports/hourly/2026-12-17.json"));
    let html = t.0.join("reports/hourly/2026-12-17.html");
    assert_eq!(b.html.as_ref(), Some(&html));
    let written: Value = serde_json::from_str(&fs::read_to_string(&b.json).unwrap()).unwrap();
    assert_eq!(written, hourly::Hourly.data(&t.0, Some(day)).unwrap());
    let expected = hourly::Hourly.html(&written).unwrap();
    assert_eq!(fs::read_to_string(&html).unwrap(), expected);
    // An older page must not override the native rendering.
    fs::write(
        crate::store::reports(&t.0).join("2026-12-17.html"),
        "<p>17</p>",
    )
    .unwrap();
    fs::write(
        crate::store::reports(&t.0).join("2026-12-16.html"),
        "<p>16</p>",
    )
    .unwrap();
    let b = build::build("hourly", &t.0, Some(day)).unwrap();
    assert_eq!(b.html.as_ref(), Some(&html));
    assert_eq!(fs::read_to_string(&html).unwrap(), expected);
    // Nothing temporary is left beside the files.
    let names: Vec<String> = fs::read_dir(t.0.join("reports/hourly"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
    assert_eq!(build::dates(&t.0, "hourly", "html"), [day]);
    assert!(
        build::build("nope", &t.0, Some(day))
            .unwrap_err()
            .starts_with("no report nope")
    );
}

#[test]
fn build_args() {
    let a = |w: &[&str]| parse(&w.iter().map(std::ffi::OsString::from).collect::<Vec<_>>());
    assert_eq!(
        a(&["hourly", "build", "--root", "R", "--day", "2026-12-17"]).unwrap(),
        Invocation::Build {
            name: "hourly".into(),
            root: "R".into(),
            day: NaiveDate::from_ymd_opt(2026, 12, 17),
            host: None,
        }
    );
    assert!(a(&["hourly", "build", "json"]).is_err());
    assert!(a(&["hourly", "json", "build"]).is_err());
    let t = Temp::new("build-exec");
    crate::scratch::copy_tree(&fixture(), &t.0);
    let out = execute(&Invocation::Build {
        name: "hourly".into(),
        root: t.0.clone(),
        day: NaiveDate::from_ymd_opt(2026, 12, 17),
        host: None,
    })
    .unwrap();
    let dir = t.0.join("reports").join("hourly");
    assert_eq!(
        out,
        format!(
            "{}\n{}\n",
            dir.join("2026-12-17.json").display(),
            dir.join("2026-12-17.html").display()
        )
    );
}

/// Numbers equal within 1e-9 relative (erf, stdev and round differ from
/// Python's in the last digits); everything else exactly.
fn close(a: &Value, b: &Value, path: &str) {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            let (x, y) = (x.as_f64().unwrap(), y.as_f64().unwrap());
            assert!(
                (x - y).abs() <= 1e-9 * x.abs().max(y.abs()).max(1e-300),
                "{path}: {x} != {y}"
            )
        }
        (Value::Object(x), Value::Object(y)) => {
            let mut kx: Vec<_> = x.keys().collect();
            let mut ky: Vec<_> = y.keys().collect();
            kx.sort();
            ky.sort();
            assert_eq!(kx, ky, "{path}: keys");
            for k in x.keys() {
                close(&x[k], &y[k], &format!("{path}.{k}"));
            }
        }
        (Value::Array(x), Value::Array(y)) => {
            assert_eq!(x.len(), y.len(), "{path}: length");
            for (i, (p, q)) in x.iter().zip(y).enumerate() {
                close(p, q, &format!("{path}[{i}]"));
            }
        }
        _ => assert_eq!(a, b, "{path}"),
    }
}

const OURS: &str = "me@example.com";

fn run_git(repo: &std::path::Path, args: &[&str], date: Option<&str>) {
    run_git_as(repo, args, date, OURS)
}

fn run_git_as(repo: &std::path::Path, args: &[&str], date: Option<&str>, author: &str) {
    let mut c = std::process::Command::new("git");
    c.current_dir(repo)
        .args(args)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", author)
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t");
    if let Some(d) = date {
        c.env("GIT_AUTHOR_DATE", d).env("GIT_COMMITTER_DATE", d);
    }
    let out = c.output().unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The repository of fixtures/hourly/git-recipe.json.
fn build_recipe(repo: &std::path::Path) {
    let recipe: Value =
        serde_json::from_str(&fs::read_to_string(fixture().join("git-recipe.json")).unwrap())
            .unwrap();
    run_git(repo, &["init", "-q", "-b", "main"], None);
    run_git(repo, &["config", "core.autocrlf", "false"], None);
    let (mut branches, mut cur) = (vec!["main".to_string()], "main".to_string());
    for c in recipe["commits"].as_array().unwrap() {
        let b = c["branch"].as_str().unwrap().to_string();
        if !branches.contains(&b) {
            run_git(repo, &["checkout", "-q", "-b", &b], None);
            branches.push(b.clone());
        } else if b != cur {
            run_git(repo, &["checkout", "-q", &b], None);
        }
        cur = b;
        for (path, spec) in c["write"].as_object().unwrap() {
            let p = repo.join(path);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            let (prefix, n) = (spec[0].as_str().unwrap(), spec[1].as_u64().unwrap());
            fs::write(
                &p,
                (0..n)
                    .map(|i| format!("{prefix} {i}\n"))
                    .collect::<String>(),
            )
            .unwrap();
        }
        for path in c
            .get("remove")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            fs::remove_file(repo.join(path.as_str().unwrap())).unwrap();
        }
        run_git(repo, &["add", "-A"], None);
        run_git_as(
            repo,
            &["commit", "-q", "-m", c["message"].as_str().unwrap()],
            c["date"].as_str(),
            c["author"].as_str().unwrap_or(OURS),
        );
    }
}

fn recipe_repo() -> (Temp, PathBuf) {
    let t = Temp::new("git");
    let repo = t.0.join("repo");
    fs::create_dir_all(&repo).unwrap();
    build_recipe(&repo);
    (t, repo)
}

fn day_coded_json(d: &std::collections::BTreeMap<(chrono::NaiveDate, String), u64>) -> Value {
    Value::Array(
        d.iter()
            .map(|((day, a), n)| serde_json::json!([day.to_string(), a, n]))
            .collect(),
    )
}

/// The commits of the fixture's authors from `since` on.
fn git_commits(repos: &[PathBuf], since: DateTime<Utc>) -> Vec<gitlines::Commit> {
    let authors = crate::git::authors(&gitlines::config(&fixture()));
    let scope = gitlines::Scope::Everywhere;
    gitlines::commits(repos, scope, &authors, since, until())
}

#[test]
fn git_figures_match_the_independent_ones() {
    let (_t, repo) = recipe_repo();
    let e = expected();
    let repos = [repo];
    let week = until() - Duration::hours(168);
    let all = git_commits(&repos, week);
    for (key, hours) in [("git_24h", 24), ("git_7d", 168)] {
        let w = gitlines::window(&all, until() - Duration::hours(hours), until());
        same(&w, &e[key], key);
    }
    let coded = gitlines::landed_by_day(&repos, "2026-12-17".parse().unwrap(), 14);
    same(&day_coded_json(&coded), &e["day_coded"], "day_coded");
    // a repo that is not one, and a root that is not a repo: nothing, no repos
    let plain = Temp::new("plain");
    assert!(git_commits(std::slice::from_ref(&plain.0), week).is_empty());
    assert!(gitlines::line_repos(&fixture()).is_empty());
}

/// The non-ranking value figures aeon shares with the independent reckoning: committed
/// dollars per agent and the totals: no ranking in Aeon.
const SHARED: [&str; 5] = ["used", "partial", "budget", "per_task", "tokens_per_line"];

fn value_json(v: &Value) -> Value {
    let mut out = serde_json::Map::new();
    for k in SHARED {
        out.insert(k.into(), v[k].clone());
    }
    out["tokens_per_line"]
        .as_object_mut()
        .unwrap()
        .remove("cached");
    let agents: serde_json::Map<String, Value> = v["agents"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(a, f)| (a.clone(), serde_json::json!([f["usd"], f["exact"]])))
        .collect();
    out.insert("agents".into(), Value::Object(agents));
    Value::Object(out)
}

/// The independent reckoning leaves cached reads out of market $ per line; Aeon
/// prices them at the cache-read rate. Check that one difference,
/// then keep only the shared figures.
fn cache_priced(v: &Value, e: &Value) -> Value {
    let m = value::market(&fixture()).unwrap();
    let rate_in = m["in"].as_f64().unwrap();
    let cached = v["tokens_per_line"]["cached"].as_f64().unwrap();
    assert!(cached > 0.0, "the fixture has cached reads");
    let (old, new) = (
        e["market_per_line"].as_f64().unwrap(),
        v["market_per_line"].as_f64().unwrap(),
    );
    let want = old + cached * rate_in * crate::ledger::cost::CACHE_READ_FRACTION;
    assert!((new - want).abs() <= 1e-12 * want.abs(), "{new} != {want}");
    let mut out = serde_json::Map::new();
    for k in SHARED {
        out.insert(k.into(), e[k].clone());
    }
    let agents: serde_json::Map<String, Value> = e["agents"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(a, f)| (a.clone(), serde_json::json!([f[2], f[3]])))
        .collect();
    out.insert("agents".into(), Value::Object(agents));
    Value::Object(out)
}

/// No ranking in aeon: no podium, σ, z, value % or value ratio anywhere in
/// the value figures.
fn assert_no_ranking(v: &Value) {
    let text = v.to_string();
    for key in [
        "\"podium\"",
        "\"rank\"",
        "\"z\"",
        "\"pct\"",
        "\"sigma",
        "\"ratio",
        "\"bar\"",
        "\"value_ratio\"",
    ] {
        assert!(!text.contains(key), "ranking key {key} in {text}");
    }
}

#[test]
fn accepted_cost_excludes_since_without_run_id() {
    check_accepted_cost_window(false);
}

#[test]
fn accepted_cost_excludes_since_with_run_id() {
    check_accepted_cost_window(true);
}

fn check_accepted_cost_window(with_run_id: bool) {
    use serde_json::json;
    let since = until() - Duration::days(1);
    let mut records = Vec::new();
    for (task, offset, usd) in [("before", -1, 10), ("at", 0, 2), ("after", 1, 4)] {
        let ts = (since + Duration::seconds(offset)).to_rfc3339();
        let mut end = json!({
            "event":"task-end", "ts":ts, "agent":"Codex", "task":task, "usd":usd
        });
        if with_run_id {
            end["run_id"] = json!(task);
            records.push(end);
            records.push(json!({
                "event":"outcome", "ts":ts, "run_id":task, "result":"landed"
            }));
        } else {
            end["result"] = json!("landed");
            records.push(end);
        }
    }
    let report = value::facts(
        &fixture(),
        &records,
        day(),
        (since, until()),
        0,
        &Default::default(),
        None,
    );
    let agent = &report["accepted_cost"]["Codex"];
    assert_eq!(agent["usd"], 4.0);
    assert_eq!(agent["accepted_tasks"], 1);
    assert_eq!(agent["usd_per_accepted_task"], 4.0);
}

#[test]
fn accepted_cost_by_agent_and_model() {
    use serde_json::json;
    let mut records = vec![
        json!({"event":"start","run_id":"a","agent":"codex","model":"one","task":"T1"}),
        json!({"event":"end","run_id":"a","cost_usd":3}),
        json!({"event":"outcome","run_id":"a","result":"landed","landed_added":6,"landed_removed":2}),
        json!({"event":"end","run_id":"b","agent":"Codex","model":"one","task":"T2","cost_usd":1}),
        json!({"event":"outcome","run_id":"b","result":"dropped","landed_added":100}),
        json!({"event":"flag","run_id":"b","flag":"spend_cap"}),
        json!({"event":"end","run_id":"c","agent":"Codex","model":"two","task":"T3","usd":2}),
        json!({"event":"flag","run_id":"c","flag":"daily_cap","ts":"2026-12-16T18:00:00Z"}),
    ];
    for record in &mut records {
        if record["ts"].is_null() {
            record["ts"] = json!("2026-12-17T18:00:00Z");
        }
    }
    let report = |records: &[Value]| {
        value::facts(
            &fixture(),
            records,
            day(),
            (until() - Duration::days(1), until()),
            0,
            &Default::default(),
            None,
        )["accepted_cost"]
            .clone()
    };
    let rows = report(&records);
    let agent = &rows["Codex"];
    assert_eq!(agent["usd_per_accepted_task"], 6.0);
    assert_eq!(agent["usd_per_landed_line"], 0.75);
    let one = &agent["models"]["one"];
    assert_eq!(one["usd_per_accepted_task"], 4.0);
    assert_eq!(one["usd_per_landed_line"], 0.5);
    assert_eq!(one["spend_cap_reached"], true);
    let two = &agent["models"]["two"];
    assert_eq!(two["accepted_tasks"], 0);
    assert!(two["usd_per_accepted_task"].is_null());
    assert!(two["usd_per_landed_line"].is_null());
    assert_eq!(two["daily_cap_reached"], false);

    records[3]["cost_usd"] = Value::Null;
    records[7]["ts"] = json!("2026-12-17T17:00:00Z");
    let rows = report(&records);
    let agent = &rows["Codex"];
    assert_eq!(agent["daily_cap_reached"], true);
    assert!(agent["usd"].is_null());
    assert!(agent["models"]["one"]["usd_per_accepted_task"].is_null());
    assert!(agent["models"]["one"]["usd_per_landed_line"].is_null());
    assert_eq!(agent["models"]["two"]["usd"], 2.0);
}

#[test]
fn value_matches_the_independent_one() {
    let (_t, repo) = recipe_repo();
    let e = expected();
    let recs = read_records(&fixture()).unwrap().unwrap();
    let since = until() - Duration::hours(24);
    let w = gitlines::window(&git_commits(&[repo], since), since, until());
    let coded: std::collections::BTreeMap<String, u64> = w["coded_lines"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.as_u64().unwrap()))
        .collect();
    let landed = window(&recs, since, until())["landed"].as_u64().unwrap();
    let figs = &e["ledger_figures"];
    for (key, led) in [("value", Some(figs)), ("value_no_ledger", None)] {
        let v = value::facts(
            &fixture(),
            &recs,
            day(),
            (since, until()),
            landed,
            &coded,
            led,
        );
        close(&value_json(&v), &cache_priced(&v, &e[key]), key);
    }
    let v = value::facts(
        &fixture(),
        &recs,
        day(),
        (since, until()),
        landed,
        &coded,
        Some(figs),
    );
    let costs = &v["accepted_cost"];
    assert_eq!(costs["Codex"]["accepted_tasks"], 1);
    assert!(costs["Codex"]["usd"].is_null());
    assert_eq!(costs["Claude"]["accepted_tasks"], 0); // done, not landed
    // Gemini's verdict is in the window but the landing is after it.
    assert_eq!(costs["Gemini-AG"]["accepted_tasks"], 0);
    assert_eq!(costs["Gemini-AG"]["models"]["unknown"]["usd"], 1.5);
    assert_no_ranking(&v);
    assert_eq!(v["market"]["date"], "2026-12-17");
}

#[test]
fn plans_are_read_from_their_table() {
    let text = fs::read_to_string(crate::store::config(fixture(), "plans.md")).unwrap();
    let plans = value::read_plans(&text);
    let names: Vec<_> = plans.iter().map(|p| p.0.as_str()).collect();
    assert_eq!(
        names,
        [
            "Claude",
            "Codex",
            "Grok",
            "Gemini-AG",
            "Cursor",
            "DeepSeek-OR",
            "GLM-OR",
            "Nemotron-OR"
        ]
    );
    let grok = &plans[2].1;
    assert_eq!(grok.price, Some(30.0));
    assert!(plans[4].1.shared && plans[4].1.price.is_none());
    assert_eq!(value::kind(&plans[5].1), "deposit");
    assert_eq!(value::kind(&plans[6].1), "free");
    assert_eq!(
        value::dropped(&text).into_iter().collect::<Vec<_>>(),
        ["Nemotron-OR"]
    );
}

#[test]
fn pace_chart_matches_the_independent_one() {
    let recs = read_records(&fixture()).unwrap().unwrap();
    // Compare subscription data with the historical chart. The deposit is
    // no longer a quota pool and must not have a reset or series.
    let mut subscriptions = expected()["pace_chart"].clone();
    for key in ["models", "series", "starts"] {
        subscriptions[key]
            .as_object_mut()
            .unwrap()
            .remove("OpenRouter");
    }
    subscriptions["resets"] = serde_json::json!(
        "Resets (UTC): Codex 12-19 16:00 · Grok CLI 12-22 08:42 · Gemini-GPT 12-20 00:00."
    );
    close(&pace::chart(&recs, until()), &subscriptions, "pace_chart");
    assert_eq!(pace::pretty_model("claude-opus-5-5"), "Opus 5.5");
    assert_eq!(
        pace::pretty_model("openrouter/qwen/qwen3.8-flash"),
        "qwen3.8-flash"
    );
    assert_eq!(pace::g(71.42857), "71.4286");
    assert_eq!(pace::g(15.0), "15");
    // The band is 8 points for Grok, 5 for the rest (gap -6.6 at t=2)
    assert!(pace::line("Grok", &serde_json::json!(22), 2.0, None).contains("-6.6 inside band"));
    assert!(pace::line("Codex", &serde_json::json!(22), 2.0, None).contains("-6.6 behind"));
    assert_eq!(pace::g(-32.9), "-32.9");
}

#[test]
fn hourly_document_carries_git_value_and_pace() {
    let (_t, repo) = recipe_repo();
    let d = hourly::document_with(&fixture(), day(), until(), &[repo]).unwrap();
    let e = expected();
    assert_eq!(d["not_ported"], serde_json::json!([]));
    same(
        &d["cover"]["commits"],
        &e["git_24h"]["commits"],
        "cover commits",
    );
    same(
        &d["weekly"]["lines_added"],
        &e["git_7d"]["added"],
        "weekly added",
    );
    assert!(d["git"]["stale_since"].is_null());
    let rows = d["by_agent"]["rows"].as_array().unwrap();
    let codex = rows.iter().find(|r| r["agent"] == "Codex").unwrap();
    // c4 and u2 (an upstream author's commit, tagged Codex, still Codex's)
    assert_eq!(codex["commits"], e["git_24h"]["git_agents"]["Codex"][0]);
    assert_eq!(codex["commits"], 2);
    assert_eq!(codex["coded_lines"], 24);
    assert_eq!(d["git"]["source_paths_only"], true);
    // u1 (dev@wpt.org, untagged): a commit, nobody's lines
    let claude = rows.iter().find(|r| r["agent"] == "Claude").unwrap();
    assert_eq!(
        claude["lines_added"],
        e["git_24h"]["git_agents"]["Claude"][1]
    );
    assert_eq!(claude["lines_added"], 11);
    assert!(
        d["value"]["committed"]["used"].is_number() || d["value"]["committed"]["used"].is_null()
    );
    assert_no_ranking(&d["value"]);
    let html = hourly::Hourly.html(&d).unwrap();
    for word in ["podium", "σ", "<th>z</th>", "<th>ratio</th>"] {
        assert!(!html.contains(word), "ranking {word:?} on the hourly page");
    }
    assert_eq!(d["value"]["missing"], "records.db");
    assert!(d["pacing"]["chart"]["lines"].as_array().unwrap().len() == 5);
    // no repos: the git figures are null and named missing, never zero
    let d = hourly::document_with(&fixture(), day(), until(), &[]).unwrap();
    assert!(d["cover"]["commits"].is_null());
    assert_eq!(d["git"]["missing"], "git repos");
    assert_eq!(d["value"]["missing"], "records.db, git repos");
}

/// A run whose cost stands in its end, in the balance after it and in a
/// correction costs one of them in every report.
#[test]
fn every_report_counts_a_run_once_and_as_corrected() {
    use serde_json::json;
    let t = Temp::new("once");
    let records = [
        json!({"ts":"2026-12-16T00:00:00Z","event":"balance","usd_remaining":60,"note":"opening"}),
        json!({"ts":"2026-12-16T12:00:00Z","event":"balance","usd_remaining":40,"note":"deposit"}),
        json!({"ts":"2026-12-17T10:00:00Z","event":"start","run_id":"r","agent":"GLM-OR"}),
        json!({"ts":"2026-12-17T11:00:00Z","event":"end","run_id":"r","agent":"GLM-OR","cost_usd":7}),
        json!({"ts":"2026-12-17T11:01:00Z","event":"balance","run_id":"r","agent":"GLM-OR","cost_usd":7}),
        json!({"ts":"2026-12-19T11:00:00Z","event":"correction","run_id":"r","cost_usd":9}),
    ];
    let text: String = records.iter().map(|r| format!("{r}\n")).collect();
    for dir in [
        crate::store::ledger_dir(&t.0),
        crate::store::config_dir(&t.0),
    ] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(crate::store::records_file(&t.0), text).unwrap();
    let plans = "| Agent | Role | Price | Period |\n| GLM | coder | $40 | prepaid |\n";
    fs::write(crate::store::config(&t.0, "plans.md"), plans).unwrap();
    let d = document(&t.0, day(), until()).unwrap();
    assert_eq!(
        (&d["cover"]["usd"], &d["weekly"]["usd"]),
        (&json!(9.), &json!(9.))
    );
    assert_eq!(d["value"]["committed"]["agents"]["GLM-OR"]["usd"], 9.);
    assert_eq!(row(&weekly_doc(&t.0), "by_agent", "GLM-OR")["usd"], 9.);
    let agent = agent_doc(&t.0, "GLM-OR").unwrap();
    assert_eq!(
        (&agent["runs"][0]["usd"], &agent["totals"]["usd"]),
        (&json!(9.), &json!(9.))
    );
    // The chart counts from the money paid in last, whatever its note says.
    let records = read_records(&t.0).unwrap().unwrap();
    let (series, starts) = pace::current_week(&records, until());
    assert_eq!(
        starts["OpenRouter"].to_rfc3339(),
        "2026-12-16T12:00:00+00:00"
    );
    assert_eq!(series["OpenRouter"].last().unwrap().1, 22.5);
    assert_eq!(
        pace::models(&records, &starts)["OpenRouter"],
        "GLM-OR · $9.00 of $40.00"
    );
}

// The weekly report on fixtures/weekly-ledger.jsonl, DAY 2026-12-17
// (ISO week 2026-W51 from Monday 2026-12-14, UTC).
fn weekly_root() -> Temp {
    let t = Temp::new("weekly");
    fs::create_dir_all(crate::store::ledger_dir(&t.0)).unwrap();
    let src =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/report/fixtures/weekly-ledger.jsonl");
    fs::copy(src, crate::store::ledger_dir(&t.0).join("w.jsonl")).unwrap();
    t
}
fn weekly_doc(root: &std::path::Path) -> Value {
    find("weekly")
        .unwrap()
        .data(root, Some("2026-12-17".parse().unwrap()))
        .unwrap()
}
fn row<'a>(d: &'a Value, sect: &str, agent: &str) -> &'a Value {
    d[sect]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["agent"] == agent)
        .unwrap_or_else(|| panic!("{sect}: no row {agent}"))
}

#[test]
fn weekly_window_is_the_iso_week_to_day() {
    let t = weekly_root();
    let d = weekly_doc(&t.0);
    assert_eq!(d["schema_version"], 1);
    assert_eq!(d["date"], "2026-12-17");
    assert_eq!(d["week"]["iso_week"], "2026-W51");
    assert_eq!(d["week"]["since"], "2026-12-14T00:00:00Z");
    assert_eq!(d["week"]["until"], "2026-12-18T00:00:00Z");
    assert_eq!(
        weekly::monday("2026-12-20".parse().unwrap()).to_string(),
        "2026-12-14"
    );
    assert_eq!(
        weekly::monday("2026-12-14".parse().unwrap()).to_string(),
        "2026-12-14"
    );
}

#[test]
fn weekly_per_agent_figures() {
    let t = weekly_root();
    let d = weekly_doc(&t.0);
    let c = row(&d, "by_agent", "Codex");
    assert_eq!(c["landed"], 2);
    assert_eq!(c["lines"].as_f64(), Some(400.0));
    assert_eq!(c["usd"].as_f64(), Some(4.0));
    assert_eq!(c["usd_per_task"].as_f64(), Some(2.0));
    assert_eq!(c["usd_per_line"].as_f64(), Some(0.01));
    let g = row(&d, "by_agent", "Gemini-AG");
    assert_eq!(
        (g["landed"].as_u64(), g["failed"].as_u64()),
        (Some(0), Some(1))
    );
    assert!(g["lines"].is_null() && g["usd_per_task"].is_null() && g["usd_per_line"].is_null());
    assert_eq!(g["usd"].as_f64(), Some(3.0));
    let w = &d["week"];
    assert_eq!(
        (w["landed"].as_u64(), w["failed"].as_u64()),
        (Some(4), Some(1))
    );
    assert_eq!(w["usd"].as_f64(), Some(7.0));
    assert_eq!(w["lines"].as_f64(), Some(400.0));
    assert_eq!(w["usd_per_task"].as_f64(), Some(1.75));
    assert_eq!(w["usd_per_line"].as_f64(), Some(0.0175));
    assert!(w["stale_since"].is_null());
}

#[test]
fn weekly_pace_against_the_even_line() {
    let t = weekly_root();
    let d = weekly_doc(&t.0);
    let p = row(&d, "pacing", "Claude");
    assert_eq!(p["pct"].as_f64(), Some(60.0));
    assert_eq!(p["even"].as_f64(), Some(50.0));
    assert_eq!(p["gap"].as_f64(), Some(10.0));
    assert_eq!(weekly::even(9.0), 100.0);
}

#[test]
fn weekly_stale_without_ledger_and_listed() {
    let t = Temp::new("weekly-empty");
    let d = weekly_doc(&t.0);
    for k in ["week", "by_agent", "pacing"] {
        assert_eq!(d[k]["stale_since"], "2026-12-18T00:00:00Z", "{k}");
        assert_eq!(d[k]["missing"], "records/*.jsonl", "{k}");
    }
    assert!(list().lines().any(|l| l.starts_with("weekly\t")));
    let h = find("weekly")
        .unwrap()
        .html(&weekly_doc(&weekly_root().0))
        .unwrap();
    assert!(h.contains("2026-W51") && h.contains("Codex") && !h.contains("<script"));
}

// The `agent` report.
fn agent_root() -> Temp {
    let t = Temp::new("agent");
    fs::create_dir_all(crate::store::ledger_dir(&t.0)).unwrap();
    let src =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/report/fixtures/agent-ledger.jsonl");
    fs::copy(src, crate::store::ledger_dir(&t.0).join("a.jsonl")).unwrap();
    t
}
fn agent_doc(root: &std::path::Path, who: &str) -> Result<Value, String> {
    find(&format!("agent@{who}"))
        .unwrap()
        .data(root, Some("2026-12-17".parse().unwrap()))
}

#[test]
fn agent_runs_and_totals() {
    let t = agent_root();
    let d = agent_doc(&t.0, "codex").unwrap();
    assert_eq!(d["schema_version"], 1);
    assert_eq!(d["report"], "agent");
    assert_eq!(d["agent"], "Codex");
    let runs = d["runs"].as_array().unwrap();
    let ids: Vec<_> = runs.iter().map(|r| r["run_id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["c1", "c2", "c3"]);
    assert_eq!(runs[0]["verdict"], "done");
    assert_eq!(runs[0]["outcome"], "landed");
    assert_eq!(runs[0]["lines"].as_f64(), Some(120.0));
    assert_eq!(runs[1]["exit"], 1);
    assert_eq!(runs[1]["outcome"], "failed");
    assert_eq!(runs[2]["role"], "tester");
    assert_eq!(runs[2]["lines"].as_f64(), Some(10.0));
    assert_eq!(runs[2]["usd"].as_f64(), Some(2.0));
    let s = &d["totals"];
    assert_eq!(s["runs"], 3);
    assert_eq!(s["landed"], 2);
    assert_eq!(s["failed"], 1);
    assert_eq!(s["lines"].as_f64(), Some(130.0));
    assert_eq!(s["usd"].as_f64(), Some(6.0));
    assert_eq!(s["usd_per_task"].as_f64(), Some(3.0));
    assert_eq!(s["usd_per_line"].as_f64(), Some(6.0 / 130.0));
    assert_eq!(s["verdicts"]["done"], 1);
    assert_eq!(s["verdicts"]["not_done"], 1);
    let k = agent_doc(&t.0, "Claude").unwrap();
    assert_eq!(k["totals"]["runs"], 1);
    assert_eq!(k["totals"]["lines"].as_f64(), Some(500.0));
}

#[test]
fn agent_profile_by_role() {
    let t = agent_root();
    let d = agent_doc(&t.0, "Codex").unwrap();
    assert_eq!(d["profile_scope"], "all ledger records");
    // "codex" and "Codex" are one agent (names::agent_name)
    let ps = d["profile"].as_array().unwrap();
    assert_eq!(ps.len(), 1);
    let p = ps.iter().find(|p| p["agent"] == "Codex").unwrap();
    assert_eq!(p["model"], "gpt-x");
    assert_eq!(p["roles"]["coder"]["n"], 3); // c1 ("codex"), c2 and c9 (not day-bounded)
    assert_eq!(p["roles"]["coder"]["landed"], 1);
    assert_eq!(p["roles"]["tester"]["n"], 1);
    assert!(p.get("strongest").is_some() && p.get("weakest").is_some());
}

#[test]
fn agent_unknown_and_args() {
    let t = agent_root();
    let root = t.0.to_str().unwrap();
    let a = |w: &[&str]| parse(&w.iter().map(OsString::from).collect::<Vec<_>>());
    let e = a(&["agent", "json", "--agent", "Nobody", "--root", root]).unwrap_err();
    assert!(e.contains("no agent Nobody") && e.contains("Codex"), "{e}");
    assert!(
        agent_doc(&t.0, "Nobody")
            .unwrap_err()
            .contains("no agent Nobody")
    );
    assert!(a(&["agent", "json", "--root", root]).is_err());
    assert!(a(&["weekly", "--agent", "Codex"]).is_err());
    assert_eq!(
        a(&["agent", "--agent", "codex", "--root", root]),
        Ok(Invocation::Show {
            name: "agent@Codex".into(),
            format: Format::Default,
            root: root.into(),
            day: None,
            of: Of::All,
        })
    );
    assert!(list().lines().any(|l| l.starts_with("agent\t")));
    let out = render(
        "agent@Codex",
        &t.0,
        Some("2026-12-17".parse().unwrap()),
        Format::Json,
    )
    .unwrap();
    assert!(out.contains("\"c3\""));
}

#[test]
fn agent_html_is_plain() {
    let t = agent_root();
    let r = find("agent@Codex").unwrap();
    let h = r.html(&agent_doc(&t.0, "Codex").unwrap()).unwrap();
    assert!(h.starts_with("<!DOCTYPE html>") && !h.contains("<script"));
    assert!(h.contains("Codex") && h.contains("A3") && h.contains("tester"));
}

/// A file over 1 MB at its commit is not a source line, by size alone.
#[test]
fn git_lines_skip_files_over_one_megabyte() {
    let t = Temp::new("big");
    let repo = t.0.join("repo");
    fs::create_dir_all(&repo).unwrap();
    run_git(&repo, &["init", "-q", "-b", "main"], None);
    run_git(&repo, &["config", "core.autocrlf", "false"], None);
    let line = "x".repeat(99) + "\n";
    fs::write(repo.join("big.rs"), line.repeat(11_000)).unwrap(); // 1.1 MB, 11,000 lines
    fs::write(repo.join("small.rs"), line.repeat(7)).unwrap();
    run_git(&repo, &["add", "-A"], None);
    run_git(
        &repo,
        &["commit", "-q", "-m", "c\n\nCoded-By: Codex"],
        Some("2026-12-17T12:00:00Z"),
    );
    fs::remove_file(repo.join("big.rs")).unwrap();
    run_git(&repo, &["add", "-A"], None);
    run_git(
        &repo,
        &["commit", "-q", "-m", "d\n\nCoded-By: Codex"],
        Some("2026-12-17T13:00:00Z"),
    );
    let since = until() - Duration::hours(24);
    let w = gitlines::window(&git_commits(&[repo], since), since, until());
    assert_eq!(w["added"], 7, "{w}");
    assert_eq!(
        w["removed"], 0,
        "the deleted big file is still over 1 MB: {w}"
    );
    assert_eq!(w["coded_lines"]["Codex"], 7);
}

/// By_agent (24 h) and by_agent_7d never list a run with no agent;
/// such records are counted under `unattributed`.
#[test]
fn by_agent_has_seven_days_and_no_unknown_agent() {
    let doc = hourly::document_with(&fixture(), day(), until(), &[]).unwrap();
    let e = expected();
    for (key, w) in [("by_agent", "last_24h"), ("by_agent_7d", "last_7d")] {
        let sec = &doc[key];
        let rows = sec["rows"].as_array().unwrap();
        let names: Vec<&str> = rows.iter().map(|r| r["agent"].as_str().unwrap()).collect();
        for bad in ["?", "(unknown)", ""] {
            assert!(!names.contains(&bad), "{key}: {names:?}");
        }
        // every named agent of the window is a row with its figures
        for (a, f) in e[w]["agents"].as_object().unwrap() {
            if a == "?" {
                let u = &sec["unattributed"];
                assert_eq!(u["failed"], f["failed"], "{key}");
                assert_eq!(u["landed"], f["landed"], "{key}");
                close(&u["usd"], &f["usd"], key);
                continue;
            }
            let row = rows
                .iter()
                .find(|r| r["agent"] == a.as_str())
                .unwrap_or_else(|| panic!("{key} {a}"));
            for k in ["landed", "failed", "blocked"] {
                assert_eq!(row[k], f[k], "{key} {a} {k}");
            }
            close(&row["usd"], &f["usd"], key);
        }
    }
    assert_eq!(doc["by_agent"]["window"], "24h");
    assert_eq!(doc["by_agent_7d"]["window"], "7d");
    assert_eq!(doc["by_agent_7d"]["since"], "2026-12-10T18:00:00Z");
    // the agent of a verdict without one comes from its run's start (r4: Gemini-AG)
    let gem = doc["by_agent"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["agent"] == "Gemini-AG")
        .unwrap();
    assert_eq!(gem["rating"], 5.0);
}

/// Records of three agents.
fn roster_fixture(t: &Temp) -> crate::profile::Inputs {
    fs::create_dir_all(crate::store::ledger_dir(&t.0)).unwrap();
    fs::create_dir_all(t.0.join("briefs")).unwrap();
    let mut l = String::new();
    for (i, agent) in ["Codex", "nemotron", "NemotronVL-OR"].iter().enumerate() {
        l += &format!(
            "{{\"event\":\"start\",\"run_id\":\"r{i}\",\"agent\":\"{agent}\",\"model\":\"m{i}\",\"task\":\"T1\"}}\n\
             {{\"event\":\"end\",\"run_id\":\"r{i}\",\"agent\":\"{agent}\",\"model\":\"m{i}\",\"task\":\"T1\",\"wall_s\":60}}\n\
             {{\"event\":\"outcome\",\"run_id\":\"r{i}\",\"result\":\"landed\"}}\n"
        );
    }
    fs::write(crate::store::ledger_dir(&t.0).join("day.jsonl"), l).unwrap();
    crate::profile::Inputs {
        ledger: crate::store::ledger_dir(&t.0),
        benchmarks: t.0.join("benchmarks"),
    }
}

fn profile_agents(v: &Value) -> Vec<String> {
    v["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["agent"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn profile_export_drops_retired_agents() {
    let t = Temp::new("roster");
    let inp = roster_fixture(&t);
    let build = |agent, retired: &[&str]| {
        let v = crate::profile::build_with(&inp, agent, retired).unwrap();
        (profile_agents(&v), v["brief"].to_string())
    };
    let all = ["Codex", "Nemotron-OR", "NemotronVL-OR"];
    assert_eq!(build(None, &[]).0, all, "none is left out unasked");
    let (agents, heat) = build(None, &["nemotron", "NemotronVL-OR"]);
    assert_eq!(agents, ["Codex"]);
    assert!(!heat.contains("Nemotron"), "{heat}");
    // History stays readable for who asks for the agent.
    assert_eq!(build(Some("nemotron"), &["Nemotron-OR"]).0, ["Nemotron-OR"]);
}

/// A run that exited 0 two hours ago or more with no verdict or
/// outcome is listed on the cover; reviewed, failed, young or older-than-a-week
/// runs are not, and a run is listed once.
#[test]
fn cover_lists_finished_unreviewed_runs() {
    let end = |rid: &str, ts: &str, exit: i64| {
        serde_json::json!({"event": "end", "run_id": rid, "ts": ts, "exit": exit,
                           "agent": "Codex", "task": format!("T-{rid}")})
    };
    let records = vec![
        end("old", "2026-12-17T15:59:00Z", 0),
        end("old", "2026-12-17T15:59:30Z", 0),
        end("edge", "2026-12-17T16:00:00Z", 0),
        end("young", "2026-12-17T16:00:01Z", 0),
        end("failed", "2026-12-17T10:00:00Z", 1),
        end("judged", "2026-12-17T10:00:00Z", 0),
        serde_json::json!({"event": "verdict", "run_id": "judged", "ts": "2026-12-17T11:00:00Z"}),
        end("landed", "2026-12-17T10:00:00Z", 0),
        serde_json::json!({"event": "outcome", "run_id": "landed", "ts": "2026-12-17T11:00:00Z"}),
        end("stale", "2026-12-10T17:59:59Z", 0),
    ];
    let got = hourly::unreviewed(&records, until());
    let ids: Vec<&str> = got.iter().map(|r| r["run_id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["old", "edge"]);
    assert_eq!(got[1]["hours"], 2);
    assert_eq!(got[0]["task"], "T-old");
}

/// The BUILT hourly cover carries the finished-unreviewed runs
/// (oldest first, once each); reviewed, failed, running and young runs are absent.
#[test]
fn built_cover_lists_finished_unreviewed_runs() {
    let t = Temp::new("unreviewed-cover");
    fs::create_dir_all(crate::store::ledger_dir(&t.0)).unwrap();
    let end = |rid: &str, ts: &str, exit: i64| {
        format!(
            "{{\"event\":\"end\",\"run_id\":\"{rid}\",\"ts\":\"{ts}\",\"exit\":{exit},\"agent\":\"Codex\",\"task\":\"T-{rid}\"}}\n"
        )
    };
    let mut l = String::new();
    l += &end("b", "2026-12-17T12:00:00Z", 0);
    l += &end("a", "2026-12-17T09:00:00Z", 0);
    l += &end("a", "2026-12-17T09:30:00Z", 0);
    l += &end("young", "2026-12-17T17:00:00Z", 0);
    l += &end("failed", "2026-12-17T10:00:00Z", 1);
    l += &end("judged", "2026-12-17T10:00:00Z", 0);
    l += "{\"event\":\"verdict\",\"run_id\":\"judged\",\"ts\":\"2026-12-17T11:00:00Z\"}\n";
    l += "{\"event\":\"start\",\"run_id\":\"running\",\"ts\":\"2026-12-17T08:00:00Z\",\"agent\":\"Codex\"}\n";
    fs::write(crate::store::ledger_dir(&t.0).join("day.jsonl"), l).unwrap();
    let d = document(&t.0, day(), until()).unwrap();
    let got = d["cover"]["unreviewed"]
        .as_array()
        .expect("cover.unreviewed");
    let ids: Vec<&str> = got.iter().map(|r| r["run_id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["a", "b"]);
    assert_eq!(got[0]["task"], "T-a");
    assert_eq!(got[0]["agent"], "Codex");
    assert_eq!(got[1]["hours"], 6);
}

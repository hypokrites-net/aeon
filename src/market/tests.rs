// SPDX-License-Identifier: BSD-3-Clause
use super::*;

#[test]
fn terminal_and_metr_saved_copies() {
    let map = json!({"m":{"terminal_bench":{"agent":"Shell","model":"M-2"},"metr":"M-2"}});
    type Lookup = fn(&Path, NaiveDate, &Value, &str) -> BenchmarkLookup;
    for (lookup, first, value, date) in [
        (terminal_bench::lookup as Lookup, 0.01, 0.85, "2026-01-02"),
        (metr::lookup, 120.5, 155., "2025-11-01"),
    ] {
        let read =
            |day: &str, map: &Value| lookup(Path::new(FIXTURES), day.parse().unwrap(), map, "m");
        assert_eq!(read("2026-01-01", &map).score.unwrap().value, first);
        let latest = read("2026-01-04", &map);
        assert_eq!(latest.flags.len(), 2);
        assert!(latest.flags[0].contains("changed layout"));
        assert!(latest.flags[1].contains("out of range"));
        assert_eq!(
            latest.score.unwrap(),
            BenchmarkScore {
                model: "m".into(),
                date: date.parse().unwrap(),
                value
            }
        );
        let near =
            json!({"m":{"terminal_bench":{"agent":"Shell","model":"M-2-mini"},"metr":"M-2-mini"}});
        assert!(read("2026-01-02", &near).score.is_none());
        assert!(read("2026-01-02", &json!({})).score.is_none());
    }
}

const FIXTURES: &str = "tests/fixtures/market";
fn ingest(m: &mut Market, s: &dyn Source, name: &str) {
    let path = Path::new(FIXTURES).join(name);
    m.ingest(s, s.fetch(Some(&path)));
}
#[test]
fn standard_rate() {
    let mut m = Market::default();
    ingest(&mut m, &litellm::Table, "litellm.json");
    let p = &m.prices["anthropic/claude-sonnet-4.6"].1;
    assert_eq!((p.input, p.output, p.standard()), (3., 15., 18.));
}
#[test]
fn weighted_rate() {
    let mut m = Market::default();
    ingest(&mut m, &openrouter::List, "openrouter.json");
    let v = m.snapshot("2026-12-16").unwrap();
    assert_eq!(v["models"], json!(["openai/gpt-5.4", "x-ai/grok-4.7"]));
    assert_eq!(v["range"], json!([7.5, 15.0]));
    assert_eq!(v["standard"], 10.);
    assert_eq!(v["in"], 2e-6);
    assert_eq!(v["out"], 8e-6);
}
#[test]
fn rejects_bad_prices() {
    let mut m = Market::default();
    ingest(&mut m, &openrouter::List, "invalid.json");
    assert!(m.snapshot("2026-12-16").is_none());
    let flags = m.reports[0]["flags"].to_string();
    for problem in ["out of range", "changed layout", "duplicate"] {
        assert!(flags.contains(problem))
    }
    ingest(&mut m, &pages::openai::Page, "changed.txt");
    assert!(
        m.reports[1]["flags"][0]
            .as_str()
            .unwrap()
            .contains("changed layout")
    );
    assert!(m.prices.is_empty());
}
#[test]
fn pages_and_limits() {
    let mut m = Market::default();
    for s in sources().into_iter().filter(|s| !s.automatic()) {
        ingest(&mut m, s, &format!("{}.txt", s.name()));
    }
    let v = m.snapshot("2026-12-16").unwrap();
    assert_eq!(v["plans"][0]["monthly_usd"], 20.);
    assert_eq!(v["plans"][1]["limit"], "5x");
    assert_eq!(v["plans"][1]["windows"], json!(["5h", "week"]));
    assert_eq!(m.prices.len(), 6);
    for (id, input, output) in [
        ("anthropic/claude-sonnet-5.5", 2., 10.),
        ("openai/gpt-6.2-sol", 2., 10.),
        ("google/gemini-3.1-pro-preview", 2., 12.),
        ("deepseek/deepseek-v4-pro", 1.32, 3.96),
        ("mistralai/mistral-large", 0.5, 1.5),
        ("x-ai/grok-4.7", 2., 6.),
    ] {
        let p = &m.prices[id].1;
        assert_eq!((p.input, p.output), (input, output));
    }
}
#[test]
fn saved_provider_selections_are_manual_and_fail_closed() {
    for (source, field) in [
        ("anthropic", "Sonnet"),
        ("openai", "short-context"),
        ("google", "paid tier"),
        ("xai", "Grok"),
        ("deepseek", "cache miss"),
        ("mistral", "Large"),
    ] {
        let page = sources().into_iter().find(|s| s.name() == source).unwrap();
        assert!(!page.automatic());
        let path = Path::new(FIXTURES).join(format!("{source}.txt"));
        let text = page.fetch(Some(&path)).unwrap();
        let amount = text
            .split_whitespace()
            .find(|s| s.starts_with('$'))
            .unwrap();
        for (bad, reason) in [
            (text.replacen(amount, "$500.01", 1), "out of range"),
            (text.replacen(amount, "$2.", 1), "changed layout"),
            (format!("{text} cached"), "changed layout"),
        ] {
            let mut market = Market::default();
            market.ingest(page, Ok(bad));
            assert!(market.prices.is_empty(), "{source}: {reason}");
            assert!(
                market.reports[0]["flags"][0]
                    .as_str()
                    .unwrap()
                    .contains(reason)
            );
        }
        let mut market = Market::default();
        market.ingest(page, Ok(format!("\u{feff}{text}")));
        let report = &market.reports[0];
        assert_eq!(report["accepted"], 1, "{source}");
        let note = report["terms"].as_str().unwrap();
        assert!(note.contains("Manual") && note.contains("terms") && note.contains(field));
    }
}

#[test]
fn daily_history_and_precedence() {
    let dir = std::env::temp_dir().join(format!(
        "aeon-market-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
    let run = |args: &[&str]| {
        execute(
            args.iter()
                .map(OsString::from)
                .chain([OsString::from("--root"), dir.clone().into_os_string()])
                .collect(),
        )
    };
    let refresh =
        |date: &str, path: &str| run(&["refresh", "--date", date, "--offline", "--saved", path]);
    let first = refresh("2026-12-15", FIXTURES).unwrap();
    let data: Value = serde_json::from_str(&first).unwrap();
    assert_eq!(data["source"], "aeon");
    assert_eq!(data["models"].as_array().unwrap().len(), 8);
    for (id, source) in [("openai/gpt-5.4", "openrouter"), ("x-ai/grok-4.7", "xai")] {
        assert!(
            data["prices"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["model"] == id && p["source"] == source)
        )
    }
    assert!(refresh("2026-12-16", dir.to_str().unwrap()).is_err());
    assert_eq!(run(&["show", "--json"]).unwrap(), first);
    let second = refresh("2026-12-16", FIXTURES).unwrap();
    assert_eq!(run(&["show", "--json"]).unwrap(), second);
    assert_eq!(
        std::fs::read_to_string(dir.join("archive/2026-12-15.json")).unwrap(),
        first
    );
    std::fs::remove_dir_all(dir).unwrap();
}
use std::ffi::OsString;

static TEST_MODEL: Model = Model {
    id: "test/model",
    lite: "test-model",
    weight: 1,
};

#[test]
fn batch_add_some_pushes_price() {
    let mut b = Batch::default();
    b.add(&TEST_MODEL, Some((1.5, 2.5)));
    assert_eq!(b.prices.len(), 1);
    assert_eq!(b.prices[0].input, 1.5);
    assert_eq!(b.prices[0].output, 2.5);
    assert!(b.flags.is_empty());
}

#[test]
fn batch_add_none_pushes_flag() {
    let mut b = Batch::default();
    b.add(&TEST_MODEL, None);
    assert_eq!(b.flags, vec!["test/model: changed layout".to_string()]);
    assert!(b.prices.is_empty());
}

#[test]
fn price_standard_is_input_plus_output() {
    let p = Price {
        model: &TEST_MODEL,
        input: 1.5,
        output: 2.5,
    };
    assert_eq!(p.standard(), 4.0);
}

use std::io::{Cursor, ErrorKind};

#[test]
fn bounded_short_reader_returns_text() {
    let body = "hello, market \u{2014} h\u{e9}llo \u{1f30d}";
    assert_eq!(bounded(Cursor::new(body.as_bytes())).unwrap(), body);
}

#[test]
fn bounded_body_at_limit_returns_text() {
    let body = vec![b'a'; LIMIT as usize];
    let result = bounded(Cursor::new(body.clone())).unwrap();
    assert_eq!(result.as_bytes(), body.as_slice());
}

#[test]
fn bounded_invalid_utf8_errors() {
    let err = bounded(Cursor::new(vec![0xFF_u8, 0xFE_u8])).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidData);
}

#[test]
fn bounded_over_limit_errors() {
    let err = bounded(Cursor::new(vec![b'a'; (LIMIT + 1) as usize])).unwrap_err();
    assert_eq!(err.to_string(), "market input too large");
}

#[test]
fn saved_benchmarks_use_exact_versions_and_result_dates() {
    let root = Path::new(FIXTURES);
    let map: Value =
        serde_json::from_str(&std::fs::read_to_string(root.join("basket/coding.json")).unwrap())
            .unwrap();
    let day = "2026-01-02".parse().unwrap();
    let id = "openai/gpt-4.1";
    let swe = swebench::lookup(root, day, &map, id);
    let aid = aider::lookup(root, day, &map, id);
    assert!(swe.flags.is_empty() && aid.flags.is_empty());
    let s = swe.score.unwrap();
    assert_eq!(s.model, id);
    assert_eq!(s.date.to_string(), "2026-01-01");
    assert_eq!(s.value, 0.5);
    let a = aid.score.unwrap();
    assert_eq!(a.model, id);
    assert_eq!(a.date.to_string(), "2025-04-14");
    assert!((a.value - 9.8556 / (0.524 * 225.)).abs() < 1e-12);
    for other in ["openai/gpt-4", "openai/gpt-4.1-mini", "openai/gpt-5.4"] {
        assert!(swebench::lookup(root, day, &map, other).score.is_none());
        assert!(aider::lookup(root, day, &map, other).score.is_none());
    }
}

#[test]
fn saved_benchmarks_flag_bad_copies_and_keep_previous() {
    let root = Path::new(FIXTURES);
    let map = json!({"m":{"submission":"20260101_run0","aider":"gpt-4.1"}});
    for lookup in [swebench::lookup, aider::lookup] {
        let read = |day: &str| lookup(root, day.parse().unwrap(), &map, "m");
        assert!(read("2026-01-01").score.is_none());
        let good = read("2026-01-02").score.unwrap();
        let latest = read("2026-01-04");
        assert_eq!(latest.flags.len(), 2);
        assert!(latest.flags[0].contains("changed layout"));
        assert!(latest.flags[1].contains("out of range"));
        assert_eq!(latest.score.unwrap(), good);
    }
}

#[test]
fn saved_aider_does_not_substitute_a_similar_version_or_divide_by_zero() {
    let root = Path::new(FIXTURES);
    for key in ["gpt-4", "gpt-4.1-mini"] {
        let map = json!({"m":{"aider":key}});
        let result = aider::lookup(root, "2026-01-02".parse().unwrap(), &map, "m");
        assert!(result.flags.is_empty() && result.score.is_none());
    }
}

fn fixture_basket(root: &Path, saved: &Path, date: &str) -> Value {
    let cache = basket::Cache::new(root, date, Some(saved), true);
    cache.load("openrouter.json", "").unwrap();
    cache.calculate().unwrap()
}

#[test]
fn basket_renormalises_scored_usage_and_prices_solved_tasks() {
    let root = std::env::temp_dir().join(format!("aeon-scored-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let b = fixture_basket(&root, &Path::new(FIXTURES).join("basket"), "2026-01-01");
    std::fs::remove_dir_all(root).unwrap();
    let rows = b["members"].as_array().unwrap();
    assert_eq!(rows.len(), 9);
    assert_eq!(b["dropped"], json!(["google/gemini-3.1-pro-preview"]));
    let sum: f64 = rows.iter().map(|m| m["weight"].as_f64().unwrap()).sum();
    assert!((sum - 1.).abs() < 1e-12);
    assert_eq!(rows[0]["weight"], 11. / 56.);
    assert_eq!(rows[0]["resolve_rate"], 0.5);
    assert_eq!(rows[1]["resolve_rate"], 0.25);
    assert_eq!(rows[0]["p_i"], 2.);
    assert_eq!(rows[1]["p_i"], 4.);
    assert!((b["P_std"].as_f64().unwrap() - (2. + 20. / 56.)).abs() < 1e-12);
}

#[test]
fn basket_keeps_last_review_until_first_of_month_but_reprices_daily() {
    use std::fs;
    let root = std::env::temp_dir().join(format!("aeon-monthly-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let saved = root.join("saved");
    fs::create_dir(&saved).unwrap();
    for entry in fs::read_dir(Path::new(FIXTURES).join("basket")).unwrap() {
        let entry = entry.unwrap();
        fs::copy(entry.path(), saved.join(entry.file_name())).unwrap();
    }
    let run = |date| fixture_basket(&root, &saved, date);
    let first = run("2026-12-01");
    fs::copy(
        saved.join("rankings-next.json"),
        saved.join("rankings.json"),
    )
    .unwrap();
    fs::copy(
        saved.join("20260101_run0.json"),
        saved.join("20260101_run2.json"),
    )
    .unwrap();
    let file = saved.join("openrouter.json");
    let prices = fs::read_to_string(&file).unwrap();
    fs::write(&file, prices.replacen("0.000008", "0.000018", 1)).unwrap();
    let mid = run("2027-01-15");
    fs::write(&file, prices.replacen("0.000008", "0.000300", 1)).unwrap();
    let jump = run("2027-01-16");
    fs::write(file, prices).unwrap();
    let next = run("2027-02-01");
    fs::remove_dir_all(root).unwrap();
    assert_eq!(mid["as_of"], "2027-01-15");
    assert_eq!(mid["review_date"], "2026-12-01");
    assert_eq!(mid["dropped"], first["dropped"]);
    for (i, old) in first["members"].as_array().unwrap().iter().enumerate() {
        for key in ["model", "weight", "resolve_rate"] {
            assert_eq!(mid["members"][i][key], old[key]);
        }
    }
    assert_eq!(mid["members"][0]["p_i"], 4.);
    assert_eq!(jump["members"][0], mid["members"][0]);
    assert_eq!(jump["members"][1]["price_as_of"], "2027-01-16");
    assert_eq!(jump["P_std"], mid["P_std"]);
    assert_eq!(next["review_date"], "2027-02-01");
    assert_eq!(next["members"][0]["model"], "openai/gpt-4o");
    assert_eq!(next["members"].as_array().unwrap().len(), 10);
}

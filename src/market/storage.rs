// SPDX-License-Identifier: BSD-3-Clause
use super::*;
use chrono::{DateTime, NaiveDate, Utc};
use std::{
    ffi::OsString,
    fs::{self, OpenOptions},
    io::Write,
    path::PathBuf,
    time::SystemTime,
};

const FILE: &str = "prices.json";

fn read(path: &Path) -> io::Result<Value> {
    let load = || -> io::Result<Value> {
        let value: Value = serde_json::from_str(&bounded(File::open(path)?)?)?;
        if value["schema"] != 1 || !crate::market::supported_source(&value["source"]) {
            return Err(io::Error::other("unsupported market snapshot"));
        }
        Ok(value)
    };
    load().map_err(|e| crate::store::at(path, e))
}
pub(super) fn publish(path: &Path, data: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut f = options.open(&tmp)?;
    let written = f.write_all(data).and_then(|_| f.sync_all());
    drop(f);
    let result = written.and_then(|_| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

fn rows(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

// Keep each feed's baseline even when a higher priority feed won the model.
// Older schema-1 archives only have the winning prices.
fn previous(
    history: &Path,
    current: &Path,
    date: &str,
    feeds: &[&dyn Source],
) -> BTreeMap<String, Vec<Value>> {
    let mut paths = BTreeMap::new();
    if let Ok(entries) = fs::read_dir(history) {
        for entry in entries.flatten() {
            let path = entry.path();
            if let Some(day) = path
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_suffix(".json"))
                && day <= date
                && day.parse::<NaiveDate>().is_ok()
            {
                paths.insert(day.to_owned(), path);
            }
        }
    }
    if let Ok(v) = read(current)
        && let Some(day) = v["date"].as_str().filter(|d| *d <= date)
    {
        paths.entry(day.into()).or_insert(current.to_owned());
    }
    let mut found = BTreeMap::new();
    for (day, path) in paths.into_iter().rev() {
        if found.len() == feeds.len() {
            break;
        }
        let Ok(v) = read(&path) else { continue };
        if v["date"] != day {
            continue;
        }
        for s in feeds {
            let name = s.name();
            if found.contains_key(name) {
                continue;
            }
            let report = rows(&v["sources"]).iter().find(|r| r["source"] == name);
            let prices = report.and_then(|r| r.get("prices")).unwrap_or(&v["prices"]);
            let mut old: Vec<_> = rows(prices)
                .iter()
                .filter(|p| p["source"] == name)
                .cloned()
                .collect();
            if name == "subscriptions" {
                old.extend_from_slice(rows(&v["plans"]));
            }
            if !old.is_empty() {
                for p in &mut old {
                    if p["date"].is_null() {
                        p["date"] = json!(day);
                    }
                }
                found.insert(name.to_owned(), old);
            }
        }
    }
    found
}

fn merge(market: &mut Market, s: &dyn Source, body: io::Result<String>, date: &str, old: &[Value]) {
    let mut feed = Market::default();
    feed.ingest(s, body);
    let mut report = feed.reports.pop().unwrap();
    report["manual"] = json!(!s.automatic());
    let flags = report["flags"].as_array_mut().unwrap();
    let mut accepted = feed.plans.len();
    let mut prices = Vec::new();
    for model in MODELS {
        let prior = old.iter().find_map(|p| {
            if p["model"] != model.id {
                return None;
            }
            let input = p["input_ppm"].as_f64()?;
            let output = p["output_ppm"].as_f64()?;
            let day = p["date"].as_str()?;
            (day <= date
                && day.parse::<NaiveDate>().is_ok()
                && [input, output].iter().all(|v| (0.001..=500.).contains(v)))
            .then_some((
                Price {
                    model,
                    input,
                    output,
                },
                day,
            ))
        });
        let mut fresh = feed.prices.remove(model.id).map(|(_, p)| p);
        if let (Some(p), Some((last, _))) = (&fresh, &prior)
            && (p.input > 10. * last.input || p.output > 10. * last.output)
        {
            flags.push(json!(format!("{}: out of range (>10x)", model.id)));
            fresh = None;
        }
        let (price, as_of) = if let Some(p) = fresh {
            accepted += 1;
            (p, date)
        } else if let Some(last) = prior
            && flags.iter().any(|f| {
                f.as_str()
                    .is_some_and(|msg| msg.starts_with(model.id) || !msg.contains(':'))
            })
        {
            last
        } else {
            continue;
        };
        prices.push(json!({
            "source": s.name(), "model": model.id, "date": as_of,
            "input_ppm": price.input, "output_ppm": price.output
        }));
        market.prices.insert(model.id, (s.name(), price));
    }
    for plan in &mut feed.plans {
        plan["date"] = json!(date);
    }
    for last in old.iter().filter(|p| p["plan"].is_string()) {
        let Some(usd) = last["monthly_usd"]
            .as_f64()
            .filter(|v| (1.0..=1000.).contains(v))
        else {
            continue;
        };
        if let Some(plan) = feed
            .plans
            .iter_mut()
            .find(|p| p["plan"] == last["plan"] && p["limit"] == last["limit"])
        {
            if plan["monthly_usd"].as_f64().unwrap() > 10. * usd {
                accepted -= 1;
                flags.push(json!(format!("{}: out of range (>10x)", last["plan"])));
                *plan = last.clone();
            }
        } else if !flags.is_empty() {
            feed.plans.push(last.clone());
        }
    }
    report["accepted"] = json!(accepted);
    report["prices"] = json!(prices);
    market.plans.extend(feed.plans);
    market.reports.push(report);
}

fn refresh(root: &Path, date: &str, saved: Option<&Path>, offline: bool) -> io::Result<Value> {
    let current = root.join(FILE);
    let history = root.join("archive");
    let archive = history.join(format!("{date}.json"));
    if saved.is_none()
        && let Ok(v) = read(&archive)
        && v["date"] == date
    {
        if read(&current).ok().as_ref() != Some(&v) {
            publish(&current, &crate::canonical::to_vec_pretty(&v)?)?
        }
        return Ok(v);
    }
    let mut market = Market::default();
    let cache = basket::Cache::new(root, date, saved, offline);
    let mut inputs = Vec::new();
    for s in sources() {
        let ext = if s.automatic() { "json" } else { "txt" };
        let filename = format!("{}.{ext}", s.name());
        let file = saved.map(|dir| dir.join(&filename)).filter(|p| p.exists());
        if file.is_none() {
            if !s.automatic() {
                eprintln!(
                    "{}: open {} and save selected text as {filename} for --saved DIR. {}",
                    s.name(),
                    s.url(),
                    s.terms()
                );
                continue;
            }
            if offline {
                continue;
            }
        }
        inputs.push((s, file));
    }
    let feeds = inputs.iter().map(|(s, _)| *s).collect::<Vec<_>>();
    let prior = previous(&history, &current, date, &feeds);
    for (s, file) in inputs {
        let body = if s.name() == "openrouter" {
            cache.load("openrouter.json", s.url())
        } else {
            s.fetch(file.as_deref())
        };
        merge(
            &mut market,
            s,
            body,
            date,
            prior.get(s.name()).map_or(&[], Vec::as_slice),
        );
    }
    let basket = cache
        .calculate()
        .map_err(|e| eprintln!("basket unavailable: {e}"))
        .ok();
    let mut v = match market.snapshot(date) {
        Some(snapshot) => snapshot,
        None if basket.is_some() => {
            json!({"schema":1,"source":"aeon","tier":"coding-standard","date":date,"sources":market.reports})
        }
        None => {
            return Err(io::Error::other(
                "no valid comparable prices, previous market retained",
            ));
        }
    };
    if let Some(prices) = v["prices"].as_array_mut() {
        for p in prices {
            if let Some(row) = market
                .reports
                .iter()
                .flat_map(|r| rows(&r["prices"]))
                .find(|row| row["source"] == p["source"] && row["model"] == p["model"])
            {
                p["date"] = row["date"].clone();
            }
        }
    }
    if let Some(index) = basket {
        v["standard_price_per_task"] = index["P_std"].clone();
        v["basket"] = index;
    }
    fs::create_dir_all(history)?;
    let data = crate::canonical::to_vec_pretty(&v)?;
    publish(&archive, &data)?;
    publish(&current, &data)?;
    Ok(v)
}

pub fn execute(args: Vec<OsString>) -> io::Result<String> {
    let bad = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected market refresh [--saved DIR] [--offline] [--date YYYY-MM-DD] or market show|basket --json, optional --root DIR",
        )
    };
    let mut args = args.into_iter();
    let action = args.next().ok_or_else(bad)?;
    let mut root = crate::store::market_dir(crate::store::root()?);
    let mut saved = None;
    let mut offline = false;
    let mut json = false;
    let mut date = DateTime::<Utc>::from(SystemTime::now()).date_naive();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--root") => root = args.next().ok_or_else(bad)?.into(),
            Some("--saved") if action == "refresh" => {
                saved = Some(PathBuf::from(args.next().ok_or_else(bad)?))
            }
            Some("--offline") if action == "refresh" => offline = true,
            Some("--date") if action == "refresh" => {
                date = args
                    .next()
                    .ok_or_else(bad)?
                    .to_str()
                    .ok_or_else(bad)?
                    .parse::<NaiveDate>()
                    .map_err(|_| bad())?
            }
            Some("--json") if action == "show" || action == "basket" => json = true,
            _ => return Err(bad()),
        }
    }
    let v = match action.to_str() {
        Some("basket") if json => read(&root.join(FILE))?
            .get("basket")
            .cloned()
            .ok_or_else(|| io::Error::other("basket not available for this refresh"))?,
        Some("show") if json => read(&root.join(FILE))?,
        Some("refresh") if !offline || saved.is_some() => {
            refresh(&root, &date.to_string(), saved.as_deref(), offline)?
        }
        _ => return Err(bad()),
    };
    Ok(crate::canonical::to_string_pretty(&v)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "aeon-storage-test-{}-{name}-{n}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write(dir: &TempDir, name: &str, content: &str) -> PathBuf {
        let path = dir.path().join(name);
        fs::write(&path, content).unwrap();
        path
    }

    fn assert_no_tmp(dir: &TempDir) {
        let leftovers: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .filter(|name| name.to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");
    }

    #[test]
    fn read_accepts_valid_snapshot() {
        let dir = TempDir::new("read-valid");
        let path = write(&dir, FILE, r#"{"schema":1,"source":"aeon"}"#);
        let value = read(&path).unwrap();
        assert_eq!(value["schema"].as_u64(), Some(1));
        assert_eq!(value["source"].as_str(), Some("aeon"));
    }

    #[test]
    fn read_rejects_unsupported_schema() {
        let dir = TempDir::new("read-schema");
        let path = write(&dir, FILE, r#"{"schema":2,"source":"aeon"}"#);
        assert!(read(&path).is_err());
    }

    #[test]
    fn read_rejects_other_source() {
        let dir = TempDir::new("read-source");
        let path = write(&dir, FILE, r#"{"schema":1,"source":"other"}"#);
        assert!(read(&path).is_err());
    }

    #[test]
    fn read_rejects_invalid_json() {
        let dir = TempDir::new("read-json");
        let path = write(&dir, FILE, "not json");
        assert!(read(&path).is_err());
    }

    #[test]
    fn read_rejects_missing_file() {
        let dir = TempDir::new("read-missing");
        let path = dir.path().join(FILE);
        assert!(read(&path).is_err());
    }

    #[test]
    fn publish_writes_bytes() {
        let dir = TempDir::new("publish-write");
        let path = dir.path().join(FILE);
        let data: &[u8] = br#"{"schema":1,"source":"aeon","date":"2026-12-17"}"#;
        publish(&path, data).unwrap();
        assert_eq!(fs::read(&path).unwrap(), data);
        assert_no_tmp(&dir);
    }

    #[test]
    fn publish_replaces_existing_content() {
        let dir = TempDir::new("publish-replace");
        let path = write(&dir, FILE, "old content");
        let data: &[u8] = b"new content";
        publish(&path, data).unwrap();
        assert_eq!(fs::read(&path).unwrap(), data);
        assert_no_tmp(&dir);
    }
    #[test]
    fn saved_refresh_retains_dated_prices_and_replaces_daily_report() {
        let dir = TempDir::new("daily");
        let root = crate::store::market_dir(dir.path());
        let page = include_str!("../../tests/fixtures/market/openai.txt");
        let run = |date, body: &str| {
            write(&dir, "openai.txt", body);
            refresh(&root, date, Some(dir.path()), true).unwrap()
        };
        run("2026-01-01", page);
        for bad in [
            page.replace("$2.00", "$20.01"),
            page.replace("$10.00", "$101"),
            page.replace("$2.00", "$0"),
            page.replace("$2.00", "$-1"),
            include_str!("../../tests/fixtures/market/changed.txt").into(),
        ] {
            let v = run("2026-01-02", &bad);
            assert_eq!(v["standard"], 12.);
            assert_eq!(v["prices"][0]["date"], "2026-01-01");
            let report = &v["sources"][0];
            assert_eq!(report["manual"], true);
            assert_eq!(report["accepted"], 0);
            assert!(!report["flags"].as_array().unwrap().is_empty());
        }
        let v = run("2026-01-02", &page.replace("$2.00", "$20"));
        assert_eq!(v["standard"], 30.);
        assert_eq!(v["prices"][0]["date"], "2026-01-02");
        let archive = read(&root.join("archive/2026-01-02.json")).unwrap();
        assert_eq!(archive, v);
        assert_eq!(archive["sources"].as_array().unwrap().len(), 1);
        let rejected = run("2026-01-02", &page.replace("$2.00", "$201"));
        assert_eq!(rejected["sources"][0]["accepted"], 0);
        assert_eq!(rejected["standard"], 30.);
    }

    #[test]
    fn overlapping_feeds_and_plans_use_their_own_baselines() {
        let dir = TempDir::new("feeds");
        let root = crate::store::market_dir(dir.path());
        let list = include_str!("../../tests/fixtures/market/openrouter.json");
        let plans = include_str!("../../tests/fixtures/market/subscriptions.txt");
        write(&dir, "openrouter.json", list);
        write(&dir, "subscriptions.txt", plans);
        write(
            &dir,
            "xai.txt",
            include_str!("../../tests/fixtures/market/xai.txt"),
        );
        refresh(&root, "2026-01-01", Some(dir.path()), true).unwrap();
        write(
            &dir,
            "openrouter.json",
            &list
                .replace("0.0000015", "0.000018")
                .replace("0.000003", "0.000004"),
        );
        write(&dir, "subscriptions.txt", &plans.replace("$20 ", "$201 "));
        write(
            &dir,
            "xai.txt",
            include_str!("../../tests/fixtures/market/changed.txt"),
        );
        let v = refresh(&root, "2026-01-02", Some(dir.path()), true).unwrap();
        let list = &v["sources"][0];
        assert_eq!(list["accepted"], 1);
        assert_eq!(list["prices"][1]["input_ppm"], 1.5);
        assert_eq!(list["prices"][1]["date"], "2026-01-01");
        assert_eq!(v["prices"][0]["input_ppm"], 4.);
        assert_eq!(v["prices"][1]["input_ppm"], 2.);
        assert_eq!(v["plans"][0]["monthly_usd"], 20.);
        assert_eq!(v["plans"][0]["date"], "2026-01-01");
        assert_eq!(v["plans"][1]["date"], "2026-01-02");
    }

    #[test]
    fn offline_basket_review_prices_and_scores() {
        let dir = TempDir::new("basket");
        let input = dir.path().join("saved");
        fs::create_dir(&input).unwrap();
        for entry in fs::read_dir("tests/fixtures/market/basket").unwrap() {
            let entry = entry.unwrap();
            fs::copy(entry.path(), input.join(entry.file_name())).unwrap();
        }
        let root = crate::store::market_dir(dir.path());
        let run = |date: &str| {
            let snapshot = refresh(&root, date, Some(&input), true).unwrap();
            let out = execute(vec![
                "basket".into(),
                "--json".into(),
                "--root".into(),
                root.clone().into_os_string(),
            ])
            .unwrap();
            let b: Value = serde_json::from_str(&out).unwrap();
            assert_eq!(snapshot["standard_price_per_task"], b["P_std"]);
            b
        };
        let first = run("2026-01-28");
        let m = first["members"].as_array().unwrap();
        assert_eq!(m.len(), 9);
        assert_eq!(first["dropped"], json!(["google/gemini-3.1-pro-preview"]));
        assert_eq!(m[0]["model"], "openai/gpt-4.1");
        assert_eq!(m[0]["weight"], 11. / 56.);
        assert!((m.iter().map(|v| v["weight"].as_f64().unwrap()).sum::<f64>() - 1.).abs() < 1e-12);
        assert_eq!(m[0]["p_i"], 2.);
        assert_eq!(m[1]["p_i"], 4.);
        assert_eq!(m[0]["aider_cost_per_solved"], 9.8556 / (0.524 * 225.));
        assert!((first["P_std"].as_f64().unwrap() - (2. + 20. / 56.)).abs() < 1e-12);
        for name in [
            "openrouter.json",
            "aider.yml",
            "rankings.html",
            "coding.json",
            "20260101_run0.json",
        ] {
            assert_eq!(
                fs::read(input.join(name)).unwrap(),
                fs::read(
                    crate::store::market_data(dir.path())
                        .join("2026-01-28")
                        .join(name)
                )
                .unwrap()
            );
        }
        fs::copy(
            input.join("rankings-next.json"),
            input.join("rankings.json"),
        )
        .unwrap();
        let file = input.join("openrouter.json");
        let original = fs::read_to_string(&file).unwrap();
        fs::write(&file, original.replacen("0.000008", "0.000018", 1)).unwrap();
        let second = run("2026-01-29");
        assert_eq!(second["review_date"], "2026-01-28");
        assert_eq!(second["members"][0]["weight"], m[0]["weight"]);
        assert_eq!(second["members"][0]["p_i"], 4.);
        fs::write(&file, original.replacen("0.000008", "0.000300", 1)).unwrap();
        let jump = run("2026-01-30");
        assert_eq!(jump["dropped"][0], "openai/gpt-4.1");
        let next = run("2026-02-01");
        assert_eq!(next["review_date"], "2026-02-01");
        assert_eq!(next["members"][0]["model"], "openai/gpt-4o");
        assert_eq!(next["members"][1]["weight"], 10. / 62.);
    }

    /// A day with a basket but no comparable price is Aeon's snapshot too.
    #[test]
    fn a_basket_only_snapshot_names_aeon_as_its_source() {
        let dir = TempDir::new("basket-only");
        let input = dir.path().join("saved");
        fs::create_dir(&input).unwrap();
        for entry in fs::read_dir("tests/fixtures/market/basket").unwrap() {
            let entry = entry.unwrap();
            fs::copy(entry.path(), input.join(entry.file_name())).unwrap();
        }
        let refreshed =
            |name: &str| refresh(&dir.path().join(name), "2026-01-28", Some(&input), true).unwrap();
        let priced = refreshed("priced");
        // Rename the comparison models in every input, so none is left.
        for name in ["openrouter.json", "coding.json", "rankings.html"] {
            let mut text = fs::read_to_string(input.join(name)).unwrap();
            for id in priced["models"].as_array().unwrap() {
                let id = id.as_str().unwrap();
                text = text.replace(id, &id.replace('/', "/my-"));
            }
            fs::write(input.join(name), text).unwrap();
        }
        let basket = refreshed("basket");
        assert!(basket["prices"].is_null() && basket["basket"].is_object());
        assert_eq!(basket["source"], priced["source"]);
        assert_eq!(basket["source"], "aeon");
    }
}

// SPDX-License-Identifier: BSD-3-Clause
//! Monthly coding universe and daily cost of a solved Verified task.
use super::*;
use crate::files::replace_private;
use chrono::{Datelike, NaiveDate};
use std::{fs, path::PathBuf};

const RANKINGS: &str = "https://openrouter.ai/rankings?category=programming&view=month";
use super::{aider::AIDER, swebench::VERIFIED};

pub(super) struct Cache<'a> {
    root: PathBuf,
    date: &'a str,
    saved: Option<&'a Path>,
    offline: bool,
}

fn read(path: &Path) -> io::Result<String> {
    bounded(File::open(path)?)
}

impl<'a> Cache<'a> {
    pub(super) fn new(root: &Path, date: &'a str, saved: Option<&'a Path>, offline: bool) -> Self {
        // `root` is the market dir (store::market_dir): fetched pages beside the prices.
        Self {
            root: root.join("data"),
            date,
            saved,
            offline,
        }
    }

    pub(super) fn load(&self, name: &str, url: &str) -> io::Result<String> {
        let dir = self.root.join(self.date);
        let path = dir.join(name);
        let file = self.saved.map(|p| p.join(name)).filter(|p| p.is_file());
        if file.is_none() && path.is_file() {
            return read(&path);
        }
        let body = match file {
            Some(f) => read(&f)?,
            None if !self.offline => download(url)?,
            None => return Err(io::Error::other(format!("missing {name}"))),
        };
        fs::create_dir_all(&dir)?;
        replace_private(&path, body.as_bytes())?;
        read(&path)
    }

    fn review(&self, day: NaiveDate) -> io::Result<Value> {
        let mut month = day.with_day(1).unwrap();
        // Bootstrap once on any day. Missing a scheduled review leaves the
        // last basket in force, even across a year boundary.
        let scheduled = day.day() == 1 && self.saved.is_some();
        let review_path = |d: NaiveDate| self.root.join(format!("{}.json", d.format("%Y-%m")));
        if !scheduled && !review_path(month).is_file() && self.root.is_dir() {
            let prior = fs::read_dir(&self.root)?
                .filter_map(|entry| {
                    let name = entry.ok()?.file_name();
                    let stem = name.to_str()?.strip_suffix(".json")?;
                    format!("{stem}-01").parse::<NaiveDate>().ok()
                })
                .filter(|d| *d <= month)
                .max();
            if let Some(d) = prior {
                month = d;
            }
        }
        let path = review_path(month);
        if path.is_file() {
            let review: Value = serde_json::from_str(&read(&path)?)?;
            if review["date"]
                .as_str()
                .and_then(|s| s.parse::<NaiveDate>().ok())
                .is_none_or(|d| d > day || d.with_day(1) != Some(month))
            {
                return Err(io::Error::other("no review as of requested date"));
            }
            return Ok(review);
        }
        let manual = self.saved.ok_or_else(|| {
            io::Error::other(format!(
                "save {RANKINGS} as rankings.html and supply coding.json with --saved DIR"
            ))
        })?;
        let dir = self.root.join(self.date);
        fs::create_dir_all(&dir)?;
        let import = |name: &str| -> io::Result<String> {
            let f = dir.join(name);
            replace_private(&f, read(&manual.join(name))?.as_bytes())?;
            read(&f)
        };
        let coding: Value = serde_json::from_str(&import("coding.json")?)?;
        let shares = if manual.join("rankings.json").is_file() {
            rankings_json(&import("rankings.json")?)?
        } else {
            rankings_html(&import("rankings.html")?)
        };
        let mut rows = vec![];
        let mut seen = std::collections::BTreeSet::new();
        for (id, model) in coding
            .as_object()
            .ok_or_else(|| io::Error::other("invalid coding map"))?
        {
            let key = model["permaslug"].as_str().unwrap_or(id);
            if let Some(&usage) = shares.get(key)
                && usage.is_finite()
                && usage > 0.
            {
                if !seen.insert(key) || key == "other" {
                    return Err(io::Error::other("ambiguous rankings mapping"));
                }
                rows.push((usage, id, model));
            }
        }
        rows.sort_by(|a, b| b.0.total_cmp(&a.0));
        rows.truncate(10);
        if rows.len() < 8 {
            return Err(io::Error::other("fewer than eight ranked coding models"));
        }
        // Freeze eligibility along with usage. A later leaderboard import
        // must not add or remove members between reviews.
        let mut scores = BTreeMap::new();
        for (_, id, model) in &rows {
            if let Some((sub, _)) = submission(model) {
                let url = format!("{VERIFIED}/{sub}/results/results.json");
                if let Some(rate) = self
                    .load(&format!("{sub}.json"), &url)
                    .ok()
                    .and_then(|s| swebench::resolve(&s).ok())
                    .filter(|rate| *rate > 0.)
                {
                    scores.insert(*id, rate);
                }
            }
        }
        if scores.is_empty() {
            return Err(io::Error::other("no scored basket members"));
        }
        let review = json!({"date":self.date,"rows":rows,"scores":scores});
        replace_private(&path, &crate::canonical::to_vec_pretty(&review)?)?;
        Ok(review)
    }

    pub(super) fn calculate(&self) -> io::Result<Value> {
        let aider = self
            .load("aider.yml", AIDER)
            .map_err(|e| eprintln!("Aider unavailable: {e}"))
            .ok();
        let day = self.date.parse::<NaiveDate>().map_err(io::Error::other)?;
        let review = self.review(day)?;
        let review_dir = self.root.join(review["date"].as_str().unwrap());
        let list: Value =
            serde_json::from_str(&read(&self.root.join(self.date).join("openrouter.json"))?)?;
        let prices = list["data"]
            .as_array()
            .ok_or_else(|| io::Error::other("invalid price list"))?;
        let previous = day.pred_opt().and_then(|d| {
            let body = read(&self.root.join(d.to_string()).join("openrouter.json")).ok()?;
            Some((d, serde_json::from_str::<Value>(&body).ok()?))
        });
        let mut members = vec![];
        if !(8..=10).contains(&review["rows"].as_array().map_or(0, Vec::len)) {
            return Err(io::Error::other("invalid review size"));
        }
        let mut total = 0.;
        // Left out for want of a score, and kept at yesterday's price.
        let (mut dropped, mut held) = (vec![], vec![]);
        for entry in review["rows"]
            .as_array()
            .ok_or_else(|| io::Error::other("invalid review"))?
        {
            let (Some(usage), Some(id)) = (entry[0].as_f64(), entry[1].as_str()) else {
                continue;
            };
            if usage <= 0. {
                return Err(io::Error::other("invalid token usage"));
            }
            let model = &entry[2];
            let Some((sub, tokens)) = submission(model) else {
                dropped.push(id);
                continue;
            };
            let url = format!("{VERIFIED}/{sub}/results/results.json");
            let score = if let Some(scores) = review.get("scores") {
                scores[id].as_f64()
            } else {
                // Older reviews stored only the raw review-day results.
                read(&review_dir.join(format!("{sub}.json")))
                    .ok()
                    .and_then(|s| swebench::resolve(&s).ok())
            };
            let Some(rate) = score.filter(|r| *r > 0. && *r <= 1.) else {
                dropped.push(id);
                continue;
            };
            let mut ppm = price(prices, id)
                .ok_or_else(|| io::Error::other(format!("missing valid price for {id}")))?;
            let mut price_date = day;
            if let Some((date, old)) = previous
                .as_ref()
                .and_then(|(d, v)| Some((*d, price(v["data"].as_array()?, id)?)))
                && !(0.1..=10.).contains(&(ppm / old))
            {
                eprintln!("basket: price outside 10x daily range for {id:?}");
                held.push(id);
                ppm = old;
                price_date = date;
            }
            let check = aider
                .as_deref()
                .zip(model["aider"].as_str())
                .and_then(|(body, key)| aider::polyglot(body, key).ok().flatten())
                .map(|(_, cost)| cost);
            total += usage;
            members.push(json!({
                "model": id, "usage": usage, "resolve_rate": rate,
                "tokens_per_task": tokens, "standard": ppm, "price_as_of": price_date.to_string(),
                "p_i": ppm * tokens / 1e6 / rate,
                "swebench_url": url, "aider_cost_per_solved": check
            }));
        }
        if total <= 0. || !total.is_finite() {
            return Err(io::Error::other("no priced and scored basket members"));
        }
        let mut index = 0.;
        for m in &mut members {
            let w = m["usage"].as_f64().unwrap() / total;
            m["weight"] = json!(w);
            index += w * m["p_i"].as_f64().unwrap();
        }
        Ok(json!({
            "members": members, "dropped": dropped, "held_price": held, "P_std": index,
            "as_of": self.date, "review_date": review["date"],
            "aider_as_of": aider.as_ref().map(|_|self.date),
            "sources": {
                "prices": openrouter::List.url(), "rankings": RANKINGS,
                "attribution": "OpenRouter rankings (CC BY 4.0), normalized coding token shares",
                "aider": AIDER, "swebench": VERIFIED
            }
        }))
    }
}

fn submission(model: &Value) -> Option<(&str, f64)> {
    let sub = model["submission"].as_str()?;
    let tokens = model["tokens_per_task"].as_f64()?;
    (sub.starts_with(|c: char| c.is_ascii_digit())
        && sub.len() <= 160
        && sub
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        && (1. ..=1e10).contains(&tokens))
    .then_some((sub, tokens))
}

fn price(rows: &[Value], id: &str) -> Option<f64> {
    let mut found = rows.iter().filter(|r| r["id"] == id);
    let p = &found.next()?["pricing"];
    if found.next().is_some() {
        return None;
    }
    let rate = |key: &str| {
        let n = p[key].as_str()?.parse::<f64>().ok()? * 1e6;
        (0.001..=500.).contains(&n).then_some(n)
    };
    Some(rate("prompt")? + rate("completion")?)
}

fn rankings_json(body: &str) -> io::Result<BTreeMap<String, f64>> {
    let v: Value = serde_json::from_str(body)?;
    let mut sums = BTreeMap::new();
    for r in v["data"]
        .as_array()
        .ok_or_else(|| io::Error::other("invalid rankings"))?
    {
        if let (Some(id), Some(n)) = (
            r["model_permaslug"].as_str(),
            r["total_tokens"]
                .as_str()
                .and_then(|n| n.parse::<u64>().ok()),
        ) {
            *sums.entry(id.to_owned()).or_default() += n as f64;
        }
    }
    Ok(sums)
}

// Read the visible model link and abbreviated token count in each saved table row.
fn rankings_html(body: &str) -> BTreeMap<String, f64> {
    let mut sums = BTreeMap::new();
    for row in body
        .split("<tr")
        .skip(1)
        .filter_map(|r| r.split_once("</tr>").map(|(content, _)| content))
    {
        let Some((_, rest)) = row
            .split_once("href=\"/")
            .or_else(|| row.split_once("href=\"https://openrouter.ai/"))
        else {
            continue;
        };
        let Some((id, rest)) = rest.split_once('"') else {
            continue;
        };
        let visible = rest
            .split('<')
            .filter_map(|part| part.split_once('>').map(|(_, s)| s))
            .collect::<Vec<_>>()
            .join(" ");
        let Some((before, _)) = visible.split_once("tokens") else {
            continue;
        };
        let text = before.trim_end();
        let Some(unit) = text.chars().last() else {
            continue;
        };
        let scale = match unit {
            'T' => 1e12,
            'B' => 1e9,
            'M' => 1e6,
            'K' => 1e3,
            _ => continue,
        };
        let number = text
            .trim_end_matches(unit)
            .trim_end()
            .rsplit(|c: char| !c.is_ascii_digit() && c != '.')
            .next()
            .unwrap_or("");
        if let Ok(n) = number.parse::<f64>() {
            sums.insert(id.to_owned(), n * scale);
        }
    }
    sums
}

// Aider publishes a flat YAML sequence. Only read top-level scalar fields.
#[cfg(test)]
mod tier_tests {
    use super::*;

    #[test]
    fn review_excludes_zero_and_missing_scores_and_renormalises_weights() {
        let root = crate::scratch::test_dir("score-filter");
        let saved = root.join("saved");
        fs::create_dir(&saved).unwrap();
        for entry in fs::read_dir("tests/fixtures/market/basket").unwrap() {
            let entry = entry.unwrap();
            fs::copy(entry.path(), saved.join(entry.file_name())).unwrap();
        }
        // GPT-4.1 scored zero. Gemini's fixture has no score.
        fs::write(saved.join("20260101_run0.json"), r#"{"resolved":0}"#).unwrap();
        let cache = Cache::new(&root, "2026-01-01", Some(&saved), true);
        cache.load("openrouter.json", "").unwrap();
        let review = cache.review("2026-01-01".parse().unwrap()).unwrap();
        let basket = cache.calculate().unwrap();
        fs::remove_dir_all(root).unwrap();

        let scores = review["scores"].as_object().unwrap();
        let members = basket["members"].as_array().unwrap();
        for id in ["openai/gpt-4.1", "google/gemini-3.1-pro-preview"] {
            assert!(!scores.contains_key(id), "review retained {id}");
            assert!(basket["dropped"].as_array().unwrap().contains(&json!(id)));
            assert!(members.iter().all(|m| m["model"] != id));
        }
        assert_eq!(members.len(), 8);
        let sum: f64 = members.iter().map(|m| m["weight"].as_f64().unwrap()).sum();
        assert!((sum - 1.).abs() < 1e-12);
    }

    #[test]
    fn rejected_quote_preserves_fallback_weight_and_range() {
        let mut market = Market::default();
        let feed = read(Path::new("tests/fixtures/market/openrouter.json"));
        market.ingest(&openrouter::List, feed);
        let before = market.snapshot("2026-12-16").unwrap();
        let text = read(Path::new("tests/fixtures/market/xai.txt")).unwrap();
        market.ingest(&pages::xai::Page, Ok(text.replace("$6.00", "$0.0009")));
        let after = market.snapshot("2026-12-16").unwrap();
        assert_eq!(
            after["sources"][1]["flags"][0],
            "x-ai/grok-4.7: out of range"
        );
        for key in ["prices", "standard", "range"] {
            assert_eq!(after[key], before[key]);
        }
    }

    #[test]
    fn provider_tier_weights_only_accepted_models_and_ranges_whole_quotes() {
        let mut market = Market::default();
        let dir = Path::new("tests/fixtures/market");
        for name in [
            "anthropic",
            "openai",
            "google",
            "xai",
            "deepseek",
            "mistral",
        ] {
            let page = sources().into_iter().find(|s| s.name() == name).unwrap();
            market.ingest(page, read(&dir.join(format!("{name}.txt"))));
        }
        let snapshot = market.snapshot("2026-12-16").unwrap();
        // Two single-weight quotes and four double-weight quotes.
        assert_eq!(snapshot["tier"], "coding-standard");
        assert_eq!(snapshot["range"], json!([2.0, 14.0]));
        for (key, expected) in [
            ("input_ppm", 1.564),
            ("output_ppm", 6.692),
            ("standard", 8.256),
        ] {
            assert!((snapshot[key].as_f64().unwrap() - expected).abs() < 1e-12);
        }
    }
}

// SPDX-License-Identifier: BSD-3-Clause
use super::{BTreeMap, OsString, Path, PathBuf, Value, fs, invalid, io, json};
use crate::ledger::archive::sha256;
use std::collections::BTreeSet;
mod checks;
mod difficulty;
mod items;
mod licence;
mod runner;
#[cfg(test)]
mod tests;

fn string<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}
fn read(p: &Path) -> io::Result<Value> {
    let text = crate::bounded::read_text(p, crate::bounded::STATE_MAX)
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", p.display())))?;
    Ok(serde_json::from_str(&text)?)
}
fn write(p: &Path, v: &Value) -> io::Result<()> {
    fs::create_dir_all(p.parent().unwrap())?;
    fs::write(p, crate::canonical::to_vec_pretty(v)?)
}
fn date(s: &str) -> io::Result<chrono::NaiveDate> {
    s.get(..10)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| io::Error::other(format!("invalid item date {s}")))
}
fn safe(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}
fn bump(v: &mut Value) {
    *v = json!(v.as_u64().unwrap_or(0) + 1)
}
fn stats(n: usize) -> Value {
    json!({"count":n,"below_31":n<31,"below_40":n<40})
}
// Accept SWE/SWT JSONL exports as well as the common cache schema. The
// official exports sometimes encode test lists as JSON inside JSON.
fn decode(line: &[u8], id: &str) -> io::Result<Value> {
    let mut row: Value = serde_json::from_slice(line)?;
    if !row.is_object() {
        return Err(invalid());
    }
    for (key, alias) in [
        ("id", "instance_id"),
        ("task", "problem_statement"),
        ("repo", "repository"),
    ] {
        if row[key].is_null() {
            row[key] = row[alias].clone()
        }
    }
    for k in ["FAIL_TO_PASS", "PASS_TO_PASS"] {
        if let Some(s) = row[k].as_str() {
            row[k] = serde_json::from_str(s)?
        }
    }
    if matches!(
        id,
        "swe-verified" | "swe-multilingual" | "swe-live" | "multi-swe" | "swt-bench"
    ) {
        if row["command"].is_null() && row["FAIL_TO_PASS"].is_array() {
            row["command"] = json!(["swebench", "evaluate", row["id"]]);
        }
        if row["FAIL_TO_PASS"].is_array() {
            row["suite"] = json!(true)
        }
    }
    Ok(row)
}
fn import(cache: &Path, out: &Path, registry: &Value, plan: &Value) -> io::Result<Value> {
    let rejected: Value = serde_json::from_str(include_str!("../../bench/book/rejected.json"))?;
    let mut sources = BTreeMap::new();
    for s in registry["sources"].as_array().ok_or_else(invalid)? {
        let id = string(s, "id");
        if !safe(id)
            || rejected.get(id.to_ascii_lowercase()).is_some()
            || sources.insert(id, s).is_some()
        {
            return Err(io::Error::other(format!(
                "rejected or duplicate source {id}"
            )));
        }
    }
    let seed = plan["seed"].as_u64().ok_or_else(invalid)?;
    let cutoff = date(string(plan, "cutoff"))?;
    let targets = plan["cells"].as_object().ok_or_else(invalid)?;
    let mut groups: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for (cell, n) in targets {
        if !n.is_u64() {
            return Err(invalid());
        }
        groups.insert(cell.clone(), vec![]);
    }
    let mut manifest = json!({"seed":seed,"cutoff":cutoff.to_string(),"sources":{},"cells":{},"items":{},"suites":[]});
    let mut licences = BTreeMap::new();
    let fetched = read(&cache.join("FETCHED.json"))?;
    let mut seen = BTreeSet::new();
    for entry in fetched
        .as_array()
        .filter(|a| !a.is_empty())
        .ok_or_else(invalid)?
    {
        let id = string(entry, "id");
        let s = *sources
            .get(id)
            .ok_or_else(|| io::Error::other(format!("unknown source {id}")))?;
        if string(s, "version").is_empty()
            || s["version"] != entry["version"]
            || s["ip_approved"] == false
            || manifest["sources"].get(id).is_some()
        {
            return Err(io::Error::other(format!("unapproved or unpinned {id}")));
        }
        let mut hashes = s["files"].clone();
        let licence = string(s, "licence");
        if !hashes.is_object() || licence.is_empty() || hashes.get(licence).is_some() {
            return Err(io::Error::other(format!("invalid file pins for {id}")));
        }
        hashes[licence] = s["licence_sha256"].clone();
        let mut files = BTreeMap::new();
        for (name, digest) in hashes.as_object().ok_or_else(invalid)? {
            if !name.split('/').all(|p| {
                !p.is_empty()
                    && !p.starts_with('.')
                    && p.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c))
            }) {
                return Err(invalid());
            }
            let path = cache.join(id).join(name);
            let info = fs::symlink_metadata(&path)
                .map_err(|e| io::Error::other(format!("{id}/{name}: {e}")))?;
            if !info.is_file()
                || info.len() > 512 * 1024 * 1024
                || !path.canonicalize()?.starts_with(cache.canonicalize()?)
            {
                return Err(io::Error::other(format!("invalid cache file {id}/{name}")));
            }
            let bytes =
                fs::read(&path).map_err(|e| io::Error::other(format!("{id}/{name}: {e}")))?;
            if *digest != sha256(&bytes) {
                return Err(io::Error::other(format!("sha256 mismatch {id}/{name}")));
            }
            files.insert(name.clone(), bytes);
        }
        licence::verdict(
            std::str::from_utf8(&files[licence]).unwrap_or(""),
            string(s, "spdx"),
        )
        .map_err(|e| io::Error::other(format!("{id} licence: {e}")))?;
        let mut report =
            json!({"version":s["version"],"hashes":hashes,"read":0,"dropped":{},"licences":{}});
        let path = format!("licences/{id}/{licence}");
        licences.insert(path.clone(), files[licence].clone());
        report["licences"][path] = s["spdx"].clone();
        for line in files
            .get("items.jsonl")
            .ok_or_else(invalid)?
            .split(|c| *c == b'\n')
            .filter(|l| !l.is_empty())
        {
            bump(&mut report["read"]);
            let r = decode(line, id)?;
            if string(&r, "id").is_empty() || !r["task"].is_string() {
                return Err(invalid());
            }
            let (spdx, name) = match licence::gate(s, &r, &files) {
                Ok(v) => v,
                Err(reason) => {
                    bump(&mut report["dropped"][reason]);
                    continue;
                }
            };
            let path = format!("licences/{id}/{name}");
            if !licences.contains_key(&path) {
                licences.insert(path.clone(), files[name].clone());
                report["licences"][path] = json!(spdx)
            }
            let items = items::expand(s, &r, seed);
            if items.is_empty() {
                bump(&mut report["dropped"]["no objective payload"])
            }
            for mut t in items {
                if !seen.insert(t["id"].clone().to_string()) {
                    return Err(io::Error::other("duplicate item"));
                }
                t["upstream_licence"] = json!(spdx);
                let fresh = date(string(&t, "item_date"))? > cutoff
                    && (matches!(id, "swe-live" | "mutants" | "pages")
                        || t["answer_check"]["kind"] == "gold-lines" && t["defects"] != json!([]));
                t["split"] = json!(if fresh { "fresh" } else { "public" });
                let key = format!(
                    "{}/{}/{}",
                    string(&t, "role"),
                    string(&t, "type"),
                    string(&t, "scope")
                );
                groups.entry(key).or_default().push(t);
            }
        }
        manifest["sources"][id] = report;
    }
    let bank = out.join("failed.json");
    let mut ratings = BTreeMap::new();
    if bank.exists() {
        for t in read(&bank)?.as_array().ok_or_else(invalid)? {
            ratings.insert(string(t, "id").to_owned(), difficulty::rating(t));
        }
    }
    let mut held = vec![];
    let mut suites = BTreeMap::new();
    for (cell, mut group) in groups {
        // Adjacent controls and reversals avoid crossing the holdout boundary
        // whenever a whole number of pairs can be reserved.
        group.sort_by_cached_key(|t| {
            let family = string(t, "upstream_id")
                .rsplit_once('/')
                .map_or("", |x| x.0);
            (
                sha256(
                    json!([seed, t["source"], t["source_version"], family])
                        .to_string()
                        .as_bytes(),
                ),
                string(t, "id").to_owned(),
            )
        });
        let n = group.len() / 5;
        held.extend(group.drain(..n).map(|t| t["id"].clone()));
        let rank = |t: &Value| {
            ratings
                .get(string(t, "id"))
                .copied()
                .unwrap_or(f64::NEG_INFINITY)
        };
        group.sort_by(|a, b| rank(b).total_cmp(&rank(a)));
        let target = targets.get(&cell).and_then(Value::as_u64).unwrap_or(0) as usize;
        group.truncate(target);
        for split in ["held-out", "public", "fresh"] {
            let count = if split == "held-out" {
                n
            } else {
                group.iter().filter(|t| t["split"] == split).count()
            };
            manifest["cells"][format!("{cell}/{split}")] = stats(count)
        }
        if group.is_empty() {
            continue;
        }
        let role = string(&group[0], "role");
        let name = format!(
            "book-{}",
            cell.replace("ui-docs/", "docs/")
                .replace('/', "-")
                .to_lowercase()
        );
        if !safe(&name) {
            return Err(invalid());
        }
        for t in &group {
            manifest["items"][string(t, "id")] = json!({"split":t["split"],"item_date":t["item_date"],"answer_check":t["answer_check"]["kind"]})
        }
        let template = match role {
            "ui-docs" => "docs-v1",
            "tester" => "tester-v1",
            "reviewer" => "reviewer-v1",
            _ => "book-v1",
        };
        suites.insert(
            name.clone(),
            json!({"suite":name,"version":1,"template":template,"role":role,"tasks":group}),
        );
    }
    fs::create_dir_all(out)?;
    let previous = out.join("MANIFEST.json");
    if previous.exists() {
        for name in read(&previous)?["suites"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if safe(name) && name.starts_with("book-") && !suites.contains_key(name) {
                let path = out.join(format!("{name}.json"));
                if path.is_file() {
                    fs::remove_file(path)?
                }
            }
        }
    }
    for (path, b) in licences {
        let p = out.join(path);
        fs::create_dir_all(p.parent().unwrap())?;
        fs::write(p, b)?
    }
    for (name, suite) in suites {
        write(&out.join(format!("{name}.json")), &suite)?;
        manifest["suites"].as_array_mut().unwrap().push(json!(name))
    }
    write(&cache.join("heldout.json"), &json!(held))?;
    write(&out.join("MANIFEST.json"), &manifest)?;
    Ok(manifest)
}

pub fn dispatch(args: Vec<OsString>) -> io::Result<Value> {
    if args.first().is_none_or(|x| x != "book") {
        return runner::execute(args);
    }
    let mut opts = BTreeMap::new();
    for pair in args[2.min(args.len())..].chunks(2) {
        if pair.len() != 2 {
            return Err(invalid());
        }
        opts.insert(
            pair[0].to_str().ok_or_else(invalid)?,
            PathBuf::from(&pair[1]),
        );
    }
    let path = |flag: &str, d: &str| opts.get(flag).cloned().unwrap_or_else(|| d.into());
    let out = path("--out", "bench/book");
    match args.get(1).and_then(|a| a.to_str()) {
        Some("import") => import(
            &path("--cache", "book-cache"),
            &out,
            &read(Path::new("bench/book/sources.json"))?,
            &read(&path("--plan", "bench/book/plan.json"))?,
        ),
        Some("difficulty") => difficulty::measure(
            &out,
            &crate::bench::root_of(
                "difficulty",
                opts.get("--root").cloned(),
            ),
            opts.get("--work-db"),
        ),
        _ => Err(invalid()),
    }
}

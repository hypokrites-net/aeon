// SPDX-License-Identifier: BSD-3-Clause
//! A1-PROMPT A/B template selection (T622, T661).
//! Per agent·model, each prompt template's judged runs (a final outcome,
//! from the ledger's run records and its archive, `template_version`) are
//! compared on landed rate, empty-diff rate and lines per dime, with n and
//! Wilson 95% intervals. A template wins only when every candidate of its
//! tier has at least `MIN_AB` runs, its landed interval lies wholly above
//! every other's (no overlap) and its empty-diff rate is no worse. Until
//! then each run's arm is drawn from its run id (a stable hash), so arms
//! are randomised, not alternated. A winner is kept in tuning-state.json
//! and dropped again when later runs make the intervals overlap.
//! Calibration picks (`aeon tune`) are kept apart (`calibrated`), below a
//! winner. An owner override (`aeon prompt set`, per model with
//! `--model`) beats all and is logged.

use super::compile::{TEMPLATES, Template, parse_template};
use super::tiers::{self, Tier};
use crate::profile::wilson;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::Path;

/// Runs each candidate needs before a winner is picked.
pub const MIN_AB: u32 = 10;
/// The state file, under the state dir.
pub const STATE: &str = "tuning-state.json";
/// Where override and winner events are logged (an undated ledger file).
pub const EVENTS: &str = "records/prompt-events.jsonl";

/// Every shipped template.
pub fn templates() -> Vec<Template> {
    TEMPLATES
        .iter()
        .map(|t| parse_template(t).expect("shipped template"))
        .collect()
}

pub fn template_by_id(id: &str) -> Option<Template> {
    templates().into_iter().find(|t| t.id() == id)
}

/// The tier a template id names ("T2-v1" is T2).
pub fn tier_of_id(id: &str) -> Option<Tier> {
    match id.split('-').next()? {
        "T1" => Some(Tier::T1),
        "T2" => Some(Tier::T2),
        "T3" => Some(Tier::T3),
        _ => None,
    }
}

/// One template's record for one agent·model.
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Arm {
    pub n: u32,
    pub landed: u32,
    pub empty: u32,
    pub lines: f64,
    pub usd: f64,
    pub usd_unknown: u32,
}

impl Arm {
    pub fn landed_rate(&self) -> f64 {
        f64::from(self.landed) / f64::from(self.n.max(1))
    }
    pub fn empty_rate(&self) -> f64 {
        f64::from(self.empty) / f64::from(self.n.max(1))
    }
    /// Landed lines per 10 cents; None without a known, non-zero cost.
    pub fn lines_per_dime(&self) -> Option<f64> {
        (self.usd > 0.0 && self.usd_unknown == 0).then(|| self.lines / (self.usd * 10.0))
    }
    pub fn to_json(&self) -> Value {
        let r = |x: f64| (x * 1000.0).round() / 1000.0;
        let iv = |k| {
            let (lo, hi) = wilson(k, self.n);
            json!([r(lo), r(hi)])
        };
        json!({
            "n": self.n,
            "landed_rate": r(self.landed_rate()),
            "landed_ci95": iv(self.landed),
            "empty_diff_rate": r(self.empty_rate()),
            "empty_diff_ci95": iv(self.empty),
            "lines": self.lines,
            "usd": r(self.usd),
            "usd_unknown": self.usd_unknown,
            "lines_per_dime": self.lines_per_dime().map(r),
        })
    }
}

/// (agent, model) -> template id -> arm.
pub type Stats = BTreeMap<(String, String), BTreeMap<String, Arm>>;

fn num(v: &Value, k: &str) -> Option<f64> {
    v.get(k).and_then(Value::as_f64)
}

/// Join run records by run_id; only finished, judged runs that name a
/// template count (the newest outcome is the judgement).
pub fn stats(events: &[Value]) -> Stats {
    #[derive(Default)]
    struct R {
        agent: String,
        model: String,
        template: Option<String>,
        finished: bool,
        exit: Option<i64>,
        empty: bool,
        result: Option<String>,
        end_lines: f64,
        out_lines: Option<f64>,
        usd: Option<f64>,
    }
    let mut by: BTreeMap<String, R> = BTreeMap::new();
    for e in events {
        let Some(id) = e.get("run_id").and_then(Value::as_str) else {
            continue;
        };
        let r = by.entry(id.to_owned()).or_default();
        let s = |k: &str| e.get(k).and_then(Value::as_str).map(str::to_owned);
        match e.get("event").and_then(Value::as_str).unwrap_or("") {
            "start" | "end" => {
                if let Some(a) = s("agent") {
                    r.agent = a;
                }
                if let Some(m) = s("model") {
                    r.model = m;
                }
                if let Some(t) = s("template_version").filter(|t| !t.is_empty()) {
                    r.template = Some(t);
                }
                if e["event"] == "end" {
                    r.finished = true;
                    r.exit = e.get("exit").and_then(Value::as_i64);
                    r.usd = num(e, "usd");
                    r.end_lines = num(e, "lines_added").unwrap_or(0.0)
                        + num(e, "lines_deleted").unwrap_or(0.0);
                }
            }
            "verdict" => {
                let diff_empty = e["reasons"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .any(|x| x.to_lowercase().contains("diff is empty"));
                r.empty |= diff_empty || s("outcome").as_deref() == Some("no-op");
            }
            "outcome" => {
                if let Some(x) = s("result") {
                    r.result = Some(x);
                }
                r.out_lines = match (num(e, "code_lines"), num(e, "test_lines")) {
                    (Some(c), Some(t)) if c + t > 0.0 => {
                        Some(c + crate::ledger::report::TEST_WEIGHT * t)
                    }
                    _ => num(e, "landed_added")
                        .zip(num(e, "landed_removed"))
                        .map(|(a, d)| a + d)
                        .or(r.out_lines),
                };
            }
            _ => {}
        }
    }
    let mut out = Stats::new();
    for r in by.into_values() {
        let judged = r
            .result
            .as_deref()
            .is_some_and(|x| super::pid::FINAL.contains(&x));
        let Some(t) = r
            .template
            .filter(|_| r.finished && judged && !r.agent.is_empty())
        else {
            continue;
        };
        let landed = r.result.as_deref() == Some("landed");
        let agent = crate::report::hourly::agent_name(&r.agent);
        let arm = out
            .entry((agent, r.model))
            .or_default()
            .entry(t)
            .or_default();
        arm.n += 1;
        arm.landed += u32::from(landed);
        arm.empty += u32::from(r.empty || r.exit == Some(5));
        if landed {
            arm.lines += r.out_lines.unwrap_or(r.end_lines);
        }
        match r.usd {
            Some(u) => arm.usd += u,
            None => arm.usd_unknown += 1,
        }
    }
    out
}

/// The winner among a tier's candidates, if decided.
pub fn decide(arms: &BTreeMap<String, Arm>, candidates: &[String]) -> Option<String> {
    if candidates.len() < 2 {
        return None;
    }
    let get = |c: &String| arms.get(c).cloned().unwrap_or_default();
    if candidates.iter().any(|c| get(c).n < MIN_AB) {
        return None;
    }
    candidates
        .iter()
        .find(|c| {
            let a = get(c);
            let (lo, _) = wilson(a.landed, a.n);
            candidates.iter().filter(|o| o != c).all(|o| {
                let b = get(o);
                let (_, hi) = wilson(b.landed, b.n);
                lo > hi && a.empty_rate() <= b.empty_rate()
            })
        })
        .cloned()
}

/// The shipped templates of a tier, oldest first.
pub fn candidates(tier: Tier) -> Vec<String> {
    let mut v: Vec<Template> = templates().into_iter().filter(|t| t.tier == tier).collect();
    v.sort_by_key(|t| t.version);
    v.into_iter().map(|t| t.id()).collect()
}

/// Read every ledger record as `ledger build` does: each member of
/// records/archive/*.jsonl.gz and each top-level records/*.jsonl, by file name
/// (a live file wins over an archived one of the same name).
pub fn read_ledger(root: &Path) -> io::Result<Vec<Value>> {
    let dir = crate::store::ledger_dir(root);
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let files = crate::ledger::archive::sources(&dir).map_err(io::Error::other)?;
    let mut out = Vec::new();
    for (_, text) in files {
        out.extend(read_ledger_from(&text));
    }
    Ok(out)
}

/// Parse jsonl text (fixtures, one record per line).
pub fn read_ledger_from(text: &str) -> Vec<Value> {
    text.lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// Load tuning-state.json. A file that does not parse is never replaced by
/// an empty state: it is kept as `tuning-state.json.broken-<unix secs>` and
/// the error (with serde's line and column) is returned, so `tune` and
/// `prompt select` stop loudly instead of starting from nothing.
pub fn load_state(root: &Path) -> io::Result<Value> {
    match read_state_text(root) {
        Ok(t) => serde_json::from_str(&t).map_err(|e| {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let keep = root.join(format!("{STATE}.broken-{secs}"));
            let kept = fs::write(&keep, &t).is_ok();
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "{STATE} does not parse ({e}); {}; repair it by hand, nothing was written",
                    if kept {
                        format!("a copy is kept as {}", keep.display())
                    } else {
                        "no copy could be kept".to_owned()
                    }
                ),
            )
        }),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(json!({"agents": {}})),
        Err(e) => Err(e),
    }
}

/// Windows refuses for the moment: access denied, or a sharing or lock
/// violation (32, 33), which have no error kind of their own.
pub(crate) fn held(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::PermissionDenied
        || cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33))
}

/// The state file's text. On Windows a read that meets a rename replacing
/// the file at that instant is refused (sharing violation); retry briefly,
/// as `save_state` does for its rename.
pub fn read_state_text(root: &Path) -> io::Result<String> {
    let path = root.join(STATE);
    let mut tries = 0;
    loop {
        match crate::bounded::read_text(&path, crate::bounded::JSONL_MAX) {
            Err(e) if held(&e) && tries < 200 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            r => return r,
        }
    }
}

/// Seconds after which a lock file left by a dead writer is taken over.
pub const STATE_LOCK_STALE_S: u64 = 120;

/// The state file's writer lock (`tuning-state.json.lock`, created
/// exclusively); held across load-change-save, released on drop.
pub struct StateLock(std::path::PathBuf);

impl Drop for StateLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Take the writer lock, waiting up to a minute for another writer.
pub fn lock_state(root: &Path) -> io::Result<StateLock> {
    let path = root.join(format!("{STATE}.lock"));
    let start = std::time::Instant::now();
    loop {
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut f) => {
                let _ = write!(f, "{}", std::process::id());
                return Ok(StateLock(path));
            }
            Err(e)
                if e.kind() == io::ErrorKind::AlreadyExists
                    || e.kind() == io::ErrorKind::PermissionDenied =>
            {
                let stale = fs::metadata(&path)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|m| m.elapsed().ok())
                    .is_some_and(|age| age.as_secs() > STATE_LOCK_STALE_S);
                if stale {
                    let _ = fs::remove_file(&path);
                    continue;
                }
                if start.elapsed() > std::time::Duration::from_secs(60) {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        format!("{} is held by another writer", path.display()),
                    ));
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(e) => return Err(e),
        }
    }
}

/// Lock, load, change, save: the only safe read-modify-write of the state.
pub fn update_state<T>(root: &Path, f: impl FnOnce(&mut Value) -> io::Result<T>) -> io::Result<T> {
    let _lock = lock_state(root)?;
    let mut state = load_state(root)?;
    let out = f(&mut state)?;
    save_state(root, &state)?;
    Ok(out)
}

/// Write the state atomically: a temp file unique to this writer (pid,
/// thread and nanos), flushed to disk, then renamed over the old file.
/// Callers that read first hold [`lock_state`] (or use [`update_state`]).
pub fn save_state(root: &Path, state: &Value) -> io::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let path = root.join(STATE);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let tmp = root.join(format!(
        "{STATE}.{}-{}-{nanos}.tmp",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all((crate::canonical::to_string_pretty(state)? + "\n").as_bytes())?;
        f.sync_all()?;
    }
    // Windows refuses a rename onto a file another rename is replacing at
    // that instant; retry briefly.
    let mut tries = 0;
    loop {
        match fs::rename(&tmp, &path) {
            Ok(()) => return Ok(()),
            Err(e) if held(&e) && tries < 200 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                return Err(e);
            }
        }
    }
}

fn log_event(root: &Path, event: &Value) -> io::Result<()> {
    let path = root.join(EVENTS);
    if let Some(d) = path.parent() {
        fs::create_dir_all(d)?;
    }
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(f, "{}", serde_json::to_string(event)?)
}

/// One agent's state entry, created if missing.
fn entry<'a>(state: &'a mut Value, agent: &str) -> &'a mut Value {
    if !state["agents"].is_object() {
        state["agents"] = json!({});
    }
    let a = &mut state["agents"][agent];
    if !a.is_object() {
        *a = json!({"tier": null, "template": null, "level": null, "override": null, "winners": {}, "history": []});
    }
    a
}

fn push_history(a: &mut Value, item: Value) {
    if !a["history"].is_array() {
        a["history"] = json!([]);
    }
    a["history"].as_array_mut().unwrap().push(item);
}

/// The A/B report; newly decided winners are kept in `state` (returned true
/// when it changed) and logged.
pub fn report(
    root: &Path,
    state: &mut Value,
    agent: Option<&str>,
    now: &str,
) -> io::Result<(Value, bool)> {
    report_with(root, state, agent, now, &candidates)
}

/// The candidate set of a tier.
pub type Cands<'a> = &'a dyn Fn(Tier) -> Vec<String>;

pub fn report_with(
    root: &Path,
    state: &mut Value,
    agent: Option<&str>,
    now: &str,
    cands_of: Cands,
) -> io::Result<(Value, bool)> {
    let st = stats(&read_ledger(root)?);
    let want = agent.map(crate::report::hourly::agent_name);
    let mut rows = Vec::new();
    let mut changed = false;
    for ((a, model), arms) in &st {
        if want.as_ref().is_some_and(|w| !w.eq_ignore_ascii_case(a)) {
            continue;
        }
        let mut tiers_out = serde_json::Map::new();
        for tier in [Tier::T1, Tier::T2, Tier::T3] {
            let cands = cands_of(tier);
            if !arms.keys().any(|k| tier_of_id(k) == Some(tier)) {
                continue;
            }
            let winner = decide(arms, &cands);
            let key = format!("{model}|{}", tier.name());
            let kept = state["agents"][a]["winners"][&key]
                .as_str()
                .map(str::to_owned);
            if winner.is_none()
                && let Some(k) = kept
                && cands
                    .iter()
                    .all(|c| arms.get(c).is_some_and(|x| x.n >= MIN_AB))
            {
                // Later runs made the intervals overlap: the win no longer holds.
                let e = entry(state, a);
                e["winners"].as_object_mut().map(|w| w.remove(&key));
                let ev = json!({"ts": now, "event": "prompt_ab_winner_dropped", "agent": a,
                                "model": model, "tier": tier.name(), "template": k});
                push_history(e, ev.clone());
                log_event(root, &ev)?;
                changed = true;
            }
            if let Some(w) = &winner {
                let e = entry(state, a);
                if e["winners"][&key] != json!(w) {
                    if !e["winners"].is_object() {
                        e["winners"] = json!({});
                    }
                    e["winners"][&key] = json!(w);
                    let ev = json!({"ts": now, "event": "prompt_ab_winner", "agent": a, "model": model, "tier": tier.name(), "template": w});
                    push_history(e, ev.clone());
                    log_event(root, &ev)?;
                    changed = true;
                }
            }
            tiers_out.insert(
                tier.name().into(),
                json!({
                    "candidates": cands,
                    "winner": winner,
                    "decided": winner.is_some(),
                    "min_n": MIN_AB,
                }),
            );
        }
        rows.push(json!({
            "agent": a,
            "model": model,
            "templates": arms.iter().map(|(k, v)| (k.clone(), v.to_json())).collect::<serde_json::Map<_, _>>(),
            "tiers": tiers_out,
        }));
    }
    Ok((json!({"min_n": MIN_AB, "rows": rows}), changed))
}

/// The template to use for agent·model at `tier` for run `run_id`, and why:
/// override (the model's, then the agent's; same tier) > kept A/B winner >
/// calibration pick > the only candidate > random (a stable hash of the run
/// id picks the arm).
pub fn choose(
    state: &Value,
    st: &Stats,
    agent: &str,
    model: &str,
    tier: Tier,
    run_id: &str,
) -> (String, &'static str) {
    choose_with(state, st, agent, model, tier, run_id, &candidates)
}

/// FNV-1a: a stable, dependency-free hash for arm assignment.
pub fn arm_hash(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The owner override template for agent·model: the model's, else the agent's.
pub fn override_template<'a>(a: &'a Value, model: &str) -> Option<&'a str> {
    a["overrides"][model]["template"]
        .as_str()
        .or_else(|| a["override"]["template"].as_str())
}

pub fn choose_with(
    state: &Value,
    _st: &Stats,
    agent: &str,
    model: &str,
    tier: Tier,
    run_id: &str,
    cands_of: Cands,
) -> (String, &'static str) {
    let cands = cands_of(tier);
    let a = &state["agents"][agent];
    if let Some(o) = override_template(a, model)
        && tier_of_id(o) == Some(tier)
        && cands.iter().any(|c| c == o)
    {
        return (o.to_owned(), "override");
    }
    let key = format!("{model}|{}", tier.name());
    if let Some(w) = a["winners"][&key].as_str()
        && cands.iter().any(|c| c == w)
    {
        return (w.to_owned(), "winner");
    }
    if let Some(w) = a["calibrated"][&key].as_str()
        && cands.iter().any(|c| c == w)
    {
        return (w.to_owned(), "calibrated");
    }
    if cands.len() == 1 {
        return (cands[0].clone(), "only");
    }
    let k = (arm_hash(run_id) % cands.len() as u64) as usize;
    (cands[k].clone(), "random")
}

/// `prompt set`: an owner override (a template, or a level), or `--clear`.
pub fn set(
    root: &Path,
    agent: &str,
    template: Option<&str>,
    level: Option<u8>,
    clear: bool,
    now: &str,
) -> io::Result<Value> {
    set_for(root, agent, None, template, level, clear, now)
}

/// [`set`] for one model (`--model M`): the override and the level freeze
/// apply to that model only, and `--clear` clears only that model's.
pub fn set_for(
    root: &Path,
    agent: &str,
    model: Option<&str>,
    template: Option<&str>,
    level: Option<u8>,
    clear: bool,
    now: &str,
) -> io::Result<Value> {
    let bad = |m: String| io::Error::new(io::ErrorKind::InvalidInput, m);
    let agent = crate::report::hourly::agent_name(agent);
    if let Some(t) = template
        && template_by_id(t).is_none()
    {
        let ids: Vec<String> = templates().iter().map(Template::id).collect();
        return Err(bad(format!("template {t} is not one of {}", ids.join("|"))));
    }
    if template.is_none() && level.is_none() && !clear {
        return Err(bad(
            "prompt set needs --template ID, --level N or --clear".into()
        ));
    }
    let _state_lock = lock_state(root)?;
    let mut state = load_state(root)?;
    let e = entry(&mut state, &agent);
    let ev = if let Some(m) = model {
        for k in ["overrides", "frozen_levels"] {
            if !e[k].is_object() {
                e[k] = json!({});
            }
        }
        if clear {
            e["overrides"].as_object_mut().map(|o| o.remove(m));
            e["frozen_levels"].as_object_mut().map(|o| o.remove(m));
            json!({"ts": now, "event": "prompt_override", "agent": agent, "model": m, "cleared": true})
        } else {
            if let Some(t) = template {
                e["overrides"][m] = json!({"template": t, "at": now});
            }
            if let Some(l) = level {
                e["frozen_levels"][m] = json!(l);
            }
            json!({"ts": now, "event": "prompt_override", "agent": agent, "model": m,
                   "template": template, "level": level})
        }
    } else if clear {
        e["override"] = Value::Null;
        e["level_frozen"] = json!(false);
        json!({"ts": now, "event": "prompt_override", "agent": agent, "cleared": true})
    } else {
        if let Some(t) = template {
            e["override"] = json!({"template": t, "at": now});
            e["template"] = json!(t);
            e["tier"] = json!(tier_of_id(t).map(Tier::name));
        }
        if let Some(l) = level {
            e["level"] = json!(l);
            e["level_frozen"] = json!(true);
        }
        json!({"ts": now, "event": "prompt_override", "agent": agent, "template": template, "level": level})
    };
    push_history(e, ev.clone());
    let out = e.clone();
    save_state(root, &state)?;
    log_event(root, &ev)?;
    Ok(json!({"agent": agent, "state": out}))
}

/// The probation an agent is on (set by `aeon tune`) for `model`: its tier
/// and limits, or None once graduated, never tuned or tuned on another model.
pub fn probation(state: &Value, agent: &str, model: &str) -> Option<(Tier, Value)> {
    let t = &state["agents"][agent]["tune"];
    if t["status"] != "probation" || !t["probation"].is_object() {
        return None;
    }
    if t["model"].as_str().is_some_and(|m| m != model) {
        return None;
    }
    let p = &t["probation"];
    let tier = tiers::parse(p["tier"].as_str().or(t["tier"].as_str()).unwrap_or(""));
    Some((tier, p["limits"].clone()))
}

/// The DISPATCH_PROBATION_* lines of a probation's limits (stall minutes,
/// cross-repo allowed, review cadence).
pub fn probation_env(limits: &Value) -> String {
    let stall = limits["stall_minutes"]
        .as_u64()
        .unwrap_or(super::tune::STALL_MINUTES);
    let cross = limits["cross_repo"].as_bool().unwrap_or(false);
    let review = limits["review"].as_str().unwrap_or("every");
    format!(
        "DISPATCH_PROBATION=1\nDISPATCH_PROBATION_STALL_MINUTES={stall}\nDISPATCH_PROBATION_CROSS_REPO={}\nDISPATCH_PROBATION_REVIEW={review}",
        u8::from(cross)
    )
}

/// `prompt select`: what dispatch records (prompt_class, tier,
/// template_version) for one agent·model and task. The tier is an override's,
/// else a probation's (`aeon tune`), else the agent's measured tier
/// (`measured`).
pub fn select(
    root: &Path,
    agent: &str,
    model: &str,
    measured: Tier,
    now: &str,
) -> io::Result<(Tier, String, &'static str)> {
    select_run(root, agent, model, measured, now, now)
}

/// [`select`] for run `run_id` (its arm, when no winner is kept, is drawn
/// from the id).
pub fn select_run(
    root: &Path,
    agent: &str,
    model: &str,
    measured: Tier,
    now: &str,
    run_id: &str,
) -> io::Result<(Tier, String, &'static str)> {
    let agent = crate::report::hourly::agent_name(agent);
    let _state_lock = lock_state(root)?;
    let mut state = load_state(root)?;
    let (_, changed) = report(root, &mut state, Some(&agent), now)?;
    let st = stats(&read_ledger(root)?);
    let tier = override_template(&state["agents"][&agent], model)
        .and_then(tier_of_id)
        .or_else(|| probation(&state, &agent, model).map(|p| p.0))
        .unwrap_or(measured);
    let (t, why) = choose(&state, &st, &agent, model, tier, run_id);
    let e = entry(&mut state, &agent);
    let dirty = changed || e["template"] != json!(t) || e["tier"] != json!(tier.name());
    e["tier"] = json!(tier.name());
    e["template"] = json!(t);
    e["model"] = json!(model);
    if dirty {
        save_state(root, &state)?;
    }
    Ok((tier, t, why))
}

/// "kind/scope/context/checkable", the text form recorded in run rows.
pub fn class_text(tags: &super::tags::Tags) -> String {
    format!(
        "{}/{}/{}/{}",
        tags.kind,
        tags.scope.name(),
        tags.context,
        tags.checkable
    )
}

/// Measured tier for agent·model, from the profile document.
pub fn measured_tier(profile: &Value, agent: &str, model: Option<&str>) -> Tier {
    let a = crate::report::hourly::agent_name(agent).to_lowercase();
    let mut best: Option<(u64, Tier)> = None;
    for p in profile["profiles"].as_array().into_iter().flatten() {
        if p["agent"].as_str().unwrap_or("").to_lowercase() != a {
            continue;
        }
        if model.is_some_and(|m| p["model"].as_str() != Some(m)) {
            continue;
        }
        let n = p["n"].as_u64().unwrap_or(0);
        if best.is_none_or(|(m, _)| n > m) {
            best = Some((n, tiers::parse(p["tier"].as_str().unwrap_or(""))));
        }
    }
    best.map_or(Tier::T3, |(_, t)| t)
}

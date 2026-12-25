// SPDX-License-Identifier: BSD-3-Clause
//! Time-boxed adaptive ratings. Only the explicit bench dispatch calls this.
use super::*;
use crate::prompt::tune::{self, UNKNOWN_ATTEMPT_USD};
use crate::secrets;
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex, mpsc},
};

pub(super) const GRADE_MIN: usize = 30;
const SETUP: &str = "rate_setup";

struct Options {
    agent: String,
    model: String,
    effort: Option<String>,
    role: Option<String>,
    minutes: u64,
    parallel: usize,
    cap: Option<f64>,
    seed: u64,
}

impl Options {
    fn parse(mut flags: Flags, seed: u64) -> io::Result<Self> {
        let agent = flags.need("--agent")?;
        let effort = flags.text("--effort");
        if let Some(e) = &effort {
            check_effort(&agent, e)?;
        }
        let role = flags.get("--role", "coder, reviewer, tester or ui-docs", |r| {
            matches!(r, "coder" | "reviewer" | "tester" | "ui-docs").then(|| r.to_owned())
        })?;
        let minutes = flags.get("--minutes", "1 to 1440", within(1, 1440))?;
        let parallel = flags.get("--parallel", "1 to 6", within(1, 6))?;
        let cap = flags.get("--max-usd", "a number of dollars, 0 or more", amount)?;
        let seed = flags
            .get("--seed", "a whole number", within(0, u64::MAX))?
            .unwrap_or(seed);
        let model = flags.text("--model").unwrap_or_default();
        flags.done()?;
        Ok(Self {
            agent,
            model,
            effort,
            role,
            minutes: minutes.unwrap_or(10),
            parallel: parallel.unwrap_or(3) as usize,
            cap,
            seed,
        })
    }
}

fn guard(
    agent: &str,
    off: &Value,
    records: &[Value],
    now: chrono::DateTime<chrono::Utc>,
) -> io::Result<()> {
    if tune::held_off(off, agent, now) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "agent held off in config/off.json",
        ));
    }
    let mut replay = crate::ledger::Replay::default();
    for r in records.iter().filter(|r| r["event"] == "probe") {
        if let Some(row) = r.as_object() {
            replay.accept(row.clone());
        }
    }
    let low = crate::ledger::newest::newest(&replay.finish(), now)
        .into_iter()
        .any(|((name, _), w)| {
            (name == agent || tune::pool(agent).is_some_and(|p| tune::pool(&name) == Some(p)))
                && w.ended.is_none()
                && w.good.is_some_and(|g| g.used_pct > 95.)
        });
    if low {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "less than 5% of quota window left",
        ));
    }
    Ok(())
}

#[derive(Clone)]
struct Item {
    role: &'static str,
    id: String,
    task: Value,
    difficulty: f64,
    recent: bool,
    tie: u64,
}

fn setup() -> Item {
    Item {
        role: "coder",
        id: SETUP.into(),
        difficulty: 0.,
        recent: false,
        tie: 0,
        task: json!({"id":SETUP,"language":"python","size":"small","skill":"fix",
            "task":"Replace the entire contents of solution.py with the single line ready = True.",
            "snapshot":"ready = False\n"}),
    }
}

#[derive(Default)]
struct History {
    // Includes ordinary benchmark results, but only actual judgements.
    counts: BTreeMap<(String, String), (usize, usize)>,
    recent: BTreeSet<(String, String)>,
    seconds: Vec<f64>,
    costs: Vec<f64>,
    other: Option<Value>,
}

pub(super) fn judged(a: &Value) -> Option<bool> {
    if !a["harness"].is_null()
        || a["timeout"] == true
        || a["provider_error"] == true
        || a["stopped"] == true
    {
        return None;
    }
    a["pass"].as_bool()
}

impl History {
    fn read(root: &Path, opts: &Options) -> io::Result<Self> {
        let mut history = Self::default();
        let mut dirs = vec![];
        if root.try_exists()? {
            for d in fs::read_dir(root)? {
                let d = d?;
                let name = d.file_name();
                let name = name.to_string_lossy();
                if d.file_type()?.is_dir()
                    && (name.starts_with("bench-") || name.starts_with("rating-"))
                {
                    dirs.push(d.path());
                }
            }
        }
        dirs.sort_unstable();
        let strikes = crate::strike::Strikes::load(crate::strike::state_of(root))?;
        let mut last = 0;
        for dir in dirs.into_iter().rev() {
            let rating = dir
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("rating-");
            let file = dir.join(if rating { "rating.json" } else { "result.json" });
            if !file.try_exists()? {
                continue;
            }
            let mut d = match stored(&file) {
                Ok(d) => d,
                // It only helps to choose the tasks.
                Err(e) => {
                    eprintln!("Aeon: left out, cannot be read: {e}");
                    continue;
                }
            };
            strikes.mark(&dir, &mut d);
            if (!d["void"].is_null() && d["void"] != false) || d["status"] == "setup problem" {
                continue;
            }
            let same =
                d["model"] == opts.model && (opts.model != "unknown" || d["agent"] == opts.agent);
            if rating && d["agent"] != opts.agent && history.other.is_none() {
                history.other = Some(d.clone());
            }
            for a in d["attempts"].as_array().into_iter().flatten() {
                let Some(id) = a["task"].as_str() else {
                    continue;
                };
                let key = (
                    a["role"].as_str().unwrap_or(role(&d)?).to_owned(),
                    id.to_owned(),
                );
                if rating && same && last < 3 {
                    history.recent.insert(key.clone());
                }
                if a["resumed"] == true {
                    continue;
                }
                if let Some(pass) = judged(a) {
                    let (n, k) = history.counts.entry(key).or_default();
                    *n += 1;
                    *k += usize::from(pass);
                    if same {
                        history.seconds.extend(
                            a["wall_minutes"]
                                .as_f64()
                                .map(|t| t * 60.)
                                .filter(|t| *t > 0.),
                        );
                        history.costs.extend(a["usd"].as_f64().filter(|v| *v >= 0.));
                    }
                }
            }
            if rating && same {
                last += 1;
            }
        }
        Ok(history)
    }
}

fn difficulty(task: &Value, counts: (usize, usize)) -> f64 {
    let (n, k) = counts;
    if n >= 10 {
        // Smoothed log odds of failure for a reference agent at skill zero.
        return ((n as f64 - k as f64 + 0.5) / (k as f64 + 0.5))
            .ln()
            .clamp(-4., 4.);
    }
    let base = match task["size"].as_str() {
        Some("large") => 1.5,
        Some("medium") => 0.5,
        _ => -0.5,
    };
    // Break size bands by the amount of material the agent has to read.
    let bytes: usize = ["task", "snapshot", "files", "correct", "diff", "page"]
        .iter()
        .filter_map(|k| task.get(k))
        .map(|v| v.as_str().map_or_else(|| v.to_string().len(), str::len))
        .sum();
    base + ((bytes as f64 / 700.).ln() * 0.35).clamp(-0.65, 0.65)
}

fn bank(opts: &Options, h: &History) -> io::Result<Vec<Item>> {
    let mut items = vec![];
    for &(name, _) in VERIFIED_SUITES {
        check_verified(name)?;
        let s = suite(name).ok_or_else(invalid)?;
        let role = suite_role(&s)?;
        if opts.role.as_ref().is_some_and(|r| r != role) {
            continue;
        }
        for t in s["tasks"].as_array().ok_or_else(invalid)? {
            let id = t["id"].as_str().ok_or_else(invalid)?.to_owned();
            let key = (role.to_owned(), id.clone());
            items.push(Item {
                role,
                difficulty: difficulty(t, h.counts.get(&key).copied().unwrap_or_default()),
                recent: h.recent.contains(&key),
                tie: fnv1a(format!("{}:{role}:{id}", opts.seed).as_bytes()),
                id,
                task: t.clone(),
            });
        }
    }
    Ok(items)
}

fn median(mut v: Vec<f64>) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    Some((v[(v.len() - 1) / 2] + v[v.len() / 2]) / 2.)
}

fn logistic(x: f64) -> f64 {
    1. / (1. + (-x).exp())
}

// Rasch model P(pass) = logistic(skill - difficulty). A fixed weak
// N(0, 2.5²) prior keeps even perfect and zero runs finite. Integrate in
// log space on a fine grid so short runs can have asymmetric intervals.
// Report the median and central 95% on the 0..100 reference-task scale.
fn estimate(data: &[(f64, bool)]) -> [f64; 3] {
    weighted_estimate(&data.iter().map(|&(b, y)| (b, y, 1.)).collect::<Vec<_>>())
}

pub(super) fn weighted_estimate(data: &[(f64, bool, f64)]) -> [f64; 3] {
    let logs: Vec<_> = (-400..=400)
        .map(|i| {
            let x = i as f64 / 40.;
            data.iter().fold(-0.5 * (x / 2.5).powi(2), |s, &(b, y, w)| {
                s + w * logistic(if y { x - b } else { b - x }).ln()
            })
        })
        .collect();
    let max = logs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let weights: Vec<_> = logs.iter().map(|l| (l - max).exp()).collect();
    let total: f64 = weights.iter().sum();
    [0.025, 0.5, 0.975].map(|p| {
        let mut sum = 0.;
        let i = weights
            .iter()
            .position(|w| {
                sum += w;
                sum >= total * p
            })
            .unwrap();
        100. * logistic(i as f64 / 40. - 10.)
    })
}

// Under equal skill, condition on total passes. The common skill cancels,
// leaving weights exp(-difficulty) for each success. Sum both tails of
// the resulting conditional distribution (Fisher's test for equal items).
fn comparison(a: &[(f64, bool)], b: &[(f64, bool)]) -> f64 {
    fn weights(rows: &[(f64, bool)]) -> Vec<f64> {
        let mut w = vec![1.];
        for &(d, _) in rows {
            let p = logistic(-d);
            w.push(0.);
            for k in (1..w.len()).rev() {
                w[k] = w[k] * (1. - p) + w[k - 1] * p;
            }
            w[0] *= 1. - p;
        }
        w
    }
    let passes = |v: &[(f64, bool)]| v.iter().filter(|r| r.1).count();
    let x = passes(a);
    let n = x + passes(b);
    let (wa, wb) = (weights(a), weights(b));
    let observed = wa[x] * wb[n - x];
    let mut total = 0.;
    let mut tails = 0.;
    for i in n.saturating_sub(b.len())..=a.len().min(n) {
        let p = wa[i] * wb[n - i];
        total += p;
        if p <= observed * (1. + 1e-10) {
            tails += p;
        }
    }
    if total > 0. { tails / total } else { 1. }
}

// One owner of the clock, pending list and spend reservations. A worker
// cannot enqueue another attempt. Completion includes grading.
trait Runner {
    fn now(&self) -> Duration;
    fn start(&mut self, slot: usize, item: &Item) -> io::Result<()>;
    fn next(&mut self, remaining: Duration) -> Option<(usize, Value)>;
    fn stop(&mut self);
    /// The user asked for the end.
    fn stopped(&self) -> bool {
        false
    }
}

fn choose(
    pool: &[Item],
    given: &BTreeMap<&str, usize>,
    targets: &BTreeMap<&str, f64>,
) -> Option<usize> {
    let key = |i: &Item| {
        let target = targets.get(i.role).copied().unwrap_or(0.);
        (
            i.recent,
            given.get(i.role).copied().unwrap_or(0),
            // Select by tenth-logit bands, then use the seed to break ties.
            ((i.difficulty - target).abs() * 10.).round() as u32,
            i.tie,
        )
    };
    pool.iter()
        .enumerate()
        .min_by_key(|(_, item)| key(item))
        .map(|(ix, _)| ix)
}

fn collect(opts: &Options, mut pool: Vec<Item>, runner: &mut impl Runner, reserve: f64) -> Value {
    let limit = Duration::from_secs(opts.minutes * 60);
    let mut pending = BTreeMap::new();
    let mut rows = Vec::new();
    let mut given = BTreeMap::new();
    let mut bands: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for i in &pool {
        bands.entry(i.role).or_default().push(i.difficulty);
    }
    let mut targets: BTreeMap<_, _> = bands
        .into_iter()
        .map(|(r, ds)| (r, median(ds).unwrap()))
        .collect();
    let mut setup_done = false;
    let mut spent = 0.;
    let mut errors = 0;
    log::pass(&opts.agent, &opts.model, opts.effort.as_deref());
    let status = 'run: loop {
        if runner.now() >= limit {
            break if setup_done {
                "deadline"
            } else {
                "setup problem"
            };
        }
        if opts.cap.is_some_and(|cap| spent >= cap) {
            break "spend cap";
        }
        while pending.len() < opts.parallel && runner.now() < limit {
            if opts
                .cap
                .is_some_and(|cap| spent + reserve * (pending.len() + 1) as f64 > cap + 1e-12)
            {
                break;
            }
            let item = if !setup_done {
                setup()
            } else if let Some(ix) = choose(&pool, &given, &targets) {
                let item = pool.swap_remove(ix);
                *given.entry(item.role).or_default() += 1;
                rows.push(
                    json!({"task":item.id,"role":item.role,"difficulty":item.difficulty,
                    "pass":null,"stopped":true}),
                );
                item
            } else {
                break;
            };
            let slot = rows.len();
            log::say(Level::Info, "start", || {
                format!("{} {}", item.role, item.id)
            });
            if runner.start(slot, &item).is_err() {
                break 'run if setup_done {
                    "launch error"
                } else {
                    "setup problem"
                };
            }
            pending.insert(slot, item);
            if !setup_done {
                break;
            }
        }
        if runner.now() >= limit {
            continue;
        }
        if pending.is_empty() {
            break if pool.is_empty() {
                "complete"
            } else {
                "spend cap"
            };
        }
        let Some((slot, a)) = runner.next(limit.saturating_sub(runner.now())) else {
            break if runner.stopped() {
                "stopped"
            } else if setup_done {
                "deadline"
            } else {
                "setup problem"
            };
        };
        if runner.now() >= limit {
            break if setup_done {
                "deadline"
            } else {
                "setup problem"
            };
        }
        let item = pending.remove(&slot).unwrap();
        log::say(Level::Info, "finished", || {
            format!("{} {}", item.role, item.id)
        });
        spent += a["usd"].as_f64().unwrap_or(UNKNOWN_ATTEMPT_USD);
        if slot == 0 {
            if judged(&a) != Some(true) || a["empty_diff"] != false {
                break "setup problem";
            }
            setup_done = true;
            continue;
        }
        let pass = judged(&a);
        rows[slot - 1] = json!({"task":item.id,"role":item.role,"difficulty":item.difficulty,
            "pass":pass,"harness":a["harness"],"run_id":a["run_id"],"cause":a["cause"],
            "cause_line":a["cause_line"],"empty_diff":a["empty_diff"],"wall_minutes":a["wall_minutes"],
            "tokens":a["tokens"],"usd":a["usd"],"completion":rows.len()-pending.len()});
        if let Some(pass) = pass {
            errors = 0;
            targets.insert(item.role, item.difficulty + if pass { 0.5 } else { -0.5 });
        } else {
            errors += 1;
            if a["harness"] == "browser" || errors >= PROVIDER_ABORT {
                break "harness errors";
            }
        }
    };
    runner.stop();
    json!({"status":status,"stopped":pending.len(),"attempts":rows,"charged_usd":spent,
        "agent":opts.agent,"model":opts.model,"effort":opts.effort,"minutes":opts.minutes,
        "parallel":opts.parallel,"seed":opts.seed,"max_usd":opts.cap})
}

fn observations(rows: &[Value], role: &str) -> Vec<(f64, bool)> {
    rows.iter()
        .filter(|a| a["role"] == role)
        .filter_map(|a| Some((a["difficulty"].as_f64()?, judged(a)?)))
        .collect()
}

fn summarize(doc: &mut Value, roles: &BTreeSet<&str>, other: Option<&Value>) {
    let mut reports = vec![];
    let rows = doc["attempts"].as_array().unwrap();
    for &role in roles {
        let data = observations(rows, role);
        let n = data.len();
        let done: Vec<_> = rows
            .iter()
            .filter(|a| a["role"] == role && judged(a).is_some())
            .collect();
        let seconds = median(
            done.iter()
                .filter_map(|a| a["wall_minutes"].as_f64().map(|t| t * 60.))
                .collect(),
        );
        let tokens: Option<u64> = done
            .iter()
            .try_fold(0u64, |s, a| s.checked_add(a["tokens"].as_u64()?));
        let usd: Option<f64> = done.iter().map(|a| a["usd"].as_f64()).sum();
        let mut r = json!({"role":role,"judged":n,"median_seconds":seconds,"tokens":tokens.filter(|_|n>0),
            "usd":usd.filter(|_|n>0),"score":null,"interval":null,"grade":null,
            "note":format!("early, {} more tasks for a grade",GRADE_MIN.saturating_sub(n))});
        if n > 0 {
            let [lo, score, hi] = estimate(&data);
            r["score"] = json!(score);
            r["interval"] = json!([lo, hi]);
            if n >= GRADE_MIN {
                r["grade"] = json!(match score as u32 {
                    90.. => "A",
                    80.. => "B",
                    70.. => "C",
                    60.. => "D",
                    _ => "F",
                });
                r["note"] = Value::Null;
            }
            if let Some(prev) = other {
                let b = observations(prev["attempts"].as_array().map_or(&[], Vec::as_slice), role);
                if !b.is_empty() {
                    let p = comparison(&data, &b);
                    r["comparison"] = json!({"agent":prev["agent"],"model":prev["model"],"p":p,"different":p<0.05});
                }
            }
        }
        reports.push(r);
    }
    doc["roles"] = json!(reports);
}

fn render(d: &Value, as_json: bool) -> Value {
    if as_json {
        return d.clone();
    }
    let mut text = format!(
        "{} · {} · seed {} · {} · {} stopped",
        d["agent"].as_str().unwrap(),
        d["model"].as_str().unwrap(),
        d["seed"],
        d["status"].as_str().unwrap(),
        d["stopped"]
    );
    let num = |v: &Value| {
        v.as_f64()
            .map_or("unknown".to_owned(), |x| format!("{x:.2}"))
    };
    for r in d["roles"].as_array().into_iter().flatten() {
        text.push_str(&format!(
            "\n{}  {} judged  {} (95% {}–{})  {}  median {} s  {} tokens  USD {}",
            r["role"].as_str().unwrap(),
            r["judged"],
            num(&r["score"]),
            num(&r["interval"][0]),
            num(&r["interval"][1]),
            r["grade"].as_str().or(r["note"].as_str()).unwrap_or(""),
            num(&r["median_seconds"]),
            r["tokens"]
                .as_u64()
                .map_or("unknown".into(), |v| v.to_string()),
            num(&r["usd"])
        ));
        let c = &r["comparison"];
        if let Some(p) = c["p"].as_f64() {
            text.push_str(&format!(
                "  vs {} {} (p={p:.5})",
                c["agent"].as_str().unwrap_or("?"),
                if c["different"] == true {
                    "different"
                } else {
                    "inconclusive"
                }
            ));
        }
    }
    Value::String(text)
}

// run::execute_in holds the process-wide RUN_GATE and allows a 30 s grace
// period. Ratings need concurrent containment and immediate cancellation,
// including every compiler, visible test and hidden grader they start.
// Removing a slot kills only its private tree. Taking the whole map
// atomically prevents a late grader from spawning after cancellation.
type Trees = Arc<Mutex<Option<BTreeMap<usize, tree::Tree>>>>;

/// The logs of a CLI, written while it runs. Dropped once its processes are
/// gone, it waits for the last of its output, but not for a process that got
/// away and holds a pipe open.
struct Logs(Vec<std::thread::JoinHandle<()>>);

impl Logs {
    fn keep(child: &mut std::process::Child, [out, err]: [fs::File; 2]) -> Self {
        let out = child.stdout.take().map(|from| Self::copy(from, out));
        let err = child.stderr.take().map(|from| Self::copy(from, err));
        Self(out.into_iter().chain(err).collect())
    }

    fn copy(
        from: impl io::Read + Send + 'static,
        mut file: fs::File,
    ) -> std::thread::JoinHandle<()> {
        secrets::pipe(from, secrets::known(), move |_, clean, _| {
            let _ = io::Write::write_all(&mut file, clean);
        })
    }
}

impl Drop for Logs {
    fn drop(&mut self) {
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until && !self.0.iter().all(|t| t.is_finished()) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

struct Worker {
    trees: Trees,
    deadline: Instant,
    slot: usize,
}

impl Worker {
    fn run(
        &self,
        cmd: &mut Command,
        timeout: Duration,
        logs: Option<&Path>,
    ) -> io::Result<std::process::ExitStatus> {
        let until = self.deadline.min(Instant::now() + timeout);
        let create = |dir: &Path| -> io::Result<_> {
            let file = |name| fs::File::create(dir.join(name));
            Ok([file("stdout.log")?, file("stderr.log")?])
        };
        let files = logs.map(create).transpose()?;
        let mut child = {
            let mut lock = self.trees.lock().unwrap();
            let active = lock.as_mut().ok_or(io::ErrorKind::Interrupted)?;
            if Instant::now() >= until {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let (child, tree) = tree::spawn(cmd)?;
            active.insert(self.slot, tree);
            child
        };
        let _logs = files.map(|files| Logs::keep(&mut child, files));
        let mut inspect = Instant::now();
        loop {
            let left = until.saturating_duration_since(Instant::now());
            // An expired session can leave a CLI at an interactive login
            // prompt forever. Inspect only bounded output, outside the lock.
            let blocked = logs.is_some_and(|dir| {
                if Instant::now() < inspect {
                    return false;
                }
                inspect = Instant::now() + Duration::from_millis(200);
                ["stdout.log", "stderr.log"].iter().any(|name| {
                    bounded(&dir.join(name))
                        .is_ok_and(|s| needs_login(&s) || run::opens_tui(s.as_bytes()))
                })
            });
            {
                let mut lock = self.trees.lock().unwrap();
                let Some(active) = lock.as_mut() else {
                    drop(lock);
                    let _ = child.wait();
                    return Err(io::ErrorKind::Interrupted.into());
                };
                match child.try_wait() {
                    Ok(None) if !left.is_zero() && !blocked => {}
                    result => {
                        active.remove(&self.slot);
                        drop(lock);
                        return match result? {
                            Some(status) => Ok(status),
                            None => {
                                let _ = child.wait();
                                if blocked {
                                    return Err(io::ErrorKind::PermissionDenied.into());
                                }
                                Err(io::ErrorKind::TimedOut.into())
                            }
                        };
                    }
                }
            }
            std::thread::sleep(left.min(Duration::from_millis(20)));
        }
    }

    fn launch(&self, req: RunRequest, cwd: &Path) -> io::Result<RunOutcome> {
        // Its output comes through pipes, to be kept with secrets blanked.
        let (mut cmd, _) = run::child_command(&req, cwd, false);
        secrets::learn_environment();
        let mut seen = run::record::Seen {
            before: run::watchdog::files(cwd, &req.log_dir),
            ..Default::default()
        };
        let status = self.run(&mut cmd, req.timeout.unwrap(), Some(&req.log_dir));
        let mut outcome = RunOutcome {
            exit_code: match &status {
                Ok(status) => status.code().unwrap_or(-1),
                Err(_) => -1,
            },
            spawn_failed: false,
            stalled: false,
            stopped: false,
            timed_out: false,
            tui: false,
            browser: false,
            asleep: false,
            first_output_ms: None,
            acceptance: None,
        };
        if let Err(e) = &status {
            match e.kind() {
                io::ErrorKind::TimedOut => outcome.timed_out = true,
                io::ErrorKind::Interrupted => outcome.stopped = true,
                io::ErrorKind::PermissionDenied => {
                    seen.spawn_error = Some("the CLI asked for a sign-in".into())
                }
                _ => seen.spawn_error = Some(e.to_string()),
            }
        }
        seen.after = run::watchdog::files(cwd, &req.log_dir);
        let record = run::record::of(&req, &crate::store::default_root(), &outcome, &seen);
        run::record::save(&req.log_dir, &record);
        status?;
        if ["stdout.log", "stderr.log"]
            .iter()
            .any(|name| bounded(&req.log_dir.join(name)).is_ok_and(|s| needs_login(&s)))
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(outcome)
    }

    fn grader(&self, cmd: &mut Command, cwd: &Path) -> io::Result<bool> {
        cmd.current_dir(cwd).stdin(Stdio::null()).stderr(
            fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(cwd.join(GRADER_STDERR))?,
        );
        let status = self.run(cmd, Duration::from_secs(30), None)?;
        fs::write(
            cwd.join(GRADER_EXIT),
            status.code().map_or("signal".into(), |x| x.to_string()),
        )?;
        Ok(status.success())
    }

    fn attempt(
        &self,
        cfg: &Config,
        item: Item,
        stamp: Duration,
        time: &dyn Time,
        launch: impl FnMut(RunRequest, &Path) -> io::Result<RunOutcome>,
    ) -> io::Result<Value> {
        let suite = json!({"suite":"rate","role":item.role,"version":1,"tasks":[item.task]});
        let doc = attempts(
            cfg,
            &suite,
            stamp,
            time,
            launch,
            |logs, task, code| {
                if self.slot == 0 {
                    return Ok(code.split_whitespace().collect::<String>() == "ready=True");
                }
                let run = |cmd: &mut Command, cwd: &Path| self.grader(cmd, cwd);
                if !grade(logs, task, code, run)? {
                    return Ok(false);
                }
                if !visible_test(logs, task, code, run)? {
                    return Err(io::Error::other(TEST_CMD_VOID));
                }
                Ok(true)
            },
            true,
        )?;
        Ok(doc["attempts"][0].clone())
    }
}

fn needs_login(text: &str) -> bool {
    text.lines().any(|line| {
        let line = line.trim().to_ascii_lowercase();
        let line = line.strip_prefix("error: ").unwrap_or(&line);
        [
            "please sign in",
            "please log in",
            "not logged in",
            "login required",
            "sign in to continue",
            "authentication required",
        ]
        .iter()
        .any(|p| line.starts_with(p))
    })
}

struct Live {
    cfg: Arc<Config>,
    start: Instant,
    stamp: Duration,
    trees: Trees,
    tx: mpsc::Sender<(usize, Value)>,
    rx: mpsc::Receiver<(usize, Value)>,
}

impl Runner for Live {
    fn now(&self) -> Duration {
        self.start.elapsed()
    }
    fn start(&mut self, slot: usize, item: &Item) -> io::Result<()> {
        if slot == 0 {
            run::check_noop_browser(run::noop_browser())?;
            let home = std::env::home_dir().ok_or_else(invalid)?;
            let probe = Probe {
                home: &home,
                env: &|key| std::env::var(key).ok(),
                on_path: &on_path,
            };
            check_login(&self.cfg.agent, &probe).map_err(io::Error::other)?;
        }
        let tx = self.tx.clone();
        let worker = Worker {
            trees: self.trees.clone(),
            deadline: self.start + self.cfg.timeout,
            slot,
        };
        let item = item.clone();
        let stamp = self.stamp + Duration::from_nanos(slot as u64);
        let cfg = self.cfg.clone();
        std::thread::Builder::new().spawn(move || {
            let result = worker
                .attempt(&cfg, item, stamp, &Monotonic(Instant::now()), |req, cwd| {
                    worker.launch(req, cwd)
                })
                .unwrap_or_else(|_| json!({"harness":"launch"}));
            let _ = tx.send((slot, result));
        })?;
        Ok(())
    }
    fn next(&mut self, remaining: Duration) -> Option<(usize, Value)> {
        let until = Instant::now() + remaining;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(left.min(Duration::from_millis(200))) {
                Ok(done) => return Some(done),
                Err(_) if left.is_zero() || self.stopped() => return None,
                Err(_) => {}
            }
        }
    }
    fn stopped(&self) -> bool {
        tree::stopped()
    }
    fn stop(&mut self) {
        self.trees.lock().unwrap().take();
    }
}

fn plan(o: &Options, h: &History, available: usize) -> (Value, f64) {
    let seconds = median(h.seconds.clone()).unwrap_or(60.);
    let cost = median(h.costs.clone()).unwrap_or(UNKNOWN_ATTEMPT_USD);
    let reserve = cost.max(UNKNOWN_ATTEMPT_USD);
    let fit = (((o.minutes * 60) as f64 - seconds.min(15.)) * o.parallel as f64 / seconds) as usize;
    let budget = o.cap.map_or(available, |cap| {
        ((cap / reserve) as usize).saturating_sub(1)
    });
    let tasks = available.min(fit).min(budget);
    (
        json!({"tasks":tasks,"usd":(tasks+1) as f64*cost,"reserved_per_attempt":reserve}),
        reserve,
    )
}

pub(super) fn execute(flags: Flags, as_json: bool) -> io::Result<Value> {
    let start = Instant::now();
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?;
    let mut o = Options::parse(flags, stamp.as_nanos() as u64)?;
    let state = crate::store::default_root();
    let root = crate::store::bench(&state);
    let off = crate::store::config(&state, "off.json");
    let off = if off.try_exists()? {
        serde_json::from_str(&bounded(&off)?)?
    } else {
        Value::Null
    };
    let records = crate::report::hourly::read_records(&state)?.unwrap_or_default();
    guard(&o.agent, &off, &records, crate::clock::now())?;
    if root.join("STOP").try_exists()? {
        return Err(io::Error::other("benchmark stopped"));
    }
    if o.model.is_empty() {
        o.model = crate::agents::get(&o.agent)
            .and_then(|a| a.default_model())
            .map(String::from)
            .or_else(|| tune::current_model(&records, &o.agent))
            .unwrap_or_else(|| "unknown".into());
    }
    let history = History::read(&root, &o)?;
    let items = bank(&o, &history)?;
    let roles = items.iter().map(|i| i.role).collect();
    let (estimate, reserve) = plan(&o, &history, items.len());
    eprintln!(
        "seed {} · about {} tasks · estimated USD {:.2} including setup",
        o.seed,
        estimate["tasks"],
        estimate["usd"].as_f64().unwrap()
    );
    let dir = root.join(format!(
        "rating-{:020}-{}",
        stamp.as_nanos(),
        std::process::id()
    ));
    let cfg = config(&o, dir.clone(), tune::model_price(&state, &o.model));
    let _watch = tree::Watch::start()?;
    let (tx, rx) = mpsc::channel();
    let mut live = Live {
        cfg: Arc::new(cfg),
        stamp,
        start,
        trees: Arc::new(Mutex::new(Some(BTreeMap::new()))),
        tx,
        rx,
    };
    let mut doc = collect(&o, items, &mut live, reserve);
    doc["estimate"] = estimate;
    doc["timestamp"] = json!(stamp.as_secs());
    doc["host_id"] = json!(crate::host::here(&state));
    if doc["status"] == "setup problem" || doc["attempts"].as_array().unwrap().is_empty() {
        doc["roles"] = json!([]);
    } else {
        summarize(&mut doc, &roles, history.other.as_ref());
        save(&dir, &doc)?;
    }
    Ok(render(&doc, as_json))
}

fn save(dir: &Path, doc: &Value) -> io::Result<()> {
    crate::files::replace(&dir.join("rating.json"), doc.to_string().as_bytes())?;
    rating::record(dir, doc)
}

fn config(o: &Options, root: PathBuf, price: Option<(f64, f64)>) -> Config {
    Config {
        root,
        agent: o.agent.clone(),
        model: o.model.clone(),
        effort: o.effort.clone(),
        timeout: Duration::from_secs(o.minutes * 60),
        price,
        provider: "unknown".into(),
        program: None,
        args: vec![],
        prompt_sweep: None,
        resume: None,
        tuning: true,
        trials: 1,
        pace: None,
        settings: None,
        max_usd: None,
        answer_limit: None,
        context: None,
        first_trial: 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(given: &[(&str, &str)]) -> io::Result<Options> {
        let mut flags = Flags::new("rate");
        for (key, value) in given {
            flags.add(key.to_string(), Some(value.to_string()))?;
        }
        Options::parse(flags, 7)
    }

    fn opts() -> Options {
        parse(&[("--agent", "Codex"), ("--model", "model")]).unwrap()
    }

    #[derive(Default)]
    struct Fake {
        now: Duration,
        calls: Vec<String>,
        running: BTreeSet<usize>,
        killed: BTreeSet<usize>,
        fixtures: std::collections::VecDeque<(u64, Value)>,
        simulation: Option<(u64, f64)>,
        asked: bool,
    }
    impl Runner for Fake {
        fn now(&self) -> Duration {
            self.now
        }
        fn start(&mut self, slot: usize, item: &Item) -> io::Result<()> {
            self.calls.push(item.id.clone());
            assert!(self.running.insert(slot));
            if let Some((state, theta)) = &mut self.simulation
                && slot > 0
                && slot <= 40
            {
                *state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                let pass = (*state as f64 / u64::MAX as f64) < logistic(*theta - item.difficulty);
                self.fixtures.push_back((1, result(pass)));
            }
            Ok(())
        }
        fn next(&mut self, remaining: Duration) -> Option<(usize, Value)> {
            let (secs, a) = self.fixtures.pop_front().unwrap_or((3600, Value::Null));
            let wait = Duration::from_secs(secs);
            self.now += remaining.min(wait);
            if wait >= remaining {
                return None;
            }
            Some((self.running.pop_first().unwrap(), a))
        }
        fn stop(&mut self) {
            self.killed = std::mem::take(&mut self.running);
        }
        fn stopped(&self) -> bool {
            self.asked
        }
    }

    fn result(pass: bool) -> Value {
        json!({"pass":pass,"empty_diff":false,"tokens":100,"usd":0.05,"wall_minutes":0.5})
    }

    #[test]
    fn setup_uses_real_prompt_and_rejects_provider_errors_even_after_an_edit() {
        struct Clock;
        impl Time for Clock {
            fn now(&self) -> Duration {
                Duration::ZERO
            }
            fn sleep(&self, _: Duration) {
                panic!("no waiting")
            }
        }
        let dir = crate::scratch::test_dir("rate-setup");
        let mut o = opts();
        o.model = "unknown".into();
        o.effort = Some("medium".into());
        let cfg = config(&o, dir.clone(), None);
        let worker = Worker {
            trees: Arc::new(Mutex::new(None)),
            deadline: Instant::now(),
            slot: 0,
        };
        for (i, expected) in [Some(true), None, Some(false)].into_iter().enumerate() {
            let a = worker
                .attempt(
                    &cfg,
                    setup(),
                    Duration::from_secs(i as u64),
                    &Clock,
                    |req, cwd| {
                        assert!(!req.args.contains(&OsString::from("-m")));
                        assert!(
                            req.args
                                .last()
                                .unwrap()
                                .to_string_lossy()
                                .contains("ready = True")
                        );
                        if i != 2 {
                            fs::write(cwd.join("solution.py"), "ready = True\n")?;
                        }
                        if i == 1 {
                            fs::write(req.log_dir.join("stderr.log"), "HTTP 401 Unauthorized")?;
                        }
                        Ok(RunOutcome {
                            exit_code: 0,
                            spawn_failed: false,
                            stalled: false,
                            stopped: false,
                            timed_out: false,
                            tui: false,
                            browser: false,
                            asleep: false,
                            first_output_ms: None,
                            acceptance: None,
                        })
                    },
                )
                .unwrap();
            assert_eq!(judged(&a), expected);
        }
    }
    fn fake() -> Fake {
        Fake {
            fixtures: [(1, result(true))].into(),
            ..Fake::default()
        }
    }
    fn items() -> Vec<Item> {
        (-30..=30)
            .map(|n| Item {
                id: n.to_string(),
                difficulty: n as f64 / 10.,
                ..setup()
            })
            .collect()
    }

    #[test]
    fn saved_timed_run_replays_without_launching_or_reading_the_pass() {
        let state = crate::bounded::scratch("rate-saved");
        let dir = crate::store::bench(&state).join("rating-1");
        fs::create_dir_all(&dir).unwrap();
        let mut f = fake();
        f.fixtures.push_back((1, result(true)));
        let mut d = collect(&opts(), items(), &mut f, 0.05);
        d["timestamp"] = json!(100);
        summarize(&mut d, &BTreeSet::from(["coder"]), None);
        save(&dir, &d).unwrap();
        fs::rename(&dir, state.join("archive")).unwrap();
        let r = rating::read(&state, 100, None, None, false).unwrap();
        assert_eq!(r["ratings"][0]["test"]["score"], d["roles"][0]["score"]);
        assert_eq!(r["ratings"][0]["combined"]["tasks"], 1);
    }

    #[test]
    fn hard_stop_cancels_only_pending_and_drops_their_scores() {
        let o = opts();
        assert_eq!((o.minutes, o.parallel), (10, 3));
        let mut f = fake();
        f.fixtures.push_back((30, result(true)));
        let mut d = collect(&o, items(), &mut f, 0.05);
        assert_eq!(f.now, Duration::from_secs(600));
        assert_eq!(f.killed, BTreeSet::from([2, 3, 4]));
        assert_eq!(d["stopped"], 3);
        assert_eq!(d["status"], "deadline");
        summarize(&mut d, &BTreeSet::from(["coder"]), None);
        let v = render(&d, true);
        let r = &v["roles"][0];
        assert_eq!(r["judged"], 1);
        assert!(r["score"].is_number());
        assert_eq!(r["interval"].as_array().unwrap().len(), 2);
        assert!(r["grade"].is_null());
        assert_eq!(r["note"], "early, 29 more tasks for a grade");
        assert_eq!(r["median_seconds"], 30.);
        assert_eq!(r["tokens"], 100);
        assert_eq!(r["usd"], 0.05);
        assert!(render(&d, false).as_str().unwrap().contains("3 stopped"));
    }

    #[test]
    fn setup_must_edit_before_any_judgement() {
        for bad in [
            json!({"harness":"launch"}),
            json!({"harness":"provider"}),
            json!({"pass":true,"empty_diff":true}),
            result(false),
        ] {
            let mut f = Fake {
                fixtures: [(1, bad)].into(),
                ..Fake::default()
            };
            let d = collect(&opts(), items(), &mut f, 0.05);
            assert_eq!(d["status"], "setup problem");
            assert_eq!(f.calls, [SETUP]);
            assert_eq!(d["attempts"], json!([]));
        }
        let mut f = Fake::default();
        let d = collect(&opts(), items(), &mut f, 0.05);
        assert_eq!(d["status"], "setup problem");
        assert_eq!(d["stopped"], 1);
    }

    #[test]
    fn graded_only_after_thirty_and_extremes_are_finite() {
        for pass in [false, true] {
            for n in [29, 30] {
                let mut f = fake();
                f.fixtures
                    .push_back((1, json!({"pass":false,"harness":"provider"})));
                f.fixtures.extend((0..n).map(|_| (1, result(pass))));
                let mut d = collect(&opts(), items(), &mut f, 0.05);
                summarize(&mut d, &BTreeSet::from(["coder"]), None);
                let r = &d["roles"][0];
                assert_eq!(r["judged"], n);
                assert_eq!(
                    r["grade"],
                    if n < 30 {
                        Value::Null
                    } else if pass {
                        json!("A")
                    } else {
                        json!("F")
                    }
                );
                let [lo, hi] = [0, 1].map(|i| r["interval"][i].as_f64().unwrap());
                assert!(lo > 0. && hi < 100. && lo < hi);
                assert!(if pass { lo > 80. } else { hi < 20. });
            }
        }
    }

    #[test]
    fn recovers_known_skill_in_seeded_adaptive_runs() {
        let mut covered = 0;
        let mut o = opts();
        o.parallel = 1;
        for seed in 1..=100u64 {
            let theta = (seed % 9) as f64 * 0.4 - 1.6;
            let mut f = fake();
            f.simulation = Some((seed, theta));
            let d = collect(&o, items(), &mut f, 0.05);
            let data = observations(d["attempts"].as_array().unwrap(), "coder");
            assert_eq!(data.len(), 40);
            let [lo, _, hi] = estimate(&data);
            covered += usize::from((lo..=hi).contains(&(100. * logistic(theta))));
        }
        assert!(covered >= 90, "covered {covered}/100");
        println!("95% interval covered {covered}/100 simulated skills");
    }

    #[test]
    fn budget_includes_setup_unknown_costs_and_pending_reservations() {
        let mut o = opts();
        o.cap = Some(0.);
        let mut f = fake();
        assert_eq!(collect(&o, items(), &mut f, 0.05)["status"], "spend cap");
        assert!(f.calls.is_empty());
        o.cap = Some(0.15);
        f.fixtures
            .extend([(1, json!({"pass":true})), (1, result(false))]);
        let d = collect(&o, items(), &mut f, 0.05);
        assert_eq!(f.calls.len(), 3);
        assert_eq!(d["status"], "spend cap");
        assert!(f.killed.is_empty());
        o.cap = Some(0.25);
        let mut f = fake();
        f.fixtures.push_back((1, json!({"pass":true,"usd":0.2})));
        let d = collect(&o, items(), &mut f, 0.05);
        assert_eq!(d["stopped"], 2);
        assert_eq!(f.calls.len(), 4);
    }

    #[test]
    fn a_stop_by_the_user_is_no_deadline_and_ends_what_runs() {
        let mut f = fake();
        f.asked = true;
        let d = collect(&opts(), items(), &mut f, 0.05);
        assert_eq!(d["status"], "stopped");
        assert!(!f.killed.is_empty() && f.running.is_empty());
    }

    #[test]
    fn selection_is_adaptive_and_does_not_repeat() {
        let mut o = opts();
        o.parallel = 1;
        let mut f = fake();
        f.fixtures.extend([(1, result(true)), (1, result(false))]);
        let _ = collect(&o, items(), &mut f, 0.05);
        assert_eq!(&f.calls[..3], [SETUP, "0", "5"]);
        assert!(f.calls[3].parse::<i32>().unwrap() < 5);
        let mut pool = items();
        pool[30].recent = true;
        let mut f = fake();
        f.fixtures.extend((0..61).map(|_| (1, result(true))));
        let _ = collect(&o, pool, &mut f, 0.05);
        assert_eq!(f.calls.last().unwrap(), "0");
        assert_eq!(f.calls.iter().collect::<BTreeSet<_>>().len(), 62);
    }

    #[test]
    fn uses_only_last_three_ratings_of_same_model_and_judgements() {
        let dir = crate::scratch::test_dir("rate-history");
        for i in 0..5 {
            let path = dir.join(format!("rating-{i}"));
            fs::create_dir_all(&path).unwrap();
            let d = json!({"model":if i==4 {"other"}else{"model"},"agent":"Codex","attempts":[
                {"task":i.to_string(),"role":"coder","pass":true},
                {"task":"lost","role":"coder","pass":false,"harness":"provider"}]});
            fs::write(path.join("rating.json"), d.to_string()).unwrap();
        }
        let h = History::read(&dir, &opts()).unwrap();
        assert_eq!(
            h.recent,
            BTreeSet::from(["1", "2", "3", "lost"].map(|s| ("coder".into(), s.into())))
        );
        assert_eq!(h.counts.len(), 5);
        // A struck pass gives no difficulty.
        fs::create_dir_all(crate::store::ledger_dir(&dir)).unwrap();
        let strike = json!({"event":"strike","run_id":"rating-0","reason":"x"});
        fs::write(crate::store::records_file(&dir), format!("{strike}\n")).unwrap();
        let struck = History::read(&dir, &opts()).unwrap();
        assert_eq!(struck.counts.len(), 4);
        assert!(!h.counts.contains_key(&("coder".into(), "lost".into())));
        let task = &setup().task;
        assert_eq!(difficulty(task, (9, 0)), difficulty(task, (9, 9)));
        assert!(difficulty(task, (10, 0)) > difficulty(task, (10, 10)));
    }

    #[test]
    fn gate_checks_all_windows_and_hold() {
        assert!(needs_login("Error: Please sign in first"));
        assert!(!needs_login("The prompt says please sign in."));
        let now = chrono::DateTime::from_timestamp(1_800_000_000, 0).unwrap();
        let mut row = json!({"event":"probe","agent":"Codex","window":"5h","used_pct":95.0,"ts":now.to_rfc3339()});
        assert!(guard("Codex", &json!({"Codex":"2099-01-01"}), &[], now).is_err());
        assert!(guard("Codex", &Value::Null, &[row.clone()], now).is_ok());
        row["used_pct"] = json!(95.01);
        assert!(guard("Codex", &Value::Null, &[row], now).is_err());
    }

    #[test]
    fn seed_replays_choices_and_estimate_respects_the_cap() {
        let mut o = opts();
        o.role = Some("reviewer".into());
        o.cap = Some(0.5);
        let history = History::default();
        let run = |o: &Options| {
            let pool = bank(o, &history).unwrap();
            let (estimate, reserve) = plan(o, &history, pool.len());
            assert_eq!(estimate["tasks"], 9);
            assert_eq!(estimate["usd"], 0.5);
            let mut f = fake();
            f.fixtures.extend((0..9).map(|i| (1, result(i % 2 == 0))));
            let d = collect(o, pool, &mut f, reserve);
            assert_eq!(d["seed"], o.seed);
            f.calls
        };
        let first = run(&o);
        assert_eq!(first, run(&o));
        o.seed += 1;
        assert_ne!(first, run(&o));
    }

    #[test]
    fn shipped_roles_seed_and_parser_limits() {
        let o = opts();
        let bank = bank(&o, &History::default()).unwrap();
        assert_eq!(
            bank.iter().map(|i| i.role).collect::<BTreeSet<_>>(),
            BTreeSet::from(["coder", "reviewer", "tester", "ui-docs"])
        );
        for (k, v) in [
            ("--minutes", "0"),
            ("--parallel", "7"),
            ("--parallel", "0"),
            ("--role", "other"),
            ("--max-usd", "NaN"),
        ] {
            let err = parse(&[("--agent", "Codex"), (k, v)]).err().unwrap();
            assert!(
                err.to_string().starts_with(&format!("{k} {v}: must be")),
                "{err}"
            );
        }
        let same = vec![(0., true); 10];
        assert_eq!(comparison(&same, &same), 1.);
        assert!(comparison(&same, &[(0., false); 10]) < 0.05);
        assert!(comparison(&[(0., false); 2], &[(0., true); 2]) >= 0.05);
    }

    #[test]
    fn a_request_to_end_ends_the_wait_for_a_result() {
        let (tx, rx) = mpsc::channel();
        let mut live = Live {
            cfg: Arc::new(config(&opts(), "unused".into(), None)),
            start: Instant::now(),
            stamp: Duration::ZERO,
            trees: Arc::default(),
            tx,
            rx,
        };
        tree::STOP.set(true);
        assert!(live.next(Duration::from_secs(30)).is_none());
        tree::STOP.set(false);
        assert!(live.now() < Duration::from_secs(15));
    }

    #[test]
    fn what_a_cli_prints_is_kept_without_secrets() {
        let dir = crate::scratch::test_dir("rate-logs");
        let files = [
            ("out", "a\nTOKEN=made-up\nb"),
            ("err", "PASSWORD=up-made\n"),
        ];
        let threads = files.map(|(name, text)| {
            let file = fs::File::create(dir.join(name)).unwrap();
            Logs::copy(io::Cursor::new(text), file)
        });
        drop(Logs(threads.into()));
        let read = |name| fs::read_to_string(dir.join(name)).unwrap();
        assert_eq!(read("out"), "a\nTOKEN=[redacted]\nb");
        assert_eq!(read("err"), "PASSWORD=[redacted]\n");
    }

    #[test]
    fn rate_requires_explicit_benchmark_mode() {
        for args in [
            "rate --agent Codex",
            "rate --agent Codex -- x --mode benchmark",
        ] {
            let err = crate::bench::execute(args.split_whitespace().map(OsString::from).collect())
                .unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        }
    }
}

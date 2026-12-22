// SPDX-License-Identifier: BSD-3-Clause
//! Context tuning: the context levers each agent CLI exposes, the sweep
//! grid over them, and the pick of the best setting per model by a paired
//! per-task comparison (`tune --context-sweep`).
//!
//! Levers found:
//! - aider (the `*-OR` agents): `--map-tokens N` (repo-map budget; the map
//!   needs a git repository, so a sweep runs in a scratch git repo),
//!   which files are in the chat (the target only, the target plus its
//!   neighbour files, or all task files with the visible test read-only via
//!   `--read`) and `--max-chat-history-tokens N` (the chat history cap
//!   before aider summarizes it).
//! - Codex (`codex exec`): `-c model_auto_compact_token_limit=N` (the
//!   auto-compact threshold). Codex picks its own files; there is no
//!   repo-map or chat-file lever.
//! - Grok and Gemini-AG: no context lever in their headless CLIs.

use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;

/// Which task files go into aider's chat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Files {
    /// Only the file to change.
    Target,
    /// The target plus the task's other source files.
    Neighbours,
    /// Every task file: neighbours editable, the visible test read-only.
    All,
}

impl Files {
    pub fn name(self) -> &'static str {
        match self {
            Files::Target => "target",
            Files::Neighbours => "neighbours",
            Files::All => "all",
        }
    }
}

/// One point of the context grid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Setting {
    /// aider `--map-tokens`.
    pub map_tokens: Option<u32>,
    /// aider chat files.
    pub files: Option<Files>,
    /// aider `--max-chat-history-tokens`.
    pub history: Option<u32>,
    /// Codex `model_auto_compact_token_limit`.
    pub compact: Option<u32>,
}

impl Setting {
    pub const DEFAULT: Setting = Setting {
        map_tokens: None,
        files: None,
        history: None,
        compact: None,
    };

    fn aider(map: u32, files: Files, history: Option<u32>) -> Self {
        Setting {
            map_tokens: Some(map),
            files: Some(files),
            history,
            compact: None,
        }
    }

    /// The setting as `key=value,...` ("default" when nothing is set).
    pub fn spec(&self) -> String {
        let mut v = vec![];
        if let Some(m) = self.map_tokens {
            v.push(format!("map={m}"));
        }
        if let Some(f) = self.files {
            v.push(format!("files={}", f.name()));
        }
        if let Some(h) = self.history {
            v.push(format!("history={h}"));
        }
        if let Some(c) = self.compact {
            v.push(format!("compact={c}"));
        }
        if v.is_empty() {
            "default".into()
        } else {
            v.join(",")
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        let mut out = Setting::DEFAULT;
        if s == "default" {
            return Some(out);
        }
        for part in s.split(',') {
            let (k, v) = part.split_once('=')?;
            let n = || v.parse::<u32>().ok().filter(|n| *n <= 1_000_000);
            match k {
                "map" if out.map_tokens.is_none() => out.map_tokens = Some(n()?),
                "history" if out.history.is_none() => out.history = Some(n()?),
                "compact" if out.compact.is_none() => out.compact = Some(n()?.max(1)),
                "files" if out.files.is_none() => {
                    out.files = Some(match v {
                        "target" => Files::Target,
                        "neighbours" => Files::Neighbours,
                        "all" => Files::All,
                        _ => return None,
                    })
                }
                _ => return None,
            }
        }
        Some(out)
    }

    /// Whether the setting needs the scratch folder to be a git repository
    /// (aider builds its repo map only from a repository's files).
    pub fn needs_git(&self) -> bool {
        self.map_tokens.is_some()
    }

    /// Whether `agent`'s CLI takes every lever this setting sets.
    pub fn fits(&self, agent: &str) -> bool {
        let aider = agent.ends_with("-OR");
        let codex = agent == "Codex";
        (aider || self.map_tokens.is_none() && self.files.is_none() && self.history.is_none())
            && (codex || self.compact.is_none())
    }

    /// The aider flags of this setting; `extras` are the task's other source
    /// files, `example` its visible test.
    pub fn aider_args(&self, extras: &[String], example: Option<&str>) -> Vec<OsString> {
        let mut v: Vec<OsString> = vec![];
        if let Some(m) = self.map_tokens {
            v.extend(["--map-tokens".into(), m.to_string().into()]);
        }
        if let Some(h) = self.history {
            v.extend(["--max-chat-history-tokens".into(), h.to_string().into()]);
        }
        if matches!(self.files, Some(Files::Neighbours | Files::All)) {
            // `--file`: aider takes one positional FILE group only.
            for f in extras {
                v.extend(["--file".into(), f.into()]);
            }
        }
        if let (Some(Files::All), Some(e)) = (self.files, example) {
            v.extend(["--read".into(), e.into()]);
        }
        v
    }

    /// The `codex exec` config overrides of this setting.
    pub fn codex_args(&self) -> Vec<OsString> {
        self.compact
            .map(|c| {
                vec![
                    "-c".into(),
                    format!("model_auto_compact_token_limit={c}").into(),
                ]
            })
            .unwrap_or_default()
    }
}

/// The sweep grid of `agent` (empty: its CLI has no context lever). The
/// first entry is the baseline (dispatch's own setup: aider's default map
/// budget, the target alone in the chat), the rest vary one lever each.
pub fn grid(agent: &str) -> Vec<Setting> {
    if agent.ends_with("-OR") {
        vec![
            Setting::aider(1024, Files::Target, None),
            Setting::aider(0, Files::Target, None),
            Setting::aider(2048, Files::Target, None),
            Setting::aider(4096, Files::Target, None),
            Setting::aider(1024, Files::Neighbours, None),
            Setting::aider(1024, Files::All, None),
            Setting::aider(1024, Files::Target, Some(1024)),
        ]
    } else if agent == "Codex" {
        [None, Some(32_000), Some(64_000)]
            .into_iter()
            .map(|compact| Setting {
                compact,
                ..Setting::DEFAULT
            })
            .collect()
    } else {
        vec![]
    }
}

/// The order the settings run in trial `trial`: rotated so no setting
/// always runs first (provider load and time of day spread over all).
pub fn interleave(n: usize, trial: usize) -> Vec<usize> {
    (0..n).map(|i| (i + trial) % n).collect()
}

/// One setting's measured attempts, every tier and trial merged.
struct Measured {
    /// task -> (passed, judged)
    tasks: BTreeMap<String, (usize, usize)>,
    passed: usize,
    judged: usize,
    usd: f64,
    tokens: u64,
}

fn measure(attempts: &[Value], unknown_usd: f64) -> Measured {
    let mut m = Measured {
        tasks: BTreeMap::new(),
        passed: 0,
        judged: 0,
        usd: 0.0,
        tokens: 0,
    };
    for a in attempts {
        // Every attempt costs, judged or not.
        m.usd += a["usd"].as_f64().unwrap_or(unknown_usd);
        m.tokens += a["tokens"].as_u64().unwrap_or(0);
        if !a["harness"].is_null() {
            continue;
        }
        let Some(t) = a["task"].as_str() else {
            continue;
        };
        let pass = a["pass"] == true;
        let e = m.tasks.entry(t.to_owned()).or_insert((0, 0));
        e.0 += usize::from(pass);
        e.1 += 1;
        m.passed += usize::from(pass);
        m.judged += 1;
    }
    m
}

/// Mean and 95% interval of paired per-task rate differences `a - b` over
/// the tasks both judged; None with fewer than two common tasks.
pub fn paired(
    a: &BTreeMap<String, (usize, usize)>,
    b: &BTreeMap<String, (usize, usize)>,
) -> Option<(f64, f64, f64, usize)> {
    let d: Vec<f64> = a
        .iter()
        .filter_map(|(t, (pa, ja))| {
            let (pb, jb) = b.get(t)?;
            (*ja > 0 && *jb > 0).then(|| *pa as f64 / *ja as f64 - *pb as f64 / *jb as f64)
        })
        .collect();
    let n = d.len();
    if n < 2 {
        return None;
    }
    let mean = d.iter().sum::<f64>() / n as f64;
    let var = d.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1) as f64;
    let half = 1.96 * (var / n as f64).sqrt();
    Some((mean, mean - half, mean + half, n))
}

/// Per-task mean rate over `common` tasks.
fn task_mean(m: &Measured, common: &BTreeSet<String>) -> f64 {
    if common.is_empty() {
        return 0.0;
    }
    common
        .iter()
        .map(|t| m.tasks.get(t).map_or(0.0, |(p, j)| *p as f64 / *j as f64))
        .sum::<f64>()
        / common.len() as f64
}

/// The best setting from each setting's attempts (`runs`: spec -> attempts
/// over every trial and tier). Settings are compared on the tasks all of
/// them judged: the top one by per-task mean rate, then every setting not
/// shown worse than it (paired interval reaching 0 and a mean drop under
/// `min_effect`) is eligible, and the cheapest per pass of those wins.
/// None when no setting passed a task.
pub fn best(runs: &[(String, Vec<Value>)], unknown_usd: f64, min_effect: f64) -> Option<Value> {
    let ms: Vec<(&String, Measured)> = runs
        .iter()
        .map(|(s, a)| (s, measure(a, unknown_usd)))
        .collect();
    let common: BTreeSet<String> = ms.first().map_or_else(BTreeSet::new, |(_, m)| {
        m.tasks
            .keys()
            .filter(|t| {
                ms.iter()
                    .all(|(_, o)| o.tasks.get(*t).is_some_and(|x| x.1 > 0))
            })
            .cloned()
            .collect()
    });
    let restrict = |m: &Measured| -> BTreeMap<String, (usize, usize)> {
        m.tasks
            .iter()
            .filter(|(t, _)| common.contains(*t))
            .map(|(t, v)| (t.clone(), *v))
            .collect()
    };
    let top = ms
        .iter()
        .enumerate()
        .max_by(|(i, a), (j, b)| {
            task_mean(&a.1, &common)
                .total_cmp(&task_mean(&b.1, &common))
                // Ties: the earlier setting (the baseline first).
                .then(j.cmp(i))
        })
        .map(|(i, _)| i)?;
    let top_tasks = restrict(&ms[top].1);
    let mut rows = vec![];
    let mut pick: Option<(usize, f64)> = None;
    for (i, (spec, m)) in ms.iter().enumerate() {
        let per_pass = (m.passed > 0).then(|| m.usd / m.passed as f64);
        let diff = if i == top {
            Some((0.0, 0.0, 0.0, common.len()))
        } else {
            paired(&restrict(m), &top_tasks)
        };
        let eligible = per_pass.is_some()
            && diff.is_some_and(|(mean, _, hi, _)| hi >= 0.0 && mean > -min_effect);
        let ci = crate::profile::wilson(m.passed as u32, m.judged as u32);
        rows.push(json!({"setting": spec, "pass_rate": if m.judged > 0 { m.passed as f64 / m.judged as f64 } else { 0.0 },
            "task_mean": task_mean(m, &common), "passed": m.passed, "judged": m.judged,
            "usd": m.usd, "tokens": m.tokens, "usd_per_pass": per_pass, "ci95": [ci.0, ci.1],
            "paired_vs_top": diff.map(|(mean, lo, hi, n)| json!({"mean": mean, "ci95": [lo, hi], "tasks": n})),
            "eligible": eligible}));
        if eligible {
            let p = per_pass.unwrap_or(f64::INFINITY);
            if pick.is_none_or(|(_, best)| p < best) {
                pick = Some((i, p));
            }
        }
    }
    let (i, _) = pick?;
    let r = &rows[i];
    Some(json!({"setting": r["setting"], "pass_rate": r["pass_rate"],
        "usd_per_pass": r["usd_per_pass"], "ci95": r["ci95"],
        "paired_vs_top": r["paired_vs_top"], "top": ms[top].0,
        "common_tasks": common.len(), "settings": rows}))
}

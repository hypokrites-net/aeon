// SPDX-License-Identifier: BSD-3-Clause
//! Effort and sampling parameters in tuning (the owner, 2026-12-18).
//!
//! - **Difficulty**: a 0..1 score from features known before dispatch, by
//!   planning's agents/effort-features.json (the spec tools/effort.py reads),
//!   so queue rows and calibration tasks are scored the same way.
//! - **Critical points**: per agent·model and effort level, pass probability
//!   is fitted against difficulty (logistic, Newton); a critical point is the
//!   difficulty where a lower effort's fitted rate falls below the setpoint
//!   while the next effort up still meets it there. Each point has a seeded
//!   bootstrap 95% interval; a point whose interval is wider than
//!   `MAX_BOUNDARY_WIDTH` is held (no change), as the Wilson rule holds tiers.
//! - **Levels** (effort without difficulty, or temperature): the cheapest
//!   level whose tasks pass by `tune::decide` (Wilson low end at the setpoint
//!   less the margin).
//! - **Seed** is fixed per calibration run and recorded; **top-p/top-k** stay
//!   at the provider default and are recorded, never tuned.
//!
//! Stored in tuning-state.json `agents.X.effort.MODEL` (see [`state_entry`]);
//! dispatch turns a row's difficulty into an effort with [`effort_for`].

use super::tune::{Outcome, decide};
use serde_json::{Value, json};

/// The effort ladder, cheapest first.
pub const EFFORTS: &[&str] = &["low", "medium", "high"];
/// Temperatures tried where the provider takes one (OpenRouter, local).
pub const TEMPERATURES: &[f64] = &[0.0, 0.2, 0.5];
/// The typical difficulty of each effort class (low, medium, high).
pub const CLASS_DIFFICULTY: &[f64] = &[0.15, 0.45, 0.8];
/// Fixed seed of a calibration run (recorded with its results).
pub const CALIBRATION_SEED: u64 = 20_261_218;
/// A boundary whose 95% interval is wider than this (difficulty units) is held.
pub const MAX_BOUNDARY_WIDTH: f64 = 0.2;
/// Difficulty bands the calibration set must cover, each with tasks on both
/// sides of every boundary: `BANDS` x `TASKS_PER_BAND` tasks per effort.
pub const BANDS: usize = 5;
pub const TASKS_PER_BAND: usize = 8;

/// Whether an agent's CLI takes a temperature (OpenRouter and local models;
/// the subscription CLIs leave it unset).
pub fn takes_temperature(agent: &str) -> bool {
    agent.ends_with("-OR") || agent.ends_with("-local")
}

/// Where the shared difficulty features live (planning; also read by
/// tools/effort.py, so queue rows and calibration tasks score the same).
pub const FEATURES_FILE: &str = "effort-features.json";

/// The feature spec under the planning root (Null when missing).
pub fn read_spec(root: &std::path::Path) -> Value {
    crate::bounded::read_text(
        &crate::store::config(root, FEATURES_FILE),
        crate::bounded::STATE_MAX,
    )
    .ok()
    .and_then(|t| serde_json::from_str(&t).ok())
    .unwrap_or(Value::Null)
}

/// A spec pattern (alternatives with `|`, `\\.` for a dot, `x?` for an
/// optional character, `$` for the end) against lower-cased text.
pub fn pattern_matches(pattern: &str, text: &str) -> bool {
    let t = text.to_lowercase();
    pattern.split('|').any(|alt| {
        let anchored = alt.ends_with('$');
        let alt = alt.trim_end_matches('$').replace("\\.", ".");
        // Expand each `c?` into with and without `c`.
        let mut forms = vec![String::new()];
        let chars: Vec<char> = alt.chars().collect();
        let mut k = 0;
        while k < chars.len() {
            if k + 1 < chars.len() && chars[k + 1] == '?' {
                forms = forms
                    .into_iter()
                    .flat_map(|f| [format!("{f}{}", chars[k]), f])
                    .collect();
                k += 2;
            } else {
                for f in &mut forms {
                    f.push(chars[k]);
                }
                k += 1;
            }
        }
        forms.iter().any(|f| {
            if anchored {
                t.split_whitespace().any(|w| w.ends_with(f.as_str())) || t.ends_with(f.as_str())
            } else {
                t.contains(f.as_str())
            }
        })
    })
}

/// Difficulty 0..1 by the shared spec: `base` + sum of weight x value over
/// `files` (capped), `crates`, `size` (S/M/L/XL map), `rework` (0/1) and
/// the text patterns (area, language) over `text` (the row's title and
/// file names). With no spec, 0.5.
pub fn difficulty(spec: &Value, f: &Value) -> f64 {
    let Some(features) = spec["features"].as_object() else {
        return 0.5;
    };
    let mut d = spec["base"].as_f64().unwrap_or(0.0);
    let text = f["text"].as_str().unwrap_or("");
    for (name, feat) in features {
        let w = feat["weight"].as_f64().unwrap_or(0.0);
        let v = if let Some(p) = feat["pattern"].as_str() {
            f64::from(u8::from(pattern_matches(p, text)))
        } else if let Some(map) = feat["map"].as_object() {
            f[name.as_str()]
                .as_str()
                .and_then(|k| map.get(k))
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
        } else {
            let raw = f[name.as_str()].as_f64().unwrap_or(0.0).max(0.0);
            feat["max"].as_f64().map_or(raw, |m| raw.min(m))
        };
        d += w * v;
    }
    d.clamp(0.0, 1.0)
}

/// A calibration task's features in the spec's terms.
pub fn task_features(task: &Value) -> Value {
    let extra = task["files"].as_object().map_or(0, serde_json::Map::len);
    let size = match task["size"].as_str() {
        Some("small") => "S",
        Some("medium") => "M",
        Some("large") => "L",
        _ => "M",
    };
    let ext = match task["language"].as_str() {
        Some("rust") => "solution.rs",
        Some("shell") => "solution.sh",
        _ => "solution.py",
    };
    let mut text = format!(
        "{} {} {ext}",
        task["id"].as_str().unwrap_or(""),
        task["task"].as_str().unwrap_or("")
    );
    let mut names: Vec<&String> = task["files"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, _)| k)
        .collect();
    // Sorted whatever the map keeps (canonical, as without preserve_order).
    names.sort();
    for k in names {
        text.push(' ');
        text.push_str(k);
    }
    json!({"files": 1 + extra, "crates": 0, "size": size, "rework": 0, "text": text})
}

/// Logistic fit p(d) = 1 / (1 + e^-(a + b d)) by Newton's method with a
/// small ridge (keeps separable data finite). Returns (a, b).
pub fn fit_logistic(points: &[(f64, bool)]) -> (f64, f64) {
    let (mut a, mut b) = (0.0f64, 0.0f64);
    let ridge = 1e-3;
    for _ in 0..100 {
        let (mut ga, mut gb, mut haa, mut hab, mut hbb) =
            (-ridge * a, -ridge * b, ridge, 0.0, ridge);
        for &(d, y) in points {
            let p = 1.0 / (1.0 + (-(a + b * d)).exp());
            let r = f64::from(u8::from(y)) - p;
            let w = p * (1.0 - p);
            ga += r;
            gb += r * d;
            haa += w;
            hab += w * d;
            hbb += w * d * d;
        }
        let det = haa * hbb - hab * hab;
        if det.abs() < 1e-12 {
            break;
        }
        let da = (hbb * ga - hab * gb) / det;
        let db = (haa * gb - hab * ga) / det;
        a += da;
        b += db;
        if da.abs() + db.abs() < 1e-9 {
            break;
        }
    }
    (a, b)
}

/// The difficulty where the fit crosses `p` (None for a flat fit).
pub fn crossing(fit: (f64, f64), p: f64) -> Option<f64> {
    (fit.1.abs() > 1e-9 && p.is_finite() && p > 0.0 && p < 1.0)
        .then(|| ((p / (1.0 - p)).ln() - fit.0) / fit.1)
        .filter(|x| x.is_finite())
}

/// xorshift, seeded: the bootstrap is reproducible.
struct Rng(u64);
impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

/// A crossing with its bootstrap 95% interval (400 resamples, seeded).
pub fn crossing_ci(points: &[(f64, bool)], p: f64, seed: u64) -> Option<(f64, [f64; 2])> {
    let at = crossing(fit_logistic(points), p)?;
    let mut rng = Rng(seed | 1);
    let mut xs: Vec<f64> = (0..400)
        .filter_map(|_| {
            let s: Vec<(f64, bool)> = (0..points.len())
                .map(|_| points[rng.below(points.len())])
                .collect();
            crossing(fit_logistic(&s), p).filter(|x| x.is_finite())
        })
        .collect();
    if xs.len() < 200 {
        return Some((at, [f64::NEG_INFINITY, f64::INFINITY]));
    }
    xs.sort_by(f64::total_cmp);
    let q = |f: f64| xs[((xs.len() - 1) as f64 * f).round() as usize];
    Some((at, [q(0.025), q(0.975)]))
}

/// Critical points from outcomes per effort level (`(effort, points)`,
/// cheapest first): for each pair of neighbouring levels, the difficulty
/// where the cheaper one falls below the setpoint, if the dearer one still
/// meets it there. Each: `{below, above, at, ci95, held}`.
pub fn critical_points(
    levels: &[(&str, Vec<(f64, bool)>)],
    setpoint: f64,
    seed: u64,
) -> Vec<Value> {
    let mut out = vec![];
    for w in levels.windows(2) {
        let ((lo, lp), (hi, hp)) = (&w[0], &w[1]);
        let Some((at, ci)) = crossing_ci(lp, setpoint, seed) else {
            continue;
        };
        let up = fit_logistic(hp);
        let p_hi = 1.0 / (1.0 + (-(up.0 + up.1 * at)).exp());
        let meets = p_hi >= setpoint;
        let held = !meets
            || (ci[1] - ci[0]).partial_cmp(&MAX_BOUNDARY_WIDTH) != Some(std::cmp::Ordering::Less);
        out.push(json!({"below": lo, "above": hi, "at": at, "ci95": ci,
                        "higher_effort_rate_there": p_hi, "held": held,
                        "fit": {"a": fit_logistic(lp).0, "b": fit_logistic(lp).1}}));
    }
    out
}

/// The effort a task of `difficulty` needs: the cheapest whose boundary it
/// is below. None while any boundary it depends on is held (dispatch then
/// falls back to the planning heuristic).
pub fn effort_for(boundaries: &[Value], difficulty: f64) -> Option<String> {
    for b in boundaries {
        if b["held"] != false {
            return None;
        }
        if difficulty < b["at"].as_f64()? {
            return b["below"].as_str().map(str::to_owned);
        }
    }
    boundaries
        .last()
        .and_then(|b| b["above"].as_str().map(str::to_owned))
}

/// The cheapest level (effort or temperature) whose tasks pass by the tier
/// rule. `levels`: (name, passed tasks, judged tasks, cost), cheapest first
/// by cost. None when no level passes (keep the default).
pub fn cheapest_passing(levels: &[(String, usize, usize, f64)], setpoint: f64) -> Option<String> {
    let mut v: Vec<&(String, usize, usize, f64)> = levels.iter().collect();
    v.sort_by(|a, b| a.3.total_cmp(&b.3));
    v.into_iter()
        .find(|(_, k, n, _)| decide(*k, *n, setpoint) == Outcome::Pass)
        .map(|l| l.0.clone())
}

/// Calibration attempts finding the boundaries costs per agent·model:
/// every effort level on `BANDS x TASKS_PER_BAND` tasks, `trials` each,
/// times the temperature grid where the agent takes one.
pub fn boundary_attempts(agent: &str, trials: usize) -> u64 {
    let temps = if takes_temperature(agent) {
        TEMPERATURES.len()
    } else {
        1
    };
    (EFFORTS.len() * BANDS * TASKS_PER_BAND * trials * temps) as u64
}

/// The tune-state entry dispatch reads: boundaries, the class map, the
/// temperature pick, the seed, and top-p/top-k left at the default.
pub fn state_entry(boundaries: &[Value], temperature: Option<f64>) -> Value {
    // A queue row's effort class maps to the effort its typical difficulty
    // needs; while a boundary is held the class keeps its own name.
    let class: serde_json::Map<String, Value> = EFFORTS
        .iter()
        .zip(CLASS_DIFFICULTY)
        .map(|(c, d)| {
            let e = effort_for(boundaries, *d).unwrap_or_else(|| (*c).to_owned());
            ((*c).to_owned(), json!(e))
        })
        .collect();
    json!({"boundaries": boundaries, "class": class, "temperature": temperature,
           "seed": CALIBRATION_SEED, "top_p": "provider default", "top_k": "provider default"})
}

/// The cut-offs planning's classifier reads (`tune.effort_cutoffs.MODEL`):
/// `low_max` = the low/medium boundary, `high_min` = the medium/high one;
/// `held` while either is held or missing (the heuristic applies then).
pub fn cutoffs(boundaries: &[Value]) -> Value {
    let at = |below: &str| {
        boundaries
            .iter()
            .find(|b| b["below"] == below)
            .filter(|b| b["held"] == false)
            .and_then(|b| b["at"].as_f64())
    };
    let (lo, hi) = (at("low"), at("medium"));
    json!({"low_max": lo, "high_min": hi, "held": lo.is_none() || hi.is_none(),
           "boundaries": boundaries, "seed": CALIBRATION_SEED,
           "top_p": "provider default", "top_k": "provider default"})
}

/// A text table of the boundaries for the calibration report.
pub fn table(boundaries: &[Value]) -> String {
    let mut s = String::from("below   above   at      ci95              held\n");
    for b in boundaries {
        s += &format!(
            "{:<7} {:<7} {:<7.2} [{:.2}, {:.2}]  {}\n",
            b["below"].as_str().unwrap_or(""),
            b["above"].as_str().unwrap_or(""),
            b["at"].as_f64().unwrap_or(f64::NAN),
            b["ci95"][0].as_f64().unwrap_or(f64::NAN),
            b["ci95"][1].as_f64().unwrap_or(f64::NAN),
            b["held"]
        );
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Outcomes from a known curve: pass rate crosses 0.85 at `edge`.
    fn synthetic(edge: f64, seed: u64) -> Vec<(f64, bool)> {
        let mut r = Rng(seed);
        let n = BANDS * TASKS_PER_BAND * 3;
        (0..n)
            .map(|i| {
                let d = i as f64 / n as f64;
                let p = 1.0 / (1.0 + (-(20.0 * (edge - d) + (0.85f64 / 0.15).ln())).exp());
                (d, (r.below(10_000) as f64) < p * 10_000.0)
            })
            .collect()
    }

    #[test]
    fn the_fit_recovers_known_boundaries() {
        let levels = vec![
            ("low", synthetic(0.3, 7)),
            ("medium", synthetic(0.6, 11)),
            ("high", synthetic(1.5, 13)),
        ];
        let b = critical_points(&levels, 0.85, CALIBRATION_SEED);
        assert_eq!(b.len(), 2);
        let at = |i: usize| b[i]["at"].as_f64().unwrap();
        assert!((at(0) - 0.3).abs() < 0.08, "{b:?}");
        assert!((at(1) - 0.6).abs() < 0.08, "{b:?}");
        assert!(b.iter().all(|x| x["held"] == false), "{b:?}");
        assert_eq!(effort_for(&b, 0.1).as_deref(), Some("low"));
        assert_eq!(effort_for(&b, 0.45).as_deref(), Some("medium"));
        assert_eq!(effort_for(&b, 0.9).as_deref(), Some("high"));
        let c = cutoffs(&b);
        assert_eq!(c["held"], false);
        assert!((c["low_max"].as_f64().unwrap() - 0.3).abs() < 0.08);
        let e = state_entry(&b, None);
        assert_eq!(
            e["class"],
            json!({"low": "low", "medium": "medium", "high": "high"})
        );
        assert!(table(&b).contains("low"));
    }

    #[test]
    fn a_boundary_the_data_cannot_place_is_held() {
        let few: Vec<(f64, bool)> = synthetic(0.3, 3).into_iter().step_by(20).collect();
        let b = critical_points(&[("low", few), ("high", synthetic(3.0, 5))], 0.85, 1);
        assert_eq!(b[0]["held"], true, "{b:?}");
        assert_eq!(effort_for(&b, 0.05), None);
        assert_eq!(cutoffs(&b)["held"], true);
    }

    #[test]
    fn the_cheapest_level_that_passes_is_picked() {
        let l = |n: &str, k, c| (n.to_owned(), k, 40usize, c);
        let pick = cheapest_passing(
            &[l("high", 39, 3.0), l("low", 28, 1.0), l("medium", 33, 2.0)],
            0.7,
        );
        assert_eq!(pick.as_deref(), Some("medium"));
        assert_eq!(cheapest_passing(&[l("0.0", 10, 1.0)], 0.7), None);
        assert!(takes_temperature("Qwen-OR") && !takes_temperature("Codex"));
    }

    #[test]
    fn difficulty_follows_the_shared_spec() {
        let spec: Value = serde_json::from_str(
            r#"{"base": 0.35, "features": {
            "files": {"weight": 0.03, "max": 10}, "crates": {"weight": 0.15, "max": 3},
            "size": {"weight": 0.2, "map": {"S": 0, "M": 0.5, "L": 1}},
            "rework": {"weight": 0.3},
            "area_engine": {"weight": 0.35, "pattern": "layout|paint|engine"},
            "area_docs": {"weight": -0.3, "pattern": "doc|readme|\\.md$|tests?-only"},
            "lang_rust": {"weight": 0.05, "pattern": "\\.rs$"}}}"#,
        )
        .unwrap();
        let doc = difficulty(
            &spec,
            &json!({"files": 1, "size": "S", "text": "fix README.md"}),
        );
        let fix = difficulty(&spec, &json!({"files": 1, "size": "M", "text": "src/x.rs"}));
        let eng = difficulty(
            &spec,
            &json!({"files": 5, "crates": 2, "size": "L", "rework": 1, "text": "layout engine a.rs"}),
        );
        assert!((doc - 0.08).abs() < 1e-9, "{doc}");
        assert!((fix - (0.35 + 0.03 + 0.1 + 0.05)).abs() < 1e-9, "{fix}");
        assert!(doc < fix && fix < eng && eng <= 1.0);
        assert!(pattern_matches("tests?-only", "a test-only change"));
        assert_eq!(difficulty(&Value::Null, &json!({})), 0.5);
        assert_eq!(boundary_attempts("Codex", 3), 360);
        assert_eq!(boundary_attempts("Qwen-OR", 3), 1080);
    }

    #[test]
    fn crossing_rejects_probabilities_outside_the_open_unit_interval() {
        let fit = (-1.25, 2.5);
        assert_eq!(crossing(fit, 0.0), None);
        assert_eq!(crossing(fit, 1.0), None);
        assert_eq!(crossing(fit, -0.2), None);
        assert_eq!(crossing(fit, 1.2), None);
        assert_eq!(crossing(fit, f64::NAN), None);
        assert_eq!(crossing(fit, 0.5), Some(0.5));
    }

    #[test]
    fn helper_edges_are_defined_for_empty_and_malformed_inputs() {
        assert_eq!(fit_logistic(&[]), (0.0, 0.0));
        assert_eq!(crossing((1.0, 0.0), 0.5), None);
        assert_eq!(crossing_ci(&[], 0.85, 4), None);
        assert!(critical_points(&[("low", vec![])], 0.85, 4).is_empty());
        assert_eq!(effort_for(&[], 0.5), None);
        assert_eq!(effort_for(&[json!({"held": false})], 0.5), None);
        assert_eq!(cutoffs(&[])["held"], true);
        assert_eq!(
            table(&[]),
            "below   above   at      ci95              held\n"
        );
        assert_eq!(cheapest_passing(&[], 0.7), None);
        assert_eq!(boundary_attempts("Codex", 0), 0);
    }

    #[test]
    fn task_features_and_pattern_matching_cover_defaults_and_boundaries() {
        let f = task_features(&json!({
            "id": "T42", "task": "Paint UI", "size": "huge", "language": "unknown",
            "files": {"src/a.rs": {}, "README.md": {}}
        }));
        assert_eq!(f["files"], 3);
        assert_eq!(f["size"], "M");
        assert_eq!(f["text"], "T42 Paint UI solution.py README.md src/a.rs");
        assert!(pattern_matches("paint|draw$", "Paint the panel"));
        assert!(!pattern_matches("draw$", "redrawn now"));
        assert!(pattern_matches("\\.rs$", "src/lib.rs"));
        assert!(pattern_matches("colou?r", "COLOR"));
        assert_eq!(
            difficulty(
                &json!({"features": {"x": {"weight": 2.0, "max": 4.0}}}),
                &json!({"x": 3.0})
            ),
            1.0
        );
    }

    #[test]
    fn spec_reading_returns_null_for_missing_and_malformed_files() {
        let root = std::env::temp_dir().join(format!("effort-spec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(crate::store::config_dir(&root)).unwrap();
        assert_eq!(read_spec(&root), Value::Null);
        std::fs::write(crate::store::config(&root, FEATURES_FILE), "{broken").unwrap();
        assert_eq!(read_spec(&root), Value::Null);
        std::fs::write(
            crate::store::config(&root, FEATURES_FILE),
            r#"{"base":0.4,"features":{}}"#,
        )
        .unwrap();
        assert_eq!(read_spec(&root)["base"], 0.4);
        std::fs::remove_dir_all(root).unwrap();
    }
}

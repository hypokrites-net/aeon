// SPDX-License-Identifier: BSD-3-Clause
use super::*;

pub fn usage(a: &mut Value, u: &Value, agent: &str) {
    let claude = agent.to_lowercase().contains("claude");
    for k in ["reasoning_tokens", "input_tokens", "output_tokens"] {
        let alias = match k {
            "reasoning_tokens" => "reasoning_output_tokens",
            "input_tokens" => "tokens_in",
            _ => "tokens_out",
        };
        let value = [
            &u[k],
            &u["usage"][k],
            &u[alias],
            &u["payload"]["info"]["total_token_usage"][k],
            &u["payload"]["info"]["total_token_usage"][alias],
            &u["info"]["total_token_usage"][k],
            &u["info"]["total_token_usage"][alias],
            &a[k],
            &a[alias],
        ]
        .into_iter()
        .find_map(Value::as_u64);
        a[k] = json!(value);
        if value.is_none() {
            a["missing"][k] = json!(if claude && k == "reasoning_tokens" {
                "included_in_output"
            } else {
                "not exposed"
            })
        }
    }
    a["included_in_output"] = json!(claude);
    if u["overflow"].is_boolean() {
        a["overflow"] = u["overflow"].clone()
    }
    if a["failure_class"] == "reasoning-overflow" {
        a["overflow"] = json!(true)
    }
    if a["overflow"] == true {
        a["pass"] = json!(false);
        a["failure_class"] = json!("reasoning-overflow")
    }
    if a["wall_seconds"].is_null() {
        a["wall_seconds"] = json!(a["wall_minutes"].as_f64().map(|x| 60. * x))
    }
    for k in ["overflow", "wall_seconds"] {
        if a[k].is_null() {
            a[k] = Value::Null;
            a["missing"][k] = json!("not exposed")
        }
    }
}

pub(super) fn eligible(a: &Value) -> bool {
    if !a["pass"].is_boolean()
        || !a["harness"].is_null()
        || a["held"] == true
        || a["void"] == true
        || a["item"]["split"] == "held-out"
        || !matches!(string(a, "owner"), "" | "agent")
    {
        return false;
    }
    matches!(
        string(a, "failure_class"),
        "" | "wrong-result"
            | "weak-test"
            | "wrong-oracle"
            | "incomplete"
            | "ignored-brief"
            | "broken-package"
            | "reasoning-overflow"
            | "edit-format"
            | "asked-question"
            | "empty-diff"
    ) || a["owner"] == "agent"
}
fn unit(a: &Value) -> String {
    json!([a["agent"], a["model"], a["effort"]]).to_string()
}
fn mean(x: &[f64]) -> f64 {
    x.iter().sum::<f64>() / x.len() as f64
}
fn sd(x: &[f64]) -> f64 {
    let m = mean(x);
    (x.iter().map(|v| (v - m).powi(2)).sum::<f64>() / (x.len().saturating_sub(1).max(1) as f64))
        .sqrt()
}
fn summary(x: &[f64]) -> Value {
    let n = x.len();
    let m = mean(x);
    let w = 1.96 * sd(x) / (n as f64).sqrt();
    json!({"n":n,"mean":m,"ci95":(n>1).then_some([m-w,m+w]),"claim":claim(n)})
}
fn claim(n: usize) -> &'static str {
    if n > 30 { "claim" } else { "no claim" }
}
fn corr(pairs: &[(f64, f64)]) -> Option<f64> {
    let (x, y): (Vec<_>, Vec<_>) = pairs.iter().copied().unzip();
    let (a, b) = (mean(&x), mean(&y));
    let c = pairs.iter().map(|(u, v)| (u - a) * (v - b)).sum::<f64>()
        / (sd(&x) * sd(&y) * (x.len() as f64 - 1.));
    c.is_finite().then_some(c)
}
fn normalise(rows: &mut [Value]) {
    let mut samples: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    for a in rows.iter() {
        if let Some(v) = a["reasoning_tokens"].as_f64() {
            samples.entry(unit(a)).or_default().push(v)
        }
    }
    let mut scales = BTreeMap::new();
    for (key, mut x) in samples {
        x.sort_by(f64::total_cmp);
        let n = x.len();
        let median = (x[n / 2] + x[(n - 1) / 2]) / 2.;
        let logs: Vec<_> = x.iter().map(|v| v.ln_1p()).collect();
        scales.insert(key, (median, x[n - 1], mean(&logs), sd(&logs)));
    }
    for a in rows {
        if let Some(&(m, top, mu, sigma)) = scales.get(&unit(a)) {
            let v = if a["overflow"] == true {
                Some(top)
            } else {
                a["reasoning_tokens"].as_f64()
            };
            if let Some(v) = v {
                a["normalised"] = json!((m > 0.).then(|| v / m));
                a["log_z"] = json!((sigma > 0.).then(|| (v.ln_1p() - mu) / sigma))
            }
        }
    }
}
fn logistic(x: f64) -> f64 {
    1. / (1. + (-x).exp())
}

// Damped Fisher scoring with unit normal priors on theta, b and a-1.
// Conditional standard errors use diagonal penalised information.
fn fit(
    data: &[(usize, usize, f64)],
    agents: usize,
    items: usize,
    two: bool,
) -> (Vec<Value>, Vec<Value>) {
    let mut theta = vec![0.; agents];
    let mut b = vec![0.; items];
    let mut a = vec![1.; items];
    let mut info = vec![1.; agents + 2 * items];
    for _ in 0..200 {
        let mut score: Vec<f64> = theta
            .iter()
            .chain(&b)
            .map(|x| -x)
            .chain(a.iter().map(|x| 1. - x))
            .collect();
        info.fill(1.);
        for &(u, i, y) in data {
            let d = theta[u] - b[i];
            let p = logistic(a[i] * d);
            for (j, x) in [(u, a[i]), (agents + i, -a[i]), (agents + items + i, d)] {
                score[j] += x * (y - p);
                info[j] += p * (1. - p) * x * x
            }
        }
        let mut delta = 0f64;
        for (j, x) in theta.iter_mut().chain(&mut b).chain(&mut a).enumerate() {
            if !two && j >= agents + items {
                break;
            }
            let step = 0.25 * (score[j] / info[j]).clamp(-1., 1.);
            *x += step;
            if j >= agents + items {
                *x = x.clamp(0.05, 5.)
            }
            delta = delta.max(step.abs());
        }
        if delta < 1e-7 {
            break;
        }
    }
    let se = |j: usize| 1. / info[j].sqrt();
    ((0..agents).map(|j|json!({"theta":theta[j],"se":se(j)})).collect(),
 (0..items).map(|j|json!({"b":b[j],"a":a[j],"se_b":se(agents+j),"se_a":if two{se(agents+items+j)}else{0.}})).collect())
}

fn horizon(x: &[(f64, f64)]) -> Option<f64> {
    if !x.iter().any(|p| p.1 == 0.) || !x.iter().any(|p| p.1 == 1.) {
        return None;
    }
    let mu = mean(&x.iter().map(|p| p.0).collect::<Vec<_>>());
    let (mut a, mut b) = (0., 0.);
    for _ in 0..80 {
        let (mut g, mut h, mut aa, mut ab, mut bb) = (-a, -b, 1., 0., 1.);
        for &(t, y) in x {
            let z = t - mu;
            let p = logistic(a + b * z);
            let w = p * (1. - p);
            g += y - p;
            h += z * (y - p);
            aa += w;
            ab += w * z;
            bb += w * z * z
        }
        let det = aa * bb - ab * ab;
        a += (bb * g - ab * h) / det;
        b += (aa * h - ab * g) / det;
    }
    (b < -1e-6)
        .then(|| (mu - a / b).exp())
        .filter(|v| v.is_finite())
}

fn own(db: &Path, items: &mut BTreeMap<String, Value>, rows: &mut Vec<Value>) -> io::Result<()> {
    let conn =
        rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(io::Error::other)?;
    let mut q=conn.prepare("SELECT task,run_id,agent,model,effort,role,tokens_in,tokens_out,duration_s,result,extra,params FROM work_record WHERE kind='run-end' AND task IS NOT NULL ORDER BY run_id").map_err(io::Error::other)?;
    let mut data = q.query([]).map_err(io::Error::other)?;
    while let Some(r) = data.next().map_err(io::Error::other)? {
        let field = |i: usize| r.get::<_, String>(i).unwrap_or_default();
        let extra: Value = serde_json::from_str(&field(10))?;
        let params: Value = serde_json::from_str(&field(11))?;
        let id = format!("own-{}", field(0));
        let mut task =
            json!({"source":"own","origin":"own","age":"unknown","id":id,"role":field(5)});
        for k in [
            "brief",
            "tests",
            "files",
            "type",
            "patch",
            "open",
            "regression",
            "suite",
            "multi_repo",
            "network",
            "benchmark",
            "oracle",
            "two_platforms",
        ] {
            task[k] = if extra[k].is_null() {
                params[k].clone()
            } else {
                extra[k].clone()
            }
        }
        task["task"] = task["brief"].clone();
        let (scope, parts) = items::scope(&task);
        task["scope"] = json!(scope);
        task["scope_parts"] = json!(parts);
        task["difficulty"] = json!({"prior":scope,"human_time":null,"source_label":null});
        let pass =
            matches!(field(9).as_str(), "pass" | "done" | "ok") && extra["failure_class"].is_null();
        if !pass && extra["failure_class"].is_null() {
            continue;
        }
        items.entry(id.clone()).or_insert(task);
        rows.push(json!({
            "task":id,"run_id":field(1),"agent":field(2),"model":field(3),"effort":field(4),
            "input_tokens":r.get::<_,i64>(6).ok(),"output_tokens":r.get::<_,i64>(7).ok(),
            "wall_seconds":r.get::<_,f64>(8).ok(),"pass":pass,"owner":extra["owner"],
            "failure_class":extra["failure_class"],"usage":extra["usage"],
            "held":extra["held"],"void":extra["void"],"harness":extra["harness"]
        }));
    }
    Ok(())
}

pub(super) fn results(root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut paths = vec![root.join("result.json")];
    if root.exists() {
        for e in fs::read_dir(root)? {
            let e = e?;
            if e.file_type()?.is_dir() {
                paths.push(e.path().join("result.json"))
            }
        }
    }
    paths.retain(|p| p.is_file());
    paths.sort();
    Ok(paths)
}

pub fn measure(out: &Path, root: &Path, work: Option<&PathBuf>) -> io::Result<Value> {
    let bank = out.join("failed.json");
    let mut items = BTreeMap::new();
    let mut rows = vec![];
    if root.exists() {
        let state = crate::prompt::ab::load_state(root)?;
        if let Some(imported) = state["book"].as_object() {
            rows.extend(imported.values().cloned())
        }
    }
    if bank.exists() {
        for mut t in read(&bank)?.as_array().ok_or_else(invalid)?.clone() {
            rows.extend(t["attempts"].take().as_array().ok_or_else(invalid)?.clone());
            items.insert(string(&t, "id").to_owned(), t);
        }
    }
    if out.join("MANIFEST.json").exists() {
        for name in read(&out.join("MANIFEST.json"))?["suites"]
            .as_array()
            .ok_or_else(invalid)?
            .iter()
            .filter_map(Value::as_str)
        {
            if !safe(name) {
                return Err(invalid());
            }
            for t in read(&out.join(format!("{name}.json")))?["tasks"]
                .as_array()
                .ok_or_else(invalid)?
            {
                items.insert(string(t, "id").to_owned(), t.clone());
            }
        }
    }
    if let Some(db) = work {
        own(db, &mut items, &mut rows)?
    }
    let strikes = crate::strike::Strikes::load(crate::strike::state_of(root))?;
    let mut left = crate::strike::Left::default();
    for p in results(root)? {
        let mut d = read(&p)?;
        if !runner::is_book(string(&d, "suite")) {
            continue;
        }
        left.merge(&strikes.mark(p.parent().unwrap_or(root), &mut d));
        if (!d["void"].is_null() && d["void"] != false) || d["held"] == true || d["ranked"] == false
        {
            continue;
        }
        for mut a in d["attempts"].as_array().ok_or_else(invalid)?.clone() {
            for k in ["agent", "model", "effort"] {
                if !d[k].is_null() {
                    a[k] = d[k].clone()
                }
            }
            rows.push(a)
        }
    }
    let mut seen = BTreeSet::new();
    for a in &mut rows {
        let agent = a["agent"].clone();
        usage(a, &a["usage"].clone(), agent.as_str().unwrap_or_default());
        if a["pass"] == false && a["failure_class"].is_null() {
            a["failure_class"] = json!("wrong-result")
        }
    }
    // An attempt may come from the bank or the work records as well.
    let marked = rows.iter().filter(|a| a["void"] == true);
    let mut struck: BTreeSet<String> = marked.map(|a| string(a, "run_id").to_owned()).collect();
    for a in rows
        .iter()
        .filter(|a| a["void"] != true && items.contains_key(string(a, "task")))
    {
        let id = string(a, "run_id");
        if let Some(why) = strikes.why(id)
            && struck.insert(id.to_owned())
        {
            left.add(string(a, "agent"), &why, &strikes.who(id));
        }
    }
    rows.retain(|a| {
        eligible(a)
            && !strikes.has(string(a, "run_id"))
            && items.contains_key(string(a, "task"))
            && seen.insert(string(a, "run_id").to_owned())
    });
    rows.sort_by(|x, y| string(x, "run_id").cmp(string(y, "run_id")));
    normalise(&mut rows);
    let mut agents = BTreeMap::new();
    let mut keys = BTreeMap::new();
    let mut data = vec![];
    let mut grouped: BTreeMap<&str, Vec<&Value>> = BTreeMap::new();
    let mut times: BTreeMap<String, Vec<(f64, f64)>> = BTreeMap::new();
    for a in &rows {
        let id = string(a, "task");
        let agent = unit(a);
        let y = if a["pass"] == true { 1. } else { 0. };
        let u = agents.len();
        let i = keys.len();
        data.push((
            *agents.entry(agent.clone()).or_insert(u),
            *keys.entry(id).or_insert(i),
            y,
        ));
        grouped.entry(id).or_default().push(a);
        if let Some(m) = items[id]["difficulty"]["human_time"]
            .as_f64()
            .filter(|m| *m > 0.)
        {
            times.entry(agent).or_default().push((m.ln(), y))
        }
    }
    let (r, b) = fit(&data, agents.len(), keys.len(), false);
    let (theta, irt) = fit(&data, agents.len(), keys.len(), true);
    let mut report = json!({"agents":{},"items":{},"origin":{"public":{"attempts":0,"passes":0},"own":{"attempts":0,"passes":0}}});
    for a in &rows {
        let origin = items::origin(string(&items[string(a, "task")], "source"));
        bump(&mut report["origin"][origin]["attempts"]);
        if a["pass"] == true {
            bump(&mut report["origin"][origin]["passes"]);
        }
    }
    for (key, u) in agents {
        report["agents"][&key] = json!({"rasch":r[u],"two_pl":theta[u],"horizon_minutes":times.get(&key).and_then(|x|horizon(x))})
    }
    let mut failed = vec![];
    let mut pairs = vec![];
    let mut rates = vec![];
    for (id, group) in grouped {
        let i = keys[id];
        let n = group.len();
        let k = group.iter().filter(|a| a["pass"] == false).count();
        let rate = k as f64 / n as f64;
        let (lo, hi) = crate::profile::wilson(k as u64, n as u64);
        let spends = |pass: Option<bool>| {
            group
                .iter()
                .filter(|a| pass.is_none_or(|p| a["pass"] == p))
                .filter_map(|a| a["normalised"].as_f64())
                .collect::<Vec<_>>()
        };
        let all = spends(None);
        let m = mean(&all);
        let difficulty = irt[i]["b"].as_f64().unwrap();
        if all.len() > 30 {
            pairs.push((m, difficulty));
            rates.push((m, rate))
        }
        let t = items.get_mut(id).unwrap();
        let prior = string(t, "scope");
        let minutes = t["difficulty"]["human_time"].as_f64();
        let disagreement = n > 30
            && ((lo > 0.5 && (prior == "S1" || minutes.is_some_and(|x| x < 15.)))
                || (hi < 0.5
                    && (matches!(prior, "S4" | "S5") || minutes.is_some_and(|x| x > 240.))));
        let measured = json!({
            "source":t["source"],"age":t["age"],"origin":items::origin(string(t,"source")),"n":n,"failures":k,"failure_rate":rate,"wilson95":[lo,hi],"claim":claim(n),
            "rasch":b[i],"two_pl":irt[i],"elo":1500.+400.*b[i]["b"].as_f64().unwrap()/10f64.ln(),
            "non_discriminating":k==0||k==n,"disagreement":disagreement,
            "reasoning_effort_index":{
                "all":summary(&all),"passes":summary(&spends(Some(true))),
                "failures":summary(&spends(Some(false)))
            },
            "high_spend_all_pass":m>1.5&&k==0,"trap":m<0.75&&rate>=0.5
        });
        report["items"][id] = measured.clone();
        t["difficulty"]["measured"] = measured;
        report["difficulty"][id] = t["difficulty"].clone();
        report["checks"][id] = t["answer_check"]["kind"].clone();
        if k > 0 {
            t["attempts"] = json!(group);
            failed.push(t.clone());
        }
    }
    report["correlations"] = json!({"two_pl":corr(&pairs),"failure_rate":corr(&rates),"n":pairs.len(),"claim":claim(pairs.len())});
    failed.sort_by(|x, y| rating(y).total_cmp(&rating(x)));
    left.note(&mut report);
    write(&bank, &json!(failed))?;
    write(&out.join("difficulty.json"), &report)?;
    Ok(report)
}
pub fn rating(t: &Value) -> f64 {
    t["difficulty"]["measured"]["elo"]
        .as_f64()
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_and_own_attempts_are_reported_separately() -> io::Result<()> {
        let dir = crate::bounded::scratch("origins");
        write(
            &dir.join("MANIFEST.json"),
            &json!({"suites":["book-mixed"]}),
        )?;
        write(
            &dir.join("book-mixed.json"),
            &json!({"tasks":[
                {"id":"p","source":"natural-plan","age":"public-by-2026-12-21"},
                {"id":"q","source":"own"}
            ]}),
        )?;
        write(
            &dir.join("result.json"),
            &json!({"suite":"book-mixed","agent":"test","attempts":[
                {"task":"p","run_id":"first","pass":true},
                {"task":"q","run_id":"second","pass":false}
            ]}),
        )?;
        let report = measure(&dir, &dir, None)?;
        assert_eq!(report["origin"]["public"], json!({"attempts":1,"passes":1}));
        assert_eq!(report["origin"]["own"], json!({"attempts":1,"passes":0}));
        assert_eq!(report["items"]["p"]["age"], "public-by-2026-12-21");
        // A struck attempt leaves the measures, the bank of failures too.
        std::fs::create_dir_all(crate::store::ledger_dir(&dir))?;
        let strike = json!({"event":"strike","run_id":"second","reason":"x"});
        std::fs::write(crate::store::records_file(&dir), format!("{strike}\n"))?;
        let report = measure(&dir, &dir, None)?;
        assert_eq!(report["origin"]["own"], json!({"attempts":0,"passes":0}));
        assert_eq!(report["left_out"]["runs"], 1);
        Ok(())
    }
}

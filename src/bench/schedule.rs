// SPDX-License-Identifier: BSD-3-Clause
use super::*;

fn policy() -> io::Result<Value> {
    Ok(serde_json::from_str(include_str!(
        "../../bench/schedule.json"
    ))?)
}

pub(super) fn reference(model: &str) -> io::Result<Option<Value>> {
    Ok(policy()?["calibration"]
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .find(|r| r["model"] == model)
        .cloned())
}

fn within_pace(item: &Value) -> bool {
    if item["pace_ok"] != true {
        return false;
    }
    let Some(quota) = item.get("quota") else {
        return true;
    };
    if item["tier"] == "free" {
        return true;
    }
    match (quota["projected"].as_u64(), quota["pace"].as_u64()) {
        (Some(used), Some(line)) if item["tier"] == "deposit" => used <= line,
        (Some(used), Some(line)) => used < line,
        _ => false,
    }
}

/// Plan from one roster row per enrolled agent and bench report rows at Unix
/// time `now` (seconds). The caller supplies `pace_ok` for the full batch.
/// Optional paid-tier `quota: {projected, pace}` compares weekly use including
/// the batch to the current pace line in matching unsigned units (e.g. cents).
/// Blocked jobs stay due. The caller owns reservations, dispatch and waiting
/// for a new configuration's result before scoring its trial.
pub fn plan(roster: &Value, history: &Value, now: u64, stopped: bool) -> io::Result<Value> {
    let policy = policy()?;
    let priority = policy["priority"].as_array().ok_or_else(invalid)?;
    let period = policy["period_days"].as_u64().ok_or_else(invalid)? * 86400;
    let mut jobs = Vec::new();
    let history = history.as_array().ok_or_else(invalid)?;
    let mut seen = std::collections::BTreeSet::new();
    for item in roster.as_array().ok_or_else(invalid)? {
        for key in ["agent", "model", "provider"] {
            let label = item[key].as_str().ok_or_else(invalid)?;
            if label.trim().is_empty()
                || label.starts_with("--")
                || label.len() > 1024
                || label.chars().any(char::is_control)
                || label == "unknown"
            {
                return Err(invalid());
            }
        }
        // One active configuration per agent prevents alternating switch jobs.
        if !seen.insert(item["agent"].as_str().ok_or_else(invalid)?) {
            return Err(invalid());
        }
        let rank = priority
            .iter()
            .position(|tier| *tier == item["tier"])
            .ok_or_else(invalid)?;
        let mut runs = history.iter().filter(|r| {
            // A row with nothing but struck attempts is no measurement.
            r["measured"] != false
                && r["agent"] == item["agent"]
                && r["suite"] == policy["suite"]
                && r["trials"] == policy["trials"]
        });
        let latest = runs
            .clone()
            .filter(|r| r["version"] == policy["version"])
            .max_by_key(|r| r["last_run"].as_u64());
        let reason = match latest {
            None if runs.next().is_some() => "suite_version",
            None => "initial",
            Some(r) if r["model"] != item["model"] || r["provider"] != item["provider"] => "switch",
            Some(r)
                if now.saturating_sub(r["last_run"].as_u64().ok_or_else(invalid)?) >= period =>
            {
                "weekly"
            }
            _ => continue,
        };
        jobs.push((
            rank,
            json!({"agent":item["agent"],"model":item["model"],"provider":item["provider"],
            "tier":item["tier"],"reason":reason,"ready":!stopped && within_pace(item)}),
        ));
    }
    jobs.sort_by_key(|j| j.0);
    Ok(
        json!({"policy":policy,"stopped":stopped,"due":jobs.into_iter().map(|j|j.1).collect::<Vec<_>>()}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run() -> Value {
        json!({"agent":"a","model":"m","provider":"p","suite":"core",
            "version":2,"trials":3,"last_run":10})
    }

    fn roster() -> Value {
        json!([{"agent":"a","model":"m","provider":"p","tier":"deposit","pace_ok":true}])
    }

    #[test]
    fn already_ran_this_week() {
        let mut old = run();
        old["model"] = "old".into();
        old["last_run"] = 9.into();
        let jobs = plan(&roster(), &json!([run(), old]), 11, false).unwrap();
        assert_eq!(jobs["due"], json!([]));
    }

    #[test]
    fn switching_back_triggers_even_with_a_recent_run() {
        for key in ["model", "provider"] {
            let mut other = run();
            other[key] = "other".into();
            other["last_run"] = 11.into();
            let jobs = plan(&roster(), &json!([other, run()]), 12, false).unwrap();
            assert_eq!(jobs["due"][0]["reason"], "switch");
            assert_eq!(jobs["due"][0]["ready"], true);
        }
    }

    #[test]
    fn over_pace_waits_even_for_a_switch() {
        let mut agents = roster();
        agents[0]["model"] = "new".into();
        for (tier, projected, ready) in [
            ("deposit", 51, false),
            ("deposit", 50, true),
            ("subscription", 50, false),
            ("subscription", 49, true),
        ] {
            agents[0]["tier"] = tier.into();
            agents[0]["quota"] = json!({"projected":projected,"pace":50});
            let jobs = plan(&agents, &json!([run()]), 11, false).unwrap();
            assert_eq!(jobs["due"][0]["reason"], "switch");
            assert_eq!(jobs["due"][0]["ready"], ready, "{tier} {projected}");
        }
    }

    #[test]
    fn suite_version_change_is_due_immediately() {
        let mut old = run();
        old["version"] = 1.into();
        let jobs = plan(&roster(), &json!([old]), 11, false).unwrap();
        assert_eq!(jobs["due"][0]["reason"], "suite_version");
        assert_eq!(jobs["due"][0]["ready"], true);
    }

    #[test]
    fn weekly_due_switches_and_quota_gates() {
        let suite: Value = serde_json::from_str(include_str!("../../bench/core.json")).unwrap();
        let policy = policy().unwrap();
        assert_eq!(policy["version"], suite["version"]);
        assert_eq!(policy["suite"], suite["suite"]);
        assert_eq!(reference("gpt-4.1").unwrap().unwrap()["pass@1"], 0.20);
        assert!(reference("gpt-4.1-preview").unwrap().is_none());
        let roster = json!([
            {"agent":"a","model":"m","provider":"p","tier":"deposit"},
            {"agent":"b","model":"m","provider":"p","tier":"free","pace_ok":true},
            {"agent":"c","model":"m","provider":"p","tier":"subscription","pace_ok":false}]);
        assert!(plan(&json!([roster[0], roster[0]]), &json!([]), 0, false).is_err());
        let mut history = json!([{"agent":"b","model":"m","provider":"p","suite":"core","version":2,"trials":3,"last_run":10}]);
        let now = 7 * 86400 + 10;
        assert_eq!(
            plan(&roster, &history, now - 1, false).unwrap()["due"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        let jobs = plan(&roster, &history, now, false).unwrap();
        assert_eq!(jobs["due"][0]["reason"], "weekly");
        assert_eq!(jobs["due"][0]["ready"], true);
        for i in [1, 2] {
            assert_eq!(jobs["due"][i]["ready"], false);
        }
        assert_eq!(
            plan(&roster, &history, now, true).unwrap()["due"][0]["ready"],
            false
        );
        for key in ["model", "provider"] {
            history[0][key] = "old".into();
            assert_eq!(
                plan(&roster, &history, 11, false).unwrap()["due"][0]["reason"],
                "switch"
            );
            history[0][key] = roster[1][key].clone();
        }
    }
}

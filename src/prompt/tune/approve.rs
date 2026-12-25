// SPDX-License-Identifier: BSD-3-Clause
//! The token that ties an approval to the dry run it was given for.
use super::*;

/// An approval token's lifetime, seconds.
pub const APPROVAL_TTL_S: i64 = 24 * 3600;

/// What an approval covers: the plan without the usage reading, which moves
/// on by itself and has its own limit, and without the agents it leaves out.
pub(super) fn approved_part(plan: &Value) -> Value {
    let mut part = plan.clone();
    part["refused"] = Value::Null;
    for row in part["calibrations"].as_array_mut().into_iter().flatten() {
        row["quota_used_pct"] = Value::Null;
    }
    part
}

/// The approval token of a plan made at `made` (unix seconds): only that
/// plan, at that time, produces it.
pub fn plan_token(plan: &Value, made: i64) -> String {
    let h = crate::bench::fnv1a(format!("{}|{made}", approved_part(plan)).as_bytes());
    format!("{h:016x}-{made}")
}

/// Whether `token` approves `plan` at `now`: made by a dry run of this
/// same plan, at most `APPROVAL_TTL_S` old. Err says why not.
pub fn approve(token: Option<&str>, plan: &Value, now: DateTime<Utc>) -> Result<(), &'static str> {
    let token = token.ok_or("no approval was given")?;
    let made = token
        .rsplit_once('-')
        .and_then(|(_, made)| made.parse::<i64>().ok())
        .ok_or("the approval is not a token of a dry run")?;
    if !(0..=APPROVAL_TTL_S).contains(&(now.timestamp() - made)) {
        Err("the approval is older than 24 h")
    } else if plan_token(plan, made) != token {
        Err("the plan changed since the dry run")
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_holds_while_only_the_quota_readings_move() {
        let plan = |used: f64, attempts: u64| {
            json!({"calibrations": [{"agent": "A", "attempts": attempts, "quota_used_pct": used}],
                   "refused": [{"agent": "B", "refused": format!("quota at {used}%")}]})
        };
        let now = DateTime::from_timestamp(1_000, 0).unwrap();
        let token = plan_token(&plan(40.0, 75), 900);
        assert_eq!(approve(Some(&token), &plan(41.0, 75), now), Ok(()));
        let why = approve(Some(&token), &plan(40.0, 66), now).unwrap_err();
        assert_eq!(why, "the plan changed since the dry run");
    }
}

// SPDX-License-Identifier: BSD-3-Clause
use super::*;

const FAMILY: &str = "own family wrote these tasks";

fn known(name: &str) -> Option<&'static str> {
    let word = name.split(['-', '.', ' ', ':']).next()?;
    Some(match word {
        "anthropic" | "claude" | "opus" | "sonnet" | "haiku" | "fable" => "anthropic",
        "openai" | "codex" | "gpt" | "o1" | "o3" | "o4" => "openai",
        "google" | "gemini" | "gemma" | "agy" => "google",
        "grok" | "xai" => "xai",
        "deepseek" => "deepseek",
        "qwen" | "alibaba" => "alibaba",
        "glm" | "zhipu" | "zai" => "zai",
        "llama" | "meta" => "meta",
        "mistral" => "mistral",
        _ => return None,
    })
}

// A router can serve models from several providers. Prefer the model's
// maker over the transport or the name of the program invoking it.
fn provider(row: &Value) -> Option<String> {
    let model = string(row, "model").trim().to_ascii_lowercase();
    let agent = string(row, "agent").trim().to_ascii_lowercase();
    let explicit = string(row, "provider").trim().to_ascii_lowercase();
    let usable = |s: &str| !matches!(s, "" | "unknown" | "openrouter" | "local");
    if let Some(p) = model.rsplit('/').find_map(known) {
        return Some(p.into());
    }
    if let Some(p) = model.split('/').rev().skip(1).find(|p| usable(p)) {
        return Some(p.into());
    }
    if usable(&explicit) {
        return Some(known(&explicit).unwrap_or(&explicit).into());
    }
    known(&agent).map(String::from)
}

pub(super) fn attribute(doc: &mut Value, tasks: &[Value]) {
    let measured = provider(doc);
    let model = string(doc, "model");
    let mut authors = BTreeMap::new();
    let mut family = false;
    for t in tasks {
        let author = &t["author"];
        authors.insert(string(t, "id"), author);
        family |= measured.is_some() && measured == provider(author)
            || !matches!(model, "" | "unknown")
                && model.eq_ignore_ascii_case(string(author, "model"));
    }
    doc["authors"] = json!(authors);
    doc["ranked"] = json!(!family);
    // Existing report, rating and tuning readers all exclude a reason-valued
    // void. Keep the evidence for the pilot, including all actual passes.
    if family && (doc["void"].is_null() || doc["void"] == false) {
        doc["void"] = json!(FAMILY);
    }
}

#[derive(Default)]
struct Pilot {
    models: BTreeSet<String>,
    solved: BTreeMap<String, BTreeMap<String, bool>>,
}

pub(super) fn pilot(root: &Path) -> io::Result<Value> {
    let mut suites = BTreeMap::<String, Pilot>::new();
    let strikes = crate::strike::Strikes::load(crate::strike::state_of(root))?;
    for path in difficulty::results(root)? {
        let mut d = read(&path)?;
        if !string(&d, "suite").starts_with("own-") {
            continue;
        }
        strikes.mark(path.parent().unwrap_or(root), &mut d);
        if d["partial"] == true
            || d["held"] == true
            || d["error"].is_string()
            || !(d["void"].is_null() || d["void"] == false || d["void"] == FAMILY)
        {
            continue;
        }
        let model = string(&d, "model");
        if matches!(model, "" | "unknown") {
            return Err(io::Error::other("pilot requires named models"));
        }
        let group = suites.entry(string(&d, "suite").into()).or_default();
        group.models.insert(model.into());
        for a in d["attempts"].as_array().ok_or_else(invalid)? {
            if !difficulty::eligible(a) || a["stopped"] == true {
                continue;
            }
            let task = a["task"].as_str().ok_or_else(invalid)?;
            let passes = group.solved.entry(task.into()).or_default();
            *passes.entry(model.into()).or_default() |= a["pass"] == true;
        }
    }
    let mut report = json!({"suites":{}});
    for (name, pilot) in suites {
        let mut marks = json!({"models":pilot.models,"too_easy":[],"review":[],"incomplete":[]});
        for (id, results) in pilot.solved {
            let label = if results.len() != pilot.models.len() {
                "incomplete"
            } else if results.values().all(|&v| v) {
                "too_easy"
            } else if results.values().all(|&v| !v) {
                "review"
            } else {
                continue;
            };
            marks[label].as_array_mut().unwrap().push(json!(id));
        }
        report["suites"][name] = marks;
    }
    Ok(report)
}

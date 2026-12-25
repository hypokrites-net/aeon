// SPDX-License-Identifier: BSD-3-Clause
//! The names of agents: one table for every name that an agent has carried.
use serde_json::Value;

/// The spellings of agents' names in records, in small letters, and the name
/// each stands for.
const ALIASES: &[(&str, &str)] = &[
    ("claude", "Claude"),
    ("codex", "Codex"),
    ("deepseek", "DeepSeek-OR"),
    ("glm", "GLM-OR"),
    ("nemotron", "Nemotron-OR"),
    ("gemma", "Gemma-OR"),
    ("flint", "Flint-OR"),
    ("nemotronvl", "NemotronVL-OR"),
    ("ember", "Ember-OR"),
    ("qwen", "Qwen-OR"),
    ("grok cli", "Grok"),
    ("gemini cli", "Gemini-AG"),
    ("gemini", "Gemini-AG"),
    ("gemini-ag (claude/gpt)", "Gemini-GPT"),
    ("grokbot", "Cursor"),
    ("grok bot", "Cursor"),
    ("grok bot (cursor)", "Cursor"),
];

/// An agent's current name for any it has carried, whatever its case: the
/// ledger, costs, reports and profiles group by it. An unknown name stays as
/// it is.
pub fn agent_name(name: &str) -> String {
    let n = name.trim();
    let low = n.to_lowercase();
    ALIASES
        .iter()
        .find(|(k, a)| *k == low || a.to_lowercase() == low)
        .map_or(n, |(_, a)| a)
        .to_owned()
}

/// The rate of an agent. The settings of the history may still have it under
/// a name the agent had before.
pub(crate) fn rate<'a>(rates: &'a Value, name: &str) -> &'a Value {
    let all = rates.as_object();
    rates
        .get(name)
        .or_else(|| {
            let mut all = all?.iter();
            all.find(|(old, _)| agent_name(old) == name).map(|(_, r)| r)
        })
        .unwrap_or(&Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_agent_has_one_name_in_any_spelling() {
        for (name, is) in [
            (" deepseek ", "DeepSeek-OR"),
            ("Grok CLI", "Grok"),
            ("codex", "Codex"),
            ("grok bot", "Cursor"),
            ("Gemini-AG (Claude/GPT)", "Gemini-GPT"),
            ("gemini-gpt", "Gemini-GPT"),
            ("gemini", "Gemini-AG"),
            ("Someone", "Someone"),
        ] {
            assert_eq!(agent_name(name), is);
            assert_eq!(agent_name(is), is);
        }
    }

    #[test]
    fn a_rate_is_found_under_a_former_name() {
        let rates = json!({"Gemini-AG (Claude/GPT)": 1, "Grok": 2, "Grok CLI": 3});
        assert_eq!(*rate(&rates, "Gemini-GPT"), 1);
        assert_eq!(*rate(&rates, "Grok"), 2);
        assert_eq!(*rate(&rates, "Codex"), Value::Null);
        assert_eq!(*rate(&Value::Null, "Codex"), Value::Null);
    }
}

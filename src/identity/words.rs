// SPDX-License-Identifier: BSD-3-Clause
//! What a person reads before a key signs, and the names of models.

use super::{CREATED, DISPUTE, IDENTITY, text};
use crate::names::agent_name;
use serde_json::Value;

/// Keep the prompt's separators distinct from record text. JSON already
/// quotes strings and backslashes. Escape bidi controls, look-alikes and
/// terminal controls even where the terminal would display them invisibly.
pub(crate) fn visible(text: &str) -> String {
    use std::fmt::Write;
    let mut shown = String::with_capacity(text.len());
    for unit in text.encode_utf16() {
        match unit {
            32..=126 if unit != u16::from(b';') => shown.push(unit as u8 as char),
            _ => write!(shown, "\\u{unit:04x}").unwrap(),
        }
    }
    shown
}

/// Only fixed words go in the heading. Show the entire statement below it,
/// including the target key, attribution, evidence and ledger bindings.
pub(crate) fn saying(statement: &str) -> String {
    let e: Value = serde_json::from_str(statement).unwrap_or_default();
    let get = |key| text(&e, key).unwrap_or("?");
    let settles = if e["settles"].is_null() {
        ""
    } else {
        "settle the dispute: "
    };
    let action = match get("event") {
        crate::strike::STRIKE => "leave the run out of the figures",
        crate::strike::UNDO => "count the run",
        "flag" if e["status"] == "refused" => "refuse the flag",
        DISPUTE => "dispute the run",
        CREATED => "create the task",
        crate::host::EVENT => "say that this host made the earlier records",
        IDENTITY => match get("op") {
            "require" if e["on"] == true => "require signatures on everything",
            "require" => "stop requiring signatures on everything",
            "recovery" => "name the recovery key",
            "recover" => "replace the administrator's lost key",
            "vouch" => "vouch for the identity",
            "retire" => "retire the key",
            "rotate" => "rotate the key",
            "create" | "add" => "enrol the identity",
            _ => "identity record",
        },
        _ => "ledger record",
    };
    format!("{settles}{action} {}", visible(statement))
}

/// Whether two names mean one model or agent. A provider in front, the date
/// of a release and what a client adds behind make no other model.
pub(crate) fn same_model(a: &str, b: &str) -> bool {
    let plain = |name: &str| {
        let name = agent_name(name).to_ascii_lowercase();
        let name = name.rsplit('/').next().unwrap_or_default();
        let name = name.split(['[', ':', '@', '(']).next().unwrap_or_default();
        let name = name.trim().replace(['.', '_', ' '], "-");
        if let Some(date) = name.as_bytes().last_chunk::<11>()
            && date.iter().enumerate().all(|(i, b)| match i {
                0 | 5 | 8 => *b == b'-',
                _ => b.is_ascii_digit(),
            })
        {
            return name[..name.len() - date.len()].to_owned();
        }
        match name.rsplit_once('-') {
            Some((front, date)) if date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()) => {
                front.to_owned()
            }
            _ => name,
        }
    };
    let name = |name: &str| agent_name(&plain(name));
    let (a, b) = (name(a), name(b));
    !a.is_empty() && a == b
}

// SPDX-License-Identifier: BSD-3-Clause
//! `aeon ledger verify` and `aeon ledger head`.

use super::anchor::Outside;
use super::check::{Status, Witness, parse_hash};
use super::follow::Watch;
use crate::{WRONG_WORDS, clock};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The exit codes: whole; not checked; broken; whole, but not all of it is
/// in the chain or in the index. 2 is a wrong command line, as everywhere.
const WHOLE: i32 = 0;
const UNCHECKED: i32 = 1;
const BROKEN: i32 = 3;
const LOOK: i32 = 4;

struct Args {
    root: PathBuf,
    json: bool,
    head: Option<Witness>,
    anchors: Vec<OsString>,
}

/// `head` has less to say than `verify`.
fn parse(args: &[OsString], verify: bool) -> Result<Args, String> {
    let mut out = Args {
        root: crate::store::default_root(),
        json: false,
        head: None,
        anchors: Vec::new(),
    };
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        match flag.to_str() {
            Some("--json") if !out.json => out.json = true,
            Some("--root") => out.root = it.next().ok_or(WRONG_WORDS)?.into(),
            Some("--anchors") if verify => {
                out.anchors.push(it.next().ok_or(WRONG_WORDS)?.clone());
            }
            Some("--head") if verify && out.head.is_none() => {
                let text = it.next().and_then(|h| h.to_str()).ok_or(WRONG_WORDS)?;
                let (number, hash) = text.trim().split_once(':').ok_or(WRONG_WORDS)?;
                let number = number.parse().ok().filter(|n| *n > 0).ok_or(WRONG_WORDS)?;
                parse_hash(hash)
                    .ok_or("the hash of --head is 64 hex digits, as aeon ledger head prints it")?;
                out.head = Some(Witness {
                    who: "the head you gave".into(),
                    number,
                    hash: hash.to_owned(),
                });
            }
            _ => return Err(WRONG_WORDS.into()),
        }
    }
    Ok(out)
}

/// Read and check everything, writing nothing.
pub(super) fn check(root: &Path, head: Option<Witness>, outside: &mut Outside) -> Status {
    let others = head
        .into_iter()
        .chain(super::index::witness(root))
        .collect();
    match Watch::asked(root, true, others, outside.numbers()) {
        Ok(watch) => {
            let mut status = watch.now(clock::now());
            // Without a key the chain is checked all the same, and the
            // signatures of the machines against the keys that it shows. Who
            // signed and what was decided needs a reader.
            match crate::ledger::source::shut(root) {
                Some(why) => status.locked = Some(super::sealed::look(&watch.texts, why)),
                None => match crate::identity::audit(root) {
                    Ok(signatures) => status.signatures = signatures,
                    Err(why) => status.unread.push(why.0),
                },
            }
            outside.judge(&mut status, &watch.checker.asked);
            // Without a chain, or with a broken one, that is told first. The
            // index is made of what the records say.
            if status.head.is_some() && !status.broken() && status.locked.is_none() {
                drop(watch);
                status.index = super::index::compare(root);
            }
            status
        }
        Err(e) => Status {
            unread: vec![e.to_string()],
            ..Status::default()
        },
    }
}

/// The first line of `verify` and whether all is whole. None: no chain yet.
pub(crate) fn look(root: &Path) -> Option<(bool, String)> {
    let mut outside = Outside::gather(root, &[]);
    let status = check(root, None, &mut outside);
    let said = text(&status, None, &[]);
    let line = said.lines().next().unwrap_or_default().to_owned();
    (status.word() != "none").then(|| (code(&status, &outside) == WHOLE, line))
}

fn code(status: &Status, outside: &Outside) -> i32 {
    match status.word() {
        "broken" => BROKEN,
        "unchecked" => UNCHECKED,
        // The file that the chain was to be compared with.
        _ if outside.unread() => UNCHECKED,
        "outside" | "forked" => LOOK,
        _ if status.index.is_some() || outside.look() => LOOK,
        _ if status
            .signatures
            .as_ref()
            .is_some_and(|s| !s.refused.is_empty()) =>
        {
            LOOK
        }
        _ if !status.keys.refused.is_empty() => LOOK,
        _ if status
            .locked
            .as_ref()
            .is_some_and(|l| !l.refused.is_empty()) =>
        {
            LOOK
        }
        _ => WHOLE,
    }
}

fn text(status: &Status, hosts: Option<String>, outside: &[String]) -> String {
    let mut out = Vec::new();
    let since = status.since.as_deref().unwrap_or("an unknown time");
    let count = format!("{} records since {since}", status.records);
    match status.word() {
        "none" => out.push("no chain yet: it begins with the next record".to_owned()),
        "broken" => out.push(format!("BROKEN: {count}")),
        "unchecked" => out.push(format!("NOT CHECKED: {count}")),
        _ => {
            let forks: Vec<_> = status
                .forks
                .iter()
                .map(|f| match f.joined {
                    Some(n) => format!(", forked at {} and joined at {n}", f.number),
                    None => format!(", forked at {}, not joined yet", f.number),
                })
                .collect();
            out.push(format!("whole{}: {count}", forks.concat()));
        }
    }
    if let Some((number, hash)) = &status.head {
        out.push(format!("head {number}:{hash}"));
    }
    for (i, fault) in status.faults.iter().take(10).enumerate() {
        let place = if i == 0 { "first" } else { "then" };
        out.push(format!("{place}: {}", fault.say()));
    }
    let more = status.faults.len().saturating_sub(10) as u64 + status.more_faults;
    if more > 0 {
        out.push(format!("and {more} more places"));
    }
    for b in &status.breaks {
        let named = b.faults.first().map(|f| f.say()).unwrap_or_default();
        out.push(format!(
            "break record {} of {}: Aeon saw this and went on: {named}",
            b.number, b.ts
        ));
    }
    if !status.forks.is_empty() {
        out.push(
            "a fork: two systems wrote at once and neither saw the other's lock; both records are kept and count, and the next record joins them"
                .into(),
        );
    }
    out.extend(status.say_sealed());
    out.extend(status.say_doubtful());
    if status.late.count > 0 {
        out.push(status.say_late());
        out.push("the next record seals what is not sealed yet".into());
    }
    out.extend(status.say_waiting());
    for half in &status.halves {
        out.push(format!(
            "half a line in {half}: a write that was cut off; kept, and no record"
        ));
    }
    if status.unknown > 0 {
        out.push(format!(
            "{} records use a hash method this Aeon does not know: check them with a newer one",
            status.unknown
        ));
    }
    for file in &status.unread {
        out.push(format!("not read: {file}"));
    }
    if status.sealed_files > 0 {
        out.push(format!(
            "{} files from before the chain ({} bytes) are unchanged since it began; nothing is known about the time before",
            status.sealed_files, status.sealed_bytes
        ));
    }
    if let Some(s) = &status.signatures {
        out.push(format!(
            "signatures: {} good, {} records without one, {} refused, {} identities",
            s.signed,
            s.unsigned,
            s.refused.len(),
            s.identities
        ));
        out.extend(s.keys.iter().map(|k| k.say()));
        for r in &s.recovered {
            out.push(format!(
                "number {}: {} got a new key with the recovery key: {}",
                r.number, r.name, r.fingerprint
            ));
        }
        for refused in s.refused.iter().take(10) {
            out.push(format!("refused: {}", refused.say()));
        }
        if s.refused.len() > 10 {
            out.push(format!("and {} more refused", s.refused.len() - 10));
        }
    }
    if let Some(set) = status.keys.last() {
        out.push(format!(
            "encrypted: new records are locked with the records' key {}",
            set.number
        ));
    }
    for (number, why) in &status.keys.refused {
        out.push(format!(
            "refused: number {number}, a record that names a records' key: {why}"
        ));
    }
    if let Some(locked) = &status.locked {
        out.push(format!(
            "locked: {} records open only with a reader's key ({}). Checked without one: their \
             order, that none was changed, and {} signatures of computers, {} of them refused. \
             Whose the keys are and what was decided needs a reader",
            locked.records,
            locked.why,
            locked.signed + locked.refused.len() as u64,
            locked.refused.len()
        ));
        for (number, why) in locked.refused.iter().take(10) {
            out.push(format!("refused: number {number}: {why}"));
        }
    }
    out.extend(hosts);
    out.extend(status.index.clone());
    if status.nameless > 0 {
        out.push(format!(
            "no agent: {} (runs whose records name none; aeon strike --list shows them)",
            status.nameless
        ));
    }
    out.extend_from_slice(outside);
    out.join("\n") + "\n"
}

/// `aeon ledger verify ARGS`: what to print and the exit code, or how it is
/// used.
pub fn verify(args: &[OsString]) -> Result<(String, i32), String> {
    let args = parse(args, true)?;
    if !args.root.is_dir() && args.root != crate::store::default_root() {
        return Err(format!("{}: no such folder", args.root.display()));
    }
    let mut outside = Outside::gather(&args.root, &args.anchors);
    let mut status = check(&args.root, args.head, &mut outside);
    // When it cannot be read, `check` has said so.
    status.nameless = crate::strike::Strikes::load(&args.root).map_or(0, |s| s.nameless());
    let (head, now) = (status.head.as_ref().map(|h| h.0), clock::now());
    let out = match args.json {
        true => {
            let mut doc = status.json();
            doc["anchors"] = outside.json(head, now);
            crate::canonical::text(&doc) + "\n"
        }
        false => {
            let hosts = crate::host::verified(&args.root, status.hostless);
            text(&status, hosts, &outside.say(head, now))
        }
    };
    Ok((out, code(&status, &outside)))
}

/// `aeon ledger head ARGS`: the last number and its hash on one line, what
/// has to be said beside it, and the exit code.
pub fn head(args: &[OsString]) -> Result<(String, Option<String>, i32), String> {
    let args = parse(args, false)?;
    let status = super::status(&args.root);
    let warning = status.warning();
    let Some((number, hash)) = &status.head else {
        let none = warning.unwrap_or_else(|| "no chain yet: it begins with the next record".into());
        return Ok((String::new(), Some(none), UNCHECKED));
    };
    let out = match args.json {
        true => crate::canonical::text(&serde_json::json!({
            "number": number, "hash": hash, "method": super::MARK,
            "chain": status.id, "state": status.word()
        })),
        false => format!("{number}:{hash}"),
    };
    Ok((out + "\n", warning, WHOLE))
}

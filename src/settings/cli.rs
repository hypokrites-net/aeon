// SPDX-License-Identifier: BSD-3-Clause
//! `aeon config`.

use super::{FILE, Kind, NONE, SETTINGS, Setting, Settings, Shown, Source, file, same, whole};
use crate::{WRONG_WORDS, wrong_words};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

/// `aeon config WORDS`: what to print, what to say beside it, and the exit
/// code.
pub fn execute(args: Vec<OsString>) -> io::Result<(String, Option<String>, i32)> {
    let words = args.into_iter().map(OsString::into_string);
    let words: Result<Vec<_>, _> = words.collect();
    let words = words.map_err(|_| wrong_words("a setting is plain text (UTF-8)"))?;
    let words: Vec<_> = words.iter().map(String::as_str).collect();
    let settings = Settings::now();
    let get = |key: &str| std::env::var_os(key);
    match words[..] {
        ["path"] => match &settings.path {
            Some(path) => Ok((format!("{}\n", path.display()), None, 0)),
            None => Err(io::Error::other("this account has no home folder")),
        },
        ["get", name] => {
            let setting = Setting::named(name).map_err(wrong_words)?;
            if let Some(why) = settings.wrong().next() {
                return Err(io::Error::other(why));
            }
            let (value, _) = settings.holds(setting, &get, &kept(&settings));
            Ok((value + "\n", None, 0))
        }
        ["list"] | ["list", "--json"] => {
            let doc = listed(&settings, &get, &kept(&settings));
            let text = match words.len() {
                2 => crate::canonical::text(&doc) + "\n",
                _ => table(&doc),
            };
            let wrong: Vec<_> = settings.wrong().collect();
            let code = i32::from(!wrong.is_empty());
            Ok((text, Some(wrong.join("\n")).filter(|b| !b.is_empty()), code))
        }
        ["set", name, value] => {
            let setting = Setting::named(name).map_err(wrong_words)?;
            let values = given(setting, value)?;
            by_the_owner()?;
            let said = put(setting, values).map_err(io::Error::other)?;
            Ok(told(setting, said))
        }
        ["unset", name] => {
            let setting = Setting::named(name).map_err(wrong_words)?;
            by_the_owner()?;
            super::set(&[(name, None)]).map_err(io::Error::other)?;
            Ok(told(setting, Vec::new()))
        }
        _ => Err(wrong_words(WRONG_WORDS)),
    }
}

/// What the screen keeps beside the ledger, by the names of the settings.
fn kept(settings: &Settings) -> BTreeMap<&'static str, String> {
    let state = root(settings);
    state
        .map(|state| crate::live::kept(&state))
        .unwrap_or_default()
}

fn root(settings: &Settings) -> io::Result<PathBuf> {
    crate::history::storage::state_of(settings, super::var)
}

/// The value of a command line, which may be in quotes as in the file or not.
/// Whoever types `config set` in a folder may name one below it.
fn given(setting: &'static Setting, value: &str) -> io::Result<Vec<String>> {
    let home = super::home().ok_or_else(|| io::Error::other("this account has no home folder"))?;
    let absolute = |v: String| match setting.kind {
        Kind::Folder | Kind::Paths if v != NONE && whole(&v, &home).is_none() => {
            let path = std::path::absolute(&v).ok();
            path.and_then(|p| p.into_os_string().into_string().ok())
                .unwrap_or(v)
        }
        _ => v,
    };
    let all = split(setting, value).map_err(wrong_words)?;
    let all = all.into_iter().map(absolute).collect();
    setting.check(all, &home).map_err(wrong_words)
}

/// The same for an answer to a question. No folder is said there that a path
/// could begin in, and `yes` would be the name of a new one.
fn answered(setting: &'static Setting, value: &str) -> Result<Vec<String>, String> {
    let home = super::home().ok_or("this account has no home folder")?;
    setting.check(split(setting, value)?, &home)
}

fn split(setting: &Setting, value: &str) -> Result<Vec<String>, String> {
    match setting.list() {
        true => file::several(value),
        false => Ok(vec![file::single(value.trim())?]),
    }
}

/// `value` as this setting would have it, or why it can't be.
pub(crate) fn good(name: &str, value: &str) -> Result<String, String> {
    let setting = Setting::named(name)?;
    let values = answered(setting, value)?;
    fits(setting, &values)?;
    match values.is_empty() {
        true => Ok(NONE.into()),
        false => Ok(values.join(", ")),
    }
}

/// `aeon config set NAME VALUE`: what the owner has to know beside it.
pub(crate) fn keep(name: &str, value: &str) -> Result<Vec<String>, String> {
    let setting = Setting::named(name)?;
    put(setting, answered(setting, value)?)
}

/// What holds for each setting now, as [`table`] shows it.
pub(crate) fn held() -> Value {
    let settings = super::here();
    listed(settings, &super::var, &kept(settings))
}

/// What holds for one setting now.
pub(crate) fn holds(name: &str) -> String {
    let settings = super::here();
    let of = |setting| settings.holds(setting, &super::var, &kept(settings)).0;
    Setting::named(name).map(of).unwrap_or_default()
}

/// The file, what is wrong in it, and every setting as it is now.
pub(crate) fn shown() -> (String, Vec<String>, Vec<Shown>) {
    let settings = Settings::now();
    let kept = kept(&settings);
    let row = |setting: &'static Setting| {
        let (value, from) = settings.holds(setting, &super::var, &kept);
        Shown {
            name: setting.name,
            value,
            from: from.say(),
            by_default: from == Source::Usual,
            usual: match setting.usual {
                "" => "not set",
                usual => usual,
            },
            about: setting.about,
            words: match setting.kind {
                Kind::Word(words) => words.to_vec(),
                Kind::Theme => crate::live::themes(),
                _ => Vec::new(),
            },
        }
    };
    let wrong = settings.wrong().collect();
    (settings.file(), wrong, SETTINGS.iter().map(row).collect())
}

/// `aeon config set NAME VALUE`, or `unset` without a value, with all that it
/// says.
pub(crate) fn alter(name: &str, value: Option<&str>) -> Result<Vec<String>, String> {
    let setting = Setting::named(name)?;
    let values = value.map(|v| answered(setting, v)).transpose()?;
    by_the_owner().map_err(|e| e.to_string())?;
    let said = match values {
        Some(values) => put(setting, values)?,
        None => super::set(&[(setting.name, None)]).map(|_| Vec::new())?,
    };
    let (now, beside, _) = told(setting, said);
    let beside = beside.into_iter().flat_map(|b| own_lines(&b));
    Ok(own_lines(&now).into_iter().chain(beside).collect())
}

fn own_lines(text: &str) -> Vec<String> {
    text.lines().map(str::to_owned).collect()
}

/// Only the owner changes the settings: a worker could send all that is
/// recorded from then on to another folder.
pub(crate) fn by_the_owner() -> io::Result<()> {
    let settings = Settings::now();
    let root = root(&settings).or_else(|_| crate::history::storage::usual(&super::var));
    match crate::identity::worker(&root?) {
        true => Err(io::Error::other(
            "this runs inside a run of Aeon: only the owner changes the settings",
        )),
        false => Ok(()),
    }
}

/// Whether what these values name is there and is a place for it.
fn fits(setting: &Setting, values: &[String]) -> Result<(), String> {
    let home = super::home().ok_or("this account has no home folder")?;
    let paths = || values.iter().filter_map(|v| whole(v, &home));
    let gone = match setting.name {
        "ledger.notes" | "providers.folders" => paths().find(|dir| !dir.is_dir()),
        "ledger.keyrings" => paths().find(|file| !file.is_file()),
        _ => None,
    };
    if let Some(gone) = gone {
        let what = match setting.name {
            "ledger.keyrings" => "file",
            _ => "folder",
        };
        return Err(format!("{}: there is no such {what}", gone.display()));
    }
    if setting.name == "ledger.notes" {
        let root = root(&Settings::now()).map_err(|e| e.to_string())?;
        if let Some(inside) = paths().find(|dir| within(dir, &root)) {
            return Err(format!(
                "{} lies in the folder of the ledger, and would go with it: choose another disk \
                 or computer",
                inside.display()
            ));
        }
    }
    Ok(())
}

/// Change one setting, with what belongs to it. What the owner has to know.
fn put(setting: &Setting, values: Vec<String>) -> Result<Vec<String>, String> {
    fits(setting, &values)?;
    super::takes(&[(setting.name, Some(values.clone()))])?;
    let mut said = Vec::new();
    let home = super::home().ok_or("this account has no home folder")?;
    match setting.name {
        "ledger.folder" => {
            for dir in values.iter().filter_map(|v| whole(v, &home)) {
                said.extend(folder(&dir)?);
            }
        }
        "ledger.host" => {
            let root = root(&Settings::now()).map_err(|e| e.to_string())?;
            for id in &values {
                crate::host::name_here(&root, id)?;
            }
        }
        _ => {}
    }
    super::set(&[(setting.name, Some(values))])?;
    Ok(said)
}

fn within(dir: &Path, root: &Path) -> bool {
    match (dir.canonicalize(), root.canonicalize()) {
        (Ok(dir), Ok(root)) => dir.starts_with(root),
        _ => false,
    }
}

/// Make the folder for a ledger when there is none, and say what stays behind.
fn folder(dir: &Path) -> Result<Option<String>, String> {
    let before = root(&Settings::now()).ok();
    crate::sign::own_folder(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let old = before.filter(|old| !same(old, dir) && crate::store::holds_records(old));
    Ok(old.map(|old| {
        let begins = match crate::store::holds_records(dir) {
            true => "Aeon goes on with the ledger that is there",
            false => "Aeon begins a new ledger there",
        };
        format!(
            "{begins}. The ledger in {} stays as it is: nothing is moved",
            old.display()
        )
    }))
}

/// What holds after a change, and why when it is something else.
fn told(setting: &Setting, mut said: Vec<String>) -> (String, Option<String>, i32) {
    let settings = Settings::now();
    let (value, from) = settings.holds(setting, &super::var, &kept(&settings));
    let place = match from {
        Source::File(line) => format!("{}, line {line}", settings.file()),
        other => other.say(),
    };
    let value = match value.is_empty() {
        true => "not set".to_owned(),
        false => value,
    };
    if let (Source::Variable(name), true) = (from, settings.has(setting.name)) {
        said.push(format!(
            "it is kept in {}, but the variable {name} goes before the file here",
            settings.file()
        ));
    }
    said.extend(settings.wrong());
    (
        format!("{} = {value}  ({place})\n", setting.name),
        Some(said.join("\n")).filter(|s| !s.is_empty()),
        0,
    )
}

/// Every setting with what holds, as JSON.
fn listed(
    settings: &Settings,
    get: &dyn Fn(&str) -> Option<OsString>,
    kept: &BTreeMap<&'static str, String>,
) -> Value {
    let row = |setting: &Setting| {
        let (value, from) = settings.holds(setting, get, kept);
        let line = match from {
            Source::File(line) => Some(line),
            _ => None,
        };
        json!({"name": setting.name, "value": value, "from": from.word(), "line": line,
            "variable": setting.variable, "about": setting.about, "said": from.say()})
    };
    let wrong = |w: &super::Wrong| json!({"line": w.line, "why": w.why});
    json!({"file": settings.path, "there": settings.path.as_ref().is_some_and(|p| p.exists()),
        "settings": SETTINGS.iter().map(row).collect::<Vec<_>>(),
        "wrong": settings.wrong.iter().map(wrong).collect::<Vec<_>>()})
}

/// The same as lines: the name, the value and where it comes from.
pub(crate) fn table(doc: &Value) -> String {
    let get = |row: &Value, key: &str| row[key].as_str().unwrap_or_default().to_owned();
    let rows = doc["settings"].as_array().into_iter().flatten();
    let rows: Vec<_> = rows
        .map(|r| {
            let value = match get(r, "value") {
                none if none.is_empty() => "-".into(),
                value => value,
            };
            (get(r, "name"), value, get(r, "said"))
        })
        .collect();
    let widest = rows.iter().map(|r| r.0.len()).max().unwrap_or(0);
    let mut out = String::new();
    for (name, value, said) in rows {
        out += &format!("{name:<widest$}  {value}  ({said})\n");
    }
    let file = doc["file"].as_str().unwrap_or(FILE);
    let there = match doc["there"] == true {
        true => "",
        false => " (not there yet: aeon setup makes it)",
    };
    out + &format!("\nThe file is {file}{there}.\n")
}

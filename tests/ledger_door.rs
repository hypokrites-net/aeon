// SPDX-License-Identifier: BSD-3-Clause
//! Only `src/ledger/source.rs`, with what is below it, opens the files of the
//! ledger. This reads the code: no other file has a path to one of them or
//! opens a database, tests left out.
use std::fs;
use std::path::{Path, PathBuf};

const DOOR: [&str; 2] = ["src/ledger/source.rs", "src/ledger/source/"];

/// What looks like a way around the door and is none, with the reason.
const HARMLESS: &[(&str, &str, &[&str])] = &[
    (
        "src/store.rs",
        "gives the paths to the door, and to tests",
        &[
            "join(\"records\")",
            "join(\"records/records.jsonl\")",
            "join(\"records.db\")",
            "join(\"records.db.building\")",
        ],
    ),
    (
        "src/chain.rs",
        "names the files in the chain's own records",
        &[
            "records/records.jsonl",
            "events.jsonl",
            "sealed/ledger.jsonl",
        ],
    ),
    (
        "src/chain/follow.rs",
        "the same, and says which cannot be read",
        &["records/", "records/archive/"],
    ),
    (
        "src/prompt/ab.rs",
        "the same",
        &["records/prompt-events.jsonl"],
    ),
    (
        "src/prompt/tune/spend.rs",
        "the same",
        &["records/calibration.jsonl"],
    ),
    ("src/chain/index.rs", "a word in a message", &["records.db"]),
    (
        "src/report/hourly.rs",
        "a word in the report",
        &["records.db", "records/*.jsonl"],
    ),
    (
        "src/report/weekly.rs",
        "a word in the report",
        &["records.db", "records/*.jsonl"],
    ),
    (
        "src/identity/marks.rs",
        "compares names that the door gave",
        &["records/{name}", "Log::name()"],
    ),
    (
        "src/ledger/audit.rs",
        "names the copy that the door makes, reads and removes",
        &["join(\"prev.db\")"],
    ),
    (
        "src/sessions/gemini_ag.rs",
        "compares names that the door gave",
        &["records/cli-updates.jsonl"],
    ),
    (
        "src/bench/failures.rs",
        "calls a file so that the user named",
        &["records.jsonl"],
    ),
    (
        "src/sessions/grok.rs",
        "a log of Grok's own",
        &["join(\"events.jsonl\")"],
    ),
    (
        "src/instances.rs",
        "a database of its own",
        &["Connection::open"],
    ),
    (
        "src/book/difficulty.rs",
        "a database that the user names",
        &["open_with_flags"],
    ),
];

/// Functions that give the path of a file of the ledger.
const PATHS: [&str; 4] = [
    "ledger_dir",
    "ledger_db",
    "ledger_db_building",
    "records_file",
];
/// What only the chain asks the door for: a line that is written without it
/// has no place in the chain.
const WRITING: [&str; 3] = ["source::add", "source::made", "source::flush"];
/// Constants with the name of one.
const NAMES: [&str; 2] = ["EVENTS", "COST_LEDGER"];

#[test]
fn nobody_goes_around_the_door() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    sources(&root.join("src"), &mut files);
    assert!(files.len() > 100, "{}", files.len());
    let mut behind = 0;
    let mut said = String::new();
    for path in files {
        let name = path.strip_prefix(root).unwrap().to_string_lossy();
        let name = name.replace('\\', "/");
        let mut ways = ways(&name, &fs::read_to_string(&path).unwrap());
        for (_, _, harmless) in HARMLESS.iter().filter(|(file, ..)| *file == name) {
            for way in *harmless {
                let there = ways.iter().any(|(_, w)| w == way);
                assert!(there, "{name} has no {way}: take it off the list");
            }
            ways.retain(|(_, way)| !harmless.contains(&way.as_str()));
        }
        let [door, below] = DOOR;
        if name == door || name.starts_with(below) {
            behind += ways.len();
            continue;
        }
        for (line, way) in &ways {
            said += &format!("{name}:{line}: {way}\n");
        }
    }
    // It sees them where they are.
    assert!(behind > 10, "{behind}");
    assert!(
        said.is_empty(),
        "only {} opens the files of the ledger; ways around it:\n{said}",
        DOOR[0]
    );
}

/// The files of the program below `dir`, without those that are only tests.
fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
        if stem == "tests" || stem.ends_with("_tests") {
            continue;
        }
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    /// A word or a number.
    Word(String),
    /// What stands between the quotes.
    Text(String),
    Sign(char),
}

/// The code without comments and characters, each token with its line.
fn tokens(code: &str) -> Vec<(usize, Token)> {
    let all: Vec<char> = code.chars().collect();
    let at = |i: usize| all.get(i).copied().unwrap_or('\0');
    let starts = |i: usize, with: &str| with.chars().enumerate().all(|(n, c)| at(i + n) == c);
    let mut out = Vec::new();
    let (mut i, mut line) = (0, 1);
    while i < all.len() {
        let from = i;
        let mut token = None;
        if starts(i, "//") {
            while i < all.len() && at(i) != '\n' {
                i += 1;
            }
        } else if starts(i, "/*") {
            let mut deep = 0;
            loop {
                let step = match () {
                    _ if starts(i, "/*") => 1,
                    _ if starts(i, "*/") => -1,
                    _ => 0,
                };
                deep += step;
                i += if step == 0 { 1 } else { 2 };
                if deep == 0 || i >= all.len() {
                    break;
                }
            }
        } else if at(i) == '"' {
            i += 1;
            while i < all.len() && at(i) != '"' {
                i += if at(i) == '\\' { 2 } else { 1 };
            }
            token = Some(Token::Text(
                all[from + 1..i.min(all.len())].iter().collect(),
            ));
            i += 1;
        } else if at(i) == '\'' {
            // A character, or the name of a lifetime.
            i += match (at(i + 1), at(i + 2)) {
                ('\\', _) => 3 + (i + 3..all.len()).take_while(|&n| at(n) != '\'').count() + 1,
                (_, '\'') => 3,
                _ => 1,
            };
        } else if at(i).is_alphanumeric() || at(i) == '_' {
            while at(i).is_alphanumeric() || at(i) == '_' {
                i += 1;
            }
            let word: String = all[from..i].iter().collect();
            let marks = (i..all.len()).take_while(|&n| at(n) == '#').count();
            if matches!(word.as_str(), "r" | "br") && at(i + marks) == '"' {
                let end = format!("\"{}", "#".repeat(marks));
                let begin = i + marks + 1;
                i = begin;
                while i < all.len() && !starts(i, &end) {
                    i += 1;
                }
                token = Some(Token::Text(all[begin..i.min(all.len())].iter().collect()));
                i += end.len();
            } else {
                token = Some(Token::Word(word));
            }
        } else {
            if !at(i).is_whitespace() {
                token = Some(Token::Sign(at(i)));
            }
            i += 1;
        }
        out.extend(token.map(|token| (line, token)));
        line += all[from..i.min(all.len())]
            .iter()
            .filter(|c| **c == '\n')
            .count();
    }
    out
}

/// The tokens that `code` begins with.
fn is(tokens: &[(usize, Token)], code: &str) -> bool {
    let code = self::tokens(code);
    tokens.len() >= code.len() && code.iter().zip(tokens).all(|((_, a), (_, b))| a == b)
}

/// How many tokens there are up to the end of the bracket that comes first,
/// or of the statement.
fn item(tokens: &[(usize, Token)]) -> usize {
    let mut deep = 0;
    for (n, (_, token)) in tokens.iter().enumerate() {
        match token {
            Token::Sign('(' | '[' | '{') => deep += 1,
            Token::Sign(sign @ (')' | ']' | '}')) => {
                deep -= 1;
                if deep == 0 && *sign == '}' {
                    return n + 1;
                }
            }
            Token::Sign(';') if deep == 0 => return n + 1,
            _ => {}
        }
    }
    tokens.len()
}

/// Whether a text is the name of a file of the ledger.
fn is_name(text: &str) -> bool {
    let parts: Vec<_> = text.split(['/', '\\']).collect();
    let names = [
        "events.jsonl",
        "records.db",
        "records.db.building",
        "records.db-wal",
        "records.jsonl",
        "prev.db",
    ];
    // The folders of the records, and of those of an encrypted ledger.
    let folder = |part: &&str| ["records", "sealed"].contains(part);
    !text.contains(char::is_whitespace)
        && (parts.last().is_some_and(|last| names.contains(last))
            || parts.len() > 1 && parts.iter().any(folder))
}

/// The ways around the door in the code of the file `name`, with their lines.
fn ways(name: &str, code: &str) -> Vec<(usize, String)> {
    let all = tokens(code);
    let mut out = Vec::new();
    let mut i = 0;
    while i < all.len() {
        let rest = &all[i..];
        let before = |with: &str| {
            let n = tokens(with).len();
            i >= n && is(&all[i - n..], with)
        };
        let mut on = 1;
        let way = match &rest[0].1 {
            Token::Sign('#') if is(rest, "#[cfg(test)]") => {
                on = 7 + item(&rest[7..]);
                None
            }
            Token::Sign('.') if is(rest, ".join(") => {
                let with = &rest[3..3 + inside(&rest[3..])];
                let way = joined(name, with);
                if way.is_some() {
                    on = 3 + with.len();
                }
                way
            }
            // Who gives a path away is seen where it is taken.
            Token::Word(word) if word == "fn" => {
                on = 2;
                None
            }
            Token::Word(word) if PATHS.contains(&word.as_str()) => Some(word.clone()),
            Token::Word(word) if word == "Connection" && is(rest, "Connection::open") => {
                Some("Connection::open".into())
            }
            Token::Word(word) if word == "source" && !name.starts_with("src/chain/") => {
                let way = WRITING.iter().find(|way| is(rest, way));
                way.map(|way| (*way).to_owned())
            }
            Token::Word(word) if word == "Log" && is(rest, "Log::") => {
                let named = rest.len() > 4 && is(&rest[4..], ".name()");
                (named && !name.starts_with("src/chain/")).then(|| "Log::name()".into())
            }
            // The folder, kept for later.
            Token::Text(text) if text == "records" && (before("=") || before("push(")) => {
                Some(text.clone())
            }
            Token::Word(word) if word.starts_with("open_with_flags") => Some(word.clone()),
            Token::Text(text) if is_name(text) => Some(text.clone()),
            Token::Text(text) if text.to_uppercase().contains("ATTACH DATABASE") => {
                Some("ATTACH DATABASE".into())
            }
            _ => None,
        };
        out.extend(way.map(|way| (rest[0].0, way)));
        i += on;
    }
    out
}

/// How many tokens there are before the bracket closes that is open.
fn inside(tokens: &[(usize, Token)]) -> usize {
    let mut deep = 1;
    let end = tokens.iter().position(|(_, token)| {
        match token {
            Token::Sign('(' | '[' | '{') => deep += 1,
            Token::Sign(')' | ']' | '}') => deep -= 1,
            _ => {}
        }
        deep == 0
    });
    end.unwrap_or(tokens.len())
}

/// The way to a file of the ledger, when a path is joined `with` its name.
fn joined(name: &str, with: &[(usize, Token)]) -> Option<String> {
    // A long one stands on a line of its own.
    let with = match with {
        [with @ .., (_, Token::Sign(','))] => with,
        with => with,
    };
    let texts = with.iter().filter_map(|(_, token)| match token {
        Token::Text(text) => Some(text),
        _ => None,
    });
    let whole = with.len() == 1;
    let folder = |text: &str| text == "records" || text == "sealed";
    let mut texts = texts.filter(|text| is_name(text) || whole && folder(text));
    if let Some(text) = texts.next() {
        return Some(format!("join(\"{text}\")"));
    }
    let word = |back: usize| match with.len().checked_sub(back).map(|n| &with[n].1) {
        Some(Token::Word(word)) => word.as_str(),
        _ => "",
    };
    if NAMES.contains(&word(1)) || with.len() > 3 && is(&with[with.len() - 3..], "name()") {
        return Some("join(name)".into());
    }
    // The chain knows its files by their names, and no others. What is joined
    // with nothing is a thread, with two things no path.
    let of_chain = name.starts_with("src/chain/") && !name.contains("anchor");
    let text = matches!(with, [(_, Token::Text(_))]);
    let one = !with.is_empty() && !with.iter().any(|(_, t)| *t == Token::Sign(','));
    (of_chain && one && !text).then(|| "join(name)".into())
}

#[test]
fn every_way_around_the_door_is_seen() {
    let seen = |code: &str| {
        let found = ways("src/live/x.rs", code).into_iter();
        found
            .map(|(line, way)| format!("{line} {way}"))
            .collect::<Vec<_>>()
    };
    for (code, way) in [
        ("let d = store::ledger_dir(root);", "1 ledger_dir"),
        ("use crate::store::{config, ledger_db};", "1 ledger_db"),
        ("\n\nrecords_file(root)", "3 records_file"),
        (r#"root.join("records").join(day)"#, "1 join(\"records\")"),
        (r#"root.join("events.jsonl")"#, "1 join(\"events.jsonl\")"),
        (r#"const LOG: &str = "events.jsonl";"#, "1 events.jsonl"),
        (r##"root.join(r#"records.db"#)"##, "1 join(\"records.db\")"),
        (
            r#"root.join(format!("records/{day}.jsonl"))"#,
            "1 join(\"records/{day}.jsonl\")",
        ),
        (
            r#"format!("{root}/records/{day}.jsonl")"#,
            "1 {root}/records/{day}.jsonl",
        ),
        (r#"format!("{root}/records")"#, "1 {root}/records"),
        (r#"const DIR: &str = "records";"#, "1 records"),
        (r#"path.push("records")"#, "1 records"),
        ("root.join(\n    \"records\",\n)", "1 join(\"records\")"),
        ("root.join(\n    log.name(),\n)", "1 join(name)"),
        (r#"log.join("prev.db")"#, "1 join(\"prev.db\")"),
        (
            r#"root.join("sealed/ledger.jsonl")"#,
            "1 join(\"sealed/ledger.jsonl\")",
        ),
        (r#"root.join("sealed").join(name)"#, "1 join(\"sealed\")"),
        (r#"format!("{root}/sealed/old")"#, "1 {root}/sealed/old"),
        (
            "root.join(crate::chain::Log::Events.name())",
            "1 join(name)",
        ),
        ("let name = Log::Events.name();", "1 Log::name()"),
        ("source::add(root, Log::Records, line)", "1 source::add"),
        ("use crate::ledger::source::made;", "1 source::made"),
        ("path.map(Connection::open)", "1 Connection::open"),
        ("root.join(l.name())", "1 join(name)"),
        ("state.join(ab::EVENTS)", "1 join(name)"),
        ("rusqlite::Connection::open(&path)", "1 Connection::open"),
        ("Connection :: open_with_flags(p, f)", "1 open_with_flags"),
        (
            r#"conn.execute("attach database ?1 AS x", [p])"#,
            "1 ATTACH DATABASE",
        ),
        (
            "/* \" */ let c = '\"'; let l: &'a str = \"\\\"\"; ledger_dir(r)",
            "1 ledger_dir",
        ),
        (
            "#[cfg(test)]\nmod tests { fn f() {} }\nledger_dir(r)",
            "3 ledger_dir",
        ),
        (
            "#[cfg(test)]\nuse a::{b, c};\nledger_dir(r)",
            "3 ledger_dir",
        ),
    ] {
        assert_eq!(seen(code), [way], "{code}");
    }
    for code in [
        "// ledger_dir(root)\n/* root.join(\"records\") /* */ ledger_db */",
        "#[cfg(test)]\nmod tests { fn f() { ledger_dir(r); } }",
        "#[cfg(test)]\n#[path = \"x.rs\"]\nmod tests;",
        r#"doc["records"] = json!(3); say("records.db is not there")"#,
        r#"root.join("records.txt"); market.join("archive"); list.join(", ")"#,
        "path.join(name); Connection::open_in_memory()",
        "fn ledger_dir(root: &Path) {}",
        "say(\"attach the key to the record\")",
        "source::records(root); Log::Events; Log::ALL.iter()",
    ] {
        assert_eq!(seen(code), [""; 0], "{code}");
    }
    let of_chain = |code: &str| ways("src/chain/x.rs", code).len();
    for code in [
        "root.join(name)",
        "root.join(&name)",
        "root.join(RECORDS)",
        "root.join(&range.file)",
        "root.join(self.checker.file_of(at))",
    ] {
        assert_eq!(of_chain(code), 1, "{code}");
    }
    let fine = r#"root.join("chain.json"); work.join(); self.join(record, part);
        source::add(root, log, line); log.name()"#;
    assert_eq!(of_chain(fine), 0);
}

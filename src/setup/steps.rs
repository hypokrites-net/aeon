// SPDX-License-Identifier: BSD-3-Clause
//! The steps of `aeon setup`: what each asks, and what is done with the
//! answers. They know nothing of the screen. What they do is what the command
//! of the same name does.

use super::look::{self, World};
use crate::settings::{self, LEDGER};
use crate::{identity, install};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Step {
    Ledger,
    Program,
    Identity,
    Recovery,
    Screen,
    Notes,
    Accounts,
}

/// One question. What is typed is checked before the next one.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Question {
    pub ask: String,
    /// The answers to choose from, each with what it means. None: a line is
    /// typed.
    pub rows: Vec<(&'static str, String)>,
    /// What Enter alone says. Empty: there is nothing usual.
    pub usual: String,
}

impl Question {
    fn line(ask: impl Into<String>, usual: impl Into<String>) -> Self {
        Self {
            ask: ask.into(),
            rows: Vec::new(),
            usual: usual.into(),
        }
    }

    fn choice(ask: &str, usual: &str, rows: &[(&'static str, &str)]) -> Self {
        Self {
            ask: ask.into(),
            rows: rows
                .iter()
                .map(|(word, says)| (*word, (*says).into()))
                .collect(),
            usual: usual.into(),
        }
    }

    /// The answer that was meant: its number or its word where there are rows.
    pub fn read(&self, typed: &str) -> Result<String, String> {
        let typed = match typed.trim() {
            "" if self.usual.is_empty() => return Err("this needs an answer".into()),
            "" => &self.usual,
            typed => typed,
        };
        if self.rows.is_empty() {
            // Quotes, so that also `s` or `q` can be said.
            let bare = typed.strip_prefix('"').and_then(|t| t.strip_suffix('"'));
            return Ok(bare.unwrap_or(typed).to_owned());
        }
        let number = typed.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
        let by_number = number.and_then(|n| self.rows.get(n));
        let low = typed.to_lowercase();
        let found = by_number.or_else(|| self.rows.iter().find(|(word, _)| *word == low));
        found
            .map(|(word, _)| (*word).to_owned())
            .ok_or_else(|| format!("choose a number from 1 to {}", self.rows.len()))
    }
}

impl Step {
    pub const ALL: [Self; 7] = [
        Self::Ledger,
        Self::Program,
        Self::Identity,
        Self::Recovery,
        Self::Screen,
        Self::Notes,
        Self::Accounts,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Ledger => "where Aeon records",
            Self::Program => "aeon in every terminal",
            Self::Identity => "your key",
            Self::Recovery => "when your key is lost",
            Self::Screen => "the screen",
            Self::Notes => "a note outside",
            Self::Accounts => "names for your accounts",
        }
    }

    /// The command that does the same, or one a line.
    pub fn command(self) -> &'static str {
        match self {
            Self::Ledger => "aeon config set ledger.folder FOLDER",
            Self::Program => "aeon install",
            Self::Identity => "aeon identity create NAME --kind person",
            Self::Recovery => "aeon identity recovery --file FILE",
            Self::Screen => {
                "aeon config set screen.look classic|panels\n\
                 aeon config set screen.delay TIME\n\
                 aeon config set screen.minutes MINUTES"
            }
            Self::Notes => "aeon config set ledger.notes FOLDER",
            Self::Accounts => "aeon config set providers.account-claude NAME",
        }
    }

    /// What it is for, in a few short lines.
    pub fn says(self, world: &World) -> Vec<String> {
        let all: &[&str] = match self {
            Self::Ledger => &[
                "Runs, readings, decisions and keys go into one folder, the ledger. Every",
                "Aeon of your account then uses the one that you name here.",
            ],
            Self::Program => &[
                "This copies the program into a folder of your own, so that you can type",
                "aeon anywhere. Nothing else on this computer is changed.",
            ],
            Self::Identity => &[
                "Whether a run counts is yours to decide. A key signs what you decide, so",
                "that it can be told from what a program wrote. It is asked for each time.",
            ],
            Self::Recovery => &[
                "Only this file gives you a new key when yours is lost with the computer.",
                "Keep it elsewhere, such as on a USB stick. Aeon asks for a new passphrase",
                "for the file, and then for your key.",
            ],
            Self::Screen => &[
                "What aeon opens with, how often it reads its figures, and how often it",
                "reads the accounts of the providers. The keys on the screen change it, too.",
            ],
            Self::Notes => &[
                "Every hour Aeon can note how far the ledger is, on another disk or in a",
                "shared folder. A ledger that was cut or exchanged then shows.",
            ],
            Self::Accounts => &[
                "The screen shows this name beside the account, such as work or home. It is",
                "yours alone: no address, and nothing is sent.",
            ],
        };
        let mut all: Vec<_> = all.iter().map(|line| (*line).to_owned()).collect();
        if let (Self::Ledger, Some(dir)) = (self, world.named()) {
            all.push(format!(
                "The variable {LEDGER} names {}, and goes before what your settings say.",
                world.short(&dir)
            ));
        }
        if self == Self::Program && replaces(world) {
            all.push("Another aeon is there already, and would be replaced.".into());
        }
        all
    }

    /// Whether it still has something to do.
    pub fn wanted(self, world: &World) -> bool {
        match self {
            Self::Ledger => look::ledger_wanted(),
            Self::Program => look::program_wanted(world),
            Self::Identity => look::who_wanted(world).0,
            Self::Recovery => look::who_wanted(world).1,
            Self::Screen => !look::screen_lacks().is_empty(),
            Self::Notes => look::notes_wanted(world),
            Self::Accounts => !nameless(world).is_empty(),
        }
    }

    /// The question after these answers. None: that is all.
    pub fn next(self, world: &World, given: &[String]) -> Option<Question> {
        match (self, given.len()) {
            (Self::Ledger, 0) => {
                let now = world.named().or_else(|| world.root().ok());
                let now = now.map(|dir| world.short(&dir)).unwrap_or_default();
                Some(Question::line("The folder", now))
            }
            (Self::Program, 0) => {
                let to = world.short(&world.programs());
                Some(Question {
                    ask: format!("Copy it to {to}?"),
                    rows: vec![
                        ("no", "leave everything as it is".into()),
                        (
                            "yes",
                            match replaces(world) {
                                true => "put this Aeon in the place of the one there".into(),
                                false => "copy it".into(),
                            },
                        ),
                    ],
                    usual: "no".into(),
                })
            }
            (Self::Identity, 0) => {
                let me = Some(&world.me).filter(|me| identity::good_name(me).is_ok());
                let me = me.map_or("owner", |me| me);
                Some(Question::line("Your name, as the ledger says it", me))
            }
            (Self::Identity, 1) => Some(keeping(world)),
            (Self::Identity, 2) if given[1] == "own" => {
                let keys = ["id_ed25519.pub", "id_ecdsa.pub", "id_rsa.pub"];
                let mut keys = keys.iter().map(|name| world.home.join(".ssh").join(name));
                let first = keys.find(|file| file.is_file());
                let first = first.map(|file| world.short(&file)).unwrap_or_default();
                Some(Question::line(
                    "The file with its public half, which ends with .pub",
                    first,
                ))
            }
            (Self::Recovery, 0) => {
                let more = (2..).map(|n| format!("aeon-recovery-{n}.key"));
                let mut names = std::iter::once("aeon-recovery.key".to_owned()).chain(more);
                let free = names.find(|name| world.home.join(name).symlink_metadata().is_err());
                let file = world.home.join(free.unwrap_or_default());
                Some(Question::line("The new file", world.short(&file)))
            }
            (Self::Screen, n) => {
                let name = *look::screen_lacks().get(n)?;
                let usual = settings::holds(name);
                Some(match name {
                    "screen.look" => Question::choice(
                        "What should it look like?",
                        &usual,
                        &[
                            ("classic", "one list: the providers and what runs"),
                            (
                                "panels",
                                "five panels with the mouse, from 80 columns and 22 rows",
                            ),
                        ],
                    ),
                    "screen.delay" => {
                        Question::line("Time between two readings, 100ms to 10s", usual)
                    }
                    _ => {
                        Question::line("Minutes between two readings of an account, 1 to 90", usual)
                    }
                })
            }
            (Self::Notes, 0) => Some(Question::line(
                "The folder, several with commas between them, or none",
                settings::NONE,
            )),
            (Self::Accounts, n) => {
                let (_, title) = *nameless(world).get(n)?;
                Some(Question::line(
                    format!("Your name for {title}, or none"),
                    settings::NONE,
                ))
            }
            _ => None,
        }
    }

    /// `answer` to the question after these, as it will be used, or why it
    /// can't be.
    pub fn check(self, world: &World, given: &[String], answer: &str) -> Result<String, String> {
        let setting = match (self, given.len()) {
            (Self::Ledger, _) => "ledger.folder",
            (Self::Notes, _) => "ledger.notes",
            (Self::Screen, n) => look::screen_lacks()[n],
            (Self::Accounts, n) => return settings::good(&account(nameless(world)[n].0), answer),
            (Self::Identity, 0) => return identity::good_name(answer).map(|()| answer.into()),
            (Self::Identity, 2) => {
                let file = typed(world, answer)?;
                identity::public(&file)?;
                return Ok(file.display().to_string());
            }
            (Self::Recovery, _) => {
                let file = typed(world, answer)?;
                let root = world.root().map_err(|e| e.to_string())?;
                crate::sign::recovery_place(&file, &root)?;
                return Ok(file.display().to_string());
            }
            _ => return Ok(answer.into()),
        };
        settings::good(setting, answer)
    }

    /// Whether the answers say that nothing is to be done.
    pub fn declined(self, given: &[String]) -> bool {
        self == Self::Program && given == ["no"]
    }

    /// Do it.
    pub fn carry(self, world: &World, given: &[String]) -> Result<Done, String> {
        let root = || world.root().map_err(|e| e.to_string());
        let done = match self {
            Self::Ledger => Done {
                short: given[0].clone(),
                said: settings::keep("ledger.folder", &given[0])?,
            },
            Self::Program => {
                let dir = world.programs();
                let put = install::put(&world.program, &dir, replaces(world));
                let put = put.map_err(|e| e.to_string())?;
                Done {
                    short: world.short(&dir.join(install::NAME)),
                    said: install::told(put, &dir, world.path.as_deref()),
                }
            }
            Self::Identity => {
                let mut words = vec!["create", &given[0], "--kind", "person", "--keep", &given[1]];
                words.extend(given.get(2).iter().flat_map(|file| ["--public-key", file]));
                Done {
                    short: given[0].clone(),
                    said: by_command(world, &root()?, &words)?,
                }
            }
            Self::Recovery => {
                let file = &given[0];
                let mut said = by_command(world, &root()?, &["recovery", "--file", file])?;
                let file = world.short(Path::new(file));
                said.push(format!(
                    "Now take {file} off this computer, to a USB stick or two that lie elsewhere."
                ));
                Done { short: file, said }
            }
            Self::Screen => several(look::screen_lacks().into_iter(), given)?,
            Self::Notes => {
                settings::keep("ledger.notes", &given[0])?;
                settings::renew();
                Done {
                    short: given[0].clone(),
                    said: match given[0] == settings::NONE {
                        true => Vec::new(),
                        false => noted(&root()?),
                    },
                }
            }
            Self::Accounts => {
                let names: Vec<_> = nameless(world).iter().map(|(n, _)| account(n)).collect();
                several(names.iter().map(String::as_str), given)?
            }
        };
        settings::renew();
        Ok(done)
    }
}

/// What a step did.
#[derive(Debug, PartialEq)]
pub(super) struct Done {
    /// In a few words, for the list at the end.
    pub short: String,
    /// What has to be known about it now.
    pub said: Vec<String>,
}

/// Settings with their new values, all in one change of the file.
fn several<'a>(names: impl Iterator<Item = &'a str>, given: &[String]) -> Result<Done, String> {
    let new: Vec<_> = names.zip(given).collect();
    let values = new
        .iter()
        .map(|(name, value)| (*name, Some(vec![(*value).clone()])));
    settings::set(&values.collect::<Vec<_>>())?;
    let short = |(name, value): &(&str, &String)| {
        let name = name.split('.').nth(1).unwrap_or(name);
        format!("{} {value}", name.strip_prefix("account-").unwrap_or(name))
    };
    Ok(Done {
        short: new.iter().map(short).collect::<Vec<_>>().join(", "),
        said: Vec::new(),
    })
}

/// Whether another program has the place of the copy.
fn replaces(world: &World) -> bool {
    world.programs().join(install::NAME).exists()
}

/// Where a new key can be made, with the best place as the usual one.
fn keeping(world: &World) -> Question {
    let chip = world
        .root()
        .ok()
        .and_then(|root| world.keys(&root).chip().ok());
    let works = chip.is_some_and(|chip| chip["state"] == "ready");
    let mut rows = Vec::new();
    if works {
        rows.push((
            "chip",
            "in the security chip of this computer: nobody can copy it",
        ));
    }
    rows.push(("software", "in a file that a passphrase locks"));
    rows.push(("own", "a key for SSH that you have already"));
    let wish = settings::here().value("identity.keep");
    let wish = wish.filter(|wish| rows.iter().any(|(word, _)| word == wish));
    let usual = wish.unwrap_or(rows[0].0);
    Question::choice("Where is your key kept?", usual, &rows)
}

/// The providers here whose accounts have no name of the user's yet.
fn nameless(world: &World) -> Vec<(&'static str, &'static str)> {
    let look = || world.providers(None).iter().map(|p| p.id()).collect();
    let all = world.found.get_or_init(look).iter().copied();
    all.filter(|(name, _)| look::nameless(name)).collect()
}

fn account(provider: &str) -> String {
    format!("providers.account-{provider}")
}

/// A path that was typed. Nothing says there in which folder one begins that
/// is not whole.
fn typed(world: &World, path: &str) -> Result<PathBuf, String> {
    let whole = settings::whole(path, &world.home);
    whole.ok_or_else(|| format!("{path}: type the whole path, or one that begins with ~/"))
}

/// `aeon identity WORDS`, with what it prints.
fn by_command(world: &World, root: &Path, words: &[&str]) -> Result<Vec<String>, String> {
    let words: Vec<_> = words.iter().map(|word| (*word).to_owned()).collect();
    let said = identity::run(root, &*world.keys(root), &words, false)?;
    Ok(said.lines().map(str::to_owned).collect())
}

/// The first notes, where there is something to note.
fn noted(root: &Path) -> Vec<String> {
    if crate::chain::status(root).head.is_none() {
        return vec!["The first note comes with the first record.".into()];
    }
    let args = ["now", "--root"].map(OsString::from);
    let args = args.into_iter().chain([root.as_os_str().to_owned()]);
    match crate::chain::anchor(&args.collect::<Vec<_>>()) {
        Ok((text, beside, _)) => {
            let text = text.lines().map(str::to_owned);
            text.chain(beside).collect()
        }
        Err(why) => vec![why],
    }
}

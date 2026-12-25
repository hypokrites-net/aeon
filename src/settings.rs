// SPDX-License-Identifier: BSD-3-Clause
//! The settings of this account: one text file in its home folder, [`FILE`],
//! that a person may write as well as Aeon. One table says what there is, and
//! the file, `aeon config`, `aeon setup` and the manual all come from it.
//!
//! An argument goes before a variable, a variable before the file, the file
//! before what is usual. The file is read once by each program: what it does
//! goes to one ledger from its start to its end. A file that can't be
//! understood stops every command but those that mend it, and where it may be
//! the folder of the ledger that is not understood there is none
//! ([`Settings::folder`]), so that nothing goes to another ledger unseen.

mod cli;
mod file;
#[cfg(test)]
pub(crate) mod tests;

pub use cli::execute;
pub(crate) use cli::{alter, by_the_owner, good, held, holds, keep, shown, table};

use file::Says;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{PoisonError, RwLock};
use std::time::Duration;

/// The file, in the home folder of the account.
pub const FILE: &str = ".aeonrc";
/// The variable that names the folder of the ledger.
pub const LEDGER: &str = "AEON_HISTORY_DIR";
/// A longer file is none of ours.
const LARGEST: u64 = 256 << 10;
/// How long another program that writes it is waited for.
const HELD: Duration = Duration::from_secs(1);
/// How a list says that nothing is in it.
pub(crate) const NONE: &str = "none";

/// What a value can be.
#[derive(Clone, Copy, Debug)]
enum Kind {
    /// One of these words.
    Word(&'static [&'static str]),
    /// Some of these words.
    Words(&'static [&'static str]),
    /// A folder, by its whole path.
    Folder,
    /// Folders or files, or [`NONE`].
    Paths,
    /// The colours of the panels.
    Theme,
    Delay,
    Minutes,
    /// The ID of a host.
    Host,
    /// The name of an identity.
    Person,
    /// What a person calls an account of a provider.
    Nickname,
}

/// One setting.
#[derive(Debug)]
pub(crate) struct Setting {
    /// Its section and its name there, with a dot between them.
    pub name: &'static str,
    kind: Kind,
    /// The variable that goes before the file.
    pub variable: Option<&'static str>,
    /// What holds without it.
    usual: &'static str,
    /// What it does and what it can be.
    pub about: &'static str,
}

const PANELS: &[&str] = &["computer", "providers", "agents", "events", "ledger"];
/// What the screen has rows for, by a short name; `others` is all else.
pub(crate) const PROVIDERS: &[&str] =
    &["claude", "codex", "gemini", "grok", "openrouter", "others"];

/// The name of the panel with this number, from 0.
pub(crate) fn panel(number: usize) -> &'static str {
    PANELS[number]
}

const fn setting(
    name: &'static str,
    kind: Kind,
    variable: Option<&'static str>,
    usual: &'static str,
    about: &'static str,
) -> Setting {
    Setting {
        name,
        kind,
        variable,
        usual,
        about,
    }
}

/// Every setting, in the order of the file.
#[rustfmt::skip]
pub(crate) const SETTINGS: &[Setting] = &[
    setting("ledger.folder", Kind::Folder, Some(LEDGER),
        if cfg!(windows) { "~/AppData/Local/.aeon" } else { "~/.aeon" },
        "The folder that Aeon records everything in: runs, readings, decisions, keys.\n\
         A whole path, or one that begins with ~/ for your home folder."),
    setting("ledger.host", Kind::Host, None, "",
        "What the ledger calls this computer: up to 64 letters, digits and . _ -\n\
         and not the computer's real name. Without it: host- and eight characters.\n\
         To give it another name later: aeon config set ledger.host NAME"),
    setting("ledger.notes", Kind::Paths, None, NONE,
        "Folders on another disk or computer where Aeon notes every hour how far the\n\
         ledger is, so that one that was cut or exchanged shows.\n\
         Whole paths with commas between them, or none."),
    setting("ledger.keyrings", Kind::Paths, None, NONE,
        "Files with public keys that Aeon looks in for the name of an unknown key,\n\
         beside those of: aeon identity keyring attach\n\
         Whole paths with commas between them, or none."),
    setting("ledger.encryption", Kind::Word(&["off"]), None, "off",
        "Reserved: Aeon can't encrypt the ledger yet. Only off."),

    setting("screen.look", Kind::Word(&["classic", "panels"]), None, "classic",
        "What `aeon` and `aeon top` open with: classic, one list, or panels."),
    setting("screen.theme", Kind::Theme, None, "btop",
        "The colours of the panels: btop, dark, light, high contrast, or another one\n\
         of the list that the key m opens there."),
    setting("screen.delay", Kind::Delay, None, "2000ms",
        "How often the screen reads its figures, from 100ms to 10s."),
    setting("screen.panels", Kind::Words(PANELS), None, "computer, providers, agents, events, ledger",
        "The panels that show: computer, providers, agents, events, ledger.\n\
         Without it: all, and the ledger where there is room."),
    setting("screen.minutes", Kind::Minutes, None, "30",
        "Minutes between two readings of a provider's account, from 1 to 90."),
    setting("screen.minutes-codex", Kind::Minutes, None, "",
        "The same for Codex alone."),
    setting("screen.minutes-gemini", Kind::Minutes, None, "",
        "The same for Gemini alone."),
    setting("screen.minutes-grok", Kind::Minutes, None, "",
        "The same for Grok alone."),
    setting("screen.actions", Kind::Word(&["off", "on"]), Some("AEON_UNTESTED_ACTIONS"), "off",
        "on: freeze, halt, slow and priority can be used, on the screen and as\n\
         commands. They have not been tested enough yet, so they are off."),
    setting("screen.background", Kind::Word(&["never", "stay"]), None, "stay",
        "stay: `aeon top` goes on in the background when its window closes, and\n\
         the next `aeon top` shows it again. never: it ends with its window."),

    setting("identity.name", Kind::Person, None, "",
        "Whose key signs what is decided here, when this account has several persons'.\n\
         Without it: the administrator's, else the oldest."),
    setting("identity.keep", Kind::Word(&["chip", "software", "own"]), None, "",
        "Where a new key of a person is made: chip, the security chip, software, a file\n\
         with a passphrase, or own, a key that you have already.\n\
         Without it: in the chip where one works, else as software."),

    setting("log.level", Kind::Word(&["off", "error", "warn", "info", "debug", "trace"]),
        Some(crate::log::VARIABLE), "error",
        "How much benchmarks and tuning tell while they run: off, error, warn, info,\n\
         debug or trace."),
    setting("log.folder", Kind::Folder, None, "",
        "The folder with the logs of the runs. `aeon run` without --log makes a folder\n\
         there with the run's name, and `aeon runs`, `watch` and `stop` look there.\n\
         Without it: logs in the current folder, and `aeon run` needs --log."),

    setting("providers.show", Kind::Words(PROVIDERS), None,
        "claude, codex, gemini, grok, openrouter, others",
        "The providers with a line on the screen: claude, codex, gemini, grok,\n\
         openrouter, others. One that is left out shows while something of it runs."),
    setting("providers.folders", Kind::Paths, None, NONE,
        "Folders where Aeon looks for the providers' programs, beside the path.\n\
         Whole paths with commas between them, or none."),
    setting("providers.registry", Kind::Folder, Some("AEON_HOME"),
        if cfg!(windows) { "~/AppData/Roaming/aeon" } else { "~/.config/aeon" },
        "The folder of the list of agents, agents.json."),
    setting("providers.account-claude", Kind::Nickname, None, "",
        "What you call the account that Claude is signed in to, such as work: up to 40\n\
         letters, digits and . _ - and no address, or none. The screen shows it."),
    setting("providers.account-codex", Kind::Nickname, None, "",
        "The same for Codex."),
    setting("providers.account-gemini", Kind::Nickname, None, "",
        "The same for Gemini."),
    setting("providers.account-grok", Kind::Nickname, None, "",
        "The same for Grok."),
    setting("providers.account-openrouter", Kind::Nickname, None, "",
        "The same for OpenRouter."),
];

/// The sections of the file, and what each is about.
pub(crate) const SECTIONS: &[(&str, &str)] = &[
    (
        "ledger",
        "where Aeon records, and what this computer is called there",
    ),
    (
        "screen",
        "how it opens, its colours, and how often it reads",
    ),
    ("identity", "whose key signs, and where a new one is kept"),
    ("log", "how much is told, and where the logs of runs go"),
    (
        "providers",
        "which show, where their programs are, your names for accounts",
    ),
];

/// A setting as a window shows it.
#[derive(Debug)]
pub(crate) struct Shown {
    pub name: &'static str,
    /// What holds now, and where that comes from.
    pub value: String,
    pub from: String,
    pub by_default: bool,
    pub usual: &'static str,
    pub about: &'static str,
    /// The words to choose from. None: a line is typed.
    pub words: Vec<&'static str>,
}

/// What can be done about a line that is wrong.
pub(crate) const MEND: &str = "Correct it in the file, or put a # before that line";

const HEAD: &str = "\
# The settings of Aeon for this account. You may change this file by hand; Aeon
# keeps your comments and the order. `aeon setup` asks for them one by one, and
# `aeon config list` shows what holds and why.
# An argument goes before a variable, a variable before this file. A line that
# begins with # is not read: take the # away to set it.
# Never put a password or a key here.
";

impl Setting {
    fn place(&self) -> (&'static str, &'static str) {
        self.name.split_once('.').unwrap_or(("", self.name))
    }

    fn list(&self) -> bool {
        matches!(self.kind, Kind::Words(_) | Kind::Paths)
    }

    /// The setting of this name.
    fn named(name: &str) -> Result<&'static Self, String> {
        SETTINGS.iter().find(|s| s.name == name).ok_or_else(|| {
            let names = SETTINGS.iter().map(|s| s.name);
            let ends = names.clone().find(|n| n.split('.').nth(1) == Some(name));
            let near = ends.or_else(|| nearest(name, names));
            format!("there is no setting {}{}", plain(name), meant(near))
        })
    }

    /// The values in `raw`, as they are written in the file.
    fn read(&self, raw: &str, home: &Path) -> Result<Vec<String>, String> {
        if raw.is_empty() {
            return Err(format!("{} has no value", self.name));
        }
        let all = match self.list() {
            true => file::several(raw)?,
            false => vec![file::single(raw)?],
        };
        self.check(all, home)
    }

    /// `all` as values of this setting, each in its usual form.
    fn check(&self, all: Vec<String>, home: &Path) -> Result<Vec<String>, String> {
        if all.iter().any(|v| crate::secrets::blank(v) != *v) {
            return Err(SECRET.into());
        }
        if matches!(self.kind, Kind::Paths) && all == [NONE] {
            return Ok(Vec::new());
        }
        if all.is_empty() {
            return Err(format!("{} has no value", self.name));
        }
        let mut out = Vec::new();
        for value in all {
            let value = self.one(&value, home)?;
            if !out.contains(&value) {
                out.push(value);
            }
        }
        Ok(out)
    }

    fn one(&self, value: &str, home: &Path) -> Result<String, String> {
        let word = |words: &[&str]| {
            let low = value.to_lowercase();
            let found = words.iter().find(|w| **w == low);
            found.map(|w| w.to_string()).ok_or_else(|| {
                let near = nearest(&low, words.iter().copied());
                let near = near.map_or(".".to_owned(), |near| meant(Some(near)));
                format!(
                    "{} can't be {}{near} It can be {}",
                    self.name,
                    plain(value),
                    words.join(", ")
                )
            })
        };
        let but = |can: &str| format!("{} can't be {}: it is {can}", self.name, plain(value));
        match self.kind {
            Kind::Word(words) | Kind::Words(words) => word(words),
            Kind::Theme => {
                let names = crate::live::themes();
                let low = value.to_lowercase();
                if let Some(name) = names.iter().find(|n| n.to_lowercase() == low) {
                    return Ok(name.to_string());
                }
                let near = nearest(&low, names.iter().copied());
                Err(format!(
                    "there is no theme {}{}. The key m in the panels shows all",
                    plain(value),
                    meant(near)
                ))
            }
            Kind::Folder | Kind::Paths => {
                let whole = whole(value, home);
                whole.map(|_| value.to_owned()).ok_or_else(|| {
                    but("a whole path of this system, or one that begins with ~/ for your home folder")
                })
            }
            Kind::Delay => crate::live::Delay::parse(value)
                .map(|d| d.to_string())
                .ok_or_else(|| but("a time from 100ms to 10s")),
            Kind::Minutes => {
                let minutes = value.parse().ok().and_then(crate::live::minutes);
                minutes
                    .map(|n| n.to_string())
                    .ok_or_else(|| but("a number of minutes from 1 to 90"))
            }
            Kind::Host if !crate::host::is_id(value) => Err(but(
                "up to 64 letters, digits and . _ -, with a letter or digit first",
            )),
            // It would stand in the ledger for good.
            Kind::Host => match crate::host::own_id(value) {
                Ok(()) => Ok(value.to_owned()),
                Err(why) => Err(format!("{} can't be {}: {why}", self.name, plain(value))),
            },
            Kind::Person => crate::identity::good_name(value).map(|()| value.to_owned()),
            Kind::Nickname if value.to_lowercase() == NONE => Ok(NONE.into()),
            Kind::Nickname => {
                let good = |c: char| c.is_alphanumeric() || "._-".contains(c);
                match value.chars().count() <= 40 && value.chars().all(good) {
                    true => Ok(value.to_owned()),
                    false => Err(but("up to 40 letters, digits and . _ -, and no address")),
                }
            }
        }
    }
}

const SECRET: &str =
    "that looks like a key or a password, and this file holds none: it is not read";

/// `~/` stands for the home folder. None: it depends on the current folder,
/// or is a path of another system.
pub(crate) fn whole(path: &str, home: &Path) -> Option<PathBuf> {
    let path = match path.strip_prefix('~') {
        Some("") => home.to_owned(),
        Some(rest) => home.join(rest.strip_prefix(['/', '\\'])?),
        None => PathBuf::from(path),
    };
    path.is_absolute().then_some(path)
}

/// A text of the file as a message shows it: short, on one line, no secrets.
fn plain(text: &str) -> String {
    let text = crate::secrets::blank(text);
    let short: String = text.chars().take(60).collect();
    let short = short.replace(char::is_control, " ");
    format!("\"{short}\"")
}

fn meant(near: Option<&str>) -> String {
    near.map(|n| format!(", did you mean {n}?"))
        .unwrap_or_default()
}

/// How many letters are to be changed, added, left out or swapped with the
/// next one to make `a` into `b`.
fn apart(a: &str, b: &str) -> usize {
    let (a, b): (Vec<_>, Vec<_>) = (a.chars().collect(), b.chars().collect());
    let mut rows = vec![(0..=b.len()).collect::<Vec<_>>()];
    for i in 1..=a.len() {
        let mut row = vec![i];
        for j in 1..=b.len() {
            let same = usize::from(a[i - 1] != b[j - 1]);
            let mut least = (rows[i - 1][j - 1] + same)
                .min(rows[i - 1][j] + 1)
                .min(row[j - 1] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                least = least.min(rows[i - 2][j - 2] + 1);
            }
            row.push(least);
        }
        rows.push(row);
    }
    rows[a.len()][b.len()]
}

/// The word that `word` was most likely meant to be.
fn nearest<'a>(word: &str, of: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let word = word.to_lowercase();
    let near = of.map(|name| (apart(&word, &name.to_lowercase()), name));
    let (away, name) = near.min_by_key(|(away, _)| *away)?;
    (away * 5 <= name.chars().count().max(word.chars().count()) * 2).then_some(name)
}

/// What the file says of one setting.
#[derive(Clone, Debug, PartialEq)]
struct Set {
    line: usize,
    values: Vec<String>,
}

/// Something in the file that can't be used.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Wrong {
    /// None: the whole file.
    pub line: Option<usize>,
    pub why: String,
}

/// Where the ledger of this account is, as far as the file says it.
#[derive(Clone, Debug, Default, PartialEq)]
enum Folder {
    /// The file says nothing.
    #[default]
    Usual,
    Named(PathBuf, usize),
    /// It may say something that can't be understood.
    Lost(String),
}

/// Where a value comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Variable(&'static str),
    /// The line of the file.
    File(usize),
    /// Chosen on the screen, which keeps it beside the ledger.
    Screen,
    Usual,
}

impl Source {
    pub fn word(self) -> &'static str {
        match self {
            Self::Variable(_) => "variable",
            Self::File(_) => "file",
            Self::Screen => "screen",
            Self::Usual => "default",
        }
    }

    pub fn say(self) -> String {
        match self {
            Self::Variable(name) => format!("variable {name}"),
            Self::File(line) => format!("file, line {line}"),
            Self::Screen => "chosen on the screen".into(),
            other => other.word().into(),
        }
    }
}

/// What the file of an account says.
#[derive(Debug, Default)]
pub struct Settings {
    home: PathBuf,
    /// None: this account has no home folder.
    path: Option<PathBuf>,
    set: BTreeMap<&'static str, Set>,
    wrong: Vec<Wrong>,
    folder: Folder,
}

static HERE: RwLock<Option<&'static Settings>> = RwLock::new(None);

/// The settings that this program uses, read at its first question.
pub fn here() -> &'static Settings {
    #[cfg(test)]
    if let Some(made_up) = tests::made_up() {
        return made_up;
    }
    let read = *HERE.read().unwrap_or_else(PoisonError::into_inner);
    read.unwrap_or_else(|| {
        let mut here = HERE.write().unwrap_or_else(PoisonError::into_inner);
        here.get_or_insert_with(|| Box::leak(Box::new(Settings::now())))
    })
}

/// Go on with what the file says now: `aeon setup` does so after each step
/// that its user answered. Any other program stays with what it began with.
pub(crate) fn renew() {
    #[cfg(test)]
    if tests::renewed() {
        return;
    }
    let now = Box::leak(Box::new(Settings::now()));
    *HERE.write().unwrap_or_else(PoisonError::into_inner) = Some(now);
}

/// A variable of this program.
pub(crate) fn var(name: &str) -> Option<OsString> {
    // Made-up settings hold without those of whoever runs the test.
    #[cfg(test)]
    if tests::made_up().is_some() {
        return tests::variable(name);
    }
    std::env::var_os(name)
}

fn home() -> Option<PathBuf> {
    // A unit test never meets the file of the account that runs it.
    #[cfg(test)]
    return tests::home();
    #[cfg(not(test))]
    std::env::home_dir().filter(|dir| dir.is_absolute())
}

/// The text of the file. None: there is none. `owned` says whether it is this
/// account's.
fn text(path: &Path, owned: impl Fn(&Path) -> io::Result<bool>) -> Result<Option<String>, String> {
    if path.is_dir() {
        return Err("it is a folder".into());
    }
    let read = || crate::bounded::read_text(path, LARGEST);
    let text = match crate::files::held_for(HELD, read) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return match path.symlink_metadata() {
                Ok(_) => Err("it is a link to a file that is not there".into()),
                Err(_) => Ok(None),
            };
        }
        Err(e) => {
            let why = e.to_string();
            let named = format!("{}: ", path.display());
            let why = why.strip_prefix(&named).unwrap_or(&why);
            return Err(format!("it can't be read ({why})"));
        }
    };
    match owned(path) {
        Ok(true) => Ok(Some(text)),
        Ok(false) => Err("it belongs to another account".into()),
        Err(why) => Err(format!("nobody can say whose it is ({why})")),
    }
}

/// Whether the file is this account's, or the system's.
fn owned(path: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if std::fs::metadata(path)?.uid() == 0 {
            return Ok(true);
        }
    }
    match crate::sign::owned(path) {
        // A system without the files that tell who runs a program.
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
        known => known,
    }
}

impl Settings {
    /// Those of this account as its file says now.
    pub(crate) fn now() -> Self {
        home().map(|home| Self::of(&home)).unwrap_or_default()
    }

    /// Those of the account with this home folder.
    fn of(home: &Path) -> Self {
        let path = home.join(FILE);
        let mut new = Self {
            home: home.to_owned(),
            ..Self::default()
        };
        match text(&path, owned) {
            Ok(text) => new.take(&text.unwrap_or_default()),
            Err(why) => {
                new.folder = Folder::Lost(why.clone());
                new.wrong.push(Wrong { line: None, why });
            }
        }
        new.path = Some(path);
        new
    }

    /// Take in the text of the file.
    fn take(&mut self, text: &str) {
        let sections: Vec<_> = SETTINGS.iter().map(|s| s.place().0).collect();
        let known = |section: &str| sections.contains(&section);
        // What was perhaps meant to name the folder of the ledger.
        let mut unsure = None;
        for line in file::lines(text) {
            let section = line.section.as_str();
            let done = match &line.says {
                Says::Nothing | Says::Off(_) => Ok(()),
                _ if crate::secrets::blank(&text[line.at.clone()]) != text[line.at.clone()]
                    && !matches!(&line.says, Says::Set(name, _)
                        if self.setting(section, name).is_ok()) =>
                {
                    Err(SECRET.into())
                }
                Says::Section(name) if known(name) => Ok(()),
                Says::Section(name) => Err(format!(
                    "there is no section [{name}]{}",
                    meant(nearest(name, sections.iter().copied()))
                )),
                Says::Odd => Err(
                    "it is no [section], no `name = value` and no comment that begins with #"
                        .into(),
                ),
                Says::Set(name, _) if section.is_empty() => {
                    let of = SETTINGS.iter().find(|s| s.place().1 == name);
                    let of = of.map(|s| format!(": {name} stands in [{}]", s.place().0));
                    Err(format!(
                        "it stands above the first [section]{}",
                        of.unwrap_or_default()
                    ))
                }
                Says::Set(name, value) => self.setting(section, name).and_then(|setting| {
                    let values = setting.read(&text[value.clone()], &self.home)?;
                    let line = line.number;
                    if let Some(first) = self.set.get(setting.name) {
                        if setting.name == "ledger.folder" {
                            self.folder = Folder::Lost(format!(
                                "line {} and line {line} both name it",
                                first.line
                            ));
                        }
                        return Err(format!(
                            "{} is set in line {} already",
                            setting.name, first.line
                        ));
                    }
                    self.set.insert(setting.name, Set { line, values });
                    Ok(())
                }),
            };
            if let Err(why) = done {
                // Also `folder` or `ledger.folder` in another section, where
                // no such name is.
                let clear = matches!(&line.says, Says::Set(name, _)
                    if self.setting(section, name).is_ok());
                let words = text[line.at.clone()].to_lowercase();
                let speaks = ["fold", "ledger"].iter().any(|word| words.contains(word));
                if section == "ledger" || !known(section) || speaks && !clear {
                    unsure.get_or_insert_with(|| format!("line {}: {why}", line.number));
                }
                self.wrong.push(Wrong {
                    line: Some(line.number),
                    why,
                });
            }
        }
        if self.folder != Folder::Usual {
            return;
        }
        let named = self.set.get("ledger.folder").cloned();
        let named = named.and_then(|s| Some((whole(s.values.first()?, &self.home)?, s.line)));
        self.folder = match (named, unsure) {
            (Some((dir, line)), _) if dir.is_dir() => Folder::Named(dir, line),
            (Some((dir, line)), _) => {
                // Made anew it would be a second ledger beside the one that is
                // on a disk that is away.
                let why = format!(
                    "the folder of the ledger, {}, is not there. Is its disk away? To begin a new \
                     ledger there: aeon config set ledger.folder FOLDER",
                    dir.display()
                );
                self.wrong.push(Wrong {
                    line: Some(line),
                    why: why.clone(),
                });
                Folder::Lost(format!("line {line}: {why}"))
            }
            (None, Some(why)) => Folder::Lost(why),
            (None, None) => Folder::Usual,
        };
    }

    /// The setting `name` of a section.
    fn setting(&self, section: &str, name: &str) -> Result<&'static Setting, String> {
        let of = |s: &&Setting| s.place() == (section, name);
        SETTINGS.iter().find(of).ok_or_else(|| {
            let all = SETTINGS.iter().map(Setting::place);
            let elsewhere = all.clone().find(|(_, n)| *n == name);
            let hint = match elsewhere {
                Some((other, _)) => format!(": it stands in [{other}]"),
                None => {
                    let own = all.clone().filter(|(s, _)| *s == section);
                    meant(
                        nearest(name, own.map(|(_, n)| n))
                            .or_else(|| nearest(name, all.map(|(_, n)| n))),
                    )
                }
            };
            format!("there is no {} in [{section}]{hint}", plain(name))
        })
    }

    /// The values that the file has for a setting.
    pub(crate) fn values(&self, name: &str) -> Option<&[String]> {
        debug_assert!(SETTINGS.iter().any(|s| s.name == name), "{name}");
        self.set.get(name).map(|s| &s.values[..])
    }

    /// The one value that the file has for a setting.
    pub(crate) fn value(&self, name: &str) -> Option<&str> {
        self.values(name)?.first().map(String::as_str)
    }

    /// What the user calls the account that the tools of a provider use.
    pub(crate) fn account(&self, provider: &str) -> Option<&str> {
        let name = format!("providers.account-{provider}");
        let own = self.set.get(&*name)?.values.first()?;
        Some(&**own).filter(|own| *own != NONE)
    }

    /// The folder that the file names for a setting.
    pub(crate) fn path(&self, name: &str) -> Option<PathBuf> {
        whole(self.value(name)?, &self.home)
    }

    pub(crate) fn paths(&self, name: &str) -> Vec<PathBuf> {
        let all = self.values(name).unwrap_or_default();
        all.iter().filter_map(|v| whole(v, &self.home)).collect()
    }

    /// The folder of the ledger: that of the variable, then of the file. None
    /// is the usual one, and an error that nobody can say which it is.
    pub(crate) fn folder(
        &self,
        get: impl Fn(&str) -> Option<OsString>,
    ) -> io::Result<Option<PathBuf>> {
        if let Some(dir) = get(LEDGER).filter(|v| !v.is_empty()) {
            return Ok(Some(dir.into()));
        }
        match &self.folder {
            Folder::Usual => Ok(None),
            Folder::Named(dir, _) => Ok(Some(dir.clone())),
            Folder::Lost(why) => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("nobody can say where the ledger is: {}, {why}", self.file()),
            )),
        }
    }

    /// How much is logged.
    pub fn log_level(&self) -> Option<&str> {
        self.value("log.level")
    }

    /// The folder with the logs of the runs: `logs` in the current one when
    /// the file names none.
    pub fn logs(&self) -> PathBuf {
        self.path("log.folder").unwrap_or_else(|| "logs".into())
    }

    /// The log folder of a run that names none, in the folder that the file
    /// names.
    pub fn log_of(&self, run: &str) -> Option<PathBuf> {
        let good = crate::protocol::a2a::valid_id(run) && !run.starts_with('.');
        Some(self.path("log.folder").filter(|_| good)?.join(run))
    }

    /// Where the file is, or would be.
    pub(crate) fn file(&self) -> String {
        match &self.path {
            Some(path) => path.display().to_string(),
            None => format!("{FILE} (this account has no home folder)"),
        }
    }

    /// What can't be used in the file, a line each.
    pub(crate) fn wrong(&self) -> impl Iterator<Item = String> {
        let file = self.file();
        self.wrong.iter().map(move |w| match w.line {
            Some(line) => format!("{file}, line {line}: {}", w.why),
            None => format!("{file}: {}", w.why),
        })
    }

    /// Why no command is carried out now, when that is so.
    pub fn stops(&self) -> Option<String> {
        let wrong: Vec<_> = self.wrong().collect();
        (!wrong.is_empty()).then(|| {
            format!(
                "{}\nNothing was done, so that nothing goes to a wrong place. {MEND}; aeon setup \
                 --check shows every setting",
                wrong.join("\n")
            )
        })
    }

    /// What the screen says while it goes on all the same, on one line.
    pub(crate) fn warning(&self, get: impl Fn(&str) -> Option<OsString>) -> Option<String> {
        let more = self.wrong.len().saturating_sub(1);
        let wrong = self.wrong().next().map(|first| {
            let more = match more {
                0 => String::new(),
                n => format!(" (and {n} more)"),
            };
            let ledger = match self.folder(&get) {
                Err(_) => " No ledger is shown, as this may be its folder.",
                Ok(_) => "",
            };
            let what = format!("{first}{more}");
            let end = if what.ends_with('?') { "" } else { "." };
            format!("{what}{end}{ledger} aeon setup --check shows every setting")
        });
        wrong.or_else(|| self.differs(get))
    }

    /// The one line that every command says when the variable names another
    /// folder for the ledger than the file.
    pub fn differs(&self, get: impl Fn(&str) -> Option<OsString>) -> Option<String> {
        let variable = PathBuf::from(get(LEDGER).filter(|v| !v.is_empty())?);
        let Folder::Named(named, line) = &self.folder else {
            return None;
        };
        (!same(&variable, named)).then(|| {
            format!(
                "{LEDGER} names {} for the ledger, and line {line} of {} names {}: the variable \
                 goes first",
                variable.display(),
                self.file(),
                named.display()
            )
        })
    }

    /// The value that holds for a setting, and where it comes from. `kept` is
    /// what the screen keeps, by the names of the settings.
    fn holds(
        &self,
        setting: &Setting,
        get: &dyn Fn(&str) -> Option<OsString>,
        kept: &BTreeMap<&'static str, String>,
    ) -> (String, Source) {
        let variable = setting.variable.and_then(|name| {
            let value = get(name).filter(|v| !v.is_empty())?;
            let value = value.to_string_lossy().into_owned();
            let value = match name {
                "AEON_UNTESTED_ACTIONS" if value == "1" => "on".into(),
                "AEON_UNTESTED_ACTIONS" => "off".into(),
                _ => value,
            };
            Some((value, Source::Variable(name)))
        });
        if let Some(found) = variable {
            return found;
        }
        if let Some(set) = self.set.get(setting.name) {
            let value = match (setting.kind, &set.values[..]) {
                (Kind::Folder | Kind::Paths, []) => NONE.into(),
                (Kind::Folder | Kind::Paths, _) => {
                    let paths = self.paths(setting.name);
                    let paths: Vec<_> = paths.iter().map(|p| p.display().to_string()).collect();
                    paths.join(", ")
                }
                (_, all) => all.join(", "),
            };
            return (value, Source::File(set.line));
        }
        if let Some(value) = kept.get(setting.name) {
            return (value.clone(), Source::Screen);
        }
        let usual = match setting.name {
            "ledger.folder" => crate::history::storage::usual(get).ok(),
            "providers.registry" => Some(crate::agents::registry::usual(get)),
            _ => None,
        };
        let usual = usual.map(|dir| dir.display().to_string());
        (usual.unwrap_or_else(|| setting.usual.into()), Source::Usual)
    }

    /// Whether the file sets this.
    pub(crate) fn has(&self, name: &str) -> bool {
        self.set.contains_key(name)
    }
}

/// The same path as a person types it.
pub(crate) fn short(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if !rest.as_os_str().is_empty() => {
            format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display())
        }
        _ => path.display().to_string(),
    }
}

/// Whether two paths are one place.
pub(crate) fn same(a: &Path, b: &Path) -> bool {
    let whole = |p: &Path| p.canonicalize().or_else(|_| std::path::absolute(p));
    match (whole(a), whole(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Tell a program that Aeon starts where the ledger is, unless a variable says
/// so already: what it writes stays with this one, also where its home folder
/// is another, or where the file is written or changed meanwhile.
pub(crate) fn hand(command: &mut std::process::Command) {
    handed(here(), command, var);
}

fn handed(
    settings: &Settings,
    command: &mut std::process::Command,
    get: impl Fn(&str) -> Option<OsString>,
) {
    let by_variable = get(LEDGER).is_some_and(|v| !v.is_empty());
    if by_variable {
        return;
    }
    if let Ok(dir) = crate::history::storage::state_of(settings, get) {
        command.env(LEDGER, dir);
    }
}

/// The file as Aeon makes it: every setting with what it does, none set.
fn new_file() -> String {
    let mut out = HEAD.to_owned();
    let mut last = "";
    for setting in SETTINGS {
        let (section, name) = setting.place();
        if section != last {
            out += &format!("\n[{section}]\n");
            last = section;
        } else {
            out.push('\n');
        }
        for line in setting.about.lines() {
            out += &format!("# {line}\n");
        }
        out += &format!("#{name} = {}", setting.usual);
        out.truncate(out.trim_end().len());
        out.push('\n');
    }
    out
}

/// Settings with their new values; without values one is taken out of use.
pub(crate) type New<'a> = [(&'a str, Option<Vec<String>>)];

/// Change settings in the file of the account with this home folder, all or
/// none. The rest of the file stays as it is, also what is wrong in it.
fn change(home: &Path, new: &New) -> Result<(), String> {
    let path = home.join(FILE);
    let failed = |e: io::Error| e.to_string();
    let _one = crate::files::change(&path).map_err(failed)?;
    let Some(text) = changed(home, new)? else {
        return Ok(());
    };
    // A file that lies elsewhere, as with a folder of all such files, is
    // changed there and stays a link here.
    let path = path.canonicalize().unwrap_or(path);
    crate::files::replace_private(&path, text.as_bytes()).map_err(failed)
}

/// The whole text of the file after these changes. None: it stays as it is.
fn changed(home: &Path, new: &New) -> Result<Option<String>, String> {
    let path = home.join(FILE);
    let old = text(&path, owned).map_err(|why| format!("{}: {why}", path.display()))?;
    let mut text = old.clone().unwrap_or_else(new_file);
    for (name, values) in new {
        let setting = Setting::named(name)?;
        let none = |v: &Vec<String>| v.is_empty() && matches!(setting.kind, Kind::Paths);
        let values = values.clone().map(|v| match none(&v) {
            true => vec![NONE.to_owned()],
            false => v,
        });
        let to = match &values {
            Some(values) => {
                let values = setting.check(values.clone(), home)?;
                Some(match values.is_empty() {
                    true => NONE.to_owned(),
                    false => file::written(&values, setting.list())?,
                })
            }
            None => None,
        };
        text = file::changed(&text, setting.place(), to.as_deref(), setting.about)?;
        // It is read as it was meant, before it takes the place of the other.
        let mut after = Settings {
            home: home.to_owned(),
            ..Settings::default()
        };
        after.take(&text);
        let is = after.set.get(setting.name).map(|s| &s.values);
        let meant = values.map(|v| setting.check(v, home)).transpose()?;
        if is != meant.as_ref() {
            return Err(format!("{}: {name} can't be written", path.display()));
        }
    }
    if old.as_deref() == Some(&text) || old.is_none() && new.iter().all(|(_, v)| v.is_none()) {
        return Ok(None);
    }
    Ok(Some(text))
}

/// Whether the file takes these changes, before something else is done that
/// can't be taken back.
fn takes(new: &New) -> Result<(), String> {
    changed(&home().ok_or("this account has no home folder")?, new).map(|_| ())
}

/// Change settings of this account.
pub(crate) fn set(new: &New) -> Result<(), String> {
    change(&home().ok_or("this account has no home folder")?, new)
}

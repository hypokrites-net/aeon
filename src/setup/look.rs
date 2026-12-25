// SPDX-License-Identifier: BSD-3-Clause
//! What this Aeon has and what it lacks. It only reads.

use super::ask::{SET, wrapped};
use super::steps::Step;
use crate::identity::{self, Book, Kind};
use crate::settings::{self, LEDGER, same, short};
use crate::{discover, install, sign};
use serde_json::{Value, json};
use std::cell::OnceCell;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Where Aeon runs and for whom.
pub(super) struct World {
    pub home: PathBuf,
    /// This program.
    pub program: PathBuf,
    /// The variable PATH.
    pub path: Option<OsString>,
    /// What the system calls the account.
    pub me: String,
    /// The folders with the providers' programs.
    pub dirs: Vec<PathBuf>,
    /// This runs inside a run of Aeon, whose agent sets nothing up.
    pub worker: bool,
    /// The providers whose accounts are asked for: those that were here at the
    /// first question, so that each answer belongs to its question.
    pub found: OnceCell<Vec<Named>>,
}

/// A provider as the settings call it, and its title.
pub(super) type Named = (&'static str, &'static str);

impl World {
    pub fn here() -> io::Result<Self> {
        let home = std::env::home_dir().filter(|home| home.is_absolute());
        Ok(Self {
            home: home.ok_or_else(|| io::Error::other("this account has no home folder"))?,
            program: std::env::current_exe()?,
            path: std::env::var_os("PATH"),
            me: discover::dispatch::me(),
            dirs: discover::own_dirs(),
            worker: settings::by_the_owner().is_err(),
            found: OnceCell::new(),
        })
    }

    /// The folder of the ledger, as every command finds it.
    pub fn root(&self) -> io::Result<PathBuf> {
        crate::history::storage::state_of(settings::here(), settings::var)
    }

    /// The folder that the variable names for it.
    pub fn named(&self) -> Option<PathBuf> {
        let dir = settings::var(LEDGER).filter(|dir| !dir.is_empty())?;
        Some(dir.into())
    }

    pub fn keys(&self, root: &Path) -> Arc<dyn sign::Keys> {
        sign::system(root)
    }

    /// The account's own folder of programs.
    pub fn programs(&self) -> PathBuf {
        install::folder(&self.home, self.path.as_deref())
    }

    pub fn short(&self, path: &Path) -> String {
        short(path, &self.home)
    }

    /// The providers whose programs are here, as the settings call them, each
    /// with its title and how it is signed in, as far as that is known.
    pub fn providers(&self, root: Option<&Path>) -> Vec<Provider> {
        let ledger = root.map(crate::history::storage::read_ledger_lossy);
        let found = discover::scan(discover::CLIS, &self.dirs);
        let env = |name: &str| settings::var(name)?.into_string().ok();
        let probe = crate::bench::launch::Probe {
            home: &self.home,
            env: &env,
            on_path: &|_| false,
        };
        let known = [
            ("claude", "Claude", &["claude"][..], &["Claude"][..], ""),
            ("codex", "Codex", &["codex"], &["Codex"], "Codex"),
            (
                "gemini",
                "Gemini",
                &["agy", "gemini"],
                &["Gemini", "Gemini-AG"],
                "Gemini-AG",
            ),
            ("grok", "Grok", &["grok"], &["Grok"], "Grok"),
            ("openrouter", "OpenRouter", &[], &[], "any-OR"),
        ];
        let known = known
            .into_iter()
            .filter_map(|(name, title, programs, agents, login)| {
                let known = !login.is_empty();
                let signed =
                    known.then(|| crate::bench::launch::check_login(login, &probe).is_ok());
                let here = found.iter().any(|f| programs.contains(&f.cli));
                // Its only program is a key in a variable.
                let here = here || programs.is_empty() && signed == Some(true);
                let probes = ledger.iter().flat_map(|l| &l.probes);
                let own = probes.filter(|(pool, _)| agents.contains(&&*pool.agent));
                let read = own
                    .flat_map(|(_, all)| all)
                    .filter(|e| e["used_pct"].is_number());
                let read = read.filter_map(|e| e["ts"].as_str()?.parse().ok()).max();
                here.then_some(Provider {
                    name,
                    title,
                    signed,
                    read,
                })
            });
        known.collect()
    }
}

pub(super) struct Provider {
    pub name: &'static str,
    pub title: &'static str,
    /// What its program keeps when it is signed in is there. None: Aeon can't
    /// tell.
    signed: Option<bool>,
    /// When Aeon last read its figures.
    read: Option<chrono::DateTime<chrono::Utc>>,
}

/// Whether a name for the account at this provider is still to be asked for.
pub(super) fn nameless(provider: &str) -> bool {
    !settings::here().has(&format!("providers.account-{provider}"))
}

impl Provider {
    pub fn id(&self) -> Named {
        (self.name, self.title)
    }

    fn say(&self) -> String {
        let gone = self
            .read
            .map(|at| (crate::clock::now() - at).to_std().unwrap_or_default());
        let figures = gone.map(|gone| format!("figures from {}", crate::words::ago(gone)));
        let how = match (self.signed, figures) {
            (Some(true), Some(figures)) => format!("signed in, {figures}"),
            (Some(true), None) => "signed in".into(),
            (_, Some(figures)) => figures,
            (Some(false), None) => "no sign-in seen".into(),
            (None, None) => return self.title.into(),
        };
        format!("{} ({how})", self.title)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum State {
    Good,
    /// Not there yet.
    Missing,
    /// It does not do what it should.
    Wrong,
    /// Good to know: nothing has to be done.
    Note,
}

impl State {
    pub fn word(self) -> &'static str {
        match self {
            Self::Good => "good",
            Self::Missing => "missing",
            Self::Wrong => "wrong",
            Self::Note => "note",
        }
    }
}

/// One thing that was looked at.
#[derive(Clone, Debug)]
pub(super) struct Item {
    pub name: &'static str,
    pub state: State,
    /// What there is.
    pub said: String,
    /// What it is for.
    pub what_for: &'static str,
    /// What a person can do about it. A command stands in a line of its own.
    pub way: String,
    /// The question that does it.
    pub step: Option<Step>,
}

#[derive(Debug)]
pub(super) struct Look {
    pub items: Vec<Item>,
    /// Every setting with what holds.
    settings: Value,
}

/// Look at everything.
pub(super) fn look(world: &World) -> Look {
    let mut items = Vec::new();
    items.extend(program(world));
    items.extend(file(world));
    let root = world.root();
    items.push(ledger(world, &root));
    if let Ok(root) = &root {
        items.extend(chain(root));
        items.extend(rights(world, root));
        items.extend(older(world, root));
        items.extend(who(world, root));
        items.push(chip(world, root));
        items.push(notes(world, root));
    }
    items.push(screen());
    items.extend(providers(world, root.as_deref().ok()));
    Look {
        items,
        settings: settings::held(),
    }
}

impl Item {
    fn new(name: &'static str, state: State, said: impl Into<String>) -> Self {
        let what_for = match name {
            "Aeon" => "the version, and where it runs from",
            "program" => "typing `aeon` starts it in every terminal",
            "another Aeon" => "two of them may be of different versions",
            "settings" => "what you choose is kept there",
            "ledger" => "the folder that everything is recorded in",
            "records" => "shows whether a record was changed or cut off",
            "rights" => "who can write there can record in your name",
            "older ledger" => "nothing reads it or writes to it",
            "computer" => "the name that records from here have",
            "identity" => "a signature shows that a decision was yours",
            "recovery" => "the way back when your key is lost with this computer",
            "signatures" => "whether a run counts when nobody signed for it",
            "chip" => "keeps a key so that nobody can copy it",
            "notes" => "shows when the ledger was cut or exchanged",
            "screen" => "what `aeon` opens with, and how often it reads",
            "providers" => "the programs that Aeon starts and reads",
            _ => "tells on the screen which account it is",
        };
        Self {
            name,
            state,
            said: said.into(),
            what_for,
            way: String::new(),
            step: None,
        }
    }

    fn way(mut self, way: impl Into<String>) -> Self {
        self.way = way.into();
        self
    }

    /// The step that asks for it, which knows the command as well.
    fn step(mut self, step: Step) -> Self {
        self.way = step.command().into();
        self.step = Some(step);
        self
    }
}

/// Whether the copy in the account's folder of programs would be the one that
/// `aeon` starts.
fn helps(world: &World) -> bool {
    let path = world.path.as_deref();
    let dir = world.programs();
    let first = install::on_path(path).into_iter().next();
    let before = |first: &PathBuf| {
        let mut dirs = path.map(std::env::split_paths).into_iter().flatten();
        let first = first.parent().unwrap_or(first);
        let on = dirs.find(|on| same(on, &dir) || same(on, first));
        on.is_some_and(|on| same(&on, &dir))
    };
    first.as_ref().is_none_or(before)
}

fn program(world: &World) -> Vec<Item> {
    let all = install::on_path(world.path.as_deref());
    let mine = |file: &Path| install::copies(file, &world.program);
    let is = |state, said: String| Item::new("program", state, said);
    let this = format!("{}, {}", env!("AEON_VERSION"), world.short(&world.program));
    let first = match all.first() {
        Some(first) if mine(first) => is(State::Good, "`aeon` starts this one".into()),
        Some(first) => {
            let said = format!("`aeon` starts another one: {}", world.short(first));
            let item = is(State::Wrong, said);
            match helps(world) {
                true => item.step(Step::Program),
                false => item.way("take the other one away, or its folder off the path"),
            }
        }
        None => {
            let dir = world.programs();
            let item = |said: &str| is(State::Missing, said.into());
            match mine(&dir.join(install::NAME)) {
                true => {
                    let way = format!("{}:\n{}", install::WAY, install::way(&dir));
                    item("the copy of it lies in no folder of your path").way(way)
                }
                false => item("no folder of your path has it").step(Step::Program),
            }
        }
    };
    let others = all.iter().skip(1).filter(|file| !mine(file)).map(|file| {
        let said = format!("{}, further down on your path", world.short(file));
        Item::new("another Aeon", State::Note, said)
    });
    let mut out = vec![Item::new("Aeon", State::Good, this), first];
    out.extend(others);
    out
}

/// Whether a copy of this program is what `aeon` lacks.
pub(super) fn program_wanted(world: &World) -> bool {
    program(world).iter().any(|item| item.step.is_some())
}

fn file(world: &World) -> Vec<Item> {
    let settings = settings::here();
    let is = |state, said: String| Item::new("settings", state, said);
    let mut all: Vec<_> = settings
        .wrong()
        .map(|why| is(State::Wrong, why).way(settings::MEND))
        .collect();
    let file = PathBuf::from(settings.file());
    if !all.is_empty() {
        return all;
    }
    all.push(match file.exists() {
        true => is(State::Good, world.short(&file)),
        // The first question makes it.
        false => is(
            State::Missing,
            format!("{} is not there yet", world.short(&file)),
        )
        .step(Step::Ledger),
    });
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if file.metadata().is_ok_and(|meta| meta.mode() & 0o022 != 0) {
            let said = format!("other accounts can change {}", world.short(&file));
            all.push(is(State::Wrong, said).way(format!("chmod 600 {}", file.display())));
        }
    }
    all
}

/// Whether the folder of the ledger is still to be written down, or the
/// variable names another one than the file.
pub(super) fn ledger_wanted() -> bool {
    let settings = settings::here();
    !settings.has("ledger.folder") || settings.differs(settings::var).is_some()
}

fn ledger(world: &World, root: &io::Result<PathBuf>) -> Item {
    let is = |state, said: String| Item::new("ledger", state, said);
    let root = match root {
        Ok(root) => root,
        Err(why) => return is(State::Wrong, why.to_string()).way(Step::Ledger.command()),
    };
    let here = world.short(root);
    if let Some(differs) = settings::here().differs(settings::var) {
        return is(State::Wrong, differs).step(Step::Ledger);
    }
    if ledger_wanted() {
        let said = match world.named() {
            Some(_) => format!("{here}, as only {LEDGER} says"),
            None => format!("{here}, the usual folder, not in your settings yet"),
        };
        return is(State::Missing, said).step(Step::Ledger);
    }
    match (root.is_dir(), crate::store::holds_records(root)) {
        (true, true) => is(State::Good, here),
        _ => is(State::Good, format!("{here}, nothing is recorded yet")),
    }
}

fn chain(root: &Path) -> Option<Item> {
    let (whole, said) = root.is_dir().then(|| crate::chain::look(root))??;
    Some(match whole {
        true => Item::new("records", State::Good, said),
        false => {
            Item::new("records", State::Wrong, said).way("aeon ledger verify says what and where")
        }
    })
}

fn rights(world: &World, root: &Path) -> Option<Item> {
    let is = |state, said: String| Some(Item::new("rights", state, said));
    if !root.is_dir() {
        return None;
    }
    let dir = root.display();
    match sign::others_may_write(root) {
        Ok(Some(false)) => is(
            State::Good,
            "only you can change what is in the ledger".into(),
        ),
        Ok(Some(true)) => {
            let way = match cfg!(windows) {
                true => {
                    let me = &world.me;
                    format!("icacls \"{dir}\" /inheritance:r /grant:r \"{me}:(OI)(CI)F\"")
                }
                false => format!("chmod -R go-w '{dir}'"),
            };
            let said = "other accounts can change what is in the ledger".into();
            is(State::Wrong, said).map(|item| item.way(way))
        }
        Ok(None) => is(
            State::Note,
            "its disk is another system's, which knows who can write there".into(),
        ),
        Err(why) => is(
            State::Note,
            format!("nobody can say who can write there: {why}"),
        ),
    }
}

/// Folders with records that Aeon would use by itself, and does not.
fn older(world: &World, root: &Path) -> Vec<Item> {
    let usual = crate::history::storage::usual(&settings::var).ok();
    let mut all: Vec<_> = usual
        .into_iter()
        .chain([world.home.join(".aeon")])
        .collect();
    all.dedup_by(|a, b| same(a, b));
    let old = |dir: &PathBuf| !same(dir, root) && crate::store::holds_records(dir);
    let item = |dir: PathBuf| {
        let said = format!("{} has records too. It stays as it is", world.short(&dir));
        Item::new("older ledger", State::Note, said)
    };
    all.into_iter().filter(old).map(item).collect()
}

/// Who signs here, and what the ledger calls this computer.
fn who(world: &World, root: &Path) -> Vec<Item> {
    let book = match Book::load(root, false) {
        Ok(book) => book,
        // The records say why, too.
        Err(why) => return vec![Item::new("identity", State::Wrong, why.0)],
    };
    let keys = world.keys(root);
    let mut all = vec![computer(&book)];
    let mine = identity::mine(&book, &*keys, Kind::Person, None);
    let is = |state, said: String| Item::new("identity", state, said);
    let others: Vec<_> = book.persons().map(|(_, i)| i.name.clone()).collect();
    all.push(match mine.map(|at| &book.all[at]) {
        Some(me) => {
            let role = if me.admin { ", the administrator" } else { "" };
            let kept = sign::keys::kept(&me.held.keeping);
            is(State::Good, format!("{}{role}, {kept}", me.name))
        }
        None if others.is_empty() => is(
            State::Missing,
            "nobody signs yet for what is decided here".into(),
        )
        .step(Step::Identity),
        None if settings::here().has("identity.name") => {
            is(State::Wrong, identity::no_person(&book)).way("aeon config set identity.name NAME")
        }
        None => is(
            State::Note,
            format!(
                "{} can sign here, and this account can't",
                others.join(", ")
            ),
        )
        .way("they add your key:\naeon identity add NAME --public-key FILE"),
    });
    for (name, _) in identity::ending(&book, &*keys) {
        let said = format!(
            "the key of {name} has to be moved {}",
            identity::in_time(&name)
        );
        all.push(is(State::Wrong, said).way(format!("aeon identity rotate \"{name}\"")));
    }
    if let Some(at) = book.admin() {
        let is = |state, said: String| Item::new("recovery", state, said);
        let name = &book.all[at].name;
        all.push(match (book.recovery(at), recovery_lacks(&book, &*keys)) {
            (Some(_), _) => is(State::Good, format!("{name} has a recovery key")),
            (None, true) => {
                is(State::Missing, format!("{name} has no recovery key")).step(Step::Recovery)
            }
            (None, false) => is(
                State::Note,
                format!("{name}, the administrator, has no recovery key: only they can make it"),
            ),
        });
    }
    let said = match book.requires() {
        true => "a run counts only with them",
        false => "a run counts without them",
    };
    all.push(Item::new("signatures", State::Note, said).way("aeon identity require on|off"));
    all
}

fn recovery_lacks(book: &Book, keys: &dyn sign::Keys) -> bool {
    let admin = book.admin().filter(|at| book.recovery(*at).is_none());
    admin.is_some_and(|at| keys.holds(&book.all[at].held))
}

/// Whether nobody has a key here yet, and whether the administrator, whose key
/// this account has, lacks a recovery key.
pub(super) fn who_wanted(world: &World) -> (bool, bool) {
    let Ok(root) = world.root() else {
        return (false, false);
    };
    let Ok(book) = Book::load(&root, false) else {
        return (false, false);
    };
    let none = book.persons().next().is_none();
    (none, recovery_lacks(&book, &*world.keys(&root)))
}

fn computer(book: &Book) -> Item {
    let said = match (book.hosts.own(), settings::here().value("ledger.host")) {
        (Some(host), _) => host.name().to_owned(),
        (None, Some(name)) => format!("{name} from the next run on"),
        (None, None) => "has no name in the ledger yet".into(),
    };
    Item::new("computer", State::Note, said).way("aeon config set ledger.host NAME")
}

fn chip(world: &World, root: &Path) -> Item {
    let is = |state, said: String| Item::new("chip", state, said);
    let chip = match world.keys(root).chip() {
        Ok(chip) => chip,
        Err(why) => {
            return is(State::Note, format!("it can't be asked: {why}"));
        }
    };
    let why = chip["why"].as_str().map(|why| format!(": {why}"));
    match chip["state"].as_str() {
        Some("ready") => is(State::Good, "it works: a new key is made in it".into()),
        state => {
            let said = match state {
                Some("absent") => "there is none, or it is switched off in the firmware".into(),
                state => format!("{}{}", state.unwrap_or("unknown"), why.unwrap_or_default()),
            };
            is(State::Note, said)
        }
    }
}

/// The places of outside notes, with why the last attempt at one failed.
fn places(root: &Path) -> Vec<(String, Option<String>)> {
    let list = ["list", "--json", "--root"].map(OsString::from);
    let args: Vec<_> = list
        .into_iter()
        .chain([root.as_os_str().to_owned()])
        .collect();
    let text = crate::chain::anchor(&args).map(|(text, _, _)| text);
    let doc: Value = serde_json::from_str(&text.unwrap_or_default()).unwrap_or_default();
    let all = doc["places"].as_array().into_iter().flatten();
    all.map(|place| {
        let get = |key: &str| place[key].as_str().map(str::to_owned);
        (get("name").unwrap_or_default(), get("failed"))
    })
    .collect()
}

pub(super) fn notes_wanted(world: &World) -> bool {
    let places = || world.root().map(|root| places(&root)).unwrap_or_default();
    !settings::here().has("ledger.notes") && places().is_empty()
}

fn notes(world: &World, root: &Path) -> Item {
    let is = |state, said: String| Item::new("notes", state, said);
    let folders = settings::here().paths("ledger.notes");
    if let Some(gone) = folders.iter().find(|dir| !dir.is_dir()) {
        return is(State::Wrong, format!("{} is not there", world.short(gone)))
            .way("bring its disk back, or name another one:\naeon config set ledger.notes FOLDER");
    }
    let places = places(root);
    if let Some((name, Some(why))) = places.iter().find(|(_, failed)| failed.is_some()) {
        return is(State::Wrong, format!("the place {name} got no note: {why}"))
            .way("aeon ledger anchor list says more");
    }
    match places.len().max(folders.len()) {
        0 if settings::here().has("ledger.notes") => {
            is(State::Note, "none, as your settings say".into())
        }
        0 => is(
            State::Missing,
            "no other place shows how far the ledger is".into(),
        )
        .step(Step::Notes),
        1 => is(
            State::Good,
            "the ledger is noted in one place outside".into(),
        ),
        n => is(
            State::Good,
            format!("the ledger is noted in {n} places outside"),
        ),
    }
}

/// What the settings do not say of the screen yet.
pub(super) fn screen_lacks() -> Vec<&'static str> {
    let settings = settings::here();
    let mut names = vec!["screen.look", "screen.delay", "screen.minutes"];
    names.retain(|name| !settings.has(name));
    names
}

fn screen() -> Item {
    match screen_lacks().is_empty() {
        true => {
            let said = format!(
                "{}, figures every {}, accounts every {} minutes",
                settings::holds("screen.look"),
                settings::holds("screen.delay"),
                settings::holds("screen.minutes")
            );
            Item::new("screen", State::Good, said)
        }
        false => Item::new(
            "screen",
            State::Missing,
            "your settings do not say how it opens",
        )
        .step(Step::Screen),
    }
}

fn providers(world: &World, root: Option<&Path>) -> Vec<Item> {
    let found = world.providers(root);
    if found.is_empty() {
        let said = "no program of Claude, Codex, Gemini or Grok is here";
        let way = "say where else to look:\naeon config set providers.folders FOLDER";
        return vec![Item::new("providers", State::Note, said).way(way)];
    }
    let said: Vec<_> = found.iter().map(Provider::say).collect();
    let mut all = vec![Item::new("providers", State::Good, said.join(", "))];
    let nameless: Vec<_> = found
        .iter()
        .filter(|p| nameless(p.name))
        .map(|p| p.title)
        .collect();
    if !nameless.is_empty() {
        let said = format!("no name of yours for {}", nameless.join(", "));
        all.push(Item::new("accounts", State::Missing, said).step(Step::Accounts));
    }
    all
}

impl Look {
    /// Whether nothing is missing or wrong.
    pub fn whole(&self) -> bool {
        self.open().next().is_none()
    }

    /// What is missing or wrong.
    pub fn open(&self) -> impl Iterator<Item = &Item> {
        let open = |item: &&Item| matches!(item.state, State::Missing | State::Wrong);
        self.items.iter().filter(open)
    }

    pub fn json(&self) -> Value {
        let item = |i: &Item| {
            json!({"name": i.name, "state": i.state.word(), "said": i.said,
                "for": i.what_for, "way": (!i.way.is_empty()).then(|| i.way.replace('\n', " "))})
        };
        let mut doc = self.settings.clone();
        doc["version"] = env!("AEON_VERSION").into();
        doc["set"] = self.whole().into();
        doc["items"] = self.items.iter().map(item).collect();
        doc
    }

    pub fn text(&self, width: usize) -> String {
        let mut out = String::from("What this Aeon has. Nothing was changed.\n\n");
        for item in &self.items {
            out += &item.text(width, Ways::Whole);
        }
        out += "\nThe settings, each with its value and where that comes from:\n\n";
        out += &settings::table(&self.settings);
        out + &format!("\n{}\n", self.next())
    }

    /// What is asked for, and what is not.
    fn next(&self) -> String {
        let open = self.open().count();
        let asked = self.open().filter(|item| item.step.is_some()).count();
        let things = |n: usize| match n {
            1 => "One thing is missing or wrong".to_owned(),
            n => format!("{n} things are missing or wrong"),
        };
        match (open, asked) {
            (0, _) => SET.into(),
            _ if settings::here().stops().is_some() => {
                "The settings come first: mend what is wrong there, then aeon setup asks for the \
                 rest."
                    .into()
            }
            (n, 0) => format!("{}, and left to you: see above.", things(n)),
            (1, _) => format!("{}: aeon setup asks for it.", things(1)),
            (n, asked) if n == asked => format!("{}: aeon setup asks for them.", things(n)),
            (n, asked) => format!(
                "{}: aeon setup asks for {asked}, and {} left to you.",
                things(n),
                match n - asked {
                    1 => "one is".into(),
                    n => format!("{n} are"),
                }
            ),
        }
    }
}

/// How what a person can do is told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Ways {
    /// Not at all: it is asked for.
    None,
    /// In lines that fit, as in a window.
    Cut,
    /// Each command as one line, so that it can be copied.
    Whole,
}

pub(super) const ARROW: &str = "-> ";

/// The lines of a way, with an arrow before the first one.
pub(super) fn way(text: &str, room: usize, ways: Ways) -> Vec<String> {
    let mut start = ARROW;
    let mut out = Vec::new();
    for line in text.lines() {
        let cut = match ways {
            Ways::None => Vec::new(),
            Ways::Cut => wrapped(line, room - start.len()).collect(),
            Ways::Whole => vec![line.to_owned()],
        };
        for line in cut {
            out.push(format!("{start}{line}"));
            start = "   ";
        }
    }
    out
}

impl Item {
    /// What there is, on a line where that is long enough; with its ways also
    /// what it is for, and what can be done where something can.
    pub fn text(&self, width: usize, ways: Ways) -> String {
        let room = width.saturating_sub(24).max(20);
        let mut lines: Vec<_> = wrapped(&self.said, room).collect();
        if ways != Ways::None {
            if matches!(self.state, State::Missing | State::Wrong) {
                lines.extend(wrapped(self.what_for, room));
            }
            if self.state != State::Good {
                lines.extend(way(&self.way, room, ways));
            }
        }
        let mut start = format!("{:<9}{:<14}", self.state.word(), self.name);
        let mut out = String::new();
        for line in lines {
            out += &format!("{start:<23}{line}\n");
            start.clear();
        }
        out
    }
}

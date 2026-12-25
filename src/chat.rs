// SPDX-License-Identifier: BSD-3-Clause
//! A chat with a provider: one lasting conversation each, held through the
//! provider's own command-line tool with the sign-in the user has there.
//! Aeon reads, asks for and stores no sign-in and no key.
//!
//! A turn starts the tool once ([`tools`] says with which arguments), in a
//! folder of its own under the state dir that Aeon leaves empty, with the
//! tool's own options that take its tools for files, commands and the
//! network away, and with the text on standard input. The answer comes back
//! piece by piece on a thread of its own ([`Turn`]); stopping a turn ends
//! that tool and all it started. A provider whose tool is not installed, or
//! cannot be kept to talking, is not available and says why.
//!
//! Of a chat Aeon keeps the session's ID and name, the model and effort and
//! two times ([`Kept`]), and one record in the ledger for its start
//! ([`EVENT`]). What was asked and answered is in no file of Aeon.

mod cli;
mod kept;
mod start;
mod stream;
#[cfg(test)]
mod tests;
mod tools;

pub use cli::execute;
pub use kept::Kept;
pub use start::{Call, Ended, Running, Starter, Stop};
pub use tools::{Label, Prints, Provider, TOOLS, Tool};

use serde_json::{Value, json};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use stream::Said;

/// The event kind of a chat in the ledger. `what` is `start` for a session
/// that began, with `provider`, `session`, `label` and the `model` and
/// `effort` it began with, or `moved` for one that its tool went on with
/// under another ID (`from`). No record holds text of a conversation.
pub const EVENT: &str = "chat";

/// What every session that Aeon starts is called, before the first eight
/// characters of the ledger's ID.
const NAME: &str = "Aeon @ ";

/// Whether `word` is the name of a session of Aeon's.
fn is_label(word: &str) -> bool {
    let id = word.strip_prefix(NAME);
    id.is_some_and(|id| id.len() == 8 && id.chars().all(|c| c.is_ascii_alphanumeric()))
}

/// Whether a tool with these arguments was started only to talk, as every
/// turn of a chat is: they have all the options of its row that take its
/// tools away. Such a process does nobody's task.
pub(crate) fn only_talks(argv: &[String]) -> bool {
    let has = |word: &&str| word.is_empty() || argv.iter().any(|arg| arg == word);
    let all = |words: &[&str]| !words.is_empty() && words.iter().all(has);
    TOOLS.iter().any(|tool| tool.only_talks.is_ok_and(all))
}

/// The name of a session that begins now: the ledger's ID is that of its
/// chain, which begins here when there is none yet.
fn label(root: &Path) -> io::Result<String> {
    let id = || crate::chain::status(root).id;
    let id = match id() {
        Some(id) => id,
        None => {
            crate::chain::begin(root)?;
            id().ok_or_else(|| io::Error::other("its chain did not begin"))?
        }
    };
    let plain = id.chars().filter(char::is_ascii_alphanumeric);
    Ok(format!("{NAME}{}", plain.take(8).collect::<String>()))
}

/// The models of a provider as Aeon's agent registry has them, each with its
/// efforts, and the defaults.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Models {
    pub models: Vec<(String, Vec<String>)>,
    pub default: Option<String>,
    pub default_effort: Option<String>,
}

/// A model and an effort; None is the tool's own.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choice {
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// A word of the registry that can stand on a command line.
fn word(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 256
        && !text.starts_with('-')
        && !text.chars().any(|c| c.is_control() || c.is_whitespace())
}

impl Models {
    /// Those of `provider` in the registry of `home`. None are known where
    /// that cannot be read.
    pub fn of(home: &Path, provider: Provider) -> Self {
        let book = crate::agents::registry::Book::open(home);
        let agents = book.map(|book| book.agents).unwrap_or_default();
        let named = |(name, _): &(String, _)| name.eq_ignore_ascii_case(provider.name());
        let Some((_, entry)) = agents.into_iter().find(named) else {
            return Self::default();
        };
        let mut models: Vec<(String, Vec<String>)> = Vec::new();
        for (model, effort) in entry.pair_list() {
            if !word(&model) {
                continue;
            }
            let effort = effort.filter(|e| word(e));
            match models.iter_mut().find(|(known, _)| *known == model) {
                Some((_, efforts)) => efforts.extend(effort),
                None => models.push((model, effort.into_iter().collect())),
            }
        }
        Self {
            models,
            default: entry.default.filter(|m| word(m)),
            default_effort: entry.default_effort.filter(|e| word(e)),
        }
    }

    fn efforts(&self, model: &str) -> &[String] {
        let found = self.models.iter().find(|(known, _)| known == model);
        found.map(|(_, efforts)| &efforts[..]).unwrap_or_default()
    }

    /// What the next turn takes: what is asked for, else what was chosen
    /// last, else the default. Beside it, what of that somebody chose: a
    /// default is no choice, and is not remembered in the place of one. An
    /// error, in one line, for a model or an effort that the registry does
    /// not have.
    pub fn choose(
        &self,
        name: &str,
        kept: &Kept,
        asked: &Choice,
    ) -> Result<(Choice, Choice), String> {
        let known = |model: &String| {
            self.models.iter().any(|(m, _)| m == model) || self.default.as_ref() == Some(model)
        };
        if let Some(model) = asked.model.as_ref().filter(|m| !known(m)) {
            let model = stream::one_line(model);
            let all: Vec<_> = self.models.iter().map(|(m, _)| m.as_str()).collect();
            return Err(match all.is_empty() {
                true => format!(
                    "Aeon knows no model of {name}: `aeon agents set {name} --model MODEL` adds one"
                ),
                false => format!(
                    "{name} has no model {model} in Aeon's registry, which has {}",
                    all.join(", ")
                ),
            });
        }
        let own = asked.model.clone();
        let own = own.or_else(|| kept.model.clone().filter(known));
        let model = own.clone().or_else(|| self.default.clone());
        let allowed = model
            .as_deref()
            .map(|m| self.efforts(m))
            .unwrap_or_default();
        if let Some(effort) = asked.effort.as_ref().filter(|e| !allowed.contains(e)) {
            let effort = stream::one_line(effort);
            return Err(match (&model, allowed.is_empty()) {
                (None, _) => format!(
                    "an effort goes with a model, and Aeon knows none of {name}: `aeon agents set {name} --pair MODEL=EFFORT` adds both"
                ),
                (Some(model), true) => format!(
                    "Aeon knows no effort of {model}: `aeon agents set {name} --pair {model}=EFFORT` adds them"
                ),
                (Some(model), false) => format!(
                    "{model} has no effort {effort} in Aeon's registry, which has {}",
                    allowed.join(", ")
                ),
            });
        }
        let fits = |effort: &String| allowed.contains(effort);
        let own_effort = asked.effort.clone();
        let own_effort = own_effort.or_else(|| kept.effort.clone().filter(fits));
        let effort = own_effort.clone();
        let effort = effort.or_else(|| self.default_effort.clone().filter(fits));
        let chosen = Choice {
            model: own,
            effort: own_effort,
        };
        Ok((Choice { model, effort }, chosen))
    }
}

/// How a turn ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The answer is whole.
    Answered,
    /// It was stopped: its tool and all that started are ended.
    Stopped,
    /// Why there is no whole answer, in one plain line.
    Failed(String),
}

/// What a turn hands to whoever asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Piece {
    /// More of the answer, without control characters of a terminal.
    Text(String),
    /// The last one of a turn.
    Done(Outcome),
}

#[derive(Default)]
struct Stopping {
    asked: AtomicBool,
    with: Mutex<Option<Stop>>,
}

impl Stopping {
    fn asked(&self) -> bool {
        self.asked.load(Ordering::Acquire)
    }

    fn with(&self) -> std::sync::MutexGuard<'_, Option<Stop>> {
        self.with.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A tool is ended once, however often and whenever it is asked for.
    fn ask(&self) {
        let mut with = self.with();
        self.asked.store(true, Ordering::Release);
        if let Some(stop) = with.take() {
            stop();
        }
    }

    /// The tool runs: a stop that was asked for before ends it now.
    fn runs(&self, stop: Stop) {
        let mut with = self.with();
        match self.asked() {
            true => stop(),
            false => *with = Some(stop),
        }
    }

    /// The tool ended: a late stop ends nothing.
    fn over(&self) {
        *self.with() = None;
    }
}

/// A turn that is under way. The one who asked goes on with other things and
/// looks here for the pieces. Dropping it stops the turn.
pub struct Turn {
    pieces: Receiver<Piece>,
    stop: Arc<Stopping>,
    done: AtomicBool,
}

impl Turn {
    fn hand(&self, piece: Piece) -> Option<Piece> {
        if matches!(piece, Piece::Done(_)) {
            self.done.store(true, Ordering::Release);
        }
        Some(piece)
    }

    fn lost(&self) -> Option<Piece> {
        match self.done.load(Ordering::Acquire) {
            true => None,
            false => self.hand(Piece::Done(Outcome::Failed(
                "the turn ended without saying how".into(),
            ))),
        }
    }

    /// The next piece that has come, without waiting. None when there is
    /// none yet, and after the last one.
    pub fn poll(&self) -> Option<Piece> {
        match self.pieces.try_recv() {
            Ok(piece) => self.hand(piece),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => self.lost(),
        }
    }

    /// The same, waiting for it at most so long.
    pub fn wait(&self, most: Duration) -> Option<Piece> {
        match self.pieces.recv_timeout(most) {
            Ok(piece) => self.hand(piece),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => self.lost(),
        }
    }

    /// End the tool of this turn and all it started, and nothing else. The
    /// last piece says [`Outcome::Stopped`], unless the answer was whole.
    pub fn stop(&self) {
        self.stop.ask();
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.stop();
    }
}

/// One provider in the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub provider: Provider,
    /// Why it is not available, in one line; None when it is.
    pub closed: Option<String>,
    pub models: Models,
    /// What the next turn takes when nothing else is asked for.
    pub next: Choice,
    pub kept: Kept,
}

/// The chats of one state dir.
pub struct Chat {
    root: PathBuf,
    home: PathBuf,
    starter: Arc<dyn Starter>,
}

impl Chat {
    /// Those of the state dir `root`, with the agent registry of `home` and
    /// the tools of this computer.
    pub fn new(root: &Path, home: &Path) -> Self {
        Self::with(root, home, Arc::new(start::System))
    }

    /// The same with another way to start a tool.
    pub fn with(root: &Path, home: &Path, starter: Arc<dyn Starter>) -> Self {
        Self {
            root: root.to_owned(),
            home: home.to_owned(),
            starter,
        }
    }

    /// Why there is no chat with `provider`, in one line. None when there is.
    pub fn closed(&self, provider: Provider) -> Option<String> {
        let tool = provider.tool();
        let program = tool.program;
        if crate::rights::held() {
            return Some(crate::rights::NOT_STARTED.into());
        }
        if let Err(why) = tool.only_talks {
            return Some(format!("`{program}` cannot be kept to talking: {why}"));
        }
        if tool.prints.is_none() {
            return Some(format!("Aeon cannot read what `{program}` prints"));
        }
        if !self.starter.has(program) {
            return Some(format!("`{program}` is not installed"));
        }
        None
    }

    /// Every provider: whether it is available, its models and efforts, and
    /// what is kept of its chat.
    pub fn list(&self) -> Vec<Listed> {
        let row = |provider: Provider| {
            let models = Models::of(&self.home, provider);
            let kept = kept::load(&self.root, provider).unwrap_or_default();
            let next = models.choose(provider.name(), &kept, &Choice::default());
            Listed {
                provider,
                closed: self.closed(provider),
                next: next.map(|(takes, _)| takes).unwrap_or_default(),
                models,
                kept,
            }
        };
        Provider::ALL.map(row).into()
    }

    /// The right to hold a turn of this chat: one at a time, whichever Aeon
    /// asks. None while another has it.
    fn lock(&self, provider: Provider) -> io::Result<Option<crate::HeldLock>> {
        let dir = kept::dir(&self.root);
        fs::create_dir_all(&dir).map_err(|e| crate::files::at(&dir, e))?;
        let path = dir.join(format!("{}.lock", provider.folder()));
        let mut file = File::options();
        let file = file.create(true).truncate(false).write(true).open(&path);
        crate::HeldLock::try_new(file.map_err(|e| crate::files::at(&path, e))?)
    }

    /// Begin anew with the next turn. The session stays where its tool has
    /// it; Aeon only lets go of it.
    pub fn forget(&self, provider: Provider) -> Result<(), String> {
        let name = provider.name();
        let line = |e: io::Error| stream::one_line(&e.to_string());
        let lock = self.lock(provider).map_err(line)?;
        lock.ok_or_else(|| format!("a turn of the chat with {name} is still running"))?;
        kept::change(&self.root, provider, Kept::forget).map_err(line)?;
        Ok(())
    }

    /// Say `text` in the chat with `provider`: in its session when there is
    /// one, unless a `new` one is asked for. What `asked` names holds from
    /// this turn on. The answer comes through the [`Turn`]; an error, in one
    /// line, when no turn began.
    pub fn say(
        &self,
        provider: Provider,
        text: &str,
        asked: &Choice,
        new: bool,
    ) -> Result<Turn, String> {
        let name = provider.name();
        if let Some(why) = self.closed(provider) {
            return Err(format!("{name} is not available: {why}"));
        }
        if text.trim().is_empty() {
            return Err("there is no message".into());
        }
        let line = |e: io::Error| stream::one_line(&e.to_string());
        let lock = self.lock(provider).map_err(line)?;
        let lock =
            lock.ok_or_else(|| format!("a turn of the chat with {name} is still running"))?;
        let before = kept::load(&self.root, provider).map_err(line)?;
        let (choice, chosen) = Models::of(&self.home, provider).choose(name, &before, asked)?;
        let kept = kept::change(&self.root, provider, |kept| {
            if new {
                kept.forget();
            }
            (kept.model, kept.effort) = (chosen.model, chosen.effort);
        });
        let session = kept.map_err(line)?.session;
        let (to, pieces) = channel();
        let stop = Arc::new(Stopping::default());
        let work = Work {
            provider,
            root: self.root.clone(),
            starter: self.starter.clone(),
            session,
            choice,
            text: text.to_owned(),
            to,
            stop: stop.clone(),
        };
        let thread = std::thread::Builder::new().name("aeon-chat".into());
        let started = thread.spawn(move || work.run(lock));
        started.map_err(line)?;
        Ok(Turn {
            pieces,
            stop,
            done: AtomicBool::new(false),
        })
    }
}

/// One turn, beside whoever asked.
struct Work {
    provider: Provider,
    root: PathBuf,
    starter: Arc<dyn Starter>,
    /// The session to go on with.
    session: Option<String>,
    choice: Choice,
    text: String,
    to: Sender<Piece>,
    stop: Arc<Stopping>,
}

impl Work {
    fn run(self, lock: crate::HeldLock) {
        let outcome = match (self.turn(), self.stop.asked()) {
            (Ok(Outcome::Answered), _) => Outcome::Answered,
            (_, true) => Outcome::Stopped,
            (Ok(outcome), _) => outcome,
            (Err(why), _) => Outcome::Failed(why),
        };
        let now = crate::clock::seconds(crate::clock::now());
        let _ = kept::change(&self.root, self.provider, |kept| {
            if kept.session.is_some() {
                kept.last = Some(now);
            }
        });
        // Whoever hears of the end may ask again at once.
        drop(lock);
        let _ = self.to.send(Piece::Done(outcome));
    }

    fn turn(&self) -> Result<Outcome, String> {
        let (provider, tool) = (self.provider, self.provider.tool());
        let name = provider.name();
        let line = |e: io::Error| stream::one_line(&e.to_string());
        let prints = tool.prints.ok_or("its tool has no reader")?;
        let session = self.session.as_deref();
        // A session that begins gets its name.
        let label =
            match session {
                Some(_) => None,
                None => Some(label(&self.root).map_err(|e| {
                    format!("the ledger has no ID to call the chat by: {}", line(e))
                })?),
            };
        let label = label.as_deref();
        let folder = kept::dir(&self.root).join(provider.folder());
        fs::create_dir_all(&folder).map_err(|e| line(crate::files::at(&folder, e)))?;
        let (model, effort) = (self.choice.model.as_deref(), self.choice.effort.as_deref());
        let call = Call {
            program: tool.program,
            args: tool.args(session, model, effort, label),
            folder,
            input: tool.input(&self.text, label),
        };
        let started = self.starter.start(call);
        let mut running = started
            .map_err(|e| format!("{name}: `{}` did not start: {}", tool.program, line(e)))?;
        self.stop.runs(running.stopper());
        let mut reader = stream::Reader::new(prints);
        let mut clean = stream::Clean::default();
        let mut known = self.session.clone();
        let (mut how, mut trouble, mut unkept) = (None, None, None);
        loop {
            let said = match running.line() {
                Ok(Some(line)) => reader.line(&line),
                Ok(None) => break,
                Err(e) => {
                    trouble = Some(e.to_string());
                    break;
                }
            };
            for said in said {
                match said {
                    Said::Session(id) => {
                        unkept = self.keep(&id, &mut known, label).err().or(unkept)
                    }
                    Said::Text(piece) => {
                        let piece = clean.text(&piece);
                        if !piece.is_empty() {
                            let _ = self.to.send(Piece::Text(piece));
                        }
                    }
                    Said::Trouble(why) => trouble = Some(why),
                    Said::Failed(why) => {
                        how = Some(Outcome::Failed(stream::failure(provider, &why)))
                    }
                    Said::Done => how = Some(Outcome::Answered),
                }
            }
        }
        // Its output is at its end: from here on only its own end is waited
        // for, and a stop that comes now has nothing left to end.
        self.stop.over();
        let ended = running.end();
        Ok(match (how, unkept) {
            (Some(Outcome::Answered), Some(why)) => Outcome::Failed(why),
            (Some(how), _) => how,
            (None, _) => {
                let said = trouble.as_deref().unwrap_or(&ended.said);
                Outcome::Failed(stream::ended(provider, ended.code, said))
            }
        })
    }

    /// The tool named the session of this turn: keep it, and write the start
    /// of a chat into the ledger. An error says what of that was not done.
    fn keep(
        &self,
        id: &str,
        known: &mut Option<String>,
        label: Option<&str>,
    ) -> Result<(), String> {
        if known.as_deref() == Some(id) {
            return Ok(());
        }
        let name = self.provider.name();
        if !stream::id(id) {
            return Err(format!(
                "{name} named its session in a way that Aeon cannot hand back to it: the chat is not continued"
            ));
        }
        let from = known.replace(id.to_owned());
        let now = crate::clock::seconds(crate::clock::now());
        let kept = kept::change(&self.root, self.provider, |kept| {
            kept.session = Some(id.to_owned());
            if from.is_none() {
                kept.label = label.map(str::to_owned);
                kept.started = Some(now.clone());
            }
        });
        let kept = kept.map_err(|e| {
            let e = stream::one_line(&e.to_string());
            format!("the chat with {name} is not kept, and begins anew next time: {e}")
        })?;
        let what = if from.is_none() { "start" } else { "moved" };
        let event = json!({
            "event": EVENT, "what": what, "provider": name, "session": id, "from": from,
            "label": kept.label, "model": self.choice.model, "effort": self.choice.effort,
            "ts": now,
        });
        let Value::Object(mut event) = event else {
            return Ok(());
        };
        event.retain(|_, value| !value.is_null());
        let recorded = crate::store::record::append(&self.root, event);
        recorded.map(|_| ()).map_err(|e| {
            let e = stream::one_line(&e.to_string());
            format!("the chat with {name} goes on, but the ledger has no record of its start: {e}")
        })
    }
}

// SPDX-License-Identifier: BSD-3-Clause
//! `aeon chat PROVIDER [--model M] [--effort E] [--new]` and
//! `aeon chat --list`.
use super::{Chat, Choice, Listed, Outcome, Piece, Provider};
use crate::{wrong_line, wrong_words};
use std::ffi::OsString;
use std::io::{self, IsTerminal, Read, Write};
use std::time::Duration;

/// A message is at most this long.
const TEXT_MAX: u64 = 1 << 20;

/// Carry out `aeon chat ...` for the state dir and the registry of this
/// account: what to print at the end, and the exit code.
pub fn execute(args: Vec<OsString>) -> io::Result<(String, i32)> {
    let root = crate::store::default_root();
    let chat = Chat::new(&root, &crate::agents::registry::home());
    let mut typed = Typed::default();
    run(&chat, args, &mut typed, &mut io::stdout(), &|| {
        crate::run::held::stopped()
    })
}

/// Standard input, read when a message is wanted. Ctrl+C ends Aeon while it
/// waits for the message, and stops the turn once that is read.
#[derive(Default)]
struct Typed {
    asked: bool,
    watch: Option<crate::run::held::Watch>,
}

impl Read for Typed {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let stdin = io::stdin();
        if !self.asked && stdin.is_terminal() {
            let end = if cfg!(windows) {
                "Ctrl+Z, then Enter"
            } else {
                "Ctrl+D"
            };
            let _ = writeln!(io::stderr(), "Aeon: type the message; {end} ends it");
        }
        self.asked = true;
        let read = stdin.lock().read(buf)?;
        if read == 0 && self.watch.is_none() {
            self.watch = crate::run::held::Watch::start().ok();
        }
        Ok(read)
    }
}

fn chosen(choice: &Choice) -> String {
    match (&choice.model, &choice.effort) {
        (Some(model), Some(effort)) => format!("model {model}, effort {effort}"),
        (Some(model), None) => format!("model {model}"),
        (None, Some(effort)) => format!("effort {effort}"),
        (None, None) => "the tool's own model and effort".into(),
    }
}

/// What `aeon chat --list` prints.
fn listing(rows: &[Listed]) -> String {
    let mut out = String::new();
    for row in rows {
        let name = row.provider.name();
        let state = match &row.closed {
            None => "available".to_owned(),
            Some(why) => format!("not available: {why}"),
        };
        let model = |(model, efforts): &(String, Vec<String>)| match efforts.is_empty() {
            true => model.clone(),
            false => format!("{model} ({})", efforts.join(", ")),
        };
        let models: Vec<_> = row.models.models.iter().map(model).collect();
        let models = match models.is_empty() {
            true => "none in Aeon's registry".to_owned(),
            false => models.join("; "),
        };
        let or_none = |text: &Option<String>| text.clone().unwrap_or_else(|| "-".into());
        let kept = &row.kept;
        let chat = match &kept.session {
            Some(session) => format!(
                "\"{}\"  session {session}  since {}  last turn {}",
                or_none(&kept.label),
                or_none(&kept.started),
                or_none(&kept.last)
            ),
            None => "none yet".to_owned(),
        };
        out += &format!(
            "{name}  {state}\n  models  {models}\n  next    {}\n  chat    {chat}\n",
            chosen(&row.next)
        );
    }
    out
}

/// The same for any chats, input and output. `stopped` says whether the user
/// asked to stop.
pub(super) fn run(
    chat: &Chat,
    args: Vec<OsString>,
    input: &mut dyn Read,
    mut out: &mut dyn Write,
    stopped: &dyn Fn() -> bool,
) -> io::Result<(String, i32)> {
    let (mut provider, mut asked) = (None, Choice::default());
    let (mut new, mut list) = (false, false);
    let mut words = args.into_iter().map(|word| word.into_string());
    while let Some(word) = words.next() {
        let word = word.map_err(|_| wrong_line())?;
        let mut value = || match words.next() {
            Some(Ok(value)) if !value.starts_with("--") => Ok(value),
            _ => Err(wrong_words(format!("{word} needs a value"))),
        };
        match word.as_str() {
            "--list" => list = true,
            "--new" => new = true,
            "--model" => asked.model = Some(value()?),
            "--effort" => asked.effort = Some(value()?),
            _ if word.starts_with('-') || provider.is_some() => return Err(wrong_line()),
            _ => provider = Some(word),
        }
    }
    if list {
        return match provider.is_none() && !new && asked == Choice::default() {
            true => Ok((listing(&chat.list()), 0)),
            false => Err(wrong_words("--list stands alone")),
        };
    }
    let word = provider.ok_or_else(wrong_line)?;
    let provider = Provider::named(&word).ok_or_else(|| {
        let all = Provider::ALL.map(Provider::name).join(", ");
        wrong_words(format!("no provider is called {word}: there are {all}"))
    })?;
    let mut text = String::new();
    input.take(TEXT_MAX + 1).read_to_string(&mut text)?;
    if text.len() as u64 > TEXT_MAX {
        return Err(io::Error::other("the message is longer than 1 MiB"));
    }
    let turn = chat.say(provider, text.trim_end(), &asked, new);
    let turn = turn.map_err(io::Error::other)?;
    let mut ended = true;
    loop {
        if stopped() {
            turn.stop();
        }
        match turn.wait(Duration::from_millis(100)) {
            None => {}
            Some(Piece::Text(piece)) => {
                ended = piece.ends_with('\n');
                // Nobody reads the answer any more.
                if !crate::print(&mut out, &piece)? {
                    turn.stop();
                }
            }
            Some(Piece::Done(outcome)) => {
                if !ended {
                    crate::print(&mut out, "\n")?;
                }
                return match outcome {
                    Outcome::Answered => Ok((String::new(), 0)),
                    Outcome::Stopped => Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        format!("the turn with {} was stopped", provider.name()),
                    )),
                    Outcome::Failed(why) => Err(io::Error::other(why)),
                };
            }
        }
    }
}

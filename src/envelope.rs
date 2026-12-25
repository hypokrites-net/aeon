// SPDX-License-Identifier: BSD-3-Clause
//! A command from elsewhere: a message in a signed envelope. The envelope
//! names who signed it, the ledger it is for, when it was made, until when it
//! counts and a word used once; the signature covers all of that.
//!
//! [`Envelope::read`] and then [`Envelope::check`] go through the checks in
//! the order of [`Check`]. Nothing of the message counts before the last.

use crate::identity::{Book, Identity, Kind};
use crate::ledger::archive::Unread;
use crate::sign::keys::{Item, Keys};
use crate::sign::{self, Purpose};
use chrono::{DateTime, Duration, Utc};
use serde_json::{Map, Value, json};
use std::path::Path;

type Time = DateTime<Utc>;

/// The most bytes of a message, and of an envelope with a long signature.
pub(crate) const MESSAGE: usize = 4 << 10;
pub(crate) const MOST: usize = 16 << 10;
/// The longest that an envelope may count.
pub(crate) const LONGEST: Duration = Duration::weeks(1);
/// So far the clock of the one who signs may be ahead.
const AHEAD: Duration = Duration::minutes(5);
const WORD: usize = 64;

/// What a message is refused for, in the order it is looked at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Check {
    Form = 10,
    Ledger,
    Time,
    Key,
    Signature,
    Number,
}

impl Check {
    pub fn name(self) -> &'static str {
        match self {
            Self::Form => "form",
            Self::Ledger => "ledger",
            Self::Time => "time",
            Self::Key => "key",
            Self::Signature => "signature",
            Self::Number => "number",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Refused(pub Check, pub String);

pub(crate) type Checked<T> = Result<T, Refused>;

/// Nothing can be compared with a ledger that cannot be read.
impl From<Unread> for Refused {
    fn from(why: Unread) -> Self {
        Self(Check::Ledger, why.0)
    }
}

fn refuse<T>(check: Check, why: impl Into<String>) -> Checked<T> {
    Err(Refused(check, why.into()))
}

/// One JSON object of at most `most` bytes.
pub(crate) fn object(text: &str, most: usize) -> Checked<Map<String, Value>> {
    if text.len() > most {
        return refuse(Check::Form, format!("it is longer than {most} bytes"));
    }
    match serde_json::from_str(text) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => refuse(Check::Form, "it is no JSON object"),
        Err(e) => refuse(Check::Form, format!("it is no JSON: {e}")),
    }
}

/// Only these members may stand in it.
pub(crate) fn only(map: &Map<String, Value>, known: &[&str]) -> Checked<()> {
    match map.keys().find(|k| !known.contains(&k.as_str())) {
        Some(other) => refuse(Check::Form, format!("it has an unknown field {other:?}")),
        None => Ok(()),
    }
}

#[derive(Debug)]
pub(crate) struct Envelope {
    all: Map<String, Value>,
    pub message: Map<String, Value>,
    signer: String,
    chain: String,
    pub made: Time,
    until: Time,
    nonce: String,
    sig: String,
}

impl Envelope {
    pub fn read(all: Map<String, Value>) -> Checked<Self> {
        let fields = [
            "message", "signer", "chain", "made", "until", "nonce", "sig",
        ];
        only(&all, &fields)?;
        let Some(Value::Object(message)) = all.get("message") else {
            return refuse(Check::Form, "it has no message");
        };
        if crate::canonical::text(&all["message"]).len() > MESSAGE {
            return refuse(
                Check::Form,
                format!("its message is longer than {MESSAGE} bytes"),
            );
        }
        let text = |key: &str| match all.get(key).and_then(Value::as_str) {
            Some(text) if !text.trim().is_empty() => Ok(text.to_owned()),
            _ => refuse(Check::Form, format!("it has no {key}")),
        };
        let time = |key: &str| {
            text(key)?
                .parse::<Time>()
                .or_else(|_| refuse(Check::Form, format!("{key} is no time with a zone")))
        };
        let nonce = text("nonce")?;
        if nonce.len() > WORD {
            return refuse(
                Check::Form,
                format!("its nonce is longer than {WORD} bytes"),
            );
        }
        Ok(Self {
            message: message.clone(),
            signer: text("signer")?,
            chain: text("chain")?,
            made: time("made")?,
            until: time("until")?,
            nonce,
            sig: text("sig")?,
            all,
        })
    }

    /// The name of who signed it, once every check is good, and the book that
    /// says so. `timely` looks at the times in the message itself.
    pub fn check(
        &self,
        root: &Path,
        now: Time,
        timely: impl FnOnce() -> Checked<()>,
    ) -> Checked<(String, Book)> {
        let id = crate::chain::status(root).id;
        if id.as_deref() != Some(&*self.chain) {
            return refuse(
                Check::Ledger,
                match id {
                    Some(id) => format!("it is for another ledger; this one is {id}"),
                    None => "there is no ledger here yet".into(),
                },
            );
        }
        self.in_time(now)?;
        timely()?;
        let book = Book::load(root, false)?;
        let who = self.signer(&book)?;
        let text = sign::message(Purpose::Command, &text(&self.all));
        sign::verify(&who.held.key, &text, &self.sig).or_else(|e| refuse(Check::Signature, e))?;
        if book.carried.contains(&self.nonce) {
            return refuse(Check::Number, "it was carried out before");
        }
        Ok((who.name.clone(), book))
    }

    fn in_time(&self, now: Time) -> Checked<()> {
        let refuse = |why: String| refuse(Check::Time, why);
        if self.made > now + AHEAD {
            return refuse(format!(
                "it was made in the future, {}",
                crate::clock::seconds(self.made)
            ));
        }
        if self.until <= now {
            return refuse(format!(
                "it counted until {}",
                crate::clock::seconds(self.until)
            ));
        }
        if self.until <= self.made || self.until - self.made > LONGEST {
            return refuse("it counts for longer than a week".into());
        }
        Ok(())
    }

    fn signer<'a>(&self, book: &'a Book) -> Checked<&'a Identity> {
        let who = book.all.iter().rfind(|i| i.fingerprint == self.signer);
        let Some(who) = who else {
            return refuse(Check::Key, "nobody here has the key it is signed with");
        };
        if let Some((number, _)) = &who.retired {
            let why = format!("the key of {} was retired at number {number}", who.name);
            return refuse(Check::Key, why);
        }
        may(who).or_else(|why| refuse(Check::Key, why))?;
        Ok(who)
    }

    pub fn into_json(self) -> Value {
        Value::Object(self.all)
    }
}

/// Whether an identity may command from elsewhere.
fn may(who: &Identity) -> Result<(), String> {
    if who.kind == Kind::Machine {
        return Err("a machine says what happened, and commands nothing".into());
    }
    if !who.trusted() {
        return Err(format!("nobody vouched for {}", who.name));
    }
    Ok(())
}

/// What the signature of an envelope covers: all of it but the signature.
fn text(all: &Map<String, Value>) -> String {
    let mut all = all.clone();
    all.remove("sig");
    crate::canonical::text(&Value::Object(all))
}

/// What an envelope is made with.
pub(crate) struct Order<'a> {
    /// The identity that signs. None: the only one this account has.
    pub who: Option<&'a str>,
    /// The ledger it is for. None: the one of this state dir.
    pub ledger: Option<&'a str>,
    pub lasts: Duration,
}

/// Put `message` into an envelope.
pub(crate) fn seal(
    root: &Path,
    keys: &dyn Keys,
    message: Map<String, Value>,
    order: &Order,
    now: Time,
) -> Result<Value, String> {
    let ledger = match order.ledger {
        Some(id) => id.to_owned(),
        None => crate::chain::status(root)
            .id
            .ok_or("there is no ledger here yet: name the one it is for with --ledger ID")?,
    };
    let book = Book::load(root, false)?;
    let mine: Vec<_> = book
        .live()
        .map(|(_, i)| i)
        .filter(|i| may(i).is_ok() && keys.holds(&i.held))
        .filter(|i| order.who.is_none_or(|name| i.name == name))
        .collect();
    let who = match (&mine[..], order.who) {
        ([who], _) => who,
        ([], Some(name)) => {
            return Err(format!(
                "this account has no key of a person or orchestrator {name} that can sign"
            ));
        }
        ([], None) => {
            return Err(
                "this account has no key of a person or orchestrator: aeon identity create makes one"
                    .into(),
            );
        }
        (many, _) => {
            let names: Vec<_> = many.iter().map(|i| i.name.as_str()).collect();
            return Err(format!("say who signs with --as: {}", names.join(", ")));
        }
    };
    let Value::Object(mut all) = json!({"message": message, "signer": who.fingerprint,
        "chain": ledger, "made": crate::clock::seconds(now), "until": crate::clock::seconds(now + order.lasts),
        "nonce": crate::chain::name()})
    else {
        return Err("an envelope is an object".into());
    };
    let item = Item {
        purpose: Purpose::Command,
        text: text(&all),
    };
    let limit = (who.kind != Kind::Person).then_some(std::time::Duration::from_secs(5));
    let made = keys.sign(&who.held, &[item], limit)?;
    let sig = made.into_iter().next().ok_or("the key gave no signature")?;
    all.insert("sig".into(), sig.into());
    Ok(Value::Object(all))
}

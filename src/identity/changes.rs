// SPDX-License-Identifier: BSD-3-Clause
//! What a record of the kind `identity` changes in the [`Book`], or why it
//! changes nothing.

use super::{Book, Identity, Kind, Recovery, text};
use crate::sign::{Held, Public};
use serde_json::Value;

/// The key that a record names.
fn key(e: &Value) -> Result<Public, String> {
    Public::parse(text(e, "key").unwrap_or_default())
}

impl Book {
    pub(super) fn identity(&mut self, e: &Value) -> Result<(), String> {
        match text(e, "op").unwrap_or_default() {
            "create" | "add" => self.enrol(e),
            "vouch" => self.vouch(e),
            "retire" => self.retire(e),
            "rotate" => self.rotate(e),
            "recovery" => self.name_recovery(e),
            "recover" => self.recover(e),
            "require" => self.ask(e),
            _ => Err("this Aeon does not know what it does".into()),
        }
    }

    /// The identity that a record is about.
    fn target(&self, e: &Value) -> Result<usize, String> {
        let of = text(e, "of").unwrap_or_default();
        let at = self.live().find(|(_, i)| i.fingerprint == of);
        at.map(|(at, _)| at)
            .ok_or_else(|| "it is about a key that nobody has now".into())
    }

    /// A new identity, by itself or by one who may vouch for it.
    fn enrol(&mut self, e: &Value) -> Result<(), String> {
        let number = e["lmseq"].as_u64().unwrap_or(0);
        let kind = text(e, "kind")
            .and_then(Kind::parse)
            .ok_or("its kind is unknown")?;
        let name = text(e, "name").ok_or("it has no name")?.to_owned();
        let key = key(e)?;
        let fingerprint = key.fingerprint();
        let known = self.known(&fingerprint);
        let begun = self.begun();
        let mut vouched = Vec::new();
        let mut vouchers = Vec::new();
        if text(e, "signer") == Some(&fingerprint) {
            self.whole(e, &key)?;
        } else {
            let (by, _) = self.signing(e)?;
            self.may_vouch(by, kind)?;
            vouched.push(self.all[by].name.clone());
            vouchers.push(self.all[by].first);
        }
        if known {
            return Err("its key has an identity already".into());
        }
        let itself = vouchers.is_empty();
        let at = self.all.len();
        let new = Identity {
            name: name.clone(),
            kind,
            fingerprint,
            held: Held {
                key,
                keeping: text(e, "keeping").unwrap_or("unknown").into(),
            },
            model: text(e, "model").map(str::to_owned),
            // The one who set up this Aeon.
            admin: kind == Kind::Person && !begun,
            vouched,
            vouchers,
            ts: text(e, "ts").unwrap_or_default().into(),
            number,
            retired: None,
            first: at,
            recovered: false,
        };
        let admin = new.admin;
        self.all.push(new);
        // A machine names its host in its first word.
        if kind == Kind::Machine && itself {
            self.hosts.tie(at, e);
        }
        if admin {
            // The machine that was there before anybody was asked.
            for of in e["vouches"].as_array().into_iter().flatten() {
                for i in &mut self.all {
                    if of == i.fingerprint.as_str() && i.kind == Kind::Machine {
                        i.vouched.push(name.clone());
                        i.vouchers.push(at);
                    }
                }
            }
        }
        Ok(())
    }

    /// Another word for an identity.
    fn vouch(&mut self, e: &Value) -> Result<(), String> {
        let (by, _) = self.signing(e)?;
        let at = self.target(e)?;
        self.may_vouch(by, self.all[at].kind)?;
        let name = self.all[by].name.clone();
        let first = self.all[by].first;
        if !self.all[at].vouchers.contains(&first) {
            self.all[at].vouched.push(name);
            self.all[at].vouchers.push(first);
        }
        Ok(())
    }

    /// A key that signs nothing more.
    fn retire(&mut self, e: &Value) -> Result<(), String> {
        let number = e["lmseq"].as_u64().unwrap_or(0);
        let (by, _) = self.signing(e)?;
        let at = self.target(e)?;
        let (who, of) = (&self.all[by], &self.all[at]);
        let vouched = who.kind == Kind::Person && of.vouchers.contains(&who.first);
        if !(who.admin || by == at || vouched && who.trusted()) {
            return Err(format!(
                "only the administrator, {} and who vouched for it can retire it",
                of.name
            ));
        }
        if of.admin && self.persons().count() == 1 {
            return Err("nobody would be left who can decide".into());
        }
        let reason = text(e, "reason")
            .unwrap_or("no reason was given")
            .to_owned();
        let was = std::mem::take(&mut self.all[at].admin);
        self.all[at].retired = Some((number, reason));
        if was {
            // The oldest person goes on as the administrator.
            let next = self.persons().map(|(at, _)| at).next();
            if let Some(next) = next {
                self.all[next].admin = true;
            }
        }
        Ok(())
    }

    /// A new key, named by the old one.
    fn rotate(&mut self, e: &Value) -> Result<(), String> {
        let (by, _) = self.signing(e)?;
        if self.target(e)? != by {
            return Err("only the old key can name the new one".into());
        }
        self.renew(by, e, "replaced by")
    }

    /// The administrator's recovery key.
    fn name_recovery(&mut self, e: &Value) -> Result<(), String> {
        let number = e["lmseq"].as_u64().unwrap_or(0);
        let (by, _) = self.signing(e)?;
        if !self.all[by].admin || self.target(e)? != by {
            return Err("only the administrator names a recovery key, for themselves".into());
        }
        let key = key(e)?;
        if self.known(&key.fingerprint()) {
            return Err("the recovery key is known here already".into());
        }
        let first = self.all[by].first;
        self.recovery_keys.insert(key.fingerprint(), first);
        self.recovery.insert(first, Recovery { key, number });
        Ok(())
    }

    /// A new key for the administrator, named by the recovery key.
    fn recover(&mut self, e: &Value) -> Result<(), String> {
        let at = self.target(e)?;
        let recovery = self.recovery(at).filter(|_| self.all[at].admin);
        let key = recovery.map(|r| r.key.clone());
        let key = key.ok_or("there is no recovery key for it")?;
        if text(e, "signer") != Some(&key.fingerprint()) {
            return Err("it is not signed with the recovery key that counts now".into());
        }
        self.whole(e, &key)?;
        self.renew(at, e, "lost, and replaced with the recovery key by")
    }

    /// Whether signatures are asked for on everything.
    fn ask(&mut self, e: &Value) -> Result<(), String> {
        let number = e["lmseq"].as_u64().unwrap_or(0);
        let (by, _) = self.signing(e)?;
        if !self.all[by].admin {
            return Err("only the administrator can ask for signatures".into());
        }
        self.require = (e["on"] == true).then_some(self.require.unwrap_or(number));
        Ok(())
    }

    fn may_vouch(&self, by: usize, kind: Kind) -> Result<(), String> {
        let who = &self.all[by];
        match (who.kind, kind) {
            _ if !who.trusted() => Err(format!("nobody vouched for {}", who.name)),
            (Kind::Person, Kind::Person) if !who.admin => {
                Err("only the administrator can vouch for a person".into())
            }
            (Kind::Person, _) => Ok(()),
            _ => Err(format!(
                "{} is no person: only a person can vouch",
                who.name
            )),
        }
    }

    /// Give the identity `at` the new key that `e` names; the old one is
    /// retired with `why` before its fingerprint.
    fn renew(&mut self, at: usize, e: &Value, why: &str) -> Result<(), String> {
        let key = key(e)?;
        let fingerprint = key.fingerprint();
        if self.known(&fingerprint) {
            return Err("the new key has an identity already".into());
        }
        let number = e["lmseq"].as_u64().unwrap_or(0);
        let mut new = self.all[at].clone();
        new.held = Held {
            key,
            keeping: text(e, "keeping").unwrap_or("unknown").into(),
        };
        new.fingerprint = fingerprint;
        new.number = number;
        new.ts = text(e, "ts").unwrap_or_default().into();
        new.recovered = e["op"] == "recover";
        if let Some(model) = text(e, "model") {
            new.model = Some(model.into());
        }
        let old = &mut self.all[at];
        old.retired = Some((number, format!("{why} {}", new.fingerprint)));
        self.all.push(new);
        Ok(())
    }
}

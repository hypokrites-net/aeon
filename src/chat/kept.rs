// SPDX-License-Identifier: BSD-3-Clause
//! What Aeon keeps of a chat, in `chat/chats.json` of the state dir: per
//! provider the session's ID and name, the model and effort last chosen, and
//! two times. Never a word of what was asked or answered.
use super::stream;
use super::tools::Provider;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

const FILE: &str = "chats.json";
const MAX: u64 = 1 << 20;

/// The chat of one provider.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Kept {
    /// The session at the provider's tool; None before the first turn and
    /// after a new chat was asked for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// What the session is called there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The last choice, also when there is no session.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// When the session began, and when its last turn ended.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<String>,
}

impl Kept {
    /// Begin anew with the next turn. The choice stays.
    pub fn forget(&mut self) {
        (self.session, self.label, self.started, self.last) = (None, None, None, None);
    }

    /// Leave out what Aeon would not have written: the file may have been
    /// changed by hand. A session whose ID could not stand on a command line
    /// is none, and no word from the file reaches a tool, a terminal or the
    /// ledger unlooked at.
    fn mend(&mut self) {
        if self.session.as_deref().is_some_and(|id| !stream::id(id)) {
            self.forget();
        }
        let time = |time: &String| {
            let plain = |c: char| c.is_ascii_alphanumeric() || "-:.+".contains(c);
            time.len() <= 40 && time.chars().all(plain)
        };
        self.label = self.label.take().filter(|label| super::is_label(label));
        self.model = self.model.take().filter(|model| super::word(model));
        self.effort = self.effort.take().filter(|effort| super::word(effort));
        self.started = self.started.take().filter(time);
        self.last = self.last.take().filter(time);
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Chats {
    v: u32,
    chats: BTreeMap<String, Kept>,
}

/// The folder of all chats in the state dir.
pub(super) fn dir(root: &Path) -> PathBuf {
    root.join("chat")
}

/// The file as far as it can be trusted. One that is damaged holds nothing:
/// the chats begin anew, and the next change writes it whole again. What is
/// lost is only where Aeon went on; the sessions stay with their tools.
fn read(path: &Path) -> io::Result<Chats> {
    let text = match crate::bounded::read_text(path, MAX) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Chats::default()),
        Err(e) => return Err(e),
    };
    let mut chats: Chats = serde_json::from_str(&text).unwrap_or_default();
    chats.chats.values_mut().for_each(Kept::mend);
    Ok(chats)
}

/// What is kept of the chat with `provider`.
pub(super) fn load(root: &Path, provider: Provider) -> io::Result<Kept> {
    let mut chats = read(&dir(root).join(FILE))?;
    Ok(chats.chats.remove(provider.name()).unwrap_or_default())
}

/// Change it, and store it when that made a difference. Whoever else changes
/// the file waits.
pub(super) fn change(
    root: &Path,
    provider: Provider,
    act: impl FnOnce(&mut Kept),
) -> io::Result<Kept> {
    let path = dir(root).join(FILE);
    let _one = crate::files::change(&path)?;
    let mut chats = read(&path)?;
    let kept = chats.chats.entry(provider.name().into()).or_default();
    let before = kept.clone();
    act(kept);
    let now = kept.clone();
    if now != before {
        chats.v = 1;
        let text = crate::canonical::to_string_pretty(&chats).map_err(io::Error::other)? + "\n";
        crate::files::replace(&path, text.as_bytes())?;
    }
    Ok(now)
}

// SPDX-License-Identifier: BSD-3-Clause
//! Marks that stand for an account in the records: `a-` and six digits for
//! one of the system, `p-` and six for one at a provider. They tell accounts
//! apart and name none.
//!
//! A hash alone would name them: there are few names to try. So a random
//! [`FILE`] goes into every mark. It stays in the state dir and is in no
//! record: whoever has the records but not that file learns that two of them
//! are of one account, and how many accounts there are, and no more. Whoever
//! can read the state dir can still try a name.

use std::io;
use std::path::Path;

/// In the state dir: 64 hexadecimal digits.
const FILE: &str = "account-salt";
/// Digits of a mark: enough for the accounts of one ledger, too few to find
/// an unknown name by them.
const DIGITS: usize = 6;

/// What a mark stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Of {
    /// An account of the system.
    System,
    /// An account at a provider.
    Provider,
}

impl Of {
    fn letter(self) -> char {
        match self {
            Self::System => 'a',
            Self::Provider => 'p',
        }
    }
}

/// Whether `text` has the form of such a mark.
pub(crate) fn is(of: Of, text: &str) -> bool {
    let digits = text
        .strip_prefix(of.letter())
        .and_then(|t| t.strip_prefix('-'));
    digits.is_some_and(|d| d.len() == DIGITS && d.bytes().all(hexadecimal))
}

fn hexadecimal(b: u8) -> bool {
    b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
}

fn mark(salt: &str, of: Of, text: &str) -> String {
    let letter = of.letter();
    let hash = crate::chain::sha256(format!("aeon-mark/1\n{salt}\n{letter}\n{text}").as_bytes());
    format!("{letter}-{}", &hash[..DIGITS])
}

/// None when there is none yet.
fn read(path: &Path) -> io::Result<Option<String>> {
    match crate::bounded::read_text(path, 256) {
        Ok(text) => match text.trim() {
            salt if salt.len() == 64 && salt.bytes().all(hexadecimal) => Ok(Some(salt.into())),
            _ => Err(io::ErrorKind::InvalidData.into()),
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// The salt of a state dir, made when `make` says so and there is none. One
/// that is damaged stays as it is: another one would give every account a
/// second mark.
fn salt(root: &Path, make: bool) -> io::Result<Option<String>> {
    let path = root.join(FILE);
    if let Some(salt) = read(&path)? {
        return Ok(Some(salt));
    }
    if !make {
        return Ok(None);
    }
    let _one = crate::files::change(&path)?;
    if read(&path)?.is_none() {
        let new = liminal_net::handshake::nonce() + "\n";
        crate::files::replace_private(&path, new.as_bytes())?;
    }
    read(&path)
}

/// This account of this installation of the system, as the system itself
/// numbers it: renaming it changes nothing. It goes into a mark only.
fn account() -> io::Result<String> {
    #[cfg(windows)]
    return Ok(format!("windows\n{}", crate::sign::account()?));
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let user = std::fs::metadata("/proc/self")?.uid();
        // Two Linux systems on one computer number their users alike.
        let system = std::fs::read_to_string("/etc/machine-id").unwrap_or_default();
        Ok(format!("linux\n{}\n{user}", system.trim()))
    }
}

/// The mark of the account this program runs under. None where the state dir
/// has no salt, or none that can be read.
pub(crate) fn me(root: &Path, make: bool) -> Option<String> {
    let salt = salt(root, make).ok()??;
    Some(mark(&salt, Of::System, &account().ok()?))
}

/// The mark of the account that `provider` knows as `id`.
pub(crate) fn provider(root: &Path, provider: &str, id: &str) -> Option<String> {
    let salt = salt(root, false).ok()??;
    let id = id.trim().to_ascii_lowercase();
    (!id.is_empty()).then(|| mark(&salt, Of::Provider, &format!("{provider}\n{id}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_mark_tells_accounts_apart_in_one_ledger_and_says_nothing_in_another() {
        let (one, two) = ("1".repeat(64), "2".repeat(64));
        let of = |salt: &str, text: &str| mark(salt, Of::Provider, text);
        assert_eq!(of(&one, "x"), of(&one, "x"));
        assert_ne!(of(&one, "x"), of(&one, "y"));
        // Without the salt nobody can try names.
        assert_ne!(of(&one, "x"), of(&two, "x"));
        assert_ne!(mark(&one, Of::System, "x")[2..], of(&one, "x")[2..]);
        for of in [Of::System, Of::Provider] {
            let mark = mark(&one, of, "x");
            assert!(is(of, &mark), "{mark}");
            assert_eq!(mark.len(), 8);
        }
        for not in [
            "a-",
            "a-12345",
            "a-1234567",
            "a-12345G",
            "p-123456",
            "123456",
        ] {
            assert!(!is(Of::System, not), "{not}");
        }
    }

    #[test]
    fn a_salt_is_made_once_for_its_owner_alone() {
        let root = crate::scratch::test_dir("marks-salt");
        let path = root.join(FILE);
        assert_eq!(me(&root, false), None);
        assert_eq!(provider(&root, "openai", "x"), None);
        assert!(!path.exists(), "nobody asked for one");
        let mine = me(&root, true).unwrap();
        assert!(is(Of::System, &mine));
        let salt = fs::read_to_string(&path).unwrap();
        assert_eq!(me(&root, true), Some(mine.clone()));
        assert_eq!(me(&root, false), Some(mine.clone()));
        assert_eq!(fs::read_to_string(&path).unwrap(), salt);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        #[cfg(windows)]
        {
            let file = fs::File::open(&path).unwrap();
            assert!(!crate::sign::others_may_read(&file).unwrap());
        }
        // The same ID, as a tool may write it, and the same one elsewhere.
        let id = provider(&root, "openai", "AB-1").unwrap();
        assert_eq!(provider(&root, "openai", " ab-1\n"), Some(id.clone()));
        assert_ne!(provider(&root, "google", "ab-1"), Some(id));
        assert_eq!(provider(&root, "openai", " "), None);
        let other = crate::scratch::test_dir("marks-salt-other");
        assert_ne!(me(&other, true), Some(mine));
        // A damaged one is not replaced: every account would get a new mark.
        fs::write(&path, "12").unwrap();
        assert_eq!(me(&root, true), None);
        assert_eq!(fs::read_to_string(&path).unwrap(), "12");
    }
}

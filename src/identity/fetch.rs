// SPDX-License-Identifier: BSD-3-Clause
//! One page over HTTPS, for `aeon identity lookup --online` and for nothing
//! else. The system's own `curl` fetches it in a process of its own, as Aeon
//! has no code for TLS. It is started by its absolute path and without a
//! shell, and only the address differs from one request to the next.

use crate::quiet;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// A longer page is none.
const MOST: u64 = 1 << 20;
/// All of one request takes no longer.
const LIMIT: Duration = Duration::from_secs(10);
/// What curl writes behind the page: a line end and the status, three digits.
const STATUS: &str = "\\n%{http_code}";
const STATUS_LEN: u64 = 4;

/// The way to the network. Tests make one up.
pub(super) trait Net {
    /// Tell the person what is asked, before it is.
    fn tell(&self, text: &str);

    /// The page at `url`. None: the server has none there (404).
    fn get(&self, url: &str) -> Result<Option<Vec<u8>>, String>;
}

/// The system's curl.
pub(super) struct Curl;

impl Net for Curl {
    fn tell(&self, text: &str) {
        eprintln!("{text}");
    }

    fn get(&self, url: &str) -> Result<Option<Vec<u8>>, String> {
        fetch(&folders(), url, |curl, limit, most| {
            let out = quiet::output(curl, Vec::new(), limit, most)?;
            Ok((out.status.code(), out.stdout))
        })
    }
}

/// The exit code of a program and what it printed.
type Done = io::Result<(Option<i32>, Vec<u8>)>;

/// Have `run` start the curl in one of `folders` for `url`. It ends the
/// program after so long, or when it prints more than so many bytes: curl's
/// own limits are not relied on.
fn fetch(
    folders: &[PathBuf],
    url: &str,
    run: impl FnOnce(&mut Command, Duration, u64) -> Done,
) -> Result<Option<Vec<u8>>, String> {
    let program = program(folders)?;
    page(run(&mut command(&program, url), LIMIT, MOST + STATUS_LEN))
}

/// Where a system has its curl. A folder of the person's own is not asked:
/// whatever runs under the account could put another program there.
#[cfg(not(windows))]
fn folders() -> Vec<PathBuf> {
    ["/usr/bin", "/bin", "/run/current-system/sw/bin"]
        .map(PathBuf::from)
        .into()
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn folders() -> Vec<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut name = [0u16; 260];
    // SAFETY: the buffer is as long as is said.
    let len = unsafe { GetSystemDirectoryW(name.as_mut_ptr(), name.len() as u32) };
    let name = name.get(..len as usize).filter(|name| !name.is_empty());
    name.map(|name| std::ffi::OsString::from_wide(name).into())
        .into_iter()
        .collect()
}

fn program(folders: &[PathBuf]) -> Result<PathBuf, String> {
    let name = format!("curl{}", std::env::consts::EXE_SUFFIX);
    let mut all = folders.iter().map(|folder| folder.join(&name));
    all.find(|path| path.is_file())
        .ok_or_else(|| "the system has no curl of its own, which Aeon asks with".into())
}

fn command(program: &Path, url: &str) -> Command {
    let (seconds, most) = (LIMIT.as_secs().to_string(), MOST.to_string());
    let mut curl = quiet::command(program);
    // First of all no config file. No other server is asked than the one of
    // the address, as nothing here has curl follow a redirect.
    curl.args(["-q", "--silent", "--globoff", "--proto", "=https"])
        .args(["--max-time", &seconds, "--max-filesize", &most])
        // The server is not told what asks.
        .args(["--user-agent", "", "--write-out", STATUS])
        // The word behind it is an address, whatever it begins with.
        .args(["--url", url]);
    curl
}

/// What came of it, from the exit code of curl and what it printed. Its own
/// messages are not shown: they can hold the address of a proxy.
fn page(done: Done) -> Result<Option<Vec<u8>>, String> {
    let late = || Err(format!("no answer within {} seconds", LIMIT.as_secs()));
    let long = || Err("its answer is longer than one megabyte and was dropped".into());
    let (code, mut text) = match done {
        Ok(done) => done,
        Err(e) => {
            return match e.kind() {
                io::ErrorKind::TimedOut => late(),
                io::ErrorKind::FileTooLarge => long(),
                kind => Err(format!("curl can't be used: {kind}")),
            };
        }
    };
    match code {
        Some(0) => {}
        Some(5 | 97) => return Err("the proxy can't be reached".into()),
        Some(6) => return Err("nobody knows a server of that name".into()),
        Some(7) => return Err("no connection to the server".into()),
        Some(28) => return late(),
        Some(35 | 60) => {
            return Err("no safe connection: its certificate or its encryption is refused".into());
        }
        Some(63) => return long(),
        Some(code) => return Err(format!("the request failed (curl {code})")),
        None => return Err("curl was ended".into()),
    }
    let at = text.iter().rposition(|b| *b == b'\n').unwrap_or(0);
    let status = text.split_off(at);
    match status.trim_ascii() {
        b"200" => Ok(Some(text)),
        b"404" => Ok(None),
        [b'3', ..] => Err("it points to another address, and Aeon follows none".into()),
        other => Err(format!(
            "it answered with the status {}",
            other.escape_ascii()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curl_gets_fixed_arguments_and_the_address_last() {
        let url = "https://keys.example.org/a.keys";
        let curl = command(Path::new("curl"), url);
        let args: Vec<_> = curl.get_args().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(
            args,
            [
                "-q",
                "--silent",
                "--globoff",
                "--proto",
                "=https",
                "--max-time",
                "10",
                "--max-filesize",
                "1048576",
                "--user-agent",
                "",
                "--write-out",
                "\\n%{http_code}",
                "--url",
                url
            ]
        );
    }

    #[test]
    fn curl_is_found_by_its_absolute_path_or_not_at_all() {
        let dir = crate::scratch::test_dir("fetch-curl");
        let folders = [dir.join("none"), dir.join("bin")];
        let why = program(&folders).unwrap_err();
        assert!(why.contains("the system has no curl"), "{why}");
        // A folder of that name is no program.
        let curl = folders[1].join(format!("curl{}", std::env::consts::EXE_SUFFIX));
        std::fs::create_dir_all(&curl).unwrap();
        assert!(program(&folders).is_err());
        std::fs::remove_dir(&curl).unwrap();
        std::fs::write(&curl, "").unwrap();
        assert_eq!(program(&folders).unwrap(), curl);
        // Where the command was called does not matter.
        assert!(super::folders().iter().all(|f| f.is_absolute()));
        assert!(!super::folders().is_empty());
    }

    #[test]
    fn it_runs_with_a_limit_and_not_without_a_program() {
        let dir = crate::scratch::test_dir("fetch-run");
        let bin = dir.join("bin");
        let curl = bin.join(format!("curl{}", std::env::consts::EXE_SUFFIX));
        let folders = [bin.clone()];
        let none = |_: &mut Command, _, _| -> Done { panic!("there is nothing to start") };
        assert!(fetch(&folders, "https://a.example", none).is_err());
        std::fs::create_dir(&bin).unwrap();
        std::fs::write(&curl, "").unwrap();
        let got = fetch(&folders, "https://a.example", |command, limit, most| {
            assert_eq!(command.get_program(), curl.as_os_str());
            assert_eq!(command.get_args().last().unwrap(), "https://a.example");
            // The page and the four bytes behind it.
            assert_eq!((limit.as_secs(), most), (10, (1 << 20) + 4));
            Ok((Some(0), b"a page\n200".to_vec()))
        });
        assert_eq!(got, Ok(Some(b"a page".to_vec())));
    }

    #[test]
    fn a_page_comes_with_the_status_200_only() {
        let printed = |text: &str| page(Ok((Some(0), text.as_bytes().to_vec())));
        assert_eq!(printed("a\nb\n\n200"), Ok(Some(b"a\nb\n".to_vec())));
        assert_eq!(printed("\n200"), Ok(Some(Vec::new())));
        assert_eq!(printed("not here\n404"), Ok(None));
        for (text, why) in [
            ("moved\n301", "it points to another address"),
            ("\n302", "it points to another address"),
            ("later\n503", "the status 503"),
            ("200\n000", "the status 000"),
            ("", "the status "),
        ] {
            let said = printed(text).unwrap_err();
            assert!(said.contains(why), "{text}: {said}");
        }
    }

    #[test]
    fn a_request_that_failed_says_why_in_our_own_words() {
        let secret = b"http://me:madeupsecret@proxy\n200";
        for (code, why) in [
            (5, "proxy"),
            (6, "that name"),
            (7, "no connection"),
            (28, "no answer within 10 seconds"),
            (35, "certificate"),
            (60, "certificate"),
            (63, "longer than one megabyte"),
            (97, "proxy"),
            (56, "curl 56"),
        ] {
            let said = page(Ok((Some(code), secret.to_vec()))).unwrap_err();
            assert!(
                said.contains(why) && !said.contains("madeup"),
                "{code}: {said}"
            );
        }
        assert!(page(Ok((None, secret.to_vec()))).is_err());
        for (kind, why) in [
            (io::ErrorKind::TimedOut, "no answer within 10 seconds"),
            (io::ErrorKind::FileTooLarge, "longer than one megabyte"),
            (io::ErrorKind::PermissionDenied, "curl can't be used"),
        ] {
            let said = page(Err(kind.into())).unwrap_err();
            assert!(said.contains(why), "{said}");
        }
    }
}

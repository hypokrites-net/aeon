// SPDX-License-Identifier: BSD-3-Clause
//! A person's own key for SSH. Aeon knows only its public half; the person's
//! SSH agent signs, or `ssh-keygen -Y sign`, which reads the key and asks for
//! its passphrase itself.

use super::keys::Item;
use super::{Method, Public, Wire, base64, message, put, ssh_data, ssh_wrap, verify, write};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const FAILURE: u8 = 5;
const SIGN_REQUEST: u8 = 13;
const SIGN_RESPONSE: u8 = 14;
/// An RSA key signs with SHA-256, not with SHA-1.
const RSA_SHA2_256: u32 = 2;
/// No answer of an agent is longer.
const LONGEST: u32 = 1 << 18;

/// The request for a signature of `message`, with its length before it.
pub(super) fn request(key: &Public, message: &[u8]) -> Vec<u8> {
    let data = ssh_data(message, "sha256").unwrap_or_default();
    let mut body = vec![SIGN_REQUEST];
    put(&mut body, &key.blob());
    put(&mut body, &data);
    let flags = match key {
        Public::Rsa(_) => RSA_SHA2_256,
        _ => 0,
    };
    body.extend(flags.to_be_bytes());
    let mut out = Vec::new();
    put(&mut out, &body);
    out
}

/// The signature in the answer of an agent, without its length.
pub(super) fn answer(key: &Public, body: &[u8]) -> Result<Vec<u8>, String> {
    match body.split_first() {
        Some((&SIGN_RESPONSE, rest)) => {
            let mut read = Wire(rest);
            let made = read.bytes().ok_or("the SSH agent's answer is damaged")?;
            Ok(ssh_wrap(key, made))
        }
        Some((&FAILURE, _)) => {
            Err("the SSH agent did not sign: it does not have this key, or you said no".into())
        }
        _ => Err("the SSH agent's answer is not known here".into()),
    }
}

/// One request to an agent on an open connection.
pub(super) fn exchange(mut agent: impl Read + Write, request: &[u8]) -> Result<Vec<u8>, String> {
    let failed = |e: std::io::Error| format!("the SSH agent: {e}");
    agent.write_all(request).map_err(failed)?;
    agent.flush().map_err(failed)?;
    let mut len = [0; 4];
    agent.read_exact(&mut len).map_err(failed)?;
    let len = u32::from_be_bytes(len);
    if len == 0 || len > LONGEST {
        return Err("the SSH agent's answer is damaged".into());
    }
    let mut body = vec![0; len as usize];
    agent.read_exact(&mut body).map_err(failed)?;
    Ok(body)
}

/// The person's agent: where `SSH_AUTH_SOCK` says, on Windows else the pipe
/// of its own agent.
#[cfg(unix)]
fn connect() -> Result<std::os::unix::net::UnixStream, String> {
    let path = std::env::var_os("SSH_AUTH_SOCK").ok_or("no SSH agent runs here")?;
    std::os::unix::net::UnixStream::connect(path).map_err(|e| format!("the SSH agent: {e}"))
}

#[cfg(windows)]
fn connect() -> Result<std::fs::File, String> {
    let path =
        std::env::var_os("SSH_AUTH_SOCK").unwrap_or_else(|| r"\\.\pipe\openssh-ssh-agent".into());
    std::fs::File::options()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|_| "no SSH agent runs here".into())
}

fn by_agent(key: &Public, message: &[u8]) -> Result<Vec<u8>, String> {
    answer(key, &exchange(connect()?, &request(key, message))?)
}

/// A program that is waited for.
pub(super) trait Waited {
    /// Whether it ended well; None while it runs.
    fn ended(&mut self) -> std::io::Result<Option<bool>>;
    /// End it, and wait until it is gone.
    fn end(&mut self);
}

impl Waited for Child {
    fn ended(&mut self) -> std::io::Result<Option<bool>> {
        Ok(self.try_wait()?.map(|status| status.success()))
    }

    #[cfg_attr(target_os = "linux", allow(unsafe_code))]
    fn end(&mut self) {
        // Asked to end, it switches the echo of the terminal on again.
        #[cfg(target_os = "linux")]
        {
            // SAFETY: a child that nobody has waited for keeps its number.
            unsafe { libc::kill(self.id() as i32, libc::SIGTERM) };
            let until = Instant::now() + Duration::from_secs(1);
            while matches!(self.try_wait(), Ok(None)) && Instant::now() < until {
                std::thread::sleep(PAUSE);
            }
        }
        let _ = self.kill();
        let _ = self.wait();
    }
}

const PAUSE: Duration = Duration::from_millis(20);

/// Wait for ssh-keygen, which is not left behind: it reads the terminal.
pub(super) fn wait(keygen: &mut impl Waited, until: Option<Instant>) -> Result<(), String> {
    loop {
        match keygen.ended() {
            Ok(Some(true)) => return Ok(()),
            Ok(Some(false)) => return Err("ssh-keygen did not sign".into()),
            Ok(None) if until.is_none_or(|t| Instant::now() < t) => std::thread::sleep(PAUSE),
            Ok(None) => {
                keygen.end();
                return Err("ssh-keygen did not sign in time. It asks for a passphrase \
                     when the SSH agent does not have the key: load it there with ssh-add"
                    .into());
            }
            Err(e) => {
                keygen.end();
                return Err(format!("ssh-keygen: {e}"));
            }
        }
    }
}

fn by_keygen(file: &Path, message: &[u8], until: Option<Instant>) -> Result<Vec<u8>, String> {
    let failed = |e: std::io::Error| format!("ssh-keygen: {e}");
    crate::rights::may_start().map_err(failed)?;
    let mut child = Command::new("ssh-keygen")
        .args(["-q", "-Y", "sign", "-n", super::NAMESPACE, "-f"])
        .arg(file)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(failed)?;
    if let Some(mut to) = child.stdin.take() {
        // On a thread of its own, as it reads this after the passphrase.
        let message = message.to_vec();
        std::thread::spawn(move || to.write_all(&message));
    }
    wait(&mut child, until)?;
    // A signature is shorter than what a pipe holds.
    let mut text = String::new();
    let said = child
        .stdout
        .take()
        .map(|mut from| from.read_to_string(&mut text));
    said.transpose().map_err(failed)?;
    unarmor(&text)
}

/// The bytes of a signature as ssh-keygen prints it.
pub(super) fn unarmor(text: &str) -> Result<Vec<u8>, String> {
    let inner = text
        .trim()
        .strip_prefix("-----BEGIN SSH SIGNATURE-----")
        .and_then(|t| t.strip_suffix("-----END SSH SIGNATURE-----"))
        .ok_or("ssh-keygen printed no signature")?;
    let inner: String = inner.split_whitespace().collect();
    base64(&inner).ok_or_else(|| "ssh-keygen printed a damaged signature".into())
}

type Made = Result<Vec<u8>, String>;

/// What the agent makes, else what `keygen` does. The agent may never answer;
/// after `until` nothing more is begun.
pub(super) fn first(
    agent: impl FnOnce() -> Made + Send + 'static,
    keygen: Option<impl FnOnce() -> Made>,
    until: Option<Instant>,
) -> Made {
    let (send, done) = mpsc::channel();
    std::thread::spawn(move || send.send(agent()));
    let answer = match until {
        Some(t) => done.recv_timeout(t.saturating_duration_since(Instant::now())),
        None => done.recv().map_err(Into::into),
    };
    let agent = match answer {
        Ok(Ok(made)) => return Ok(made),
        Ok(Err(why)) => why,
        Err(_) => return Err("the SSH agent did not answer in time".into()),
    };
    match keygen {
        Some(keygen) => keygen().map_err(|e| format!("{agent}; {e}")),
        None => Err(agent),
    }
}

/// Sign each item with the person's own key: by the agent when it has the
/// key, else by ssh-keygen with the file beside the public one. All of it
/// takes `limit` at most.
pub(super) fn sign(
    key: &Public,
    file: Option<PathBuf>,
    items: &[Item],
    limit: Option<Duration>,
) -> Result<Vec<String>, String> {
    let until = limit.map(|limit| Instant::now() + limit);
    let one = |item: &Item| {
        let message = message(item.purpose, &item.text);
        let (of, asked, text) = (key.clone(), message.clone(), &message);
        let keygen = file.as_ref();
        let keygen = keygen.map(|file| move || by_keygen(file, text, until));
        let made = first(move || by_agent(&of, &asked), keygen, until)?;
        let made = write(Method::Ssh, &made);
        verify(key, &message, &made)?;
        Ok(made)
    };
    items.iter().map(one).collect()
}

#[cfg(test)]
mod rights_tests {
    #[test]
    fn with_the_rights_no_program_signs() {
        let _rights = crate::rights::testing::pretend(true, false);
        let file = std::path::Path::new("no-such-key");
        let why = super::by_keygen(file, b"message", None).unwrap_err();
        assert_eq!(
            why,
            format!("ssh-keygen: {}", crate::rights::NOT_STARTED),
            "it was asked for"
        );
    }
}

// SPDX-License-Identifier: BSD-3-Clause
//! Fixture processes for `aeon run` tests. Not part of the monitor.
use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, exit};
use std::thread;
use std::time::Duration;

fn main() {
    let mut args = env::args().skip(1);
    match args.next().as_deref() {
        Some("say") => {
            println!("hello-from-fixture");
            eprintln!("err-from-fixture");
            exit(3);
        }
        Some("tree") => tree(),
        Some("child") => {
            let _name = args.next();
            thread::sleep(Duration::from_millis(2000));
        }
        Some("hang") => hang(args.next()),
        Some("hang-child") => hang_child(args.next()),
        Some("api-error") => {
            println!("API error: insufficient_quota");
            eprintln!("too many requests");
        }
        Some("mixed") => {
            println!("API error: insufficient_quota");
            println!("edited src/main.rs");
        }
        // For the signal integration tests, `run::os_tests`.
        Some("family") => family(args.next(), "root", Some("kid")),
        Some("kid") => family(args.next(), "kid", Some("grandkid")),
        Some("grandkid") => family(args.next(), "grandkid", None),
        Some("spin") => spin(),
        Some("poll-stop") => poll_stop(),
        // Says of a variable how long it is, not what it holds, and where it
        // runs; then it goes on until it is stopped.
        Some("hear") => {
            let heard = env::var(args.next().unwrap_or_default()).unwrap_or_default();
            println!("heard {} letters", heard.len());
            let folder = env::current_dir().unwrap_or_default();
            println!("in {}", folder.display());
            wait_stop();
        }
        _ => exit(2),
    }
}

/// One generation of a three-process tree: writes `<name>.pid`, starts the
/// next (the grandchild in a session of its own on Unix), and beats.
fn family(dir: Option<String>, name: &str, next: Option<&str>) {
    let dir = PathBuf::from(dir.unwrap_or_default());
    let _ = fs::write(
        dir.join(format!("{name}.pid")),
        std::process::id().to_string(),
    );
    let child = next.map(|next| {
        let exe = env::current_exe().unwrap_or_else(|_| PathBuf::from("fixture"));
        let mut cmd = Command::new(exe);
        cmd.arg(next).arg(&dir);
        if next == "grandkid" {
            new_session(&mut cmd);
        }
        cmd.spawn().unwrap()
    });
    beat(&dir.join(format!("{name}.beat")));
    if let Some(mut child) = child {
        let _ = child.wait();
    }
}

#[cfg(unix)]
fn new_session(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    unsafe extern "C" {
        fn setsid() -> i32;
    }
    // SAFETY: setsid is async-signal-safe.
    unsafe {
        cmd.pre_exec(|| {
            setsid();
            Ok(())
        });
    }
}

#[cfg(not(unix))]
fn new_session(_: &mut Command) {}

/// Four chains of short-lived busy threads, each link starting the next
/// as it ends: a pause pass that misses a new link leaves its chain running
/// (the pause gap). Ends after about 30 s.
fn spin() {
    fn link(left: u32) {
        let until = std::time::Instant::now() + Duration::from_millis(5);
        while std::time::Instant::now() < until {
            std::hint::spin_loop();
        }
        if left > 0 {
            thread::spawn(move || link(left - 1));
        }
    }
    for _ in 0..4 {
        thread::spawn(|| link(6000));
    }
    thread::sleep(Duration::from_secs(30));
}

/// Exits 0 once the stop file (`AEON_STOP_FILE`) appears.
fn poll_stop() {
    ignore_stop();
    wait_stop();
}

fn wait_stop() {
    let path = PathBuf::from(env::var_os("AEON_STOP_FILE").unwrap_or_default());
    for _ in 0..600 {
        if path.exists() {
            exit(0);
        }
        thread::sleep(Duration::from_millis(100));
    }
    exit(1);
}

fn tree() {
    let exe = env::current_exe().unwrap_or_else(|_| PathBuf::from("fixture"));
    let mut first = Command::new(&exe).args(["child", "a"]).spawn().unwrap();
    let mut second = Command::new(&exe).args(["child", "b"]).spawn().unwrap();
    thread::sleep(Duration::from_millis(2000));
    let _ = first.wait();
    let _ = second.wait();
    exit(3);
}

fn hang(dir: Option<String>) {
    ignore_stop();
    let dir = PathBuf::from(dir.unwrap_or_default());
    let exe = env::current_exe().unwrap_or_else(|_| PathBuf::from("fixture"));
    let mut child = Command::new(exe)
        .arg("hang-child")
        .arg(&dir)
        .spawn()
        .unwrap();
    beat(&dir.join("parent.beat"));
    let _ = child.wait();
}

fn hang_child(dir: Option<String>) {
    ignore_stop();
    let dir = PathBuf::from(dir.unwrap_or_default());
    beat(&dir.join("child.beat"));
}

fn beat(path: &std::path::Path) {
    for i in 1..=600 {
        let _ = fs::write(path, i.to_string());
        thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(windows)]
fn ignore_stop() {
    unsafe extern "system" {
        fn SetConsoleCtrlHandler(
            handler: Option<unsafe extern "system" fn(u32) -> i32>,
            add: i32,
        ) -> i32;
    }
    unsafe extern "system" fn handler(_: u32) -> i32 {
        1
    }
    unsafe {
        SetConsoleCtrlHandler(Some(handler), 1);
    }
}

#[cfg(unix)]
fn ignore_stop() {
    unsafe extern "C" {
        fn signal(sig: i32, handler: usize) -> usize;
    }
    unsafe {
        // SIG_IGN is 1 on Linux. The disposition is kept across exec.
        signal(2, 1);
        signal(15, 1);
    }
}

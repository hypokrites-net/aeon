//! Records the commit the binary was built from (the harness fingerprint) and
//! the version as Aeon shows it, MAJOR.MINOR.SUB.REVISION and a letter: Cargo
//! needs `1.1.1-a.52`, people read `1.1.1.52a`; `1.0.0-a` is `1.0.0a`. An odd
//! SUB is development, an even one a release; REVISION counts the builds.
use std::fs::canonicalize;
use std::path::Path;

fn main() {
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git").args(args).output().ok()?;
        let said = String::from_utf8(out.stdout).ok()?;
        out.status.success().then(|| said.trim().to_owned())
    };
    // An unpacked archive may lie inside a repository that is not Aeon's.
    let top = git(&["rev-parse", "--show-toplevel"]).and_then(|top| canonicalize(top).ok());
    let here = canonicalize(".").ok();
    let commit = git(&["rev-parse", "--short", "HEAD"]).filter(|_| top.is_some() && top == here);
    // Its log grows with each commit. Without one Cargo looks at every file here.
    let log = git(&["rev-parse", "--git-path", "logs/HEAD"]);
    if let Some(log) = log.filter(|log| commit.is_some() && Path::new(log).is_file()) {
        println!("cargo:rerun-if-changed=build.rs");
        println!("cargo:rerun-if-changed={log}");
    }
    let commit = commit.as_deref().unwrap_or("unknown");
    println!("cargo:rustc-env=AEON_COMMIT={commit}");
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let shown = match version.split_once("-a.") {
        Some((numbers, revision)) => format!("{numbers}.{revision}a"),
        None => version.replacen('-', "", 1),
    };
    println!("cargo:rustc-env=AEON_VERSION={shown}");
}

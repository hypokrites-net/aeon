//! Records the commit the binary was built from (the harness fingerprint) and
//! the version as Aeon shows it: Cargo needs `1.0.0-a`, people read `1.0.0a`.
fn main() {
    let commit = std::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=AEON_COMMIT={commit}");
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    println!(
        "cargo:rustc-env=AEON_VERSION={}",
        version.replacen('-', "", 1)
    );
}

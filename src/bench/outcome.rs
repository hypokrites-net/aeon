// SPDX-License-Identifier: BSD-3-Clause
//! What an ended attempt came to when its answer does not count: the reason
//! read from its exit and its logs.
use super::*;

/// Output that means the provider, not the model, failed the attempt:
/// rate limits, quota or credit, auth and login, server and connection
/// errors (lower-cased substrings).
pub const PROVIDER_ERRORS: &[&str] = &[
    "ratelimiterror",
    "rate limit",
    "rate_limit",
    "too many requests",
    "quota",
    "insufficient credits",
    "insufficient_quota",
    "payment required",
    "unauthorized",
    "authenticationerror",
    "invalid api key",
    "not logged in",
    "please log in",
    "login required",
    "serviceunavailable",
    "internal server error",
    "overloaded",
    "apiconnectionerror",
    "connection error",
    "connection refused",
];

/// Consecutive provider errors that end a pass.
pub const PROVIDER_ABORT: usize = 3;

/// Whether a log text reads as a provider error: only on lines that are
/// error reports (litellm, HTTP status, an exception or `error:` line),
/// never on a bare word such as "quota" in the model's own output.
pub fn provider_error_text(text: &str) -> bool {
    text.lines().any(|l| {
        let t = l.to_lowercase();
        [
            "litellm",
            "error code",
            "status code",
            "http",
            "exception",
            "error:",
            "\"error\"",
        ]
        .iter()
        .any(|m| t.contains(m))
            && provider_error_line(&t)
    })
}

pub(super) fn provider_error_line(t: &str) -> bool {
    // Bare status numbers only beside a status word, never alone.
    let code = ["401", "402", "403", "429", "500", "502", "503", "529"]
        .iter()
        .any(|c| {
            [
                "error code: ",
                "status code: ",
                "status code ",
                "status: ",
                "http ",
                "\"code\": ",
                "\"code\":",
            ]
            .iter()
            .any(|w| t.contains(&format!("{w}{c}")))
        });
    code || PROVIDER_ERRORS.iter().any(|p| t.contains(p))
}

/// The first `max` bytes of a log, empty when there is none.
pub(super) fn log_start(logs: &Path, name: &str, max: u64) -> String {
    let mut buf = Vec::new();
    let read = fs::File::open(logs.join(name)).and_then(|f| f.take(max).read_to_end(&mut buf));
    match read {
        Ok(_) => String::from_utf8_lossy(&buf).into_owned(),
        Err(_) => String::new(),
    }
}

/// Why an attempt is the harness's fault, not the model's: the CLI did not
/// start (`launch`), opened a terminal UI (`tui`), the provider refused it
/// (`provider`: the solution is unchanged and the output reads as a rate
/// limit, quota, auth or server error), or timed out or stalled without
/// any output (`timeout`). Such attempts are not graded or counted.
pub fn harness_error(out: &RunOutcome, logs: &Path, unchanged: bool) -> Option<&'static str> {
    if out.spawn_failed {
        return Some("launch");
    }
    if out.browser {
        return Some("browser");
    }
    let logs = ["stdout.log", "stderr.log"].map(|name| log_start(logs, name, 1 << 20));
    if unchanged && logs.iter().any(|l| provider_error_text(l)) {
        return Some("provider");
    }
    if out.tui || logs.iter().any(|l| run::opens_tui(l.as_bytes())) {
        return Some("tui");
    }
    if (out.timed_out || out.stalled) && out.first_output_ms.is_none() {
        return Some("timeout");
    }
    // The CLI itself failed: a non-zero exit, or a crash with no edit made.
    if !(out.timed_out || out.stalled || out.stopped)
        && (out.exit_code != 0
            || (unchanged
                && logs
                    .iter()
                    .any(|l| l.contains("Traceback (most recent call last)"))))
    {
        return Some("cli");
    }
    None
}

/// Why an attempt ended as it did, from the end of its output.
pub(super) fn attempt_cause(
    out: &RunOutcome,
    logs: &Path,
    unchanged: bool,
    reviewing: bool,
) -> (&'static str, String) {
    let [stdout, stderr] =
        ["stdout.log", "stderr.log"].map(|name| run::record::output_tail(logs, name));
    // Grok can exit successfully after a headless command denial.
    if let Some(line) = stderr.lines().rev().map(str::trim).find(|line| {
        let l = line.to_ascii_lowercase();
        (l.starts_with("error: ") || l.starts_with("grok: ") || l.starts_with("bash "))
            && (l.contains("bash") || l.contains("command"))
            && (l.contains("denied") || l.contains("refused") || l.contains("not allowed"))
            && (l.contains("non-interactive") || l.contains("headless") || l.contains("permission"))
    }) {
        return ("permission", line.to_owned());
    }
    crate::cause::of(&crate::cause::Facts {
        exit: Some(out.exit_code.into()),
        spawn_error: out.spawn_failed.then_some("the program did not start"),
        stopped: out.stopped && !out.stalled,
        timed_out: out.timed_out,
        stalled: out.stalled.then_some("no progress"),
        output_bytes: Some((stdout.len() + stderr.len()) as u64),
        stdout: &stdout,
        stderr: &stderr,
        files_changed: Some(u64::from(!unchanged)),
        change_asked: !reviewing || unchanged,
    })
}

/// The name an attempt is lost under when its cause is not the model's.
/// Refused commands are handled before grading, including after edits.
pub(super) fn lost_to(cause: &str, unchanged: bool) -> Option<&'static str> {
    match cause {
        "setup" if unchanged => Some("setup"),
        "limit" | "provider" if unchanged => Some("provider"),
        _ => None,
    }
}

/// Why the harness lost an attempt, in words.
pub(super) fn lost(harness: &str, out: &RunOutcome) -> String {
    match harness {
        "stopped" => "stopped from outside".into(),
        "launch" => "the program did not start".into(),
        "browser" => "a browser or URL opener started".into(),
        "provider" => "the provider refused: rate limit, quota, sign-in or server error".into(),
        "tui" => "the program opened its interactive screen".into(),
        "timeout" => "no output before the time limit".into(),
        "test_cmd" => "the hidden checks pass but the visible test command fails".into(),
        "grader" => "the grader failed, see grader.error".into(),
        "permission" => "lost: refused command".into(),
        "setup" => "the program refused its options or its sign-in".into(),
        _ => format!("the program failed with exit code {}", out.exit_code),
    }
}

pub(super) struct Adapter<'a>(pub(super) &'a Path);

impl run::EventCollector for Adapter<'_> {
    fn poll(&mut self, _: &run::Observation) -> Vec<run::ExtensionEvent> {
        vec![]
    }
    fn output_tokens(&self) -> Option<u64> {
        let text = bounded(&self.0.join("usage.json")).ok()?;
        serde_json::from_str::<Value>(&text).ok()?["output_tokens"].as_u64()
    }
}

// Only the final output/resources/end records matter, even on long runs.
pub(super) fn telemetry(logs: &Path, id: &str) -> (Option<u64>, Option<f64>) {
    use io::{Seek, SeekFrom};
    let read = || -> Option<_> {
        let path = logs.join("actions.jsonl");
        let meta = path.symlink_metadata().ok()?;
        if !meta.is_file() {
            return None;
        }
        let mut f = fs::File::open(path).ok()?;
        f.seek(SeekFrom::Start(meta.len().saturating_sub(65536)))
            .ok()?;
        let mut buf = Vec::new();
        f.take(65536).read_to_end(&mut buf).ok()?;
        let mut lines = buf.split(|b| *b == b'\n').rev().filter(|s| !s.is_empty());
        let mut event = |kind: &str| {
            let v: Value = serde_json::from_slice(lines.next()?).ok()?;
            (v["run_id"] == id && v["type"] == kind).then_some(v)
        };
        let ms = event("end")?["duration_ms"].as_u64()?;
        event("resources")?;
        let output = event("output")?;
        let first = output["first_output_ms"].as_u64().filter(|n| *n <= ms);
        let speed = output["output_tokens"]
            .as_u64()
            .filter(|_| ms > 0)
            .map(|n| 1000. * n as f64 / ms as f64);
        Some((first, speed))
    };
    read().unwrap_or_default()
}

// SPDX-License-Identifier: BSD-3-Clause
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("aeon-t259-{}-{}", std::process::id(), name));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn aeon(dir: &Path, extra: &[&str], program: &[&str]) -> Command {
    let mut cmd = Command::new(binary("aeon"));
    cmd.arg("run")
        .args([
            "--agent", "fixture", "--task", "T259", "--run-id", "r1", "--log",
        ])
        .arg(dir)
        .args(extra)
        .arg("--")
        .arg(binary("fixture"))
        .args(program)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

fn actions(dir: &Path) -> String {
    fs::read_to_string(dir.join("actions.jsonl")).unwrap()
}

fn proc_starts(text: &str) -> usize {
    text.lines()
        .filter(|line| line.contains("\"type\":\"proc_start\""))
        .count()
}

fn exit_code_and_stdio_pass_through() {
    let dir = scratch("say");
    let log = dir.join("log");
    let output = aeon(&log, &["--timeout", "15"], &["say"]).output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(3),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stdout.contains("hello-from-fixture"), "{stdout}");
    assert!(stderr.contains("err-from-fixture"), "{stderr}");
    assert!(
        fs::read_to_string(log.join("stdout.log"))
            .unwrap()
            .contains("hello-from-fixture")
    );
    assert!(
        fs::read_to_string(log.join("stderr.log"))
            .unwrap()
            .contains("err-from-fixture")
    );
    let text = actions(&log);
    assert!(text.contains("\"type\":\"proc_start\""), "{text}");
    assert!(text.contains("\"type\":\"proc_exit\""), "{text}");
    assert!(text.contains("\"type\":\"end\""), "{text}");
    assert!(text.contains("\"exit_code\":3"), "{text}");
    assert_summary_matches(&log);
    let _ = fs::remove_dir_all(&dir);
}

fn every_descendant_is_in_the_log_and_the_summary_matches() {
    let dir = scratch("tree");
    let log = dir.join("log");
    let output = aeon(&log, &["--timeout", "20"], &["tree"])
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(3),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = actions(&log);
    assert!(text.contains("child a"), "{text}");
    assert!(text.contains("child b"), "{text}");
    assert!(proc_starts(&text) >= 3, "{text}");
    assert_summary_matches(&log);
    let _ = fs::remove_dir_all(&dir);
}

fn timeout_kills_the_tree() {
    let dir = scratch("hang");
    let log = dir.join("log");
    let mut child = aeon(&log, &["--timeout", "2"], &["hang", &dir.to_string_lossy()])
        .spawn()
        .unwrap();
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() > Duration::from_secs(20) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("aeon did not return");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(started.elapsed() < Duration::from_secs(20));
    assert_ne!(status.code(), Some(0));
    let parent = dir.join("parent.beat");
    let child_beat = dir.join("child.beat");
    assert!(parent.exists(), "parent never wrote a heartbeat");
    assert!(child_beat.exists(), "child never wrote a heartbeat");
    let parent_now = fs::read_to_string(&parent).unwrap();
    let child_now = fs::read_to_string(&child_beat).unwrap();
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(
        fs::read_to_string(&parent).unwrap(),
        parent_now,
        "parent still running"
    );
    assert_eq!(
        fs::read_to_string(&child_beat).unwrap(),
        child_now,
        "child still running"
    );
    let text = actions(&log);
    assert!(text.contains("hang-child"), "{text}");
    assert!(text.contains("\"timed_out\":true"), "{text}");
    let summary = summary_json(&log);
    assert!(summary.contains("\"timed_out\""), "{summary}");
    assert_summary_matches(&log);
    let _ = fs::remove_dir_all(&dir);
}

fn api_error_output_sets_the_flag_and_mixed_output_does_not() {
    let dir = scratch("api");
    let bad = dir.join("bad");
    let mixed = dir.join("mixed");
    let bad_out = aeon(&bad, &[], &["api-error"]).output().unwrap();
    assert!(
        bad_out.status.success(),
        "{}",
        String::from_utf8_lossy(&bad_out.stderr)
    );
    let bad_summary = summary_json(&bad);
    assert!(
        bad_summary.contains("all_model_calls_failed"),
        "{bad_summary}"
    );
    let mixed_out = aeon(&mixed, &[], &["mixed"]).output().unwrap();
    assert!(
        mixed_out.status.success(),
        "{}",
        String::from_utf8_lossy(&mixed_out.stderr)
    );
    let mixed_summary = summary_json(&mixed);
    assert!(
        !mixed_summary.contains("all_model_calls_failed"),
        "{mixed_summary}"
    );
    let _ = fs::remove_dir_all(&dir);
}

fn a_missing_command_exits_127() {
    let dir = scratch("missing");
    let log = dir.join("log");
    let output = Command::new(binary("aeon"))
        .args([
            "run", "--agent", "fixture", "--task", "T259", "--run-id", "r1", "--log",
        ])
        .arg(&log)
        .args(["--", "aeon-no-such-command"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(127));
    let text = actions(&log);
    assert!(text.contains("spawn_error"), "{text}");
    let _ = fs::remove_dir_all(&dir);
}

fn usage_is_exit_2() {
    let output = Command::new(binary("aeon")).arg("run").output().unwrap();
    assert_eq!(output.status.code(), Some(2));
}

fn summary_json(log: &Path) -> String {
    let output = Command::new(binary("aeon"))
        .args(["run", "--summary"])
        .arg(log)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn assert_summary_matches(log: &Path) {
    let text = actions(log);
    let summary = summary_json(log);
    let value: serde_like::Obj = serde_like::parse(&summary);
    assert_eq!(
        value.get_u64("process_count"),
        proc_starts(&text) as u64,
        "{summary}\n{text}"
    );
    let end = text
        .lines()
        .find(|line| line.contains("\"type\":\"end\""))
        .unwrap();
    let resources = text
        .lines()
        .rev()
        .find(|line| line.contains("\"type\":\"resources\""))
        .unwrap();
    assert_eq!(value.get_i64("exit_code"), field_i64(end, "exit_code"));
    assert_eq!(value.get_u64("duration_ms"), field_u64(end, "duration_ms"));
    let totals = value.child("totals");
    assert_eq!(totals.get_u64("cpu_ms"), field_u64(resources, "cpu_ms"));
    assert_eq!(
        totals.get_u64("peak_memory"),
        field_u64(resources, "peak_memory")
    );
    assert_eq!(totals.get_u64("io_bytes"), field_u64(resources, "io_bytes"));
}

fn field_u64(line: &str, key: &str) -> u64 {
    field(line, key).parse().unwrap()
}

fn field_i64(line: &str, key: &str) -> i64 {
    field(line, key).parse().unwrap()
}

fn field<'a>(line: &'a str, key: &str) -> &'a str {
    let needle = format!("\"{key}\":");
    let rest = line
        .split(&needle)
        .nth(1)
        .unwrap_or_else(|| panic!("{key} in {line}"));
    let end = rest.find([',', '}']).unwrap();
    &rest[..end]
}

/// A few object reads so the test does not depend on the library parser.
mod serde_like {
    use std::collections::BTreeMap;

    pub struct Obj(BTreeMap<String, Node>);

    #[derive(Clone)]
    enum Node {
        Num(i64),
        Obj(BTreeMap<String, Node>),
        Other,
    }

    impl Obj {
        pub fn get_u64(&self, key: &str) -> u64 {
            match self.0.get(key) {
                Some(Node::Num(n)) => *n as u64,
                _ => panic!("missing {key}"),
            }
        }
        pub fn get_i64(&self, key: &str) -> i64 {
            match self.0.get(key) {
                Some(Node::Num(n)) => *n,
                _ => panic!("missing {key}"),
            }
        }
        pub fn child(&self, key: &str) -> Obj {
            match self.0.get(key) {
                Some(Node::Obj(map)) => Obj(map.clone()),
                _ => panic!("missing {key}"),
            }
        }
    }

    pub fn parse(input: &str) -> Obj {
        let mut parser = Parser {
            s: input.as_bytes(),
            i: 0,
        };
        match parser.value() {
            Node::Obj(map) => Obj(map),
            _ => panic!("summary is not an object"),
        }
    }

    struct Parser<'a> {
        s: &'a [u8],
        i: usize,
    }

    impl<'a> Parser<'a> {
        fn value(&mut self) -> Node {
            self.skip();
            match self.s[self.i] {
                b'{' => self.object(),
                b'[' => {
                    self.skip_array();
                    Node::Other
                }
                b'"' => {
                    self.string();
                    Node::Other
                }
                b'-' | b'0'..=b'9' => self.number(),
                _ => {
                    self.skip_literal();
                    Node::Other
                }
            }
        }
        fn object(&mut self) -> Node {
            self.i += 1;
            let mut map = BTreeMap::new();
            self.skip();
            if self.s[self.i] == b'}' {
                self.i += 1;
                return Node::Obj(map);
            }
            loop {
                self.skip();
                let key = self.string();
                self.skip();
                self.i += 1; // colon
                map.insert(key, self.value());
                self.skip();
                if self.s[self.i] == b'}' {
                    self.i += 1;
                    break;
                }
                self.i += 1; // comma
            }
            Node::Obj(map)
        }
        fn string(&mut self) -> String {
            self.i += 1;
            let mut out = String::new();
            while self.s[self.i] != b'"' {
                if self.s[self.i] == b'\\' {
                    self.i += 1;
                }
                out.push(self.s[self.i] as char);
                self.i += 1;
            }
            self.i += 1;
            out
        }
        fn number(&mut self) -> Node {
            let start = self.i;
            if self.s[self.i] == b'-' {
                self.i += 1;
            }
            while self.i < self.s.len() && self.s[self.i].is_ascii_digit() {
                self.i += 1;
            }
            let text = std::str::from_utf8(&self.s[start..self.i]).unwrap();
            Node::Num(text.parse().unwrap())
        }
        fn skip_array(&mut self) {
            let mut depth = 0_i32;
            loop {
                match self.s[self.i] {
                    b'[' => depth += 1,
                    b']' => {
                        depth -= 1;
                        self.i += 1;
                        if depth == 0 {
                            break;
                        }
                        continue;
                    }
                    b'"' => {
                        self.string();
                        continue;
                    }
                    _ => {}
                }
                self.i += 1;
            }
        }
        fn skip_literal(&mut self) {
            while self.i < self.s.len() && self.s[self.i].is_ascii_alphabetic() {
                self.i += 1;
            }
        }
        fn skip(&mut self) {
            while self.i < self.s.len() && self.s[self.i].is_ascii_whitespace() {
                self.i += 1;
            }
        }
    }
}

fn supervise(root: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(binary("aeon"));
    cmd.args(args).arg("--root").arg(root);
    cmd
}

fn stop_ends_tree_and_records_request() {
    let dir = scratch("stop");
    let log = dir.join("log");
    let mut child = aeon(
        &log,
        &["--timeout", "10"],
        &["hang", &dir.to_string_lossy()],
    )
    .spawn()
    .unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    while !dir.join("child.beat").exists() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
    }
    let result = supervise(&dir, &["stop", "r1"]).output().unwrap();
    let status = child.wait().unwrap();
    assert!(result.status.success(), "{:?}", result.stderr);
    assert!(!status.success());
    let text = actions(&log);
    assert!(text.contains(r#""type":"stop","run_id":"r1""#), "{text}");
    assert!(
        text.contains(r#""timed_out":false,"stopped":true"#),
        "{text}"
    );
    let beats = || ["child.beat", "parent.beat"].map(|f| fs::read(dir.join(f)).unwrap());
    let final_beats = beats();
    std::thread::sleep(Duration::from_millis(550));
    assert_eq!(beats(), final_beats);
    assert!(
        !supervise(&dir, &["stop", "r1"])
            .output()
            .unwrap()
            .status
            .success()
    );
    fs::remove_dir_all(dir).unwrap();
}

fn binary(name: &str) -> PathBuf {
    std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}
fn main() {
    exit_code_and_stdio_pass_through();
    every_descendant_is_in_the_log_and_the_summary_matches();
    timeout_kills_the_tree();
    api_error_output_sets_the_flag_and_mixed_output_does_not();
    a_missing_command_exits_127();
    usage_is_exit_2();
    stop_ends_tree_and_records_request();
}

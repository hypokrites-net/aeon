// SPDX-License-Identifier: BSD-3-Clause
//! Every secret here is made up, and put together at run time so that no
//! scanner takes one for real.
use super::*;
use std::time::{Duration, Instant};

#[test]
fn secrets_are_blanked_and_the_rest_is_kept() {
    for (text, want) in [
        (
            "OPENAI_API_KEY=abc123 is wrong",
            "OPENAI_API_KEY=[redacted] is wrong",
        ),
        ("Authorization: Bearer abc.def", "Authorization: [redacted]"),
        ("got Bearer abc", "got Bearer [redacted]"),
        (
            r#"{"access_token": "a b\"c", "n": 1}"#,
            r#"{"access_token": "[redacted]", "n": 1}"#,
        ),
        ("password: hunter2 refused", "password: [redacted] refused"),
        (
            "tool --api-key abc --model m",
            "tool --api-key [redacted] --model m",
        ),
        ("key sk-or-v1-9f8e7d refused", "key [redacted] refused"),
        ("https://me:pw@host/x", "https://[redacted]@host/x"),
        (
            "https://host/x?token=abc&n=1",
            "https://host/x?token=[redacted]&n=1",
        ),
        (
            "found AbCdEfGhIjKlMnOp12345678 here",
            "found [redacted] here",
        ),
        ("x=AbCdEfGhIjKlMnOp12345678", "x=[redacted]"),
    ] {
        assert_eq!(blank(text), want);
    }
    for kept in [
        "error: invalid model selection (--model \"gemini-4-neon-medium\" --effort \"high\")",
        "jetski: no output produced — a tool required the \"command\" permission",
        "commit 0123456789abcdef0123456789abcdef01234567",
        "run e1ec5bcc-564b-43e0-957f-db4fd42735a5 in C:/work/T1802/src/main.rs",
        "12000 tokens used",
        "",
    ] {
        assert_eq!(blank(kept), kept);
    }
    let pem = "a\n-----BEGIN PRIVATE KEY-----\nabc\ndef\n-----END PRIVATE KEY-----\nb\n";
    assert!(!blank(pem).contains("abc") && blank(pem).ends_with("\nb\n"));
}

#[test]
fn a_command_hides_the_word_after_a_secret_flag() {
    let got = args(&[
        "tool",
        "--auth-token",
        "abc",
        "--token=xyz",
        "-p",
        "K_SECRET=1 go",
    ]);
    assert_eq!(
        got,
        [
            "tool",
            "--auth-token",
            "[redacted]",
            "--token=[redacted]",
            "-p",
            "K_SECRET=[redacted] go"
        ]
    );
    assert_eq!(
        args(&["t", "--no-key", "--model", "m"]),
        ["t", "--no-key", "--model", "m"]
    );
}

#[test]
fn a_tail_never_starts_inside_a_secret() {
    let text = format!("{}\nTOKEN={}\nlast\n", "x".repeat(50), "s3cr3t".repeat(20));
    for max in 1..80 {
        let got = tail(text.as_bytes(), max);
        assert!(
            !got.contains("s3cr") && !got.contains("cr3t"),
            "{max}: {got}"
        );
        assert!(got.len() <= max.max(60), "{max}: {got}");
    }
    assert_eq!(tail(text.as_bytes(), 6), "last\n");
    assert_eq!(tail(b"short", 2048), "short");
    assert_eq!(tail("é".repeat(10).as_bytes(), 3), "é");
}

/// `prefix` and `n` made-up letters and digits.
fn key(prefix: &str, n: usize) -> String {
    let body = "q7Wm2Zx9Lk4Rt8Vb3Ny6".chars().cycle().take(n);
    prefix.chars().chain(body).collect()
}

fn with(known: Known, pieces: &[&[u8]]) -> Vec<u8> {
    let mut stream = Stream::new(Arc::new(known));
    let mut out = Vec::new();
    for p in pieces {
        stream.feed(p, &mut out);
    }
    stream.finish(&mut out);
    out
}

#[test]
fn the_keys_of_common_providers_are_known_by_their_start() {
    for prefix in [
        "sk-",
        "sk-ant-",
        "sk-proj-",
        "ghp_",
        "gho_",
        "github_pat_",
        "glpat-",
        "xai-",
        "gsk_",
        "hf_",
        "npm_",
        "xoxb-",
        "xoxe.",
        "AIza",
        "ya29.",
        "SG.",
        "dckr_pat_",
        "shpat_",
        "sbp_",
        "whsec_",
        "nvapi-",
        "pplx-",
        "hvs.",
        "ATATT3",
        "GOCSPX-",
        "glsa_",
        "lin_api_",
    ] {
        let secret = key(prefix, 20);
        for (before, after) in [
            ("", ""),
            ("got ", " here"),
            ("(", ")."),
            ("a/", "?b"),
            ("\\n", "\\n"),
        ] {
            let got = blank(&format!("{before}{secret}{after}"));
            assert!(
                !got.contains("q7Wm") && got.contains(HIDDEN),
                "{prefix}: {got}"
            );
            assert!(got.ends_with(after), "{prefix}: {got}");
        }
    }
    let aws = format!("AKIA{}", "Q7WM2ZX9LK4RT8VB");
    assert_eq!(blank(&format!("id {aws}.")), format!("id {HIDDEN}"));
    let jwt = format!("{}.{}.{}", key("eyJ", 17), key("eyJ", 40), key("", 43));
    assert_eq!(blank(&format!("jwt {jwt} ok")), "jwt [redacted] ok");
}

#[test]
fn headers_names_and_addresses_hide_their_value() {
    for (text, want) in [
        ("Authorization: Basic cTpw", "Authorization: [redacted]"),
        (
            "< authorization: ApiKey abc def",
            "< authorization: [redacted] def",
        ),
        (
            "Authorization: Digest username=\"me\", response=\"0a1b\"",
            "Authorization: [redacted]",
        ),
        (
            "curl -H \"Authorization: Bearer abc\" https://host/x",
            "curl -H \"Authorization: [redacted]\" https://host/x",
        ),
        (
            "curl -H 'Authorization: Digest a=\"b\", c=\"d\"' https://host",
            "curl -H 'Authorization: [redacted]' https://host",
        ),
        (
            "Proxy-Authorization: Bearer abc\r",
            "Proxy-Authorization: [redacted]\r",
        ),
        ("Cookie: sid=abc; theme=dark", "Cookie: [redacted]"),
        (
            "Set-Cookie: sid=abc; Path=/; Secure",
            "Set-Cookie: [redacted]",
        ),
        ("X-Api-Key: abc", "X-Api-Key: [redacted]"),
        (
            "export DB_PASSWORD='a b' x",
            "export DB_PASSWORD='[redacted]' x",
        ),
        ("DB_PASS=abc", "DB_PASS=[redacted]"),
        ("dir/API_KEY=abc", "dir/API_KEY=[redacted]"),
        ("apiKey: abc, n: 1", "apiKey: [redacted], n: 1"),
        ("password => 'abc'", "password => '[redacted]'"),
        (
            "client_secret := \"abc\"",
            "client_secret := \"[redacted]\"",
        ),
        (
            "AccountKey=ab/cd==;Suffix=x",
            "AccountKey=[redacted];Suffix=x",
        ),
        (
            "postgres://me:p#w@db:5432/x",
            "postgres://[redacted]@db:5432/x",
        ),
        (
            "curl -u me:abc https://host",
            "curl -u me:[redacted] https://host",
        ),
        // In JSON, also in JSON inside of JSON, which stays JSON.
        (
            r#"{"t":"API_KEY=abc\nnext line","password":"a\\\"b"}"#,
            r#"{"t":"API_KEY=[redacted]\nnext line","password":"[redacted]"}"#,
        ),
        (
            r#"{"t":"{\"api_key\": \"a\\\"bc\", \"n\": 1}"}"#,
            r#"{"t":"{\"api_key\": \"[redacted]\", \"n\": 1}"}"#,
        ),
        (
            r#"{"t":"GET /\r\nAuthorization: Digest a=\"b\", c=\"d\"\r\nHost: h"}"#,
            r#"{"t":"GET /\r\nAuthorization: [redacted]\r\nHost: h"}"#,
        ),
        (
            r#"{"t":"Cookie: a=b; c=\"d\"\r\nx: y","n":1}"#,
            r#"{"t":"Cookie: [redacted]\r\nx: y","n":1}"#,
        ),
        (
            r#"{"t":"Cookie: a=b; c=d","n":1}"#,
            r#"{"t":"Cookie: [redacted]","n":1}"#,
        ),
    ] {
        assert_eq!(blank(text), want);
        assert_eq!(blank(want), want, "blanked twice");
    }
}

#[test]
fn hashes_names_paths_and_code_are_kept() {
    let hex = "0123456789abcdef".repeat(8);
    let mut kept: Vec<String> = [32, 40, 56, 64, 96, 128]
        .iter()
        .map(|n| format!("hash {} ok", &hex[..*n]))
        .collect();
    kept.push(format!("\"integrity\": \"sha512-{}==\"", key("", 86)));
    kept.push(format!("SHA256:{} me@host", key("", 43)));
    kept.push(format!("{{\"id\":\"{}\"}}", key("toolu_01", 22)));
    kept.push(format!("{{\"id\":\"{}\"}}", key("msg_01", 22)));
    kept.extend(
        [
            "run e1ec5bcc-564b-43e0-957f-db4fd42735a5",
            "C:\\Users\\me\\new_folder\\AppData\\Local\\Temp\\build-7f3a.log",
            "/home/me/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/sk-learn-1.2.3",
            "class AbstractSingletonProxyFactoryBean2 extends TestUtf8",
            "features = [\"Win32_System_Diagnostics_Etw\", \"Win32_System_LibraryLoader\"]",
            "\"FAIL_TO_PASS\": \"test_a\", key = \"site.account.a-1.last\"",
            "monkey: banana1 turkey=8pounds hotkey: ctrl9999",
            "sorted(rows, key=len) and sorted(rows, key=lambda r: r[1])",
            "\"key\": \"Enter\", \"auth\": \"oauth\", \"token\": null, \"password\": true",
            "{\"auth\": {\"type\": \"none\"}, \"max_token\": 5, \"api_key\": 5}",
            "let token = self.next_token(); let key = map.get(name);",
            "fn login(password: &str, token: String)",
            "password = args.password",
            "password: required",
            "the token: expired",
            "API_KEY=$API_KEY TOKEN=${TOKEN} SECRET=<secret> PASSWORD=***",
            "Bearer tokens are sent; the bearer of news",
            "Authorization: header missing",
            "PWD=/home/me/project OLDPWD=/home/me",
            "ssh://git@github.com/a/b https://host/a@b https://host?mail=me@host",
            "https://x-access-token:$TOKEN@github.com/a/b",
            "docker run -u 1000:1000 image",
            "use Token::Eof; secrets::blank(x)",
            "hf_transfer sk_buff_head npm_config_cache pk_constraint",
            "primary_key=id42abcdefg public_key: abc12345",
            "if text.contains(\"-----BEGIN PRIVATE KEY-----\") {",
            "caf\u{e9} \u{1f600} \u{4f60}\u{597d}",
        ]
        .map(String::from),
    );
    for text in &kept {
        assert_eq!(&blank(text), text);
    }
}

/// Lines of all kinds, with a word that must never come out.
fn output() -> String {
    let pem = |label: &str| {
        format!(
            "-----BEGIN {label}-----\n{}\n{}\nq7Wm==\n-----END {label}-----\n",
            key("", 64),
            key("", 64)
        )
    };
    format!(
        "start\r\n{}after\n{}{{\"t\":\"{}\"}}\n\u{1b}[1mkey\u{1b}[0m {}\nTOKEN=q7Wm\n\
         a \u{1b}[31mAPI_\u{1b}[32mKEY=q7\u{1b}[33mWm\u{1b}[0m b\n\
         https://me:q7Wm@host/x\n{{\"password\": \"q7Wm \\\" q7Wm\"}}\nlast \u{e9}",
        pem("RSA PRIVATE KEY"),
        pem("PGP PRIVATE KEY BLOCK"),
        pem("PRIVATE KEY").replace('\n', "\\n"),
        key("ghp_", 30),
    )
}

#[test]
fn a_secret_is_found_wherever_the_output_is_split() {
    let text = output();
    let whole = with(Known::default(), &[text.as_bytes()]);
    let shown = String::from_utf8(whole.clone()).unwrap();
    assert!(!shown.contains("q7") && !shown.contains("Wm"), "{shown}");
    for kept in [
        "start\r\n",
        "\nafter\n",
        "-----END RSA PRIVATE KEY-----\n",
        "\n{\"t\":\"-----BEGIN PRIVATE KEY-----[redacted]-----END PRIVATE KEY-----\\n\"}\n",
        "\u{1b}[1mkey\u{1b}[0m [redacted]\n",
        "a \u{1b}[31mAPI_\u{1b}[32mKEY=[redacted]\u{1b}[33m\u{1b}[0m b\n",
        "https://[redacted]@host/x\n",
        "\nlast \u{e9}",
    ] {
        assert!(shown.contains(kept), "{kept:?} in {shown}");
    }
    let bytes = text.as_bytes();
    for at in 0..bytes.len() {
        assert_eq!(
            with(Known::default(), &[&bytes[..at], &bytes[at..]]),
            whole,
            "{at}"
        );
    }
    let single: Vec<&[u8]> = bytes.chunks(1).collect();
    assert_eq!(with(Known::default(), &single), whole);
}

#[test]
fn colours_inside_a_secret_or_its_name_do_not_hide_it() {
    for (on, off) in [("\u{1b}[31m", "\u{1b}[0m"), ("\\u001b[31m", "\\u001b[0m")] {
        let split = format!("{}{on}{}{off} x", key("gh", 0), key("p_", 30));
        assert_eq!(blank(&split), format!("{HIDDEN}{on}{off} x"));
        let named = format!("PASS{on}WORD=abc{off} x");
        assert_eq!(blank(&named), format!("PASS{on}WORD={HIDDEN}{off} x"));
    }
}

#[test]
fn what_went_on_early_still_counts_for_the_rest_of_the_line() {
    // Any pause may let the first part go: the rest is hidden all the same.
    for text in [
        "x TOKEN=q7Wm2Zx9 y\n".to_owned(),
        format!("x {} y\n", key("ghp_", 30)),
        "x Authorization: Bearer q7Wm2Zx9 y\n".into(),
        "{\"password\": \"q7Wm2Zx9 q7Wm\"} y\n".into(),
        "x \u{1b}[31mTOKEN=\u{1b}[32mq7Wm2Zx9\u{1b}[0m y\n".into(),
    ] {
        for at in 0..text.len() {
            let mut stream = Stream::new(Arc::default());
            let mut out = Vec::new();
            stream.feed(&text.as_bytes()[..at], &mut out);
            stream.release(true, &mut out);
            // A colour code goes on whole.
            let code = text[..at]
                .rfind('\u{1b}')
                .is_some_and(|i| !text[i..at].contains('m'));
            assert_eq!(stream.waits(), code, "{at}");
            let early = out.len();
            stream.feed(&text.as_bytes()[at..], &mut out);
            stream.finish(&mut out);
            let shown = String::from_utf8(out).unwrap();
            // Of a key that starts like a word, that start may be out.
            let tail = shown[early..].replace(HIDDEN, "");
            assert!(
                !tail.contains("Wm") && !tail.contains("Zx9"),
                "{at}: {shown}"
            );
            assert!(shown.ends_with(" y\n"), "{at}: {shown}");
            assert!(shown.matches(HIDDEN).count() <= 1, "{at}: {shown}");
        }
    }
}

#[test]
fn an_output_without_a_secret_stays_the_same_to_the_byte() {
    let mut bytes = Vec::new();
    let mut n = 1_u32;
    for _ in 0..200_000 {
        n = n.wrapping_mul(1_103_515_245).wrapping_add(12345);
        // Everything but letters: no word, so no secret.
        let b = (n >> 16) as u8;
        bytes.push(if b.is_ascii_alphanumeric() { b' ' } else { b });
    }
    bytes.extend_from_slice(b"\xff\xfe\r\n\n\r\r\n\0caf\xe9 \xc3");
    for size in [1, 7, 4096, 1 << 20] {
        let pieces: Vec<&[u8]> = bytes.chunks(size).collect();
        assert!(with(Known::default(), &pieces) == bytes, "{size}");
    }
    let text = [&b"\xff\xfe TOKEN="[..], b"abc \xff\n"].concat();
    assert_eq!(blank_bytes(&text), b"\xff\xfe TOKEN=[redacted] \xff\n");
}

#[test]
fn a_line_without_end_is_kept_in_part_only() {
    let word = "word ".repeat(50_000);
    let secrets = [
        format!("{word}TOKEN=q7Wm {word}"),
        format!("{word}{} {word}", key("ghp_", 40)),
        // Longer than what is kept.
        format!("{word}password=\"{}\" {word}", "q7Wm ".repeat(40_000)),
        format!("{word}TOKEN={} {word}", "q7Wm".repeat(40_000)),
        format!("{word}Cookie: a={}", "q7Wm; ".repeat(40_000)),
        format!(
            "{{\"t\":\"-----BEGIN PRIVATE KEY-----\\n{}\\n-----END PRIVATE KEY-----\"}}",
            key("", 64).repeat(2000)
        ),
    ];
    for text in &secrets {
        for size in [1000, 8192, 1 << 20] {
            let mut stream = Stream::new(Arc::default());
            let mut out = Vec::new();
            for piece in text.as_bytes().chunks(size) {
                stream.feed(piece, &mut out);
                assert!(stream.kept() <= 128 * 1024);
            }
            stream.finish(&mut out);
            let shown = String::from_utf8(out).unwrap();
            assert!(!shown.contains("q7") && !shown.contains("Wm"), "{size}");
            assert_eq!(shown.matches(HIDDEN).count(), 1, "{size}");
            assert_eq!(stream.count, 1);
        }
    }
    // One long word, and long text of words, are no secret.
    for text in ["a".repeat(300_000), word] {
        assert!(blank(&text) == text);
    }
}

#[test]
fn a_mentioned_key_marker_hides_no_more_than_a_little() {
    let start = "-----BEGIN PRIVATE KEY-----\n";
    let text = format!("{start}and then the prose goes on\nmore\n");
    assert_eq!(blank(&text), text);
    let text = format!("{start}{}end\n", "a\n".repeat(2000));
    assert!(blank(&text).ends_with("a\nend\n"));
}

#[test]
fn values_of_the_environment_are_hidden_wherever_they_stand() {
    let vars = |list: &[(&str, &str)]| {
        Known::from(list.iter().map(|(n, v)| (n.to_string(), v.to_string())))
    };
    let known = || {
        vars(&[
            ("SOME_API_KEY", "swordfish"),
            ("SOME_SECRET", "sword\"and\\shield"),
            ("DATABASE_URL", "postgres://me:open sesame@db/x"),
            ("HOME", "/home/me"),
            ("PWD", "/home/me/work"),
            ("SSH_KEY", "/home/me/.ssh/id"),
            ("USE_TOKEN", "true"),
            ("SHORT_TOKEN", "abc"),
            ("GREETING", "good morning"),
        ])
    };
    // Where a shell stands is no secret, whatever its folder is called.
    let folder = format!("C:\\work\\{}", key("", 30));
    let known_folder = vars(&[("PWD", &folder), ("OLDPWD", &folder)]);
    assert!(known_folder.values.is_empty());
    let text = "xswordfishx swordfish1 sword\"and\\shield {\"a\":\"sword\\\"and\\\\shield\"} \
                open sesame /home/me/work /home/me/.ssh/id true abc good morning";
    let want = "x[redacted]x [redacted]1 [redacted] {\"a\":\"[redacted]\"} \
                [redacted] /home/me/work /home/me/.ssh/id true abc good morning";
    for size in [1, 5, 1000] {
        let pieces: Vec<&[u8]> = text.as_bytes().chunks(size).collect();
        assert_eq!(String::from_utf8(with(known(), &pieces)).unwrap(), want);
    }
    // Also in a line that goes on in parts.
    for pad in 65_400..65_560 {
        let line = format!("{}swordfish ", " ".repeat(pad)).repeat(2);
        let got = with(known(), &[line.as_bytes()]);
        assert!(!String::from_utf8(got).unwrap().contains("fish"), "{pad}");
    }
}

#[test]
fn blanked_json_stays_json() {
    let values = [
        "TOKEN=abc",
        "\"abc\"",
        "a\\b\"c",
        "password: \"x y\"",
        "Cookie: a=b; c=\"d\"\r\nx: y",
        "Authorization: Digest a=\"b\", c='d'",
        "https://me:pw\"@host",
        "'",
        "\\",
        "API_KEY='",
        "TOKEN=",
        "-----BEGIN PRIVATE KEY-----\nabcdefgh\n",
        "token=\\",
        "\u{1b}[31mTOKEN=\u{1b}[0mabc\"",
        "curl -u me:pw\\",
        "secret:\t\\\"",
        "{\"api_key\": \"a\"}",
        "Bearer abc\\n",
    ];
    for a in values {
        for b in values {
            for name in ["text", "password", "key", "authorization", "cookie"] {
                let inner = serde_json::json!({name: a, "x": [b, format!("{a}{b}")], "n": 1});
                let doc = serde_json::json!({"t": inner.to_string(), "d": inner});
                let got = blank(&doc.to_string());
                let back: serde_json::Value =
                    serde_json::from_str(&got).unwrap_or_else(|e| panic!("{e}: {doc}\n{got}"));
                assert_eq!(back["d"]["n"], 1);
                assert_eq!(blank(&got), got);
            }
        }
    }
}

/// A pipe that gives its pieces with a pause after each.
struct Slow(Vec<(&'static str, u64)>);
impl Read for Slow {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.0.is_empty() {
            return Ok(0);
        }
        let (text, pause) = self.0.remove(0);
        std::thread::sleep(Duration::from_millis(pause));
        buf[..text.len()].copy_from_slice(text.as_bytes());
        Ok(text.len())
    }
}

#[test]
fn an_unfinished_line_waits_no_longer_than_a_moment() {
    let (tell, told) = std::sync::mpsc::channel();
    let start = Instant::now();
    let from = Slow(vec![("name? TOKEN=ab", 0), ("cd x\nend", 3000)]);
    let thread = pipe(from, Arc::default(), move |raw, clean, last| {
        let text = |b: &[u8]| String::from_utf8(b.to_vec()).unwrap();
        tell.send((text(raw), text(clean), last)).unwrap();
    });
    let next = || {
        let (raw, clean, last) = told.recv().unwrap();
        (raw, clean, last)
    };
    let seen = |raw: &str, clean: &str, last| (raw.to_owned(), clean.to_owned(), last);
    // What came is told at once, what can be kept a moment later.
    assert_eq!(next(), seen("name? TOKEN=ab", "", false));
    assert_eq!(next(), seen("", "name? TOKEN=[redacted]", false));
    assert!(start.elapsed() < Duration::from_millis(2500));
    assert_eq!(next(), seen("cd x\nend", " x\n", false));
    assert_eq!(next(), seen("", "end", true));
    thread.join().unwrap();
}

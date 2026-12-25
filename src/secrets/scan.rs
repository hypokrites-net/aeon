// SPDX-License-Identifier: BSD-3-Clause
//! Where the secrets of one line are. This is the one list of what counts as
//! a secret: names whose value is hidden, what well-known keys start with,
//! and strings that read as a key though nothing names them.
//!
//! It works on bytes and looks at each only a few times; every range it finds
//! starts and ends beside an ASCII byte, so text stays text.
use super::HIDDEN;
use std::ops::Range;

/// What the well-known kinds of keys start with. Six more characters make one.
const PREFIXES: &[&str] = &[
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "gldt-",
    "glrt-",
    "glptt-",
    "glcbt-",
    "glsoat-",
    "glsa_",
    "glc_",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "xoxs-",
    "xoxc-",
    "xoxd-",
    "xoxe-",
    "xoxe.",
    "xoxr-",
    "xapp-",
    "AIza",
    "GOCSPX-",
    "ya29.",
    "eyJ",
    "dop_v1_",
    "doo_v1_",
    "dor_v1_",
    "dckr_pat_",
    "shpat_",
    "shpss_",
    "shpca_",
    "shppa_",
    "sq0atp-",
    "sq0csp-",
    "sntrys_",
    "sntryu_",
    "whsec_",
    "lin_api_",
    "rubygems_",
    "nvapi-",
    "pplx-",
    "tvly-",
    "csk-",
    "tgp_v1_",
    "sbp_",
    "sb_secret_",
    "hvs.",
    "hvb.",
    "ATATT3",
    "ATCTT3",
    "AGE-SECRET-KEY-",
    "AEON-READER-KEY-",
    "PMAK-",
    "NRAK-",
];

/// These also start ordinary names (`sk-learn-1.2`, `hf_transfer`): what
/// follows has to read as a key.
const LIKELY: &[&str] = &[
    "sk-", "sk_", "pk_", "rk_", "gsk_", "xai-", "hf_", "npm_", "pypi-", "r8_", "fw_", "SG.",
    "dapi", "ntn_",
];

/// AWS key IDs: these and sixteen capitals or digits.
const AWS: &[&str] = &["AKIA", "ASIA", "ABIA", "ACCA"];

/// IDs and hashes that look random and give no access.
const HARMLESS: &[&str] = &[
    "toolu_",
    "srvtoolu_",
    "msg_",
    "req_",
    "call_",
    "chatcmpl-",
    "resp_",
    "item_",
    "thread_",
    "sha1-",
    "sha256-",
    "sha384-",
    "sha512-",
];
/// The same by what stands before them.
const HARMLESS_AFTER: &[&str] = &["SHA256:", "sha256:", "sha512:", "MD5:", "h1:", "base64,"];

/// What the name of a secret ends with, whatever stands before it.
const NAMES: &[&str] = &[
    "token",
    "secret",
    "password",
    "passwd",
    "passphrase",
    "pwd",
    "credential",
    "credentials",
];
/// A `..._token` or `..._key` of these is no secret.
const NOT_TOKENS: &[&str] = &[
    "next", "page", "input", "output", "max", "eos", "bos", "pad", "unk", "mask", "stop", "prev",
    "current", "last", "first", "per", "end", "start",
];
const NOT_KEYS: &[&str] = &[
    "public",
    "primary",
    "foreign",
    "cache",
    "sort",
    "partition",
    "hot",
    "object",
    "map",
    "row",
    "column",
    "index",
    "natural",
    "composite",
    "unique",
    "lookup",
    "registry",
    "shortcut",
    "dict",
    "json",
    "idempotency",
    "group",
    "order",
    "routing",
    "arrow",
    "shift",
    "metric",
    "event",
];
/// `apikey` names a secret, `monkey` does not.
const GLUED: &[&str] = &[
    "api",
    "auth",
    "access",
    "secret",
    "private",
    "ssh",
    "encryption",
    "signing",
    "master",
    "account",
    "license",
    "service",
    "client",
    "deploy",
];

/// Values that say something about a secret and are none.
const ORDINARY: &[&str] = &[
    "",
    "true",
    "false",
    "null",
    "none",
    "nil",
    "undefined",
    "string",
    "str",
    "&str",
    "bytes",
    "int",
    "bool",
    "any",
    "number",
    "optional",
    "required",
    "missing",
    "invalid",
    "expired",
    "denied",
    "incorrect",
    "wrong",
    "unset",
    "set",
    "empty",
    "hidden",
    "redacted",
    "default",
    "enabled",
    "disabled",
    "not",
    "is",
    "was",
    "of",
    "to",
    "for",
    "from",
    "in",
    "and",
    "or",
    "with",
    "the",
    "a",
    "header",
    "headers",
    "token",
    "tokens",
    "auth",
    "bearer",
    "basic",
    "authentication",
    "authorization",
    "scheme",
    "format",
];

const TOKEN: u8 = 1;
const NAME: u8 = 2;
const SPACE: u8 = 4;
/// A prefix of the lists above starts with it.
const FIRST: u8 = 8;
/// The name of a secret can end with it.
const LAST: u8 = 16;
/// Outside a word it can mean something.
const SIGN: u8 = 32;

const fn first(mut class: [u8; 256], list: &[&str]) -> [u8; 256] {
    let mut i = 0;
    while i < list.len() {
        class[list[i].as_bytes()[0] as usize] |= FIRST;
        i += 1;
    }
    class
}

static CLASS: [u8; 256] = {
    let mut class = [0; 256];
    let mut b = 0;
    while b < 256 {
        let c = b as u8;
        if c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.') {
            class[b] = TOKEN | NAME;
        } else if matches!(c, b'+' | b'/' | b'=' | b'~' | b'%') {
            class[b] = TOKEN;
        } else if c.is_ascii_whitespace() {
            class[b] = SPACE;
        }
        if matches!(
            c | 0x20,
            b'y' | b'n' | b't' | b'd' | b'e' | b'l' | b's' | b'h' | b'g'
        ) {
            class[b] |= LAST;
        }
        if matches!(c, b':' | b'\\' | 0x1b) {
            class[b] |= SIGN;
        }
        b += 1;
    }
    first(first(first(class, PREFIXES), LIKELY), AWS)
};

fn is(b: u8, class: u8) -> bool {
    CLASS[b as usize] & class != 0
}

fn at(t: &[u8], i: usize) -> u8 {
    t.get(i).copied().unwrap_or(b' ')
}

/// How many backslashes start at `i`.
fn slashes(t: &[u8], i: usize) -> usize {
    t[i..].iter().take_while(|b| **b == b'\\').count()
}

fn spaces(t: &[u8], i: usize) -> usize {
    t[i.min(t.len())..]
        .iter()
        .take_while(|b| is(**b, SPACE))
        .count()
}

/// The length of a colour code or another terminal sequence at the start of
/// `t`, written as such or as JSON writes it; 0 when there is none.
pub(super) fn escape(t: &[u8]) -> usize {
    let head = if t.first() == Some(&0x1b) {
        1
    } else if [&b"\\u001b"[..], b"\\u001B", b"\\x1b"]
        .iter()
        .any(|e| t.starts_with(e))
    {
        if t[1] == b'u' { 6 } else { 4 }
    } else {
        return 0;
    };
    match t.get(head) {
        Some(b'[') => t[head + 1..]
            .iter()
            .take(64)
            .position(|b| (0x40..=0x7e).contains(b))
            .map_or(0, |n| head + n + 2),
        Some(b']') => {
            let body = &t[head + 1..t.len().min(head + 4096)];
            body.iter()
                .position(|b| matches!(b, 7 | 0x1b))
                .map_or(0, |n| head + n + 2 + usize::from(body[n] == 0x1b))
                .min(t.len())
        }
        Some(b'(' | b')') if head == 1 => 3.min(t.len()),
        Some(0x30..=0x7e) if head == 1 => 2,
        _ => 0,
    }
}

/// Where a secret ends that a cut line left open.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum End {
    /// A run of token characters.
    Word,
    /// To the next space or separator.
    Value {
        json: bool,
    },
    /// To the quote with at most as many backslashes before it.
    Quote {
        quote: u8,
        slashes: usize,
        json: bool,
    },
    /// The rest of the line, or of the text around it.
    Header {
        /// The quote in front, and how many backslashes it has.
        quote: Option<(u8, usize)>,
        json: bool,
    },
    /// To the end marker of a private key.
    Key,
    Line,
}

impl End {
    /// The end in `t` from `from` on, none when it is not in there.
    pub(super) fn find(self, t: &[u8], from: usize) -> Option<usize> {
        let mut i = from;
        match self {
            End::Line => return None,
            End::Word => {
                return t[from..]
                    .iter()
                    .position(|b| !is(*b, TOKEN))
                    .map(|n| from + n);
            }
            End::Value { json } => {
                while i < t.len() {
                    match t[i] {
                        b'"' | b'\'' | b'`' | b',' | b';' | b'&' | b')' | b'}' => return Some(i),
                        b if is(b, SPACE) => return Some(i),
                        b'\\' if json => {
                            let n = slashes(t, i);
                            if matches!(t.get(i + n), Some(b'"' | b'\'' | b'n' | b'r' | b't')) {
                                return Some(i);
                            }
                            i += n;
                        }
                        _ => i += 1,
                    }
                }
            }
            End::Quote {
                quote,
                slashes: level,
                json,
            } => {
                while i < t.len() {
                    let n = slashes(t, i);
                    let Some(&b) = t.get(i + n) else { break };
                    // In JSON the text around ends at its own quote.
                    let own = b == quote
                        && if level == 0 {
                            n.is_multiple_of(2)
                        } else {
                            n <= level
                        };
                    if own || json && b == b'"' && n.is_multiple_of(2) && (n == 0 || level == 0) {
                        return Some(if level == 0 { i + n } else { i });
                    }
                    i += n + 1;
                }
            }
            End::Header { quote, json } => {
                while i < t.len() {
                    let n = slashes(t, i);
                    let Some(&b) = t.get(i + n) else { break };
                    let own = quote.is_some_and(|(q, level)| {
                        b == q
                            && if level == 0 {
                                n.is_multiple_of(2)
                            } else {
                                n <= level
                            }
                    });
                    if own
                        || json
                            && (b == b'"' && n.is_multiple_of(2)
                                || n > 0 && matches!(b, b'n' | b'r'))
                    {
                        return Some(i);
                    }
                    i += n + 1;
                }
            }
            End::Key => {
                while i < t.len() {
                    if t[i..].starts_with(b"-----END") {
                        return Some(i);
                    }
                    let n = slashes(t, i);
                    if at(t, i + n) == b'"' {
                        return Some(i);
                    }
                    i += n.max(1);
                }
            }
        }
        None
    }
}

/// How surely a name says that its value is a secret.
#[derive(Clone, Copy, PartialEq)]
enum Level {
    /// The value is hidden unless it is an ordinary word or code.
    Strong,
    /// `key`, `auth` and `pass` alone: only what reads as a key is hidden.
    Weak,
    /// `Authorization`: a scheme and its value.
    Header,
    Cookie,
}

fn ends<'a>(list: &[&'a str], text: &str) -> Option<&'a str> {
    list.iter().copied().find(|n| text.ends_with(n))
}

fn level(name: &[u8]) -> Option<Level> {
    // Most names are told apart by their last three letters alone.
    let [.., a, b, c] = *name else { return None };
    if !matches!(
        &[a | 0x20, b | 0x20, c | 0x20],
        b"key"
            | b"ken"
            | b"ret"
            | b"ord"
            | b"swd"
            | b"ase"
            | b"pwd"
            | b"ial"
            | b"als"
            | b"ion"
            | b"ure"
            | b"uth"
            | b"kie"
            | b"ass"
            | b"sig"
    ) {
        return None;
    }
    let name = std::str::from_utf8(&name[name.len().saturating_sub(64)..]).ok()?;
    let lower = name.to_ascii_lowercase();
    if lower.ends_with("authorization") {
        return Some(Level::Header);
    }
    if let Some(n) = ends(NAMES, &lower) {
        let before = lower[..lower.len() - n.len()].trim_end_matches(['_', '-', '.']);
        let harmless = n == "token" && ends(NOT_TOKENS, before).is_some();
        return (!harmless).then_some(Level::Strong);
    }
    if lower.ends_with("-signature") && lower.starts_with("x-") {
        // A signed address gives access as long as it is valid.
        return Some(Level::Strong);
    }
    let n = ends(&["key", "auth", "cookie", "pass", "sig"], &lower)?;
    let start = name.len() - n.len();
    let before = &lower[..start];
    let apart = before.trim_end_matches(['_', '-', '.']);
    let own = apart.len() < before.len()
        || name.as_bytes()[start].is_ascii_uppercase()
            && name[..start].ends_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit());
    match n {
        _ if apart.is_empty() && n == "cookie" => Some(Level::Cookie),
        _ if apart.is_empty() => Some(Level::Weak),
        "key" if own => ends(NOT_KEYS, apart).is_none().then_some(Level::Strong),
        "key" => ends(GLUED, apart).map(|_| Level::Strong),
        "cookie" if own => Some(Level::Cookie),
        // `FAIL_TO_PASS` is no password.
        "pass"
            if own
                && !apart.ends_with("_to")
                && !name.contains(|c: char| c.is_ascii_lowercase()) =>
        {
            Some(Level::Strong)
        }
        _ if own => Some(Level::Weak),
        _ => None,
    }
}

/// Whether the name of an environment variable says that `value` is a secret
/// worth looking for: long enough not to hide ordinary text everywhere.
pub(super) fn telling(name: &str, value: &str) -> bool {
    let shown = ["PWD", "OLDPWD"]
        .iter()
        .any(|n| name.eq_ignore_ascii_case(n));
    value.len() >= 6
        && !shown
        && level(name.as_bytes()).is_some_and(|l| !kept(name.as_bytes(), value.as_bytes(), l, true))
}

/// Whether the word `value` after the flag `flag` of a command is a secret.
pub(super) fn follows(flag: &str, value: &str) -> bool {
    flag.starts_with('-')
        && !flag.contains(['=', ' '])
        && level(flag.as_bytes())
            .is_some_and(|l| !kept(flag.as_bytes(), value.as_bytes(), l, false))
}

fn is_path(v: &[u8]) -> bool {
    let rooted = match v {
        [d, b':', b'/' | b'\\', ..] => d.is_ascii_alphabetic(),
        [b'/', rest @ ..] => rest.contains(&b'/'),
        _ => [&b"./"[..], b"../", b"~/"].iter().any(|p| v.starts_with(p)),
    };
    rooted && !looks_secret(v, 0..v.len())
}

/// Whether the value `v` of a telling name is no secret: a word, a
/// placeholder, or code that names where the secret comes from.
fn kept(name: &[u8], v: &[u8], level: Level, quoted: bool) -> bool {
    let has = |f: fn(&u8) -> bool| v.iter().any(f);
    let ends = |n: &str| {
        name.len() >= n.len() && name[name.len() - n.len()..].eq_ignore_ascii_case(n.as_bytes())
    };
    if v.starts_with(HIDDEN.as_bytes()) {
        return true;
    }
    let trimmed = match v {
        [head @ .., b'.' | b':' | b'!' | b'?' | b']'] => head,
        _ => v,
    };
    if ORDINARY
        .iter()
        .any(|w| trimmed.eq_ignore_ascii_case(w.as_bytes()))
    {
        return true;
    }
    // `***`, `...`, `<token>`, `{token}`, `$TOKEN`, `${TOKEN}`, `%TOKEN%`.
    let variable = |b: &u8| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_';
    let placeholder = match v {
        [b'$', b'{' | b'(', ..] | [b'<', .., b'>'] | [b'{', ..] => true,
        [b'$', rest @ ..] => rest.iter().all(variable),
        [b'%', rest @ .., b'%'] => rest.iter().all(variable),
        _ => v.iter().all(|b| matches!(b, b'*' | b'.')),
    };
    if placeholder || ends("token") && v.iter().all(u8::is_ascii_digit) {
        return true;
    }
    if is_path(v) || ends("pwd") && v.starts_with(b"/") {
        return true;
    }
    let code = |b: &u8| b.is_ascii_alphanumeric() || b"_.:$&*!?>-".contains(b);
    let word = v.iter().take_while(|b| code(b)).count();
    if !quoted
        && word > 0
        && !v[0].is_ascii_digit()
        && matches!(v.get(word), Some(b'(' | b'[' | b'<'))
    {
        return true;
    }
    // `password = args.password`
    let part = has(|b| b"_.:$&-".contains(b)) || v.eq_ignore_ascii_case(name);
    if word == v.len() && part && !has(u8::is_ascii_digit) && self::level(v).is_some() {
        return true;
    }
    let path = has(|b| matches!(b, b'/' | b'\\' | b' ')) && level == Level::Weak;
    matches!(level, Level::Weak | Level::Cookie) && (path || !keylike(v))
}

/// What a telling name was found to hold.
struct Hit {
    range: Range<usize>,
    open: Option<End>,
}

fn hit(t: &[u8], start: usize, end: End, from: usize) -> Hit {
    let found = end.find(t, from);
    Hit {
        range: start..found.unwrap_or(t.len()),
        open: found.is_none().then_some(end),
    }
}

/// The scheme in front of a value, with the space after it.
fn scheme(t: &[u8]) -> usize {
    const SCHEMES: [&str; 9] = [
        "bearer",
        "basic",
        "token",
        "apikey",
        "api-key",
        "negotiate",
        "ntlm",
        "key",
        "bot",
    ];
    let word = t.iter().take_while(|b| is(**b, NAME)).count();
    let known = SCHEMES
        .iter()
        .any(|s| t[..word].eq_ignore_ascii_case(s.as_bytes()));
    match known && at(t, word) == b' ' && word < t.len() {
        true => word + spaces(t, word),
        false => 0,
    }
}

/// A quick look at a word: whether it can be the name of something at all.
fn may_name(t: &[u8], word: Range<usize>) -> bool {
    let last = is(t[word.end - 1], LAST);
    match at(t, word.end) {
        b' ' | b'\t' => {
            // `name : value`, `--name value` and `bearer value`
            let after = at(t, word.end + spaces(t, word.end));
            last && matches!(after, b':' | b'=') || t[word.start] == b'-' || word.len() == 6
        }
        b':' | b'=' | b'"' | b'\'' | b'\\' => last,
        _ => false,
    }
}

/// The secret that `name` names, as in `name=value`, `name: value`,
/// `"name": "value"`, `--name value` and `Bearer value`.
fn named(t: &[u8], name: Range<usize>, json: bool) -> Option<Hit> {
    let mut i = name.end;
    if !matches!(at(t, i), b':' | b'=' | b'"' | b'\'' | b'\\' | b' ' | b'\t') || i >= t.len() {
        return None;
    }
    let word = &t[name.clone()];
    let bearer = t[i] == b' ' && word.eq_ignore_ascii_case(b"bearer");
    let after = i + slashes(t, i);
    let quoted = matches!(at(t, after), b'"' | b'\'');
    if quoted {
        i = after + 1;
    }
    let gap = spaces(t, i);
    i += gap;
    let colon = at(t, i) == b':';
    let separate = bearer || word.starts_with(b"--") && gap > 0 && at(t, i) != b'-';
    if !colon && at(t, i) != b'=' && (quoted || !separate) {
        return None;
    }
    let mut level = match bearer {
        true => Level::Strong,
        false => level(word)?,
    };
    if colon || at(t, i) == b'=' {
        if at(t, i + 1) == b':' {
            return None;
        }
        i += 1;
        while matches!(at(t, i), b'=' | b'>') {
            i += 1;
        }
        i += spaces(t, i);
    }
    if i >= t.len() {
        return None;
    }
    if quoted && matches!(t[i], b'{' | b'[') {
        return None;
    }
    let n = slashes(t, i);
    if matches!(at(t, i + n), b'"' | b'\'') {
        let start = i + n + 1;
        // In a string of JSON this quote may end the string: the value is
        // empty, or ends with a backslash.
        let next = t.get(start);
        if json
            && !quoted
            && t[i + n] == b'"'
            && (n == 0
                || !(n + 1).is_power_of_two()
                || next.is_none_or(|b| b",:}]\\\"".contains(b)))
        {
            return None;
        }
        let end = End::Quote {
            quote: t[i + n],
            slashes: n,
            json,
        };
        let found = hit(t, start, end, start);
        return (!kept(word, &t[found.range.clone()], level, true)).then_some(found);
    }
    if quoted {
        // A bare number, `true` or `null` of JSON.
        return None;
    }
    let rest = End::Header {
        quote: name.start.checked_sub(1).and_then(|b| {
            let slashes = t[..b].iter().rev().take_while(|b| **b == b'\\').count();
            matches!(t[b], b'"' | b'\'').then_some((t[b], slashes))
        }),
        json,
    };
    let value = End::Value { json };
    if level == Level::Cookie && colon {
        let first = &t[i..value.find(t, i).unwrap_or(t.len())];
        let pair = first.iter().position(|b| *b == b'=').is_some_and(|n| n > 0);
        if pair && !kept(word, first, Level::Strong, false) {
            return Some(hit(t, i, rest, i));
        }
    }
    let from = i + scheme(&t[i..]);
    if level == Level::Header {
        level = Level::Strong;
        // `Digest a="b", c="d"` and the like go on to the end of the line.
        let first = i + t[i..].iter().take_while(|b| is(**b, NAME)).count();
        let more = &t[first..rest.find(t, i).unwrap_or(t.len())];
        if from == i
            && first > i
            && at(t, first) == b' '
            && more.contains(&b'=')
            && !kept(word, &t[i..first], level, false)
        {
            return Some(hit(t, i, rest, i));
        }
    }
    let found = hit(t, i, value, from);
    let bare = &t[from..found.range.end];
    (!kept(word, bare, level, false)).then_some(found)
}

/// A name and password in an address, `user:password@`, from after the `://`:
/// where it ends, and whether it is a secret.
fn userinfo(t: &[u8]) -> (usize, bool) {
    let mut colon = None;
    let mut at = None;
    for (i, b) in t.iter().enumerate() {
        match b {
            b'/' | b'"' | b'\'' | b'\\' | b'<' | b'>' | b'`' => break,
            b'?' | b'#' if colon.is_none() => break,
            b if is(*b, SPACE) => break,
            b':' if colon.is_none() => colon = Some(i),
            b'@' => at = Some(i),
            _ => {}
        }
    }
    let Some(end) = at else {
        return (0, false);
    };
    let secret = match colon.filter(|c| *c < end) {
        Some(c) => !kept(b"", &t[c + 1..end], Level::Strong, true),
        None => {
            let user = &t[..end];
            user.len() >= 16 || user.len() >= 8 && user.iter().any(u8::is_ascii_digit)
        }
    };
    (end, secret && !t.starts_with(HIDDEN.as_bytes()))
}

/// `curl -u name:password`: from the value on.
fn login(t: &[u8], word: Range<usize>) -> Option<Hit> {
    if !matches!(
        &t[word.clone()],
        b"-u" | b"-U" | b"--user" | b"--proxy-user"
    ) || !t[..word.start].windows(4).any(|w| w == b"curl")
    {
        return None;
    }
    let mut i = word.end + spaces(t, word.end);
    i += usize::from(matches!(at(t, i), b'"' | b'\''));
    let end = End::Value { json: true };
    let stop = end.find(t, i).unwrap_or(t.len());
    let colon = i + t.get(i..stop)?.iter().position(|b| *b == b':')? + 1;
    let found = hit(t, colon, end, colon);
    (!kept(b"", &t[found.range.clone()], Level::Strong, false)).then_some(found)
}

/// Letters and digits as mixed as in a random string: a word with a capital
/// counts as one piece, and names are made of few and long ones.
fn random(part: &[u8]) -> bool {
    let kind = |b: u8| match b {
        b'a'..=b'z' => 0,
        b'A'..=b'Z' => 1,
        b'0'..=b'9' => 2,
        _ => 3,
    };
    let (mut seen, mut pieces, mut last) = ([false; 4], 0, 9);
    for b in part {
        let k = kind(*b);
        seen[k] = true;
        pieces += usize::from(k != 3 && k != last && !(last == 1 && k == 0));
        last = k;
    }
    seen[0] && seen[1] && seen[2] && pieces * 4 >= part.len()
}

fn starts(list: &[&str], w: &[u8]) -> Option<usize> {
    list.iter()
        .find(|p| w.starts_with(p.as_bytes()))
        .map(|p| p.len())
}

/// Whether a part of `w` mixes letters and digits, or is too long for a word.
fn keylike(w: &[u8]) -> bool {
    w.split(|b| b"-_./=:".contains(b)).any(|part| {
        let digit = part.iter().any(u8::is_ascii_digit);
        let letter = part.iter().any(u8::is_ascii_alphabetic);
        part.len() >= 6 && digit && letter
            || part.len() >= 20 && part.iter().all(u8::is_ascii_alphanumeric)
    })
}

/// Whether `w` starts with what a well-known kind of key starts with.
fn prefixed(w: &[u8]) -> bool {
    if w.len() < 9 || !is(w[0], FIRST) {
        return false;
    }
    if starts(PREFIXES, w).is_some_and(|n| w.len() >= n + 6) {
        return true;
    }
    let capital = |b: &u8| b.is_ascii_uppercase() || b.is_ascii_digit();
    if starts(AWS, w).is_some() && w.len() >= 20 && w[..20].iter().all(capital) {
        return true;
    }
    starts(LIKELY, w).is_some_and(|n| keylike(&w[n..]))
}

/// A run of characters that reads as a key though nothing names it: one of a
/// known kind, long and mixed, or a long hex number that has not the length
/// of a hash.
fn looks_secret(t: &[u8], word: Range<usize>) -> bool {
    let w = &t[word.clone()];
    if w.len() < 9 {
        return false;
    }
    if w.split(|b| *b == b'/').any(prefixed) {
        return true;
    }
    if w.len() < 24
        || starts(HARMLESS, w).is_some()
        || HARMLESS_AFTER
            .iter()
            .any(|p| t[..word.start].ends_with(p.as_bytes()))
    {
        return false;
    }
    // A path or a run ID is made of short parts.
    w.split(|b| b"/.-=%".contains(b)).any(|part| {
        part.len() >= 24 && random(part)
            || part.len() >= 48
                && !matches!(part.len(), 56 | 64 | 96 | 128)
                && part.iter().all(u8::is_ascii_hexdigit)
                && part.iter().any(u8::is_ascii_digit)
                && part.iter().any(u8::is_ascii_alphabetic)
    })
}

const BEGIN: &[u8] = b"-----BEGIN ";

/// The end of the marker that starts a private key at the start of `t`.
fn key_marker(t: &[u8]) -> Option<usize> {
    let label = t.strip_prefix(BEGIN)?;
    let end = label.iter().take(64).position(|b| *b == b'-')?;
    let whole =
        label[end..].starts_with(b"-----") && label[..end].windows(11).any(|w| w == b"PRIVATE KEY");
    whole.then_some(BEGIN.len() + end + 5)
}

/// What the scan of a line leaves to the next piece of it.
#[derive(Default)]
pub(super) struct Rest {
    /// The last secret goes on where the text ends.
    pub open: Option<End>,
    /// Everything before is settled, whatever follows.
    pub settled: usize,
    /// The line starts a private key that follows on the next lines.
    pub key: bool,
}

/// A line has colour codes: they are to be taken out first.
pub(super) struct Coloured;

/// Whether a line is JSON, where a backslash starts an escape.
pub(super) fn is_json(t: &[u8]) -> bool {
    let t = t.trim_ascii_start();
    let t = t.strip_prefix(b"data:").unwrap_or(t).trim_ascii_start();
    match t {
        [b'{' | b'"', ..] => true,
        [b'[', rest @ ..] => matches!(rest.trim_ascii_start(), [b'{' | b'[' | b'"', ..]),
        _ => false,
    }
}

/// Put the secrets of `t` from `from` on into `found`, in order.
pub(super) fn scan(
    t: &[u8],
    from: usize,
    json: bool,
    plain: bool,
    found: &mut Vec<Range<usize>>,
) -> Result<Rest, Coloured> {
    let mut out = Rest {
        settled: from,
        ..Rest::default()
    };
    let mut i = from;
    'text: while i < t.len() {
        let b = t[i];
        if !is(b, TOKEN) {
            if !is(b, SIGN) {
                i += 1;
                continue;
            }
            match b {
                b':' if t[i..].starts_with(b"://") => {
                    let (n, secret) = userinfo(&t[i + 3..]);
                    if secret {
                        found.push(i + 3..i + 3 + n);
                    }
                    i += 3 + n;
                }
                0x1b if !plain && escape(&t[i..]) > 0 => return Err(Coloured),
                b'\\' => {
                    if !plain && escape(&t[i..]) > 0 {
                        return Err(Coloured);
                    }
                    // `\n` and the like stand before a word, not in it.
                    i += slashes(t, i);
                    i += match t.get(i) {
                        Some(b'n' | b'r' | b't') => 1,
                        Some(b'u') if t.len() >= i + 5 => 5,
                        _ => 0,
                    };
                }
                _ => i += 1,
            }
            continue;
        }
        out.settled = i;
        if b == b'-'
            && let Some(n) = key_marker(&t[i..])
        {
            i += n;
            if t[i..].trim_ascii().is_empty() {
                out.key = true;
                break;
            }
            let body = hit(t, i, End::Key, i);
            let text = &t[body.range.clone()];
            let ended = t[body.range.end..].starts_with(b"-----END");
            let run = |p: &[u8]| p.len() >= 16;
            if ended && text.iter().any(u8::is_ascii_alphanumeric)
                || text
                    .split(|b| !b.is_ascii_alphanumeric() && !matches!(b, b'+' | b'/'))
                    .any(run)
            {
                i = body.range.end;
                out.open = body.open;
                found.push(body.range);
            }
            continue;
        }
        // Part of the word up to a `=`, and the name in front of a separator.
        let (mut part, mut name) = (i, i);
        loop {
            while i < t.len() && is(t[i], NAME) {
                i += 1;
            }
            let b = at(t, i);
            let inside = i < t.len() && is(b, TOKEN);
            if inside && b != b'=' {
                i += 1;
                name = i;
                continue;
            }
            let next = match inside {
                true => i + t[i..].iter().take_while(|b| **b == b'=').count(),
                false => i,
            };
            // `NAME=value` is looked at in two parts, the name first.
            let two = inside && next < t.len() && is(t[next], TOKEN);
            let value = match name < i && may_name(t, name..i) {
                true => named(t, name..i, json).or_else(|| login(t, name..i)),
                false => None,
            };
            let stop = match (&value, two || !inside) {
                (Some(_), _) | (_, true) => i,
                _ => next,
            };
            if stop - part >= 9 && looks_secret(t, part..stop) {
                found.push(part..stop);
                out.open = (stop == t.len()).then_some(End::Word);
            }
            if let Some(value) = value {
                i = value.range.end;
                out.open = value.open;
                if !value.range.is_empty() {
                    found.push(value.range);
                }
                continue 'text;
            }
            i = next;
            if !inside {
                continue 'text;
            }
            (part, name) = (i, i);
        }
    }
    Ok(out)
}

/// `settled`, or the start of the address it is in: one is judged whole.
pub(super) fn before_address(t: &[u8], settled: usize) -> usize {
    let near = settled.saturating_sub(512);
    let start = t[near..settled]
        .iter()
        .rposition(|b| is(*b, SPACE) || matches!(b, b'"' | b'\''))
        .map_or(near, |n| near + n + 1);
    match t[start..settled].windows(3).any(|w| w == b"://") {
        true => start,
        false => settled,
    }
}

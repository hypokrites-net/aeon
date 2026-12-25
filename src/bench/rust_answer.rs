// SPDX-License-Identifier: BSD-3-Clause
//! Remove complete test items before compiling a Rust coding submission.
//! Keep byte offsets into the original source. A literal is one opaque token,
//! so neither its braces nor its contents can start or end an item.

fn literal(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    if s.starts_with('r') {
        let hashes = bytes[1..].iter().take_while(|&&b| b == b'#').count();
        if bytes.get(1 + hashes) == Some(&b'"') {
            if hashes > 255 {
                return None;
            }
            let end = format!("\"{}", "#".repeat(hashes));
            let start = 2 + hashes;
            return Some(start + s[start..].find(&end)? + end.len());
        }
    }
    if let Some(rest) = s.strip_prefix('\'') {
        // A lifetime or label has no closing quote.
        let c = rest.chars().next()?;
        if c != '\\' && bytes.get(1 + c.len_utf8()) != Some(&b'\'') {
            return Some(1);
        }
    }
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate().skip(1) {
        if escaped {
            escaped = false;
        } else if b == b'\\' {
            escaped = true;
        } else if b == bytes[0] {
            return Some(i + 1);
        }
    }
    None
}

fn tokens(mut s: &str) -> Option<Vec<&str>> {
    let mut out = Vec::new();
    while !s.is_empty() {
        if s.starts_with("//") {
            s = &s[s.find(['\r', '\n']).unwrap_or(s.len())..];
            continue;
        }
        if s.starts_with("/*") {
            let mut depth = 1;
            s = &s[2..];
            while depth > 0 {
                let i = s.find(['/', '*'])?;
                s = &s[i..];
                if s.starts_with("/*") {
                    depth += 1;
                    s = &s[2..];
                } else if s.starts_with("*/") {
                    depth -= 1;
                    s = &s[2..];
                } else {
                    s = &s[1..];
                }
            }
            continue;
        }
        let c = s.chars().next()?;
        if c.is_whitespace() {
            s = &s[c.len_utf8()..];
            continue;
        }
        let raw = s
            .strip_prefix("br")
            .or_else(|| s.strip_prefix("cr"))
            .or_else(|| s.strip_prefix('r'));
        let n = if let Some(rest) = raw.filter(|r| r.trim_start_matches('#').starts_with('"')) {
            let prefix = s.len() - rest.len() - 1;
            prefix + literal(&s[prefix..])?
        } else if matches!(c, '"' | '\'') {
            literal(s)?
        } else if c.is_alphanumeric() || c == '_' {
            s.find(|x: char| !x.is_alphanumeric() && x != '_')
                .unwrap_or(s.len())
        } else {
            c.len_utf8()
        };
        let (word, rest) = s.split_at(n);
        out.push(word);
        s = rest;
    }
    Some(out)
}

// Index just the outermost closing delimiter. Reject mismatched delimiters
// instead of guessing how much of the answer belongs to a test.
fn group(words: &[&str], start: usize) -> Option<usize> {
    let mut stack = Vec::new();
    for (i, &word) in words.iter().enumerate().skip(start) {
        match word {
            "{" => stack.push("}"),
            "[" => stack.push("]"),
            "(" => stack.push(")"),
            "}" | "]" | ")" if stack.pop()? != word => return None,
            _ => {}
        }
        if stack.is_empty() {
            return Some(i);
        }
    }
    None
}

pub(super) fn strip(code: &str) -> Option<String> {
    let words = tokens(code)?;
    // Reject even in discarded items. Raw identifiers tokenize as r, #, name.
    if words.windows(2).any(|w| {
        matches!(
            w,
            ["include" | "include_str" | "include_bytes" | "cfg", "!"]
                | ["fn", "main"]
                | ["cfg_attr", "("]
        )
    }) || words.windows(4).any(|w| w == ["fn", "r", "#", "main"])
    {
        return None;
    }
    for (i, word) in words.iter().enumerate() {
        if *word == "cfg"
            && words.get(i + 1) == Some(&"(")
            && (i < 2 || !words[i - 2..].starts_with(&["#", "[", "cfg", "(", "test", ")", "]"]))
        {
            return None;
        }
    }
    let mut answer = String::new();
    let mut from = 0;
    let mut i = 0;
    while i < words.len() {
        let rest = &words[i..];
        if matches!(
            rest,
            ["macro_rules", "!", "assert" | "assert_eq" | "assert_ne", ..]
        ) {
            return None;
        }
        if !rest.starts_with(&["#", "["]) {
            i += 1;
            continue;
        }
        // Take all attributes of the same item, in either order. Leaving an
        // attribute behind could apply it to the next production item.
        let mut j = i;
        let (mut test, mut module) = (false, false);
        while words[j..].starts_with(&["#", "["]) {
            let close = group(&words, j + 1)?;
            match &words[j + 2..close] {
                ["cfg", "(", "test", ")"] => module = true,
                ["test"] => test = true,
                ["cfg" | "test", ..] => return None,
                _ => {}
            }
            j = close + 1;
        }
        if !module && !test {
            i = j;
            continue;
        }
        if words.get(j) == Some(&"pub") {
            j += 1;
            if words.get(j) == Some(&"(") {
                j = group(&words, j)? + 1;
            }
        }
        if words.get(j) == Some(&"async") {
            j += 1;
        }
        match words.get(j..j + 3)? {
            ["mod", _, "{"] if module && !test => j += 2,
            ["fn", _, "("] => {
                j = group(&words, j + 2)? + 1;
                while *words.get(j)? != "{" {
                    if matches!(words[j], ";" | "}" | "#") {
                        return None;
                    }
                    j += 1;
                }
            }
            _ => return None,
        }
        let end = group(&words, j)?;
        let offset = |word: &str| word.as_ptr() as usize - code.as_ptr() as usize;
        answer.push_str(&code[from..offset(words[i])]);
        answer.push('\n');
        from = offset(words[end]) + 1;
        i = end + 1;
    }
    answer.push_str(&code[from..]);
    Some(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attributes_comments_literals_and_lifetimes_keep_their_boundaries() {
        let keep = r###"/* #[test] /* } */ */
fn keep<'a>(s: &'a str) -> &'a str {
    let _ = ('}', b'{', br##"#[cfg(test)] }"##, "escaped \" #[test]");
    s
}"###;
        let code = format!(
            "{keep}\n#[allow(dead_code)] #[cfg /*gap*/ (test)] mod t {{ fn f() {{}} }}\n#[should_panic] #[test] fn fails() {{ panic!() }}"
        );
        assert_eq!(strip(&code).unwrap().trim(), keep);
        for bad in [
            "include /*gap*/ ! (\"other.rs\");",
            "#[cfg_attr(test, test)] fn f() {}",
            "if cfg!(test) {}",
            "#[r#cfg(test)] mod t {}",
            "#[cfg(test)] mod t { #[cfg(any())] fn trick() {} }",
            "#[cfg(not(test))] fn f() {}",
            "#[cfg(test)] mod t { fn main() {} }",
            "#[test] fn f() {",
            "macro_rules! assert_eq { () => {} }",
        ] {
            assert!(strip(bad).is_none(), "{bad}");
        }
    }
}

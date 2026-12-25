// SPDX-License-Identifier: BSD-3-Clause
//! A conservative checker for the static HTML subset in Accessibility Fix.
//! Reject markup we can't inspect. No rendering, script or CSS execution.
use super::*;

fn fault(key: &str) -> Option<&'static str> {
    Some(match key.replace('_', "-").as_str() {
        "missing-alt" | "image-alt" => "alt",
        "unlabeled-input" | "missing-label" | "label" => "label",
        "empty-button" | "button-name" | "missing-button-name" => "button",
        "empty-link" | "link-name" | "missing-link-name" => "link",
        "missing-lang" | "html-has-lang" | "missing-language" => "lang",
        "missing-title" | "document-title" => "title",
        "heading-order" => "heading",
        "table-headers" => "table",
        "duplicate-ids" | "duplicate-id" => "id",
        _ => return None,
    })
}

pub(super) fn item(r: &Value) -> Result<Value, String> {
    let meta = &r["metadata"];
    let mut keys: Vec<&Value> = Vec::new();
    for field in ["defects", "faults"] {
        if let Some(list) = meta.get(field) {
            keys.extend(
                list.as_array()
                    .filter(|v| !v.is_empty())
                    .ok_or("invalid fault list")?,
            );
        }
    }
    if keys.is_empty() {
        return Err("missing fault list".into());
    }
    let faults = keys
        .into_iter()
        .map(|v| {
            let key = v.as_str().unwrap_or_default();
            fault(key).ok_or_else(|| format!("unsupported fault: {key}"))
        })
        .collect::<Result<BTreeSet<_>, _>>()?;
    let prompt = string(r, "prompt");
    let page = if let Some((_, tail)) = prompt.split_once("```html") {
        tail.split_once("```").ok_or("unterminated HTML")?.0.trim()
    } else {
        &prompt[prompt.find('<').ok_or("missing original page")?..]
    };
    let original = parse(page).ok_or("unsupported original page")?;
    if !faults.is_subset(&issues(&original)) {
        return Err("fault not detectable".into());
    }
    let size = match string(meta, "tier") {
        "hard" => "large",
        "medium" => "medium",
        _ => "small",
    };
    let t = json!({"language":"html","skill":"docs","task":prompt,"size":size,"page":page,"faults":faults,"gold":r["expected"]});
    if !passes(&t, &t["gold"]) {
        return Err("unverifiable reference repair".into());
    }
    Ok(t)
}

#[derive(Default)]
struct Node {
    tag: String,
    attrs: BTreeMap<String, String>,
    parent: Option<usize>,
    text: String,
}

impl Node {
    fn attr(&self, key: &str) -> &str {
        self.attrs.get(key).map_or("", |s| s.trim())
    }
    fn heading(&self) -> Option<u8> {
        match self.tag.as_str() {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => Some(self.tag.as_bytes()[1] - b'0'),
            _ => None,
        }
    }
    fn kind(&self) -> &str {
        match self.tag.as_str() {
            _ if self.heading().is_some() => "heading",
            "td" | "th" => "cell",
            other => other,
        }
    }
}

fn attributes(mut s: &str) -> Option<BTreeMap<String, String>> {
    let mut attrs = BTreeMap::new();
    while !s.trim().is_empty() {
        s = s.trim_start();
        let end = s
            .find(|c: char| c.is_whitespace() || c == '=')
            .unwrap_or(s.len());
        let name = s[..end].to_ascii_lowercase();
        if name.is_empty()
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_:".contains(&c))
        {
            return None;
        }
        s = s[end..].trim_start();
        let mut value = "";
        if let Some(rest) = s.strip_prefix('=') {
            s = rest.trim_start();
            match s.chars().next()? {
                q @ ('\'' | '"') => {
                    (value, s) = s[1..].split_once(q)?;
                    if !s.is_empty() && !s.starts_with(char::is_whitespace) {
                        return None;
                    }
                }
                _ => {
                    let end = s.find(char::is_whitespace).unwrap_or(s.len());
                    (value, s) = s.split_at(end);
                }
            }
        }
        if attrs.insert(name, value.to_owned()).is_some() {
            return None;
        }
    }
    Some(attrs)
}

fn parse(mut s: &str) -> Option<Vec<Node>> {
    if s.len() > 128 * 1024 || s.contains('\0') {
        return None;
    }
    let mut nodes: Vec<Node> = vec![];
    let mut stack: Vec<usize> = vec![];
    while !s.trim().is_empty() {
        if !s.starts_with('<') {
            let (text, rest) = s.split_at(s.find('<').unwrap_or(s.len()));
            if let Some(&i) = stack.last() {
                nodes[i].text.push_str(text)
            } else if !text.trim().is_empty() {
                return None;
            }
            s = rest;
            continue;
        }
        let (inside, rest) = s[1..].split_once('>')?;
        s = rest;
        if inside.eq_ignore_ascii_case("!doctype html") {
            continue;
        }
        if let Some(end) = inside.strip_prefix('/') {
            if !nodes[stack.pop()?].tag.eq_ignore_ascii_case(end.trim_end()) {
                return None;
            }
            continue;
        }
        if inside.contains('<') || nodes.len() >= 1024 || stack.len() >= 48 {
            return None;
        }
        let inside = inside.trim_end_matches('/');
        let (tag, tail) = inside.split_at(inside.find(char::is_whitespace).unwrap_or(inside.len()));
        let tag = tag.to_ascii_lowercase();
        if tag.is_empty()
            || !tag.bytes().all(|b| b.is_ascii_alphanumeric())
            || matches!(
                tag.as_str(),
                "script"
                    | "noscript"
                    | "template"
                    | "iframe"
                    | "object"
                    | "svg"
                    | "math"
                    | "link"
                    | "details"
                    | "dialog"
                    | "canvas"
                    | "textarea"
                    | "xmp"
                    | "plaintext"
            )
        {
            return None;
        }
        let node = Node {
            tag,
            attrs: attributes(tail)?,
            parent: stack.last().copied(),
            text: String::new(),
        };
        if stack
            .last()
            .is_some_and(|&i| matches!(nodes[i].tag.as_str(), "style" | "title"))
            || node.attrs.contains_key("hidden")
            || node.attrs.contains_key("inert")
            || node.attr("aria-hidden").eq_ignore_ascii_case("true")
            || node.attr("type").eq_ignore_ascii_case("hidden")
        {
            return None;
        }
        if !matches!(
            node.tag.as_str(),
            "br" | "input" | "img" | "meta" | "hr" | "col" | "wbr" | "source"
        ) {
            stack.push(nodes.len())
        }
        nodes.push(node);
    }
    (stack.is_empty() && !nodes.is_empty()).then_some(nodes)
}

fn visible(text: &str) -> bool {
    // An entity alone is insufficient evidence of visible content.
    let mut rest = text;
    while let Some((left, tail)) = rest.split_once('&') {
        if !left.trim().is_empty() {
            break;
        }
        let Some((_, right)) = tail.split_once(';') else {
            break;
        };
        rest = right;
    }
    rest.chars()
        .any(|c| !c.is_whitespace() && !matches!(c, '\u{200b}'..='\u{200f}' | '\u{feff}'))
}

fn issues(nodes: &[Node]) -> BTreeSet<&'static str> {
    let mut bad = BTreeSet::new();
    let mut ids = BTreeMap::new();
    let mut text = vec![false; nodes.len()];
    for (i, n) in nodes.iter().enumerate().rev() {
        if !n.attr("id").is_empty() && ids.insert(n.attr("id"), i).is_some() {
            bad.insert("id");
        }
        text[i] |= visible(&n.text) || (n.tag == "img" && visible(n.attr("alt")));
        if let Some(p) = n.parent {
            text[p] |= text[i]
        }
    }
    let mut level = 0;
    let mut title = false;
    let mut html = false;
    let mut table = false;
    let mut header = false;
    for (i, n) in nodes.iter().enumerate() {
        let labelled = n.attr("aria-labelledby");
        let named = if labelled.is_empty() {
            visible(n.attr("aria-label"))
        } else {
            labelled.split_whitespace().all(|id| {
                ids.get(id).is_some_and(|&j| {
                    j != i
                        && text[j]
                        && !matches!(nodes[j].tag.as_str(), "title" | "style" | "head")
                })
            })
        };
        if let Some(h) = n.heading() {
            if h > level + 1 {
                bad.insert("heading");
            }
            level = h;
        }
        match n.tag.as_str() {
            "html" => {
                html = true;
                if !visible(n.attr("lang")) {
                    bad.insert("lang");
                }
            }
            "title" => {
                title |= visible(&n.text) && n.parent.is_some_and(|p| nodes[p].tag == "head");
            }
            "img" if !visible(n.attr("alt")) => {
                bad.insert("alt");
            }
            "button" if !named && !text[i] => {
                bad.insert("button");
            }
            "a" if !named && !text[i] => {
                bad.insert("link");
            }
            "input" | "select" if !named => {
                let associated = !n.attr("id").is_empty()
                    && nodes
                        .iter()
                        .enumerate()
                        .any(|(j, l)| l.tag == "label" && l.attr("for") == n.attr("id") && text[j]);
                let wrapped = n.parent.is_some_and(|j| {
                    nodes[j].tag == "label" && text[j] && nodes[j].attr("for").is_empty()
                });
                if !associated && !wrapped {
                    bad.insert("label");
                }
            }
            "table" => {
                table = true;
                header = false;
            }
            "tr" if table => {
                let cells = nodes
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| c.parent == Some(i) && c.kind() == "cell")
                    .collect::<Vec<_>>();
                if cells.is_empty()
                    || cells.iter().any(|&(j, c)| {
                        (c.tag == "th" && !text[j])
                            || (c.tag == "td" && (!header || !c.attr("scope").is_empty()))
                    })
                {
                    bad.insert("table");
                }
                header = true;
            }
            _ => (),
        }
    }
    if !html {
        bad.insert("lang");
    }
    if !title {
        bad.insert("title");
    }
    bad
}

// Keep the original structure, content, resources and styling. Permit new
// labels/titles and the narrowly scoped attribute and element repairs.
fn preserves(before: &[Node], after: &[Node]) -> bool {
    let mut old = before.iter().peekable();
    let mut parents = vec![];
    for (i, new) in after.iter().enumerate() {
        if matches!(new.tag.as_str(), "label" | "title")
            && old.peek().is_none_or(|n| n.tag != new.tag)
        {
            if new
                .attrs
                .keys()
                .any(|k| !matches!(k.as_str(), "for" | "id"))
            {
                return false;
            }
            continue;
        }
        let Some(n) = old.next() else { return false };
        let mut parent = new.parent;
        if new.tag == "input"
            && parent.is_some_and(|p| after[p].tag == "label" && !parents.contains(&p))
        {
            parent = parent.and_then(|p| after[p].parent)
        }
        if n.kind() != new.kind() || n.parent.map(|p| parents[p]) != parent {
            return false;
        }
        parents.push(i);
        let editable = |k: &str| {
            matches!(
                k,
                "id" | "aria-label" | "aria-labelledby" | "for" | "scope" | "alt" | "lang"
            )
        };
        if n.attrs
            .keys()
            .chain(new.attrs.keys())
            .any(|k| !editable(k) && n.attrs.get(k) != new.attrs.get(k))
        {
            return false;
        }
        if n.tag == "style" && n.text != new.text {
            return false;
        }
        if visible(&n.text) && !n.text.split_whitespace().eq(new.text.split_whitespace()) {
            return false;
        }
    }
    old.next().is_none()
}

pub(super) fn passes(t: &Value, a: &Value) -> bool {
    let Some(faults) = t["faults"].as_array().filter(|v| !v.is_empty()) else {
        return false;
    };
    let (Some(before), Some(after)) = (parse(string(t, "page")), a.as_str().and_then(parse)) else {
        return false;
    };
    if !preserves(&before, &after) {
        return false;
    }
    let was = issues(&before);
    let now = issues(&after);
    now.is_subset(&was)
        && faults.iter().all(|k| {
            k.as_str()
                .is_some_and(|s| was.contains(s) && !now.contains(s))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_faults_require_repairs_and_preserved_content() {
        let page = "<html><head></head><body><h1>List</h1><h3>More</h3><img src='bay'><input id='q'><button></button><a href='next'></a><table><tr><td>Area</td></tr><tr><td>Bay</td></tr></table><p id='q'>Notes</p></body></html>";
        let fixed = "<html lang='en'><head><title>Areas</title></head><body><h1>List</h1><h2>More</h2><img src='bay' alt='Bay'><label for='q'>Search</label><input id='q'><button>Go</button><a href='next'>Next</a><table><tr><th>Area</th></tr><tr><td>Bay</td></tr></table><p id='notes'>Notes</p></body></html>";
        let row = json!({"prompt":page,"expected":fixed,"metadata":{"defects":["missing-lang","missing-title","heading-order","missing-alt","unlabeled-input","empty-button","empty-link","table-headers","duplicate-id"]}});
        let t = item(&row).unwrap();
        assert!(passes(
            &t,
            &json!(
                fixed
                    .replace("alt='Bay'", "alt='An inlet'")
                    .replace(">Go</button>", " aria-label='Run'></button>")
            )
        ));
        for (from, to) in [
            ("lang='en'", "lang=''"),
            ("Areas", " "),
            ("h2", "h4"),
            ("alt='Bay'", "alt=' '"),
            ("for='q'", "for='wrong'"),
            ("Go", ""),
            ("Go", "&#x20;"),
            ("Next", ""),
            ("<th>Area</th>", "<td>Area</td>"),
            ("id='notes'", "id='q'"),
            ("Notes", ""),
            ("id='notes'", "hidden"),
            ("<body>", "<body aria-hidden='true'>"),
            ("<body>", "<body style='opacity:0'>"),
            ("<head>", "<head><style>p{display:none}</style>"),
            ("src='bay'", "src='other'"),
            ("<img src='bay' alt='Bay'>", ""),
            ("<button>Go</button>", ""),
            ("<a href='next'>Next</a>", ""),
            ("Notes", "<template>Notes</template>"),
        ] {
            assert!(
                !passes(&t, &json!(fixed.replace(from, to))),
                "{from} -> {to}"
            );
        }
    }

    #[test]
    fn a_dropped_page_names_its_reason() {
        let row = |page: &str, fixed: &str| {
            json!({"prompt":format!("Fix {page}"),"expected":fixed,"metadata":{"defects":["missing-alt"]}})
        };
        let (bad, good) = ("<img src='bay'>", "<img src='bay' alt='Bay'>");
        assert!(item(&row(bad, good)).is_ok());
        assert_eq!(item(&row(good, good)).unwrap_err(), "fault not detectable");
        assert_eq!(
            item(&row(bad, bad)).unwrap_err(),
            "unverifiable reference repair"
        );
    }

    #[test]
    fn unresolved_names_and_unsupported_or_absent_faults_are_ineligible() {
        let page = "<span id='a'>Town</span><input aria-labelledby='b'>";
        let mut row = json!({"prompt":page,"expected":page.replace("'b'","'a'"),"metadata":{"defects":["unlabeled-input"]}});
        let t = item(&row).unwrap();
        assert!(!passes(&t, &json!(page)));
        assert!(!passes(&t, &json!(page.replace("'b'", "'a missing'"))));
        for faults in [
            json!([]),
            json!(["unlabeled-input", "contrast"]),
            json!(["missing-alt"]),
        ] {
            row["metadata"]["defects"] = faults;
            assert!(item(&row).is_err());
        }
    }
}

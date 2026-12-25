// SPDX-License-Identifier: BSD-3-Clause
use super::*;
pub const ALLOW: &[&str] = &[
    "MIT",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "Apache-2.0",
    "ISC",
    "0BSD",
    "Unlicense",
    "CC0-1.0",
    "CC-BY-4.0",
    "PSF-2.0",
    "Zlib",
];

// The registry binds reviewed licence text to an SPDX id by digest. A dataset
// row alone (including its own SPDX tag) is never evidence of that binding.
pub fn verdict(text: &str, spdx: &str) -> Result<(), String> {
    let lower = text.to_lowercase();
    if lower.trim().is_empty() {
        return Err("missing".into());
    }
    for (needle, reason) in [
        ("research use only", "research-only"),
        ("non-commercial", "NC"),
        ("noncommercial", "NC"),
        ("-nc", "NC"),
        ("sharealike", "SA"),
        ("share-alike", "SA"),
        ("-sa", "SA"),
        ("affero", "AGPL"),
        ("agpl", "AGPL"),
        ("lesser general public", "LGPL"),
        ("lgpl", "LGPL"),
        ("general public license", "GPL"),
        ("gpl", "GPL"),
        ("mozilla public", "MPL"),
        ("mpl-", "MPL"),
        ("open font license", "OFL"),
        ("ofl", "OFL"),
    ] {
        if lower.contains(needle) {
            return Err(reason.into());
        }
    }
    if !ALLOW.contains(&spdx)
        || text
            .lines()
            .filter_map(|l| l.split_once("SPDX-License-Identifier:"))
            .any(|(_, id)| id.trim() != spdx)
    {
        return Err(format!("disallowed {spdx}"));
    }
    Ok(())
}

pub fn gate<'a>(
    s: &'a Value,
    row: &Value,
    files: &BTreeMap<String, Vec<u8>>,
) -> Result<(&'a str, &'a str), String> {
    let repo = string(row, "repo").to_ascii_lowercase();
    if repo.split('/').any(|p| p == "pylint-dev") {
        return Err("pylint-dev".into());
    }
    if s["id"] == "defects4j"
        && (string(row, "project").eq_ignore_ascii_case("chart") || repo == "chart")
    {
        return Err("Chart".into());
    }
    if s["bundled"] != true {
        return Ok((string(s, "spdx"), string(s, "licence")));
    }
    let commit = string(row, "base_commit");
    if repo.is_empty() || commit.is_empty() {
        return Err("missing repository pin".into());
    }
    let pin = &s["upstream"][&repo][commit];
    let name = string(pin, "licence");
    let text = files
        .get(name)
        .and_then(|b| std::str::from_utf8(b).ok())
        .ok_or("missing")?;
    let id = string(pin, "spdx");
    verdict(text, id)?;
    Ok((id, name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_licence_text_is_judged_by_its_words_and_its_id() {
        let clean = "Clean text with no forbidden words.";
        for (text, spdx, expected) in [
            ("", "MIT", "missing"),
            ("   \n\t  ", "MIT", "missing"),
            ("For research use only.", "MIT", "research-only"),
            ("RESEARCH USE ONLY", "MIT", "research-only"),
            ("This is non-commercial software.", "MIT", "NC"),
            ("Non-Commercial", "MIT", "NC"),
            ("noncommercial license applies.", "MIT", "NC"),
            ("Licensed under BSD-nc terms.", "MIT", "NC"),
            ("You must share-alike any derivatives.", "MIT", "SA"),
            ("ShareAlike", "MIT", "SA"),
            ("This is CC-BY-SA-4.0.", "MIT", "SA"),
            ("Affero General Public License.", "MIT", "AGPL"),
            ("AFFERO", "MIT", "AGPL"),
            ("distributed under agpl-3.0", "MIT", "AGPL"),
            ("GNU Lesser General Public License v3.", "MIT", "LGPL"),
            ("lgpl-2.1 applies here", "MIT", "LGPL"),
            ("GNU General Public License v2.", "MIT", "GPL"),
            ("gpl-3.0-only", "MIT", "GPL"),
            ("Mozilla Public License 2.0.", "MIT", "MPL"),
            ("mpl-2.0 terms", "MIT", "MPL"),
            ("SIL Open Font License 1.1.", "MIT", "OFL"),
            ("ofl-1.1 applies", "MIT", "OFL"),
            ("Permission is hereby granted, free of charge.", "MIT", ""),
            ("Licensed under the Apache License, Version 2.0.", "Apache-2.0", ""),
            ("Permission to use, copy, modify, and/or distribute this software.", "0BSD", ""),
            ("Permission to use, copy, modify, and distribute this software.", "ISC", ""),
            ("CC0 1.0 Universal", "CC0-1.0", ""),
            ("This software is provided 'as-is', without any warranty.", "Zlib", ""),
            ("Free and unencumbered software in the public domain.", "Unlicense", ""),
            ("Between the Python Software Foundation and you.", "PSF-2.0", ""),
            ("You are free to share and adapt this material.", "CC-BY-4.0", ""),
            ("Redistribution and use in source and binary forms.", "BSD-2-Clause", ""),
            ("Neither the name of the copyright holder may be used.", "BSD-3-Clause", ""),
            (clean, "WTFPL", "disallowed WTFPL"),
            (clean, "GPL-3.0", "disallowed GPL-3.0"),
            (clean, "LGPL-2.1", "disallowed LGPL-2.1"),
            (clean, "AGPL-3.0", "disallowed AGPL-3.0"),
            (clean, "MPL-2.0", "disallowed MPL-2.0"),
            (clean, "OFL-1.1", "disallowed OFL-1.1"),
            // The words are looked at before the header.
            ("SPDX-License-Identifier: GPL-3.0\nClean.", "MIT", "GPL"),
            ("SPDX-License-Identifier: WTFPL\nClean.", "MIT", "disallowed MIT"),
            ("SPDX-License-Identifier: MIT\nClean.", "MIT", ""),
        ] {
            let got = verdict(text, spdx).err().unwrap_or_default();
            assert_eq!(got, expected, "{spdx}: {text:?}");
        }
    }

    #[test]
    fn a_task_needs_an_allowed_project_and_its_pinned_licence() {
        let plain = |spdx, licence| json!({"spdx": spdx, "licence": licence, "bundled": false});
        let defects = |licence| json!({"id": "defects4j", "spdx": "MIT", "licence": licence});
        let bundled = |upstream| json!({"spdx": "MIT", "licence": "LICENSE", "bundled": true, "upstream": upstream});
        let pinned = bundled(
            json!({"foo/bar": {"abc123": {"licence": "LICENSE", "spdx": "MIT"}}}),
        );
        let row = |repo, project, commit| json!({"repo": repo, "project": project, "base_commit": commit});
        let mit = Some("Permission is hereby granted, free of charge.");
        for (case, source, row, text, expected) in [
            (
                "a refused project",
                plain("MIT", "LICENSE"),
                row("pylint-dev/pylint", "", "abc"),
                None,
                Err("pylint-dev"),
            ),
            (
                "a refused project in other case",
                plain("MIT", "LICENSE"),
                row("Pylint-Dev/PyLint", "", "abc"),
                None,
                Err("pylint-dev"),
            ),
            (
                "Chart as the project",
                defects("LICENSE"),
                row("some/repo", "Chart", "abc"),
                None,
                Err("Chart"),
            ),
            (
                "Chart as the repository",
                defects("LICENSE"),
                row("chart", "", "abc"),
                None,
                Err("Chart"),
            ),
            (
                "another Defects4J project",
                defects("LICENSE.txt"),
                row("other/repo", "Lang", "abc"),
                None,
                Ok(("MIT", "LICENSE.txt")),
            ),
            (
                "one licence for the source",
                plain("Apache-2.0", "NOTICE"),
                row("foo/bar", "", "def"),
                None,
                Ok(("Apache-2.0", "NOTICE")),
            ),
            (
                "no word about bundling",
                json!({"spdx": "ISC", "licence": "COPYING"}),
                row("foo/bar", "", "def"),
                None,
                Ok(("ISC", "COPYING")),
            ),
            (
                "bundled without a repository",
                bundled(json!({})),
                row("", "", "abc123"),
                None,
                Err("missing repository pin"),
            ),
            (
                "bundled without a commit",
                bundled(json!({})),
                row("foo/bar", "", ""),
                None,
                Err("missing repository pin"),
            ),
            (
                "bundled and pinned",
                pinned.clone(),
                row("foo/bar", "", "abc123"),
                mit,
                Ok(("MIT", "LICENSE")),
            ),
            (
                "a pinned text that is not there",
                pinned.clone(),
                row("foo/bar", "", "abc123"),
                None,
                Err("missing"),
            ),
            (
                "a pinned text with forbidden words",
                pinned,
                row("foo/bar", "", "abc123"),
                Some("GNU General Public License version 3."),
                Err("GPL"),
            ),
        ] {
            let files: BTreeMap<_, _> = text
                .map(|t: &str| ("LICENSE".to_string(), t.as_bytes().to_vec()))
                .into_iter()
                .collect();
            let got = gate(&source, &row, &files);
            let got = got.as_ref().map(|(a, b)| (*a, *b)).map_err(String::as_str);
            assert_eq!(got, expected, "{case}");
        }
    }
}

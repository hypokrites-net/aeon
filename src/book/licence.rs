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
    fn allow_contains_permissive_ids() {
        for id in [
            "MIT",
            "Apache-2.0",
            "0BSD",
            "Unlicense",
            "CC0-1.0",
            "Zlib",
            "ISC",
        ] {
            assert!(ALLOW.contains(&id), "{id} should be in ALLOW");
        }
    }

    #[test]
    fn allow_excludes_copyleft() {
        for id in ["GPL-3.0", "LGPL-2.1", "AGPL-3.0", "MPL-2.0", "OFL-1.1"] {
            assert!(!ALLOW.contains(&id), "{id} must not be in ALLOW");
        }
    }

    #[test]
    fn verdict_empty_text_is_missing() {
        assert_eq!(verdict("", "MIT").unwrap_err(), "missing");
    }

    #[test]
    fn verdict_whitespace_only_is_missing() {
        assert_eq!(verdict("   \n\t  ", "MIT").unwrap_err(), "missing");
    }

    #[test]
    fn verdict_rejects_research_only() {
        assert_eq!(
            verdict("For research use only.", "MIT").unwrap_err(),
            "research-only"
        );
    }

    #[test]
    fn verdict_rejects_non_commercial() {
        assert_eq!(
            verdict("This is non-commercial software.", "MIT").unwrap_err(),
            "NC"
        );
    }

    #[test]
    fn verdict_rejects_noncommercial_one_word() {
        assert_eq!(
            verdict("noncommercial license applies.", "MIT").unwrap_err(),
            "NC"
        );
    }

    #[test]
    fn verdict_rejects_hyphen_nc() {
        assert_eq!(
            verdict("Licensed under BSD-nc terms.", "MIT").unwrap_err(),
            "NC"
        );
    }

    #[test]
    fn verdict_rejects_sharealike() {
        assert_eq!(
            verdict("You must share-alike any derivatives.", "MIT").unwrap_err(),
            "SA"
        );
    }

    #[test]
    fn verdict_rejects_hyphen_sa() {
        assert_eq!(verdict("This is CC-BY-SA-4.0.", "MIT").unwrap_err(), "SA");
    }

    #[test]
    fn verdict_rejects_affero() {
        assert_eq!(
            verdict("Affero General Public License.", "MIT").unwrap_err(),
            "AGPL"
        );
    }

    #[test]
    fn verdict_rejects_agpl_lowercase() {
        assert_eq!(
            verdict("distributed under agpl-3.0", "MIT").unwrap_err(),
            "AGPL"
        );
    }

    #[test]
    fn verdict_rejects_lesser_gpl() {
        assert_eq!(
            verdict("GNU Lesser General Public License v3.", "MIT").unwrap_err(),
            "LGPL"
        );
    }

    #[test]
    fn verdict_rejects_lgpl_short() {
        assert_eq!(verdict("lgpl-2.1 applies here", "MIT").unwrap_err(), "LGPL");
    }

    #[test]
    fn verdict_rejects_gpl() {
        assert_eq!(
            verdict("GNU General Public License v2.", "MIT").unwrap_err(),
            "GPL"
        );
    }

    #[test]
    fn verdict_rejects_gpl_short() {
        assert_eq!(verdict("gpl-3.0-only", "MIT").unwrap_err(), "GPL");
    }

    #[test]
    fn verdict_rejects_mpl() {
        assert_eq!(
            verdict("Mozilla Public License 2.0.", "MIT").unwrap_err(),
            "MPL"
        );
    }

    #[test]
    fn verdict_rejects_mpl_short() {
        assert_eq!(verdict("mpl-2.0 terms", "MIT").unwrap_err(), "MPL");
    }

    #[test]
    fn verdict_rejects_ofl() {
        assert_eq!(
            verdict("SIL Open Font License 1.1.", "MIT").unwrap_err(),
            "OFL"
        );
    }

    #[test]
    fn verdict_rejects_ofl_short() {
        assert_eq!(verdict("ofl-1.1 applies", "MIT").unwrap_err(), "OFL");
    }

    #[test]
    fn verdict_accepts_mit_text() {
        let text = "Permission is hereby granted, free of charge, to any person \
                    obtaining a copy of this software.";
        assert!(verdict(text, "MIT").is_ok());
    }

    #[test]
    fn verdict_accepts_apache_text() {
        assert!(verdict(
            "Licensed under the Apache License, Version 2.0.",
            "Apache-2.0"
        )
        .is_ok());
    }

    #[test]
    fn verdict_accepts_zero_bsd() {
        let text = "Permission to use, copy, modify, and/or distribute this \
                    software for any purpose with or without fee is hereby granted.";
        assert!(verdict(text, "0BSD").is_ok());
    }

    #[test]
    fn verdict_accepts_cc0() {
        assert!(verdict("CC0 1.0 Universal", "CC0-1.0").is_ok());
    }

    #[test]
    fn verdict_accepts_zlib() {
        let text = "This software is provided 'as-is', without any express or implied warranty.";
        assert!(verdict(text, "Zlib").is_ok());
    }

    #[test]
    fn verdict_accepts_unlicense() {
        let text = "This is free and unencumbered software released into the public domain.";
        assert!(verdict(text, "Unlicense").is_ok());
    }

    #[test]
    fn verdict_accepts_psf() {
        let text = "This LICENSE AGREEMENT is between the Python Software Foundation.";
        assert!(verdict(text, "PSF-2.0").is_ok());
    }

    #[test]
    fn verdict_accepts_cc_by() {
        assert!(verdict(
            "You are free to share and adapt this material.",
            "CC-BY-4.0"
        )
        .is_ok());
    }

    #[test]
    fn verdict_accepts_bsd2() {
        let text = "Redistribution and use in source and binary forms are permitted.";
        assert!(verdict(text, "BSD-2-Clause").is_ok());
    }

    #[test]
    fn verdict_accepts_bsd3() {
        let text = "Neither the name of the copyright holder nor the names of its \
                    contributors may be used to endorse or promote products.";
        assert!(verdict(text, "BSD-3-Clause").is_ok());
    }

    #[test]
    fn verdict_accepts_isc() {
        let text = "Permission to use, copy, modify, and distribute this software \
                    for any purpose with or without fee is hereby granted.";
        assert!(verdict(text, "ISC").is_ok());
    }

    #[test]
    fn verdict_rejects_unknown_spdx() {
        let text = "Some permissive-sounding licence text without forbidden words.";
        assert_eq!(verdict(text, "WTFPL").unwrap_err(), "disallowed WTFPL");
    }

    #[test]
    fn verdict_rejects_gpl_spdx_even_if_text_clean() {
        let text = "Clean text with no forbidden keywords.";
        assert_eq!(verdict(text, "GPL-3.0").unwrap_err(), "disallowed GPL-3.0");
    }

    #[test]
    fn verdict_rejects_mismatched_spdx_header() {
        // "GPL-3.0" contains the needle "gpl", so the needle check fires
        // before the SPDX-header-mismatch check.
        let text = "SPDX-License-Identifier: GPL-3.0\nSome clean text.";
        assert_eq!(verdict(text, "MIT").unwrap_err(), "GPL");
    }

    #[test]
    fn verdict_rejects_spdx_header_not_in_allow() {
        // Header mismatch without a forbidden needle in the text.
        let text = "SPDX-License-Identifier: WTFPL\nPermission is hereby granted.";
        assert_eq!(verdict(text, "MIT").unwrap_err(), "disallowed MIT");
    }

    #[test]
    fn verdict_accepts_matching_spdx_header() {
        let text = "SPDX-License-Identifier: MIT\nPermission is hereby granted.";
        assert!(verdict(text, "MIT").is_ok());
    }

    #[test]
    fn verdict_accepts_no_spdx_header() {
        let text = "Permission is hereby granted, free of charge.";
        assert!(verdict(text, "MIT").is_ok());
    }

    #[test]
    fn verdict_needles_are_case_insensitive() {
        assert_eq!(
            verdict("RESEARCH USE ONLY", "MIT").unwrap_err(),
            "research-only"
        );
        assert_eq!(verdict("Non-Commercial", "MIT").unwrap_err(), "NC");
        assert_eq!(verdict("ShareAlike", "MIT").unwrap_err(), "SA");
        assert_eq!(verdict("AFFERO", "MIT").unwrap_err(), "AGPL");
    }

    #[test]
    fn gate_rejects_pylint_dev_repo() {
        let s = json!({"spdx": "MIT", "licence": "LICENSE", "bundled": false});
        let row = json!({"repo": "pylint-dev/pylint", "base_commit": "abc"});
        let files = BTreeMap::new();
        assert_eq!(gate(&s, &row, &files).unwrap_err(), "pylint-dev");
    }

    #[test]
    fn gate_rejects_pylint_dev_case_insensitive() {
        let s = json!({"spdx": "MIT", "licence": "LICENSE", "bundled": false});
        let row = json!({"repo": "Pylint-Dev/PyLint", "base_commit": "abc"});
        let files = BTreeMap::new();
        assert_eq!(gate(&s, &row, &files).unwrap_err(), "pylint-dev");
    }

    #[test]
    fn gate_rejects_defects4j_chart_project() {
        let s = json!({"id": "defects4j", "spdx": "MIT", "licence": "LICENSE", "bundled": false});
        let row = json!({"repo": "some/repo", "project": "Chart", "base_commit": "abc"});
        let files = BTreeMap::new();
        assert_eq!(gate(&s, &row, &files).unwrap_err(), "Chart");
    }

    #[test]
    fn gate_rejects_defects4j_chart_repo_field() {
        let s = json!({"id": "defects4j", "spdx": "MIT", "licence": "LICENSE", "bundled": false});
        let row = json!({"repo": "chart", "base_commit": "abc"});
        let files = BTreeMap::new();
        assert_eq!(gate(&s, &row, &files).unwrap_err(), "Chart");
    }

    #[test]
    fn gate_allows_defects4j_non_chart() {
        let s =
            json!({"id": "defects4j", "spdx": "MIT", "licence": "LICENSE.txt", "bundled": false});
        let row = json!({"repo": "other/repo", "project": "Lang", "base_commit": "abc"});
        let files = BTreeMap::new();
        let (spdx, name) = gate(&s, &row, &files).unwrap();
        assert_eq!(spdx, "MIT");
        assert_eq!(name, "LICENSE.txt");
    }

    #[test]
    fn gate_non_bundled_returns_spdx_and_licence() {
        let s = json!({"spdx": "Apache-2.0", "licence": "NOTICE", "bundled": false});
        let row = json!({"repo": "foo/bar", "base_commit": "def"});
        let files = BTreeMap::new();
        let (spdx, name) = gate(&s, &row, &files).unwrap();
        assert_eq!(spdx, "Apache-2.0");
        assert_eq!(name, "NOTICE");
    }

    #[test]
    fn gate_missing_bundled_field_treated_as_non_bundled() {
        let s = json!({"spdx": "ISC", "licence": "COPYING"});
        let row = json!({"repo": "foo/bar", "base_commit": "def"});
        let files = BTreeMap::new();
        let (spdx, name) = gate(&s, &row, &files).unwrap();
        assert_eq!(spdx, "ISC");
        assert_eq!(name, "COPYING");
    }

    #[test]
    fn gate_bundled_missing_repo_errors() {
        let s = json!({"spdx": "MIT", "licence": "LICENSE", "bundled": true, "upstream": {}});
        let row = json!({"repo": "", "base_commit": "abc123"});
        let files = BTreeMap::new();
        assert_eq!(
            gate(&s, &row, &files).unwrap_err(),
            "missing repository pin"
        );
    }

    #[test]
    fn gate_bundled_missing_commit_errors() {
        let s = json!({"spdx": "MIT", "licence": "LICENSE", "bundled": true, "upstream": {}});
        let row = json!({"repo": "foo/bar", "base_commit": ""});
        let files = BTreeMap::new();
        assert_eq!(
            gate(&s, &row, &files).unwrap_err(),
            "missing repository pin"
        );
    }

    #[test]
    fn gate_bundled_valid_returns_pin_licence() {
        let mit_text = "Permission is hereby granted, free of charge, to any person \
                        obtaining a copy of this software.";
        let files: BTreeMap<String, Vec<u8>> =
            [("LICENSE".to_string(), mit_text.as_bytes().to_vec())]
                .into_iter()
                .collect();
        let s = json!({
            "spdx": "MIT",
            "licence": "LICENSE",
            "bundled": true,
            "upstream": {
                "foo/bar": {
                    "abc123": {
                        "licence": "LICENSE",
                        "spdx": "MIT"
                    }
                }
            }
        });
        let row = json!({"repo": "foo/bar", "base_commit": "abc123"});
        let (spdx, name) = gate(&s, &row, &files).unwrap();
        assert_eq!(spdx, "MIT");
        assert_eq!(name, "LICENSE");
    }

    #[test]
    fn gate_bundled_missing_file_in_map() {
        let files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        let s = json!({
            "spdx": "MIT",
            "licence": "LICENSE",
            "bundled": true,
            "upstream": {
                "foo/bar": {
                    "abc123": {
                        "licence": "LICENSE",
                        "spdx": "MIT"
                    }
                }
            }
        });
        let row = json!({"repo": "foo/bar", "base_commit": "abc123"});
        assert_eq!(gate(&s, &row, &files).unwrap_err(), "missing");
    }

    #[test]
    fn gate_bundled_file_with_forbidden_text() {
        let gpl_text = "GNU General Public License version 3.";
        let files: BTreeMap<String, Vec<u8>> =
            [("LICENSE".to_string(), gpl_text.as_bytes().to_vec())]
                .into_iter()
                .collect();
        let s = json!({
            "spdx": "MIT",
            "licence": "LICENSE",
            "bundled": true,
            "upstream": {
                "foo/bar": {
                    "abc123": {
                        "licence": "LICENSE",
                        "spdx": "MIT"
                    }
                }
            }
        });
        let row = json!({"repo": "foo/bar", "base_commit": "abc123"});
        assert_eq!(gate(&s, &row, &files).unwrap_err(), "GPL");
    }
}

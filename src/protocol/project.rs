// SPDX-License-Identifier: BSD-3-Clause
//! The project of a task, the part after `::` in `T12::Website`. Any name
//! will do; the state dir may hold a list, and then only the listed projects
//! are taken. Events written before are read as they are, never checked.
use super::a2a::Task;
use std::path::{Path, PathBuf};

/// The longest project name, sub-projects included.
pub const MAX: usize = 64;

/// The name `aeon record file` keeps the list of projects under.
pub const FILE: &str = "projects";

const RULE: &str = "1 to 64 letters, digits, spaces and _ - &, with a sub-project after a dot, as in T12::Website or T12::Website.Shop";

/// The name without the spaces around it and its parts, or None when it is
/// no project name.
pub fn normal(name: &str) -> Option<String> {
    let parts: Vec<_> = name.split('.').map(str::trim).collect();
    let valid = parts.iter().all(|part| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '_' | '-' | '&'))
    });
    let name = parts.join(".");
    (valid && name.chars().count() <= MAX).then_some(name)
}

/// [`normal`], or what is wrong with the name.
pub fn checked(name: &str) -> Result<String, String> {
    normal(name).ok_or_else(|| format!("{name:?} is no project name: {RULE}"))
}

/// Whether two names mean one project.
pub fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// The projects the user listed; empty when any name will do.
#[derive(Clone, Debug, Default)]
pub struct List {
    path: PathBuf,
    names: Vec<String>,
}

impl List {
    /// One name a line; empty lines and those that begin with `#` say nothing.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut names = Vec::new();
        for (i, line) in text.lines().enumerate() {
            let line = line.trim();
            if !line.is_empty() && !line.starts_with('#') {
                names.push(checked(line).map_err(|e| format!("line {}: {e}", i + 1))?);
            }
        }
        Ok(Self {
            names,
            ..Self::default()
        })
    }

    /// The list in `state`. One that is there and cannot be read is an error,
    /// so that it never lets every name pass.
    pub fn load(state: &Path) -> Result<Self, String> {
        let path = crate::store::config(state, FILE);
        if matches!(path.try_exists(), Ok(false)) {
            return Ok(Self::default());
        }
        let list = crate::bounded::read_text(&path, crate::bounded::STATE_MAX)
            .map_err(|e| e.to_string())
            .and_then(|text| Self::parse(&text))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Self { path, ..list })
    }

    /// The project as the list spells it. A sub-project of a listed one is
    /// known too, spelt as given.
    pub fn find(&self, name: &str) -> Result<String, String> {
        if self.names.is_empty() {
            return Ok(name.to_owned());
        }
        let parts: Vec<_> = name.split('.').collect();
        // The longest listed name first: `Website.Shop` before `Website`.
        for n in (1..=parts.len()).rev() {
            let head = parts[..n].join(".");
            if let Some(known) = self.names.iter().find(|k| same(k, &head)) {
                return Ok([&[known.as_str()], &parts[n..]].concat().join("."));
            }
        }
        Err(format!(
            "unknown project {name:?}: the list {} has {} (each also with a sub-project after a dot); `aeon record file {FILE} PATH` replaces the list",
            self.path.display(),
            self.names.join(", ")
        ))
    }
}

/// Check the project of `task` against the list in `state` and spell it as
/// the list does. A task without a project is left to who needs one.
pub fn check(task: &mut Task, state: &Path) -> Result<(), String> {
    if let Some(name) = task.meta(KEY) {
        let name = List::load(state)?.find(name)?;
        task.metadata.insert(KEY.into(), name.into());
    }
    Ok(())
}

/// [`check`] for a task given as `ID::PROJECT`, which it returns.
pub fn check_id(id: &str, state: &Path) -> Result<String, String> {
    let mut task = Task::from_value(&serde_json::json!({"id": id}))?;
    check(&mut task, state)?;
    Ok(match task.meta(KEY) {
        Some(project) => format!("{}::{project}", task.id),
        None => task.id,
    })
}

/// The metadata key of a task's project.
pub const KEY: &str = "liminal.project";

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_project_is_any_plain_name() {
        for name in [
            "Website",
            "x",
            "my shop 2",
            "R&D",
            "snake_case-and-dash",
            "Bücher",
            "Website.Shop",
            "Website.Shop.Cart",
        ] {
            assert_eq!(normal(name).as_deref(), Some(name));
        }
        assert_eq!(normal("  Website . Shop ").unwrap(), "Website.Shop");
        assert!(normal(&"é".repeat(64)).is_some());
        for name in [
            "", "  ", ".", "..", ".git", "Website.", "a..b", "a/b", "a\\b", "C:", "../x", "a\nb",
            "a\tb", "a\u{7f}b", "a::b", "a*", "\"a\"",
        ] {
            assert_eq!(normal(name), None, "{name:?}");
        }
        assert!(normal(&"a".repeat(65)).is_none());
        assert!(normal(&format!("{}.b", "a".repeat(63))).is_none());
    }

    fn state(name: &str, list: Option<&str>) -> crate::scratch::Scratch {
        let dir = crate::scratch::test_dir(&format!("project-{name}"));
        if let Some(text) = list {
            let path = crate::store::config(&dir, FILE);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        dir
    }

    #[test]
    fn without_a_list_every_name_is_known() {
        for list in [None, Some(""), Some("\u{feff}# none yet\r\n\r\n")] {
            let dir = state("none", list);
            assert_eq!(check_id("T1::Anything", &dir).unwrap(), "T1::Anything");
            assert_eq!(check_id("T1", &dir).unwrap(), "T1");
        }
    }

    #[test]
    fn a_list_knows_its_projects_without_case_and_their_sub_projects() {
        let dir = state(
            "list",
            Some("\u{feff}# mine\r\n Website \r\n\nR&D\nTools.Build\n"),
        );
        for (given, known) in [
            ("T1::Website", "T1::Website"),
            ("T1::wEBSITE", "T1::Website"),
            ("T1:: r&d ", "T1::R&D"),
            ("T1::website.Shop", "T1::Website.Shop"),
            ("T1::tools.build.Linux", "T1::Tools.Build.Linux"),
        ] {
            assert_eq!(check_id(given, &dir).unwrap(), known);
        }
        for unknown in ["Shop", "Web", "Websites", "Tools", "Tools.Test"] {
            let e = check_id(&format!("T1::{unknown}"), &dir).unwrap_err();
            let path = crate::store::config(&dir, FILE);
            assert!(e.contains(&path.display().to_string()), "{e}");
            assert!(e.contains(unknown) && e.contains("Website, R&D"), "{e}");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_damaged_list_lets_nothing_pass() {
        let dir = state("damaged", Some("Website\na/b\n"));
        let e = check_id("T1::Website", &dir).unwrap_err();
        assert!(e.contains("line 2") && e.contains(FILE), "{e}");
        // What names no project does not need the list.
        assert_eq!(check_id("T1", &dir).unwrap(), "T1");
        fs::remove_dir_all(dir).unwrap();
    }
}

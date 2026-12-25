// SPDX-License-Identifier: BSD-3-Clause
use super::{Git, base_branch};
use crate::quiet;
use std::{
    collections::BTreeSet,
    io::{self, ErrorKind::InvalidData},
    path::{Path, PathBuf},
};

/// The caller supplies a trusted absolute Git executable supporting
/// --no-lazy-fetch and canonical local roots with trusted, stable metadata
/// (including pointers, config and object stores). Never admit remote mounts
/// or untrusted writable Git directories to these allowlists.
pub struct LocalGit {
    pub executable: PathBuf,
    pub trees: BTreeSet<PathBuf>,
    pub common_dirs: BTreeSet<PathBuf>,
}

const LIMIT: u64 = 16 * 1024 * 1024;

fn safe(keys: &[u8]) -> bool {
    keys.split(|b| *b == 0).all(|key| {
        let key = key.to_ascii_lowercase();
        !(key.starts_with(b"submodule.") && key != b"submodule.recurse")
            && !key.ends_with(b".promisor")
            && !key.ends_with(b".partialclonefilter")
            && ![
                "filter.",
                "include.",
                "includeif.",
                "maintenance.",
                "extensions.partialclone",
                "core.worktree",
                "core.alternaterefscommand",
                "core.sshcommand",
                "core.gitproxy",
                "log.showsignature",
            ]
            .iter()
            .any(|s| key.starts_with(s.as_bytes()))
    })
}

impl LocalGit {
    fn run(&self, tree: &Path, args: &[&str]) -> io::Result<Vec<u8>> {
        let mut cmd = quiet::command(&self.executable);
        cmd.current_dir(tree).env_clear();
        if cfg!(windows)
            && let Some(root) = std::env::var_os("SystemRoot")
        {
            cmd.env("SystemRoot", root);
        }
        cmd.env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .env("GIT_ALLOW_PROTOCOL", "")
            .env("GIT_TERMINAL_PROMPT", "0")
            .args([
                "--no-pager",
                "--no-optional-locks",
                "--no-lazy-fetch",
                "--no-replace-objects",
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "submodule.recurse=false",
                "-c",
                "core.untrackedCache=false",
                "-c",
                "gc.auto=0",
            ])
            .args(args);
        let out = quiet::output(&mut cmd, vec![], super::LONG, LIMIT)?;
        if !out.status.success() {
            return Err(InvalidData.into());
        }
        Ok(out.stdout)
    }
}

impl Git for LocalGit {
    fn common(&self, tree: &Path) -> io::Result<PathBuf> {
        if !self.executable.is_absolute()
            || !self.trees.contains(tree)
            || !tree.join(".git").exists()
            || !safe(&self.run(
                tree,
                &["config", "--no-includes", "--name-only", "--list", "-z"],
            )?)
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let raw = self.run(
            tree,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--git-common-dir",
                "--show-toplevel",
            ],
        )?;
        let mut paths = std::str::from_utf8(&raw).map_err(|_| InvalidData)?.lines();
        let common = Path::new(paths.next().ok_or(InvalidData)?).canonicalize()?;
        let root = Path::new(paths.next().ok_or(InvalidData)?).canonicalize()?;
        if paths.next().is_some() || root != tree || !self.common_dirs.contains(&common) {
            return Err(InvalidData.into());
        }
        Ok(common)
    }

    fn landed(&self, tree: &Path, since: u64) -> io::Result<Vec<u8>> {
        self.common(tree)?;
        let git = |args: &[&str]| String::from_utf8(self.run(tree, args).ok()?).ok();
        let Some(base) = base_branch(git) else {
            // Nothing has landed anywhere yet.
            return Ok(Vec::new());
        };
        self.run(
            tree,
            &[
                "log",
                "--no-merges",
                "--format=@%H %ct %ae%x00%B",
                "--no-notes",
                "--no-show-signature",
                "--no-color",
                &base,
                &format!("--since-as-filter=@{since}"),
                "--numstat",
                "-z",
                "--no-ext-diff",
                "--no-textconv",
                "--ignore-submodules=all",
                "--find-renames",
                "--",
            ],
        )
    }
}

#[cfg(test)]
mod safe_tests {
    use super::*;

    #[test]
    fn unsafe_configuration() {
        assert!(safe(
            b"submodule.recurse\0remote.origin.url\0core.filemode\0core.fsmonitor\0"
        ));
        for key in [
            "remote.origin.promisor",
            "filter.lfs.process",
            "includeIf.gitdir:x.path",
            "extensions.partialClone",
            "submodule.x.update",
        ] {
            assert!(!safe(key.as_bytes()));
        }
    }

    #[test]
    fn allows_empty_and_plain_keys() {
        assert!(safe(b""));
        assert!(safe(b"user.name"));
        assert!(safe(b"submodule.recurse"));
    }

    #[test]
    fn rejects_other_submodule_keys() {
        assert!(!safe(b"submodule.x.url"));
    }

    #[test]
    fn rejects_promisor_and_partialclonefilter_regardless_of_case() {
        assert!(!safe(b"remote.origin.promisor"));
        assert!(!safe(b"REMOTE.ORIGIN.PARTIALCLONEFILTER"));
    }

    #[test]
    fn rejects_each_forbidden_prefix() {
        for prefix in [
            "filter.",
            "include.",
            "includeif.",
            "maintenance.",
            "extensions.partialclone",
            "core.worktree",
            "core.alternaterefscommand",
            "core.sshcommand",
            "core.gitproxy",
            "log.showsignature",
        ] {
            assert!(
                !safe(prefix.as_bytes()),
                "prefix should be rejected: {prefix}"
            );
        }
    }

    #[test]
    fn rejects_mixed_allowed_and_forbidden() {
        assert!(!safe(b"user.name\0filter.lfs.clean"));
    }
}

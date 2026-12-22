// SPDX-License-Identifier: BSD-3-Clause
use super::{Git, Query, parse::oid};
use std::{
    collections::BTreeSet,
    io::{self, ErrorKind::InvalidData, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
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
const MAIN: &str = "--glob=refs/heads/mai[n]";
const STAT: &[&str] = &[
    "--numstat",
    "-z",
    "--no-ext-diff",
    "--no-textconv",
    "--ignore-submodules=all",
    "--find-renames",
];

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
        let mut cmd = Command::new(&self.executable);
        cmd.current_dir(tree).env_clear();
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
            if let Some(root) = std::env::var_os("SystemRoot") {
                cmd.env("SystemRoot", root);
            }
        }
        let mut child = cmd
            .env("GIT_CONFIG_NOSYSTEM", "1")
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
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut data = Vec::new();
        let result = child
            .stdout
            .take()
            .unwrap()
            .take(LIMIT + 1)
            .read_to_end(&mut data);
        let status = child.wait()?;
        result?;
        if !status.success() || data.len() as u64 > LIMIT {
            return Err(InvalidData.into());
        }
        Ok(data)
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

    fn read(&self, tree: &Path, query: Query) -> io::Result<Vec<u8>> {
        self.common(tree)?;
        let arg;
        let mut args = match query {
            Query::Status => {
                return self.run(
                    tree,
                    &[
                        "status",
                        "--porcelain=v2",
                        "--branch",
                        "--no-ahead-behind",
                        "-z",
                        "--untracked-files=normal",
                        "--ignore-submodules=all",
                    ],
                );
            }
            Query::Diff => vec!["diff", "HEAD"],
            Query::EmptyTree => {
                let raw = self.run(tree, &["hash-object", "-t", "tree", "--stdin"])?;
                arg = String::from_utf8(raw).map_err(|_| InvalidData)?;
                if !oid(arg.trim()) {
                    return Err(InvalidData.into());
                }
                vec!["diff", arg.trim()]
            }
            Query::Branch | Query::Main(_) => {
                let mut args = vec![
                    "log",
                    "--no-merges",
                    "--format=@%H %ct%x00%B",
                    "--no-notes",
                    "--no-show-signature",
                    "--no-color",
                ];
                if let Query::Main(start) = query {
                    arg = format!("--since-as-filter=@{start}");
                    args.extend([MAIN, &arg]);
                } else {
                    args.extend(["HEAD", "--not", MAIN]);
                }
                args
            }
        };
        args.extend(STAT);
        args.push("--");
        self.run(tree, &args)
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

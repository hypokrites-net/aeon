// SPDX-License-Identifier: BSD-3-Clause
//! `aeon install`: a copy of this program in the account's own folder of
//! programs, so that `aeon` starts it anywhere. It fetches nothing, needs no
//! rights of an administrator and changes no settings of the system: where the
//! folder is not on the path it says what would put it there.

use crate::settings::same;
use crate::{wrong_line, wrong_words};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub(crate) const NAME: &str = if cfg!(windows) { "aeon.exe" } else { "aeon" };

/// What `aeon` starts, first to last on the path, each once.
pub(crate) fn on_path(path: Option<&OsStr>) -> Vec<PathBuf> {
    let names: &[&str] = match cfg!(windows) {
        true => &["aeon.com", NAME, "aeon.bat", "aeon.cmd"],
        false => &[NAME],
    };
    let dirs = path.map(|path| std::env::split_paths(path).collect::<Vec<_>>());
    let dirs = dirs.into_iter().flatten().filter(|dir| dir.is_absolute());
    let mut found: Vec<PathBuf> = Vec::new();
    for file in dirs.flat_map(|dir| names.iter().map(move |name| dir.join(name))) {
        if runs(&file) && !found.iter().any(|known| same(known, &file)) {
            found.push(file);
        }
    }
    found
}

fn runs(file: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = fs::metadata(file);
        meta.is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    file.is_file()
}

/// Whether two files are one program: the same file, or a copy of it.
pub(crate) fn copies(a: &Path, b: &Path) -> bool {
    let long = |file: &Path| fs::metadata(file).map(|meta| meta.len()).ok();
    same(a, b)
        || long(a).is_some()
            && long(a) == long(b)
            && matches!((fs::read(a), fs::read(b)), (Ok(a), Ok(b)) if a == b)
}

/// The account's own folder of programs: the first of the usual ones that is
/// on the path, else the first.
pub(crate) fn folder(home: &Path, path: Option<&OsStr>) -> PathBuf {
    let usual = match cfg!(windows) {
        true => [r"AppData\Local\Programs\Aeon", r".local\bin", "bin"],
        false => [".local/bin", "bin", ".cargo/bin"],
    };
    let all = usual.map(|dir| home.join(dir));
    let there = all.iter().find(|dir| dir.is_dir() && listed(dir, path));
    there.unwrap_or(&all[0]).clone()
}

/// Whether this folder is on the path.
pub(crate) fn listed(dir: &Path, path: Option<&OsStr>) -> bool {
    path.is_some_and(|path| std::env::split_paths(path).any(|on| same(&on, dir)))
}

/// What a person types once to have this folder on the path from then on.
pub(crate) fn way(dir: &Path) -> String {
    let dir = dir.display().to_string();
    match cfg!(windows) {
        true => format!(
            "[Environment]::SetEnvironmentVariable('Path', \
             [Environment]::GetEnvironmentVariable('Path', 'User') + ';{}', 'User')",
            dir.replace('\'', "''")
        ),
        false => {
            // In quotes twice: here, and in the line that the file gets.
            let inside = |all: String, c| match "\\\"$`".contains(c) {
                true => format!("{all}\\{c}"),
                false => format!("{all}{c}"),
            };
            let dir = dir.chars().fold(String::new(), inside);
            let dir = dir.replace('\'', r"'\''");
            format!("echo 'export PATH=\"{dir}:$PATH\"' >> ~/.profile")
        }
    }
}

/// Where that is typed, and from when on it holds.
pub(crate) const WAY: &str = match cfg!(windows) {
    true => "In PowerShell, once, for every terminal that you open after it",
    false => "In a shell, once, for every time that you sign in after it",
};

/// What became of a copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Put {
    New,
    /// It took the place of another one.
    Instead,
    /// It was there already.
    Same,
}

/// Copy `program` into `dir`. Another program of that name stays unless it is
/// to be replaced.
pub(crate) fn put(program: &Path, dir: &Path, replace: bool) -> io::Result<Put> {
    let to = dir.join(NAME);
    let there = to.symlink_metadata().is_ok();
    if there && copies(program, &to) {
        return Ok(Put::Same);
    }
    if there && !(replace && to.is_file()) {
        return Err(io::Error::other(format!(
            "{} is there already and is another program: aeon install --replace puts this one in \
             its place",
            to.display()
        )));
    }
    let mut from = fs::File::open(program).map_err(|e| crate::files::at(program, e))?;
    let copy = |new: &mut fs::File| {
        io::copy(&mut from, new)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            new.set_permissions(fs::Permissions::from_mode(0o755))?;
        }
        Ok(())
    };
    crate::files::replace_with(&to, copy).map_err(|e| match there {
        true => io::Error::new(
            e.kind(),
            format!("{e}. Does an Aeon run from there? End it first"),
        ),
        false => e,
    })?;
    Ok(match there {
        true => Put::Instead,
        false => Put::New,
    })
}

/// What a person has to know after it.
pub(crate) fn told(put: Put, dir: &Path, path: Option<&OsStr>) -> Vec<String> {
    let to = dir.join(NAME);
    let mut said = vec![match put {
        Put::New => format!("{} is a copy of this program", to.display()),
        Put::Instead => format!("{} is this program now", to.display()),
        Put::Same => format!("{} is this program already", to.display()),
    }];
    if !listed(dir, path) {
        said.push(format!(
            "The folder is not on your path yet, so that `aeon` does not find it. {WAY}:"
        ));
        said.push(format!("  {}", way(dir)));
    } else if let Some(first) = on_path(path).first().filter(|first| !same(first, &to)) {
        said.push(format!(
            "`aeon` still starts {}, which comes first on your path",
            first.display()
        ));
    }
    said
}

/// `aeon install [--to DIR] [--replace]`
pub fn execute(args: Vec<OsString>) -> io::Result<String> {
    let (mut to, mut replace) = (None, false);
    let mut words = args.into_iter();
    while let Some(word) = words.next() {
        match word.to_str() {
            Some("--to") if to.is_none() => {
                let dir = words.next().ok_or_else(wrong_line)?;
                to = Some(std::path::absolute(dir)?);
            }
            Some("--replace") if !replace => replace = true,
            _ => return Err(wrong_line()),
        }
    }
    crate::settings::by_the_owner()?;
    let path = std::env::var_os("PATH");
    let home = std::env::home_dir().filter(|home| home.is_absolute());
    let dir = to.or_else(|| Some(folder(&home?, path.as_deref())));
    let dir = dir.ok_or_else(|| wrong_words("no home folder: name a folder with --to DIR"))?;
    let done = put(&std::env::current_exe()?, &dir, replace)?;
    Ok(told(done, &dir, path.as_deref()).join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(dir: &Path, text: &str) -> PathBuf {
        fs::create_dir_all(dir).unwrap();
        let file = dir.join(NAME);
        fs::write(&file, text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        }
        file
    }

    fn path(dirs: &[&Path]) -> OsString {
        std::env::join_paths(dirs).unwrap()
    }

    #[test]
    fn a_copy_never_takes_the_place_of_another_program_unasked() {
        let dir = crate::scratch::test_dir("install-put");
        let mine = program(&dir.join("build"), "this one");
        let to = dir.join("own/bin");
        assert_eq!(put(&mine, &to, false).unwrap(), Put::New);
        assert!(runs(&to.join(NAME)) && copies(&mine, &to.join(NAME)));
        assert_eq!(put(&mine, &to, false).unwrap(), Put::Same);
        assert_eq!(put(&to.join(NAME), &to, true).unwrap(), Put::Same);
        program(&to, "that one");
        let why = put(&mine, &to, false).unwrap_err().to_string();
        assert!(why.contains("--replace"), "{why}");
        assert_eq!(fs::read_to_string(to.join(NAME)).unwrap(), "that one");
        assert_eq!(put(&mine, &to, true).unwrap(), Put::Instead);
        assert_eq!(fs::read_to_string(to.join(NAME)).unwrap(), "this one");
        // A folder of that name is no program.
        fs::create_dir_all(dir.join("odd").join(NAME)).unwrap();
        assert!(put(&mine, &dir.join("odd"), true).is_err());
        assert_eq!(fs::read_dir(&to).unwrap().count(), 1);
    }

    /// The whole command, by the owner and inside a run.
    #[test]
    fn a_copy_of_the_program_goes_where_it_is_told_to() {
        use crate::run::control::testing::{Sign, pretend};
        let home = crate::scratch::test_dir("install-command");
        let _trial = crate::settings::tests::trial(&home, "");
        for name in ["HOME", "LOCALAPPDATA"] {
            let home = Some(home.as_os_str().to_owned());
            crate::settings::tests::set_variable(name, home);
        }
        let install = |dir: &Path, more: &[&str]| {
            let words = ["--to".into(), dir.as_os_str().to_owned()];
            execute(
                words
                    .into_iter()
                    .chain(more.iter().map(Into::into))
                    .collect(),
            )
        };
        let (this, dir) = (std::env::current_exe().unwrap(), home.join("bin"));
        let to = dir.join(NAME);
        let said = install(&dir, &[]).unwrap();
        assert!(
            said.contains("is a copy of this program") && said.contains("not on your path"),
            "{said}"
        );
        assert!(copies(&this, &to));
        fs::write(&to, "another").unwrap();
        let why = install(&dir, &[]).unwrap_err().to_string();
        assert!(why.contains("--replace"), "{why}");
        assert_eq!(fs::read(&to).unwrap(), b"another");
        install(&dir, &["--replace"]).unwrap();
        assert!(copies(&this, &to));

        let _inside = pretend(Sign::Processes);
        let other = home.join("other");
        let why = install(&other, &[]).unwrap_err().to_string();
        assert!(why.contains("only the owner"), "{why}");
        assert!(!other.exists());
    }

    #[test]
    fn the_first_on_the_path_is_told_and_each_only_once() {
        let dir = crate::scratch::test_dir("install-path");
        let (a, b) = (dir.join("a"), dir.join("b"));
        let first = program(&a, "one");
        let second = program(&b, "two");
        let there = path(&[&dir.join("none"), &a, &b, &a]);
        assert_eq!(on_path(Some(&there)), [first, second.clone()]);
        assert!(on_path(None).is_empty());
        assert!(!copies(&a.join(NAME), &b.join(NAME)));
        // A file that nobody may run is not started.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(a.join(NAME), fs::Permissions::from_mode(0o644)).unwrap();
            assert_eq!(on_path(Some(&there)), [second]);
        }
    }

    /// The line that is copied does what it says, whatever the folder is
    /// called.
    #[test]
    fn a_folder_with_odd_signs_stays_in_its_quotes() {
        let line = way(Path::new("/home/o'neil $x/bin"));
        #[cfg(windows)]
        assert!(
            line.contains("+ ';/home/o''neil $x/bin', 'User')"),
            "{line}"
        );
        #[cfg(unix)]
        {
            let home = crate::scratch::test_dir("install-way");
            let run = |text: &str| {
                let mut sh = std::process::Command::new("sh");
                let out = sh.args(["-c", text]).env("HOME", &*home).output();
                String::from_utf8(out.unwrap().stdout).unwrap()
            };
            run(&line);
            let path = run(". ~/.profile; echo \"$PATH\"");
            assert!(path.starts_with("/home/o'neil $x/bin:"), "{path}");
        }
    }

    /// One that is on the path is taken; else the way there is told.
    #[test]
    fn the_folder_is_the_accounts_own() {
        let home = crate::scratch::test_dir("install-folder");
        let usual = folder(&home, None);
        assert!(usual.starts_with(&*home));
        let on = home.join("bin");
        fs::create_dir(&on).unwrap();
        assert_eq!(folder(&home, Some(&path(&[&on]))), on);
        let said = told(Put::New, &usual, Some(&path(&[&on]))).join("\n");
        assert!(
            said.contains("not on your path") && said.contains(&way(&usual)),
            "{said}"
        );
        assert_eq!(told(Put::New, &on, Some(&path(&[&on]))).len(), 1);
        let first = home.join("first");
        program(&first, "other");
        program(&on, "this");
        let said = told(Put::New, &on, Some(&path(&[&first, &on])));
        assert!(said[1].contains("still starts"), "{said:?}");
    }
}

// SPDX-License-Identifier: BSD-3-Clause
//! What is made of files, made again only when one of them has another size
//! or time than when it was read.
use std::{
    path::{Path, PathBuf},
    time::SystemTime,
};

type Stamp = Vec<(PathBuf, u64, Option<SystemTime>)>;

pub(crate) struct Kept<T>(Option<(Stamp, String, T)>);

impl<T> Default for Kept<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<T> Kept<T> {
    /// `with` is what else it is made of. A missing file is one state of it.
    pub fn get(
        &mut self,
        files: impl IntoIterator<Item = PathBuf>,
        with: String,
        make: impl FnOnce() -> T,
    ) -> &T {
        // Before it is read: a change meanwhile is one to read next time.
        let of = |p: PathBuf| {
            let meta = std::fs::metadata(&p).ok()?;
            Some((p, meta.len(), meta.modified().ok()))
        };
        let stamp: Stamp = files.into_iter().filter_map(of).collect();
        let same = |(old, was, _): &(Stamp, String, T)| *old == stamp && *was == with;
        let kept = self.0.take().filter(same);
        let (.., value) = self.0.insert(kept.unwrap_or_else(|| (stamp, with, make())));
        value
    }
}

/// The files of `root` that hold records, live and packed, in order.
pub(crate) fn records(root: &Path) -> Vec<PathBuf> {
    let dir = super::ledger_dir(root);
    let entries = [dir.join("archive"), dir].map(std::fs::read_dir);
    let entries = entries.into_iter().flatten().flatten().flatten();
    let mut files: Vec<_> = entries.map(|e| e.path()).collect();
    files.sort();
    files
}

/// A database's file and the one its newest changes are in.
pub(crate) fn database(path: &Path) -> [PathBuf; 2] {
    let mut log = path.as_os_str().to_owned();
    log.push("-wal");
    [path.to_owned(), log.into()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_made_again_only_after_a_change() {
        let dir = crate::scratch::test_dir("kept");
        let (a, b) = (dir.join("a"), dir.join("b"));
        std::fs::write(&a, "1").unwrap();
        let mut kept = Kept::default();
        let mut made = 0;
        let mut get = |with: &str| {
            let files = [a.clone(), b.clone()];
            *kept.get(files, with.into(), || {
                made += 1;
                made
            })
        };
        assert_eq!([get(""), get("")], [1, 1]);
        std::fs::write(&a, "12").unwrap();
        assert_eq!([get(""), get("")], [2, 2]);
        std::fs::write(&b, "").unwrap();
        assert_eq!([get(""), get("")], [3, 3]);
        // The same size, another time.
        let file = std::fs::File::options().write(true).open(&a).unwrap();
        file.set_modified(SystemTime::UNIX_EPOCH).unwrap();
        assert_eq!([get(""), get("")], [4, 4]);
        assert_eq!([get("x"), get("x"), get("")], [5, 5, 6]);
        std::fs::remove_file(&b).unwrap();
        assert_eq!(get(""), 7);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

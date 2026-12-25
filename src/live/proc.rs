// SPDX-License-Identifier: BSD-3-Clause
use crate::linux::{ProcSource, collect};
use std::{
    fs,
    io::{self, Read},
    path::Path,
    time::Duration,
};

pub(crate) struct Proc;
impl ProcSource for Proc {
    fn list(&self, path: &str) -> io::Result<Vec<String>> {
        let mut names = Vec::new();
        for item in fs::read_dir(Path::new("/proc").join(path))? {
            if names.len() == 131072 {
                return Err(io::Error::other("proc listing too large"));
            }
            names.push(item?.file_name().to_string_lossy().into_owned());
        }
        Ok(names)
    }

    fn read(&self, path: &str) -> io::Result<String> {
        let mut bytes = Vec::new();
        let limit = if path.starts_with("net/") {
            16 << 20
        } else {
            1 << 20
        };
        fs::File::open(Path::new("/proc").join(path))?
            .take(limit + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limit {
            return Err(io::Error::other("proc file too large"));
        }
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    fn link(&self, path: &str) -> io::Result<String> {
        Ok(fs::read_link(Path::new("/proc").join(path))?
            .to_string_lossy()
            .into_owned())
    }
}

pub(super) fn sample_agents(elapsed: Duration) -> io::Result<crate::Snapshot> {
    collect(&Proc, 0, elapsed, crate::run::clock_ticks())
}

/// Where a process's command costs little to read, none is kept.
#[derive(Default)]
pub(super) struct Commands {}

impl Commands {
    pub fn sample(&self, elapsed: Duration) -> io::Result<crate::Snapshot> {
        sample_agents(elapsed)
    }
}

/// The live view's quick figures: no list of all processes is made.
pub(super) struct Os;

/// The part of the memory in use: what is not available to programs.
fn in_use(meminfo: &str) -> Option<f64> {
    let kib = |name: &str| {
        let line = meminfo.lines().find_map(|l| l.strip_prefix(name))?;
        let number = line.strip_prefix(':')?.trim().strip_suffix(" kB")?;
        number.trim().parse::<u64>().ok()
    };
    let (total, free) = (kib("MemTotal")?, kib("MemAvailable")?);
    (total > 0).then(|| total.saturating_sub(free) as f64 / total as f64)
}

impl super::Machine for Os {
    fn host(&self) -> crate::HostSample {
        let text = Proc.read("stat");
        text.map(|t| crate::linux::host(&t)).unwrap_or_default()
    }
    fn memory(&self) -> Option<f64> {
        in_use(&Proc.read("meminfo").ok()?)
    }
    fn times(&self, pid: u32) -> io::Result<(u64, Option<crate::CpuTicks>)> {
        let text = Proc.read(&format!("{pid}/stat"))?;
        let p = crate::linux::process(pid, &text).ok_or(io::ErrorKind::InvalidData)?;
        Ok((p.start, p.cpu))
    }
    fn hz(&self) -> u64 {
        crate::run::clock_ticks()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// Joining an absolute path replaces `/proc`, so a file of any chosen
    /// size can stand in for a proc file.
    struct Temp(crate::scratch::Scratch);

    impl Temp {
        fn new(name: &str) -> Self {
            Self(crate::scratch::test_dir(&format!("live-proc-{name}")))
        }
        fn path(&self) -> &str {
            self.0.to_str().unwrap()
        }
    }

    #[test]
    fn reads_this_process_under_proc() {
        let pid = std::process::id().to_string();
        assert!(Proc.list("").unwrap().contains(&pid));
        assert!(Proc.list("self/task").unwrap().contains(&pid));
        assert!(
            Proc.read("self/stat")
                .unwrap()
                .starts_with(&format!("{pid} ("))
        );
        let status = Proc.read(&format!("{pid}/status")).unwrap();
        assert!(status.contains(&format!("\nPid:\t{pid}\n")), "{status}");
        assert!(Proc.read("net/tcp").unwrap().contains("local_address"));
        let exe = std::env::current_exe().unwrap();
        assert_eq!(Proc.link("self/exe").unwrap(), exe.to_str().unwrap());
        assert_eq!(Proc.link("self").unwrap(), pid);
    }

    /// The kind tells a process that ended from one that may not be read.
    #[test]
    fn a_missing_entry_keeps_its_error_kind() {
        for path in ["self/no-such-entry", "4294967295/stat"] {
            assert_eq!(Proc.read(path).unwrap_err().kind(), io::ErrorKind::NotFound);
            assert_eq!(Proc.list(path).unwrap_err().kind(), io::ErrorKind::NotFound);
            assert_eq!(Proc.link(path).unwrap_err().kind(), io::ErrorKind::NotFound);
        }
        assert!(Proc.read("self").is_err(), "a directory is no file");
        assert!(Proc.list("self/stat").is_err());
        assert!(Proc.link("self/stat").is_err());
    }

    #[test]
    fn names_and_bytes_outside_utf8_are_replaced_not_refused() {
        use std::os::unix::ffi::OsStrExt;
        let dir = Temp::new("utf8");
        let odd = std::ffi::OsStr::from_bytes(b"a\xffb");
        fs::write(dir.0.join(odd), b"x\xfe\0y").unwrap();
        assert_eq!(Proc.list(dir.path()).unwrap(), ["a\u{fffd}b"]);
        fs::rename(dir.0.join(odd), dir.0.join("plain")).unwrap();
        let plain = format!("{}/plain", dir.path());
        assert_eq!(Proc.read(&plain).unwrap(), "x\u{fffd}\0y");
        std::os::unix::fs::symlink(odd, dir.0.join("link")).unwrap();
        let link = format!("{}/link", dir.path());
        assert_eq!(Proc.link(&link).unwrap(), "a\u{fffd}b");
    }

    /// 1 MiB, or 16 MiB under net/: at the bound whole, one byte over refused.
    #[test]
    fn a_file_is_read_up_to_its_bound() {
        let dir = Temp::new("bounds");
        let file = dir.0.join("big");
        // net is a link to self/net: three steps up from it is the root.
        let net = format!("net/../../..{}/big", dir.path());
        let plain = format!("{}/big", dir.path());
        for (path, bound) in [(plain.as_str(), 1_usize << 20), (net.as_str(), 16 << 20)] {
            fs::write(&file, vec![b'a'; bound]).unwrap();
            assert_eq!(Proc.read(path).unwrap().len(), bound, "{path}");
            fs::write(&file, vec![b'a'; bound + 1]).unwrap();
            let error = Proc.read(path).unwrap_err();
            assert_eq!(error.to_string(), "proc file too large", "{path}");
        }
    }

    #[test]
    fn a_listing_is_read_up_to_its_bound() {
        let dir = Temp::new("listing");
        // Links to one file are cheaper than files; each inode takes 32,000.
        let mut source = PathBuf::new();
        for n in 0..131_072 {
            let path = dir.0.join(n.to_string());
            if n % 32_000 == 0 {
                fs::write(&path, "").unwrap();
                source = path;
            } else {
                fs::hard_link(&source, path).unwrap();
            }
        }
        assert_eq!(Proc.list(dir.path()).unwrap().len(), 131_072);
        fs::write(dir.0.join("one-more"), "").unwrap();
        let error = Proc.list(dir.path()).unwrap_err();
        assert_eq!(error.to_string(), "proc listing too large");
    }

    #[test]
    fn memory_in_use_is_what_no_program_can_have() {
        let text = "MemTotal:       1000 kB\nMemFree:    10 kB\nMemAvailable:    430 kB\n";
        assert_eq!(in_use(text), Some(0.57));
        assert_eq!(in_use("MemTotal:       1000 kB\nMemFree:    10 kB\n"), None);
        assert_eq!(in_use("MemTotal: 0 kB\nMemAvailable: 0 kB\n"), None);
    }

    #[test]
    fn a_sample_holds_this_process_and_the_given_time() {
        let elapsed = Duration::from_millis(1234);
        let snapshot = sample_agents(elapsed).unwrap();
        assert_eq!(snapshot.monotonic, elapsed);
        assert_eq!(snapshot.boot, 0);
        assert_eq!(snapshot.process_ticks_per_second, crate::run::clock_ticks());
        let pid = std::process::id();
        assert!(snapshot.processes.contains_key(&pid));
    }
}

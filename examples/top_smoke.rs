// SPDX-License-Identifier: BSD-3-Clause
//! Build alongside --bin aeon. This opt-in check launches processes.
#[cfg(not(windows))]
fn main() {
    eprintln!("SKIP: ConPTY requires Windows");
}

#[cfg(windows)]
fn main() {
    if std::env::args_os().nth(1).is_some() {
        windows::probe();
    } else {
        windows::drive();
    }
}

#[cfg(windows)]
mod windows {
    use std::{
        io::{self, Read, Write},
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::Command,
        ptr::{null, null_mut},
        sync::mpsc,
        time::{Duration, Instant},
    };
    use windows_sys::Win32::{
        Foundation::HANDLE,
        System::{Console::*, LibraryLoader::*, Threading::*},
    };

    fn check(ok: i32) {
        assert_ne!(ok, 0, "{}", io::Error::last_os_error());
    }

    // Remain attached so console teardown can't mask missing cleanup in top.
    pub fn probe() {
        // Launchers can redirect standard handles even on an attached console.
        let open = |name| {
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(name)
                .unwrap()
        };
        let input = open("CONIN$");
        let output = open("CONOUT$");
        unsafe {
            check(SetStdHandle(STD_INPUT_HANDLE, input.as_raw_handle()));
            check(SetStdHandle(STD_OUTPUT_HANDLE, output.as_raw_handle()));
            check(SetStdHandle(STD_ERROR_HANDLE, output.as_raw_handle()));
        }
        let state = || unsafe {
            let mut mode = 0;
            let mut output_mode = 0;
            check(GetConsoleMode(
                GetStdHandle(STD_OUTPUT_HANDLE),
                &mut output_mode,
            ));
            let mut cursor = CONSOLE_CURSOR_INFO::default();
            check(GetConsoleMode(GetStdHandle(STD_INPUT_HANDLE), &mut mode));
            check(GetConsoleCursorInfo(
                GetStdHandle(STD_OUTPUT_HANDLE),
                &mut cursor,
            ));
            (mode, output_mode, cursor.bVisible)
        };
        let before = state();
        let exe = std::env::current_exe().unwrap();
        let status = Command::new(exe.parent().unwrap().parent().unwrap().join("aeon.exe"))
            .arg("top")
            .current_dir(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/conpty"
            ))
            .env("TERM", "xterm-256color")
            .env(
                "AEON_PROCESS_SNAPSHOT",
                r#"[[7,null,50,"codex",1048576],[8,null,50,"grok",0],[9,7,51,"editor",2097152]]"#,
            )
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(state(), before);
        println!("console restored");
    }

    fn spawn(console: HPCON) -> OwnedHandle {
        let exe = std::env::current_exe().unwrap();
        let mut cmd: Vec<_> = format!("\"{}\" probe\0", exe.display())
            .encode_utf16()
            .collect();
        // The aligned attribute storage must outlive CreateProcessW.
        unsafe {
            let mut bytes = 0;
            InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut bytes);
            let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
            let mut info = STARTUPINFOEXW::default();
            info.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            info.lpAttributeList = storage.as_mut_ptr().cast();
            check(InitializeProcThreadAttributeList(
                info.lpAttributeList,
                1,
                0,
                &mut bytes,
            ));
            check(UpdateProcThreadAttribute(
                info.lpAttributeList,
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                console as _,
                size_of::<HPCON>(),
                null_mut(),
                null(),
            ));
            let mut pi = PROCESS_INFORMATION::default();
            check(CreateProcessW(
                null(),
                cmd.as_mut_ptr(),
                null(),
                null(),
                0,
                EXTENDED_STARTUPINFO_PRESENT,
                null(),
                null(),
                &info.StartupInfo,
                &mut pi,
            ));
            DeleteProcThreadAttributeList(info.lpAttributeList);
            drop(OwnedHandle::from_raw_handle(pi.hThread));
            OwnedHandle::from_raw_handle(pi.hProcess)
        }
    }

    type Proc = unsafe extern "system" fn() -> isize;
    type Create = unsafe extern "system" fn(COORD, HANDLE, HANDLE, u32, *mut HPCON) -> i32;
    type Resize = unsafe extern "system" fn(HPCON, COORD) -> i32;
    type Close = unsafe extern "system" fn(HPCON);
    struct Console(HPCON, Close);
    impl Drop for Console {
        fn drop(&mut self) {
            unsafe { (self.1)(self.0) }
        }
    }

    pub fn drive() {
        // Resolve at runtime so older Windows can load the check and skip.
        let (create, resize, close) = unsafe {
            let k = GetModuleHandleA(c"kernel32.dll".as_ptr().cast());
            let get = |s: &std::ffi::CStr| GetProcAddress(k, s.as_ptr().cast());
            let (Some(c), Some(r), Some(d)) = (
                get(c"CreatePseudoConsole"),
                get(c"ResizePseudoConsole"),
                get(c"ClosePseudoConsole"),
            ) else {
                eprintln!("SKIP: Windows lacks ConPTY exports");
                return;
            };
            (
                std::mem::transmute::<Proc, Create>(c),
                std::mem::transmute::<Proc, Resize>(r),
                std::mem::transmute::<Proc, Close>(d),
            )
        };
        let (input, mut keys) = io::pipe().unwrap();
        let (mut frames, output) = io::pipe().unwrap();
        let mut h = 0;
        let hr = unsafe {
            create(
                COORD { X: 100, Y: 30 },
                input.as_raw_handle(),
                output.as_raw_handle(),
                0,
                &mut h,
            )
        };
        if matches!(hr as u32, 0x80004001 | 0x80070032 | 0x80070078) {
            eprintln!("SKIP: ConPTY unsupported ({hr:#x})");
            return;
        }
        assert_eq!(hr, 0, "CreatePseudoConsole {hr:#x}");
        drop((input, output));
        // Drain even during ClosePseudoConsole, which can block on output.
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = [0; 4096];
            while let Ok(n @ 1..) = frames.read(&mut buf) {
                let _ = tx.send(buf[..n].to_vec());
            }
        });
        let _console = Console(h, close);
        let child = spawn(h);
        let mut pending = Vec::new();
        let mut expect = |needle: &str| {
            let end = Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(i) = pending
                    .windows(needle.len())
                    .position(|w| w == needle.as_bytes())
                {
                    pending.drain(..i + needle.len());
                    break;
                }
                let chunk = rx
                    .recv_timeout(end.saturating_duration_since(Instant::now()))
                    .unwrap_or_else(|_| {
                        panic!(
                            "missing {needle:?} in {:?}",
                            String::from_utf8_lossy(&pending)
                        )
                    });
                pending.extend(chunk);
                assert!(pending.len() < 1 << 20);
            }
        };
        expect("\x1b[?1049h");
        expect("\x1b[?25l");
        expect("-- > Codex #7 --");
        expect("RSS 3MiB");
        expect("-- Grok #8 --");
        expect("Context 23/100");
        keys.write_all(b"\x1b[B").unwrap();
        expect("-- > Grok #8 --");
        keys.write_all(b"\r").unwrap();
        expect("Grok #8 | Runs by agent");
        expect("sample T735 active");
        keys.write_all(b"\r").unwrap();
        expect("-- > Grok #8 --");
        keys.write_all(b"k").unwrap();
        expect("-- > Codex #7 --");
        assert_eq!(unsafe { resize(h, COORD { X: 36, Y: 10 }) }, 0);
        expect("> Codex #7 - CPU - RSS 3MiB");
        expect("Grok #8 23/100 CPU");
        keys.write_all(b"q").unwrap();
        expect("\x1b[?1049l");
        expect("console restored");
        unsafe {
            assert_eq!(WaitForSingleObject(child.as_raw_handle(), 5000), 0);
            let mut code = 0;
            check(GetExitCodeProcess(child.as_raw_handle(), &mut code));
            assert_eq!(code, 0);
        }
        println!("PASS: wide frame, selection, detail, narrow summary, quit and restoration");
    }
}

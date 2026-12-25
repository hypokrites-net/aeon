// SPDX-License-Identifier: BSD-3-Clause
//! The messages and the window of a resident, with lines that are made up:
//! no process is started here, and no pipe or socket is opened.
use super::*;
use std::collections::VecDeque;
use std::sync::Condvar;

/// One direction of a made-up line.
#[derive(Default)]
struct Way {
    bytes: Mutex<(VecDeque<u8>, bool)>,
    news: Condvar,
}

impl Way {
    fn put(&self, bytes: &[u8]) -> io::Result<()> {
        let mut way = locked(&self.bytes);
        if way.1 {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        way.0.extend(bytes);
        self.news.notify_all();
        Ok(())
    }

    fn take(&self, buf: &mut [u8]) -> io::Result<usize> {
        let mut way = locked(&self.bytes);
        // Only a test that fails waits this long.
        let end = Instant::now() + Duration::from_secs(20);
        while way.0.is_empty() && !way.1 {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            way = self.news.wait_timeout(way, left).unwrap().0;
        }
        let count = buf.len().min(way.0.len());
        for byte in &mut buf[..count] {
            *byte = way.0.pop_front().unwrap();
        }
        Ok(count)
    }

    fn shut(&self) {
        locked(&self.bytes).1 = true;
        self.news.notify_all();
    }
}

/// One end of a made-up line.
struct End {
    from: Arc<Way>,
    to: Arc<Way>,
}

impl Line for End {
    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        self.from.take(buf)
    }
    fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
        self.to.put(bytes)
    }
    fn close(&self) {
        self.from.shut();
        self.to.shut();
    }
}

/// The resident's end and the relay's.
fn line() -> (Arc<dyn Line>, Arc<dyn Line>) {
    let (a, b) = (Arc::new(Way::default()), Arc::new(Way::default()));
    let resident = End {
        from: a.clone(),
        to: b.clone(),
    };
    (Arc::new(resident), Arc::new(End { from: b, to: a }))
}

fn next(line: &Arc<dyn Line>) -> io::Result<Message> {
    Message::read(&mut Ear(&**line))
}

/// A window, and a relay that it serves on a thread of its own: the relay's
/// end, what was typed there, and the thread.
struct Served {
    relay: Arc<dyn Line>,
    typed: Arc<Mutex<Vec<u8>>>,
    thread: std::thread::JoinHandle<()>,
}

fn serve(window: &Arc<Window>) -> Served {
    let (resident, relay) = line();
    let typed = Arc::new(Mutex::new(Vec::new()));
    let (window, heard) = (window.clone(), typed.clone());
    let thread = std::thread::spawn(move || {
        window.serve(resident, &|byte| {
            locked(&heard).push(byte);
            true
        })
    });
    let welcome = next(&relay).unwrap();
    assert!(matches!(welcome, Message::Welcome { panels: true, .. }));
    Served {
        relay,
        typed,
        thread,
    }
}

fn window() -> Arc<Window> {
    Arc::new(Window::new(true, false, "a program".into()))
}

fn take(columns: u16, delay: u32) -> Message {
    Message::Take {
        size: (columns, 40),
        delay,
    }
}

const FACE: Face = Face {
    colours: 2,
    shade: 1,
    signs: true,
};

#[test]
fn a_window_never_ends_a_service_for_being_another() {
    assert_eq!(met(true, true, false), Met::Take(None));
    assert_eq!(met(true, false, false), Met::Replace(OTHER_LOOK));
    assert_eq!(met(false, true, false), Met::Replace(OTHER_VERSION));
    assert_eq!(met(true, true, true), Met::Take(None));
    assert_eq!(met(true, false, true), Met::Take(Some(SERVES_LOOK)));
    for looks in [false, true] {
        assert_eq!(met(false, looks, true), Met::Leave(SERVES_OTHER));
    }
}

#[test]
fn a_view_that_began_without_a_window_learns_what_the_first_one_can_show() {
    let window = window();
    window.begin((120, 40));
    assert_eq!((window.size(), window.seen()), ((120, 40), Seen::Away));
    let first = serve(&window);
    send(&*first.relay, &Message::Face(FACE)).unwrap();
    // It is said, and nothing is taken yet.
    assert_eq!((window.face(), window.seen()), (None, Seen::Away));
    send(&*first.relay, &take(90, 0)).unwrap();
    assert_eq!(next_seen(&window), Seen::New(0));
    assert_eq!((window.face(), window.size()), (Some(FACE), (90, 40)));
    // A size that a window has given stays.
    window.begin((120, 40));
    assert_eq!(window.size(), (90, 40));
    // The next one says nothing: what the last one said is not its own.
    let second = serve(&window);
    send(&*second.relay, &take(90, 0)).unwrap();
    assert_eq!(next_seen(&window), Seen::New(0));
    assert_eq!(window.face(), None);
}

#[test]
fn a_message_comes_back_whole_and_a_cut_long_or_unknown_one_is_an_error() {
    let all = [
        Message::Welcome {
            version: "1.2.3".into(),
            program: "C:/a folder/aeon.exe".into(),
            panels: true,
            serves: false,
        },
        Message::Welcome {
            version: "1.2.3".into(),
            program: "/a folder/aeon".into(),
            panels: false,
            serves: true,
        },
        Message::Output(b"\x1b[2J frame".to_vec()),
        Message::Bye(Bye::Quit),
        Message::Bye(Bye::Taken),
        Message::Bye(Bye::Background),
        Message::Bye(Bye::Fault),
        take(120, 500),
        Message::Input(vec![3, 27, b'q']),
        Message::Size(80, 24),
        Message::Quit,
        Message::Face(FACE),
    ];
    let mut stream = Vec::new();
    for message in &all {
        stream.extend(message.bytes());
    }
    let mut rest = &stream[..];
    for message in &all {
        assert_eq!(Message::read(&mut rest).unwrap(), *message);
    }
    // Nothing is left: the end of a line.
    let end = Message::read(&mut rest).unwrap_err();
    assert_eq!(end.kind(), io::ErrorKind::UnexpectedEof);
    // Cut in its head and in its body.
    let whole = take(120, 500).bytes();
    for cut in [3, whole.len() - 1] {
        let short = Message::read(&mut &whole[..cut]).unwrap_err();
        assert_eq!(short.kind(), io::ErrorKind::UnexpectedEof, "{cut}");
    }
    // Longer than the limit: refused before a byte of it is read.
    let mut long = vec![2];
    long.extend((LIMIT as u32 + 1).to_le_bytes());
    let why = Message::read(&mut &long[..]).unwrap_err();
    assert_eq!(why.kind(), io::ErrorKind::InvalidData);
    assert!(why.to_string().contains("too long"), "{why}");
    let mut most = vec![2];
    most.extend((LIMIT as u32).to_le_bytes());
    most.extend(vec![0; LIMIT]);
    assert!(Message::read(&mut &most[..]).is_ok());
    // A kind that is none, and known kinds with a body that is not theirs.
    for wrong in [
        &[9, 0, 0, 0, 0][..],
        &[0, 0, 0, 0, 0],
        &[7, 1, 0, 0, 0, 1],
        &[8, 3, 0, 0, 0, 4, 0, 0],
        &[8, 1, 0, 0, 0, 1],
        &[6, 3, 0, 0, 0, 1, 2, 3],
        &[4, 2, 0, 0, 0, 1, 2],
        &[3, 1, 0, 0, 0, 9],
        &[1, 1, 0, 0, 0, 2],
        &[1, 2, 0, 0, 0, 1, 5],
    ] {
        let why = Message::read(&mut &wrong[..]).unwrap_err();
        assert_eq!(why.kind(), io::ErrorKind::InvalidData, "{wrong:?}");
    }
}

#[test]
fn a_second_window_takes_the_view_and_the_first_is_told() {
    let window = window();
    assert_eq!(window.seen(), Seen::Away);
    let first = serve(&window);
    send(&*first.relay, &take(120, 500)).unwrap();
    send(&*first.relay, &Message::Input(b"ab".to_vec())).unwrap();
    send(&*first.relay, &Message::Size(100, 30)).unwrap();
    assert_eq!(next_seen(&window), Seen::New(500));
    let end = Instant::now() + Duration::from_secs(60);
    while window.size() != (100, 30) && Instant::now() < end {
        std::thread::yield_now();
    }
    assert_eq!(window.size(), (100, 30));
    let second = serve(&window);
    send(&*second.relay, &take(90, 0)).unwrap();
    // The first hears that it is let go, and then nothing more.
    assert_eq!(next(&first.relay).unwrap(), Message::Bye(Bye::Taken));
    assert!(next(&first.relay).is_err());
    first.thread.join().unwrap();
    assert_eq!(*locked(&first.typed), b"ab");
    // The view sees a new window once, with its size and delay.
    assert_eq!(next_seen(&window), Seen::New(0));
    assert_eq!(window.size(), (90, 40));
    assert_eq!(window.seen(), Seen::Here);
    // What is drawn goes to the second alone.
    window.show(b"frame");
    assert_eq!(
        next(&second.relay).unwrap(),
        Message::Output(b"frame".to_vec())
    );
    // The end of the first did not let the second's window go.
    assert_eq!(window.seen(), Seen::Here);
    assert!(!window.quitting());
}

#[test]
fn a_window_that_closes_leaves_the_resident_and_only_quit_ends_it() {
    let window = window();
    let first = serve(&window);
    send(&*first.relay, &take(120, 500)).unwrap();
    assert_eq!(next_seen(&window), Seen::New(500));
    // The terminal dies: the line ends without a word.
    first.relay.close();
    first.thread.join().unwrap();
    assert_eq!(window.seen(), Seen::Away);
    assert!(!window.quitting());
    // Nothing is drawn into nothing, and nothing fails.
    window.show(b"frame");
    // Broken, too long and unknown: each ends its own line, not the resident.
    let mut long = vec![5];
    long.extend((LIMIT as u32 + 1).to_le_bytes());
    for wrong in [&[9, 0, 0, 0, 0][..], &long, &[4, 1, 0, 0, 0, 1]] {
        let bad = serve(&window);
        send(&*bad.relay, &take(80, 0)).unwrap();
        assert_eq!(next_seen(&window), Seen::New(0));
        bad.relay.write_all(wrong).unwrap();
        bad.thread.join().unwrap();
        assert!(next(&bad.relay).is_err());
        assert_eq!(window.seen(), Seen::Away);
        assert!(!window.quitting());
    }
    // What a resident says is not a relay's to say.
    let odd = serve(&window);
    send(&*odd.relay, &Message::Bye(Bye::Quit)).unwrap();
    odd.thread.join().unwrap();
    assert!(!window.quitting());
    // Who has no window types nothing.
    let mute = serve(&window);
    send(&*mute.relay, &Message::Input(b"q".to_vec())).unwrap();
    mute.thread.join().unwrap();
    assert!(locked(&mute.typed).is_empty());
    // A window comes back, and quitting is said in so many words.
    let back = serve(&window);
    send(&*back.relay, &take(80, 0)).unwrap();
    assert_eq!(next_seen(&window), Seen::New(0));
    let asker = serve(&window);
    send(&*asker.relay, &Message::Quit).unwrap();
    asker.thread.join().unwrap();
    assert!(window.quitting());
    window.end(Bye::Quit);
    assert_eq!(next(&back.relay).unwrap(), Message::Bye(Bye::Quit));
}

#[test]
fn a_resident_that_ends_takes_no_window() {
    let window = window();
    let early = serve(&window);
    window.end(Bye::Quit);
    // Welcomed before the end, and too late with its window.
    send(&*early.relay, &take(80, 0)).unwrap();
    early.thread.join().unwrap();
    assert!(next(&early.relay).is_err());
    assert_eq!(window.seen(), Seen::Away);
    // Nobody is welcomed after it.
    let (resident, relay) = line();
    relay.close();
    window.serve(resident, &|_| true);
    let (resident, relay) = line();
    let served = window.clone();
    let thread = std::thread::spawn(move || served.serve(resident, &|_| true));
    assert!(next(&relay).is_err());
    thread.join().unwrap();
    assert!(!window.faulted());
}

/// A service manager starts it anew then, also where something still waits and
/// the process has to end itself.
#[test]
fn a_fault_of_the_view_is_known_until_the_process_ends() {
    let window = window();
    window.end(Bye::Fault);
    window.end(Bye::Quit);
    assert!(window.faulted());
}

/// The new window that the view sees once the line's thread has read what
/// was sent; without one, what it sees after a long time.
fn next_seen(window: &Window) -> Seen {
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        match window.seen() {
            Seen::Away | Seen::Here if Instant::now() < end => std::thread::yield_now(),
            seen => return seen,
        }
    }
}

#[test]
fn the_key_for_the_background_lets_the_window_go_and_says_so() {
    let window = window();
    assert!(!window.part());
    let first = serve(&window);
    send(&*first.relay, &take(120, 0)).unwrap();
    assert_eq!(next_seen(&window), Seen::New(0));
    assert!(window.part());
    assert_eq!(next(&first.relay).unwrap(), Message::Bye(Bye::Background));
    first.thread.join().unwrap();
    assert_eq!(window.seen(), Seen::Away);
    assert!(!window.quitting());
}

#[test]
fn the_view_stays_in_one_process_where_it_has_to() {
    assert_eq!(choice(false, true, false, false), Ok(()));
    // Nothing is said for a replay or without a terminal, whatever else holds.
    assert_eq!(choice(true, true, true, true), Err(Alone::Silent));
    assert_eq!(choice(false, false, true, true), Err(Alone::Silent));
    assert_eq!(
        choice(false, true, true, false),
        Err(Alone::Said(WITH_RIGHTS))
    );
    assert_eq!(choice(false, true, false, true), Err(Alone::Said(NEVER)));
    assert_eq!(
        choice(false, true, true, true),
        Err(Alone::Said(WITH_RIGHTS))
    );
}

#[test]
fn two_state_folders_and_two_users_have_two_residents() {
    let (a, b) = (Path::new("no-such-folder/a"), Path::new("no-such-folder/b"));
    assert_eq!(mark("user", a), mark("user", a));
    assert_ne!(mark("user", a), mark("user", b));
    assert_ne!(mark("user", a), mark("other", a));
    assert_eq!(mark("user", a).len(), 32);
    assert_eq!(look(Some("panels")), Some(true));
    assert_eq!(look(Some("classic")), Some(false));
    assert_eq!(look(Some("usual")), None);
    assert_eq!(args(Some(true)), [RESIDENT, "panels"]);
}

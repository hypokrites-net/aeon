// SPDX-License-Identifier: BSD-3-Clause
//! The screen of the panels with a window and nothing behind it, for
//! `aeon setup`. It takes the terminal when it opens and gives it back when it
//! is dropped, and in between whenever something else has to ask on it.
use super::{
    beyond_ascii, board,
    choices::Choices,
    interrupt,
    keys::{self, Decoder},
    panels::{self, Depth, Hit, Meant, MenuItem, Screen as Drawn, THEMES, Window},
    screen::{self, FrameDiff},
};
use crossterm::terminal;
use std::{
    io::{self, IsTerminal, Read, Write},
    sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    time::{Duration, Instant},
};

/// How often signals and the size of the terminal are looked at.
const POLL: Duration = Duration::from_millis(100);
/// What is typed ahead comes without a pause as long as this one.
const QUIET: Duration = Duration::from_millis(10);
const MOUSE: &str = "\x1b[?1000h\x1b[?1006h";
const SKIP: u8 = b'\t';

/// What was done at a window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Heard {
    Meant(Meant),
    Skip,
    Stop,
}

/// The keys as they stand in the last line, each with its code: at a window
/// that asks, and at one that only tells.
type Keys = &'static [(&'static str, &'static str, u8)];
const ASKS: Keys = &[
    ("Enter", "take it", keys::ENTER),
    ("Tab", "skip", SKIP),
    ("Esc", "back", keys::ESC),
    ("F10", "stop", keys::F10),
];
const TELLS: Keys = &[
    ("Enter", "go on", keys::ENTER),
    ("Esc", "back", keys::ESC),
    ("F10", "stop", keys::F10),
];

fn row(window: &Window) -> Keys {
    match window.takes() {
        true => ASKS,
        false => TELLS,
    }
}

/// What the keys and the mouse do at the open window.
#[derive(Default)]
struct Hands {
    decoder: Decoder,
    /// When Escape came, which may begin a sequence.
    escape: Option<Instant>,
    /// Where the mouse went down. It counts when it is let go: nothing of a
    /// click is left to be read by who asks next.
    pressed: Option<(u16, u16)>,
}

impl Hands {
    /// One more byte, or none for a while.
    fn feed(&mut self, byte: Option<u8>, window: &Window, drawn: &Drawn) -> Option<Heard> {
        let key = self.decoder.feed(byte);
        self.escape = self.decoder.pausing().then(Instant::now);
        let meant = match (key, &self.decoder) {
            (Some(_), &Decoder::Click(x, y)) => {
                self.decoder = Decoder::default();
                self.pressed = Some((x, y));
                return None;
            }
            (Some(key), Decoder::Wheel(..)) => {
                self.decoder = Decoder::default();
                window.key(key, height(drawn))
            }
            (None, Decoder::Release) => {
                self.decoder = Decoder::default();
                let (x, y) = self.pressed.take()?;
                match drawn.at(x, y) {
                    Some(Hit::Menu(i)) => return code(row(window)[i].2, window, drawn),
                    hit => window.click(hit),
                }
            }
            (None, &Decoder::Letter(c)) => {
                self.decoder = Decoder::default();
                window.letter(c)
            }
            (None, Decoder::Drag(..)) => {
                self.decoder = Decoder::default();
                return None;
            }
            (Some(key), _) => return code(key, window, drawn),
            (None, _) => return None,
        };
        heard(meant)
    }
}

/// The rows that a window has for its lines.
fn height(drawn: &Drawn) -> usize {
    drawn.rows.len().saturating_sub(4)
}

fn code(key: u8, window: &Window, drawn: &Drawn) -> Option<Heard> {
    match key {
        keys::CTRL_C | keys::F10 => Some(Heard::Stop),
        SKIP if !window.asks => Some(Heard::Skip),
        key => heard(window.key(key, height(drawn))),
    }
}

fn heard(meant: Meant) -> Option<Heard> {
    (meant != Meant::Nothing).then_some(Heard::Meant(meant))
}

fn menu(window: &Window) -> Vec<MenuItem> {
    let item = |&(key, word, _): &(&'static str, &str, u8)| MenuItem {
        key,
        word: word.into(),
        usable: true,
        chosen: false,
    };
    row(window).iter().map(item).collect()
}

/// The terminal as it is taken: the parts are given back in this order.
struct Taken {
    _screen: screen::Screen<Box<dyn Fn()>>,
    _input: Option<screen::Input>,
    _signals: interrupt::Armed,
}

impl Taken {
    fn take(depth: Depth, theme: usize) -> io::Result<Self> {
        let signals = interrupt::Armed::arm_with(None)?;
        let input = screen::input()?;
        let colours = panels::own_colours(Some(depth));
        let screen = screen::Screen(Box::new(move || screen::leave(colours)) as Box<dyn Fn()>);
        screen::enter(MOUSE)?;
        if depth == Depth::True {
            io::stdout().write_all(THEMES[theme].base().as_bytes())?;
        }
        Ok(Self {
            _screen: screen,
            _input: input,
            _signals: signals,
        })
    }
}

pub(crate) struct Stage {
    /// None: given back for now.
    taken: Option<Taken>,
    size: (u16, u16),
    theme: usize,
    depth: Depth,
    /// Asks for one more byte. The thread that reads never does so by itself:
    /// what is typed at another question than this screen's is not its own.
    ask: Sender<()>,
    bytes: Receiver<io::Result<Option<u8>>>,
    reads: bool,
    hands: Hands,
    drawn: FrameDiff,
}

impl Stage {
    /// None where the terminal has no room or no signs for windows, or is
    /// none at all.
    pub fn open() -> io::Result<Option<Self>> {
        let var = |name: &str| std::env::var(name).ok();
        let there = io::stdout().is_terminal() && io::stdin().is_terminal();
        let size = terminal::size().unwrap_or_default();
        let depth = board::depth(var, beyond_ascii(var)).filter(|_| there);
        if board::missing(depth.is_some(), size).is_some() {
            return Ok(None);
        }
        let Some(depth) = depth else {
            return Ok(None);
        };
        let chosen = Choices::default().with(crate::settings::here());
        let theme = chosen.theme.unwrap_or_default();
        let (ask, asks) = channel::<()>();
        let (tell, bytes) = channel();
        std::thread::Builder::new()
            .name("aeon-keys".into())
            .spawn(move || {
                for () in asks {
                    let mut byte = [0];
                    let read = io::stdin().lock().read(&mut byte);
                    if tell.send(read.map(|n| (n > 0).then_some(byte[0]))).is_err() {
                        return;
                    }
                }
            })?;
        Ok(Some(Self {
            taken: Some(Taken::take(depth, theme)?),
            size,
            theme,
            depth,
            ask,
            bytes,
            reads: false,
            hands: Hands::default(),
            drawn: FrameDiff::default(),
        }))
    }

    fn draw(&mut self, window: &Window, menu: &[MenuItem]) -> io::Result<Drawn> {
        let size = (usize::from(self.size.0), usize::from(self.size.1));
        let drawn = panels::stage(window, menu, size, self.theme, self.depth);
        let frame = drawn.rows.join("\r\n");
        self.drawn.draw(&mut io::stdout(), &frame, self.size)?;
        Ok(drawn)
    }

    /// Shows the window while something else is done, and hears nothing.
    pub fn busy(&mut self, window: &Window) -> io::Result<()> {
        self.draw(window, &[]).map(|_| ())
    }

    /// Forgets what was typed until now: it was not meant for a window that
    /// nobody saw yet.
    pub fn fresh(&mut self) {
        while let Some(Ok(Some(_))) = self.byte(QUIET) {}
        self.hands = Hands::default();
    }

    /// Shows the window until something is done that means something to it.
    pub fn show(&mut self, window: &Window) -> io::Result<Heard> {
        loop {
            let drawn = self.draw(window, &menu(window))?;
            match interrupt::next() {
                Some(interrupt::Signal::End) => return Ok(Heard::Stop),
                Some(interrupt::Signal::Stop) => {
                    self.away(interrupt::stop_self)?;
                    continue;
                }
                Some(interrupt::Signal::Redraw) => self.drawn = FrameDiff::default(),
                None => {}
            }
            let new = terminal::size().unwrap_or(self.size);
            if new != self.size && new.0 > 0 && new.1 > 0 {
                self.size = new;
                continue;
            }
            let pause = self.hands.escape.is_some();
            let heard = match self.byte(if pause { super::watch::PAUSE } else { POLL }) {
                Some(Ok(Some(byte))) => self.hands.feed(Some(byte), window, &drawn),
                // Nobody types any more.
                Some(Ok(None)) => return Ok(Heard::Stop),
                Some(Err(e)) => return Err(e),
                None if pause => self.hands.feed(None, window, &drawn),
                None => None,
            };
            if let Some(heard) = heard {
                return Ok(heard);
            }
        }
    }

    /// The next byte, when one comes in this time.
    fn byte(&mut self, wait: Duration) -> Option<io::Result<Option<u8>>> {
        if !self.reads {
            self.reads = self.ask.send(()).is_ok();
        }
        match self.bytes.recv_timeout(wait) {
            Ok(byte) => {
                self.reads = false;
                Some(byte)
            }
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(Ok(None)),
        }
    }

    /// Does this while the terminal is as it was before.
    pub fn away<T>(&mut self, work: impl FnOnce() -> T) -> io::Result<T> {
        self.taken = None;
        self.drawn = FrameDiff::default();
        let done = work();
        if !interrupt::pending() {
            self.taken = Some(Taken::take(self.depth, self.theme)?);
        }
        Ok(done)
    }
}

/// The status to end with when a signal ended the windows.
pub(crate) fn ended() -> Option<i32> {
    interrupt::take()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::panels::Typed;

    fn drawn(window: &Window) -> Drawn {
        panels::stage(window, &menu(window), (80, 24), 0, Depth::None)
    }

    /// What these bytes do at the window, one after the other; at last nothing
    /// comes for a while.
    fn all(window: &Window, bytes: &[u8]) -> Vec<Heard> {
        let (mut hands, drawn) = (Hands::default(), drawn(window));
        let bytes = bytes.iter().copied().map(Some).chain([None]);
        bytes
            .filter_map(|b| hands.feed(b, window, &drawn))
            .collect()
    }

    fn place(window: &Window, of: Hit) -> (usize, usize) {
        let hits = drawn(window).hits;
        let (r, _) = hits.iter().find(|(_, hit)| *hit == of).unwrap();
        (r.x + 1, r.y + 1)
    }

    fn click(window: &Window, (x, y): (usize, usize)) -> Vec<Heard> {
        let down = format!("\x1b[<0;{x};{y}M");
        assert!(
            all(window, down.as_bytes()).is_empty(),
            "not before it is let go"
        );
        all(window, format!("{down}\x1b[<0;{x};{y}m").as_bytes())
    }

    /// Whoever types faster than the windows come answers none unseen.
    #[test]
    fn what_was_typed_before_a_window_showed_is_not_for_it() {
        let (ask, asks) = channel::<()>();
        let (tell, bytes) = channel();
        let (more, late) = channel::<u8>();
        let typed = b"\r\x1b[".iter().copied().chain(late);
        std::thread::spawn(move || {
            for ((), byte) in asks.into_iter().zip(typed) {
                tell.send(Ok(Some(byte))).unwrap();
            }
        });
        let mut stage = Stage {
            taken: None,
            size: (80, 24),
            theme: 0,
            depth: Depth::None,
            ask,
            bytes,
            reads: false,
            hands: Hands::default(),
            drawn: FrameDiff::default(),
        };
        stage.hands.escape = Some(Instant::now());
        stage.fresh();
        assert!(stage.hands.escape.is_none());
        assert!(stage.byte(QUIET).is_none());
        more.send(b'x').unwrap();
        let next = stage.byte(Duration::from_secs(60));
        assert_eq!(next.unwrap().unwrap(), Some(b'x'));
    }

    #[test]
    fn keys_and_clicks_mean_the_same() {
        let rows = Window {
            rows: vec!["one".into(), "two".into()],
            ..Window::default()
        };
        let line = Window {
            typed: Some(Typed::new("", "q", None)),
            ..Window::default()
        };
        let meant = |m: Meant| vec![Heard::Meant(m)];
        for window in [&rows, &line] {
            for (i, (bytes, heard)) in [
                (b"\r", meant(Meant::Take)),
                (b"\t", vec![Heard::Skip]),
                (b"\x1b", meant(Meant::Back)),
                (b"\x03", vec![Heard::Stop]),
            ]
            .into_iter()
            .enumerate()
            {
                assert_eq!(all(window, bytes), heard, "{bytes:?}");
                assert_eq!(click(window, place(window, Hit::Menu(i))), heard);
            }
            assert_eq!(all(window, b"\x1b[21~"), [Heard::Stop], "F10");
            assert_eq!(click(window, (1, 12)), meant(Meant::Beside));
        }
        assert_eq!(all(&rows, b"\x1b[B"), meant(Meant::On(1)));
        assert_eq!(
            all(&rows, b"\x1b[<65;40;12M"),
            meant(Meant::On(1)),
            "the wheel"
        );
        let two = place(&rows, Hit::Choice(1));
        assert_eq!(click(&rows, two), meant(Meant::On(1)));
        let one = place(&rows, Hit::Choice(0));
        assert_eq!(click(&rows, one), meant(Meant::Take), "it is chosen");
        assert_eq!(
            all(&line, "\u{20ac}".as_bytes()),
            meant(Meant::Typed("\u{20ac}".into()))
        );
        assert_eq!(all(&line, b"q"), meant(Meant::Typed("q".into())));
        // A window that only tells something has no key to skip it.
        let tells = Window::default();
        assert_eq!(menu(&tells).len(), 3);
        assert_eq!(
            click(&tells, place(&tells, Hit::Menu(1))),
            meant(Meant::Back)
        );
        // While it asks whether the line may be lost Tab is one more key.
        let asks = Window { asks: true, ..line };
        assert_eq!(all(&asks, b"\t"), meant(Meant::Stay));
        assert_eq!(all(&asks, b"\x1b"), meant(Meant::Back));
    }
}

// SPDX-License-Identifier: BSD-3-Clause
//! The terminal: what is drawn on it, and how it is given back.
use super::cells::Grid;
use crossterm::{cursor, execute, style::Print, terminal};
use std::io;

pub(super) struct Screen<F: Fn()>(pub F);

impl<F: Fn()> Drop for Screen<F> {
    fn drop(&mut self) {
        (self.0)();
    }
}

/// What the terminal's input was like before [`input`].
pub(super) type Input = Screen<Box<dyn Fn()>>;

/// Has the terminal send its keys as every other one does. None: it does so
/// already.
#[cfg(windows)]
pub(super) fn input() -> io::Result<Option<Input>> {
    use crossterm_winapi::{ConsoleMode, Handle};
    let input = ConsoleMode::from(Handle::current_in_handle()?);
    let original = input.mode()?;
    const ENABLE_VIRTUAL_TERMINAL_INPUT: u32 = 0x0200;
    input.set_mode(original | ENABLE_VIRTUAL_TERMINAL_INPUT)?;
    Ok(Some(Screen(Box::new(move || {
        let _ = input.set_mode(original);
    }))))
}

#[cfg(not(windows))]
pub(super) fn input() -> io::Result<Option<Input>> {
    Ok(None)
}

/// Takes the terminal for the view; `mouse` asks for the mouse's events.
pub(super) fn enter(mouse: &str) -> io::Result<()> {
    terminal::enable_raw_mode()?;
    execute!(
        io::stdout(),
        terminal::EnterAlternateScreen,
        cursor::Hide,
        Print(mouse)
    )
}

/// Gives it back; `colours` puts back those the view changed.
pub(super) fn leave(colours: &str) {
    let _ = execute!(
        io::stdout(),
        Print("\x1b[?1006l\x1b[?1002l\x1b[?1000l"),
        Print(colours),
        cursor::Show,
        terminal::LeaveAlternateScreen
    );
    let _ = terminal::disable_raw_mode();
}

/// What the terminal shows of the view, and what a new frame changes of it.
#[derive(Default)]
pub(super) struct FrameDiff {
    /// None: what the terminal shows is not known, and all of the next frame
    /// is written. So it is at first, after a write that failed, and when a
    /// new one takes this one's place because another program had the
    /// terminal.
    shown: Option<Grid>,
    bytes: String,
}

impl FrameDiff {
    /// Makes the terminal show `frame`. Only the cells that differ from what
    /// it shows are written, no row is emptied first, and all of them go out
    /// with one write and a flush, inside one update for terminals that keep
    /// an update back until its end.
    pub fn draw(
        &mut self,
        out: &mut impl io::Write,
        frame: &str,
        size: (u16, u16),
    ) -> io::Result<()> {
        const BEGIN: &str = "\x1b[?2026h";
        const END: &str = "\x1b[?2026l";
        let size = (usize::from(size.0), usize::from(size.1));
        // Taken: after a write that failed nothing is known of the terminal.
        let shown = self.shown.take().filter(|shown| shown.size() == size);
        let mut shown = shown.unwrap_or_else(|| Grid::new(size));
        self.bytes.clear();
        self.bytes.push_str(BEGIN);
        shown.take(frame, &mut self.bytes);
        if self.bytes.len() > BEGIN.len() {
            self.bytes.push_str(END);
            out.write_all(self.bytes.as_bytes())?;
            out.flush()?;
        }
        self.shown = Some(shown);
        Ok(())
    }
}

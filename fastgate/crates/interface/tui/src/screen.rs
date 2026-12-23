//! Owns the terminal: takes it, gives it back on every way out, and while it is stopped.
//! Nothing else here or in the crate changes the terminal's mode.

use crate::app::App;
use crate::shell;
use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::cursor::Show;
use ratatui::crossterm::event::{DisableMouseCapture, EnableMouseCapture};
pub(crate) use ratatui::crossterm::terminal::size;
use ratatui::crossterm::terminal::{
    BeginSynchronizedUpdate, EndSynchronizedUpdate, EnterAlternateScreen, LeaveAlternateScreen,
    disable_raw_mode, enable_raw_mode,
};
use ratatui::crossterm::{execute, queue};
use ratatui::{Terminal, layout::Rect};
use std::io::{BufWriter, Stdout, Write};
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};

/// Where frames go. A test has one of its own.
pub(crate) trait Screen {
    fn draw(&mut self, app: &App) -> std::io::Result<()>;
    /// Gives the terminal to the shell and stops until the shell lets the program go on. It draws
    /// everything next time.
    fn stop(&mut self) -> std::io::Result<()>;
    /// Sends codes that draw nothing, such as a copy.
    fn send(&mut self, codes: &str) -> std::io::Result<()>;
    /// Gives the terminal back as quitting does and does `work`, in which another program has it.
    /// Once that is over the view takes the terminal again and draws everything next time.
    fn hand_over<T>(&mut self, work: impl FnOnce() -> T) -> std::io::Result<T>;
    /// Leaves the view's screen for `work`, which shows and asks something at the terminal in the
    /// modes that the view set. They stay the view's, so every way out of `work` gives them back.
    fn aside<T>(&mut self, work: impl FnOnce() -> T) -> std::io::Result<T>;
}

/// One frame goes out in one piece when it fits here, and it nearly always does.
const FRAME: usize = 64 * 1024;

pub(crate) struct Owned {
    terminal: Terminal<CrosstermBackend<BufWriter<Stdout>>>,
}

/// A thread panicked, and the terminal was given back so its message could be read. Drawing now
/// would cover that message.
static GIVEN_BACK: AtomicBool = AtomicBool::new(false);
static HOOK: Once = Once::new();

impl Owned {
    pub(crate) fn enter() -> std::io::Result<Self> {
        HOOK.call_once(|| {
            let before = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |panic| {
                GIVEN_BACK.store(true, Ordering::SeqCst);
                give_back();
                before(panic);
            }));
        });
        take()?;
        // From here on its drop gives the terminal back.
        let out = BufWriter::with_capacity(FRAME, std::io::stdout());
        match Terminal::new(CrosstermBackend::new(out)) {
            Ok(terminal) => Ok(Self { terminal }),
            Err(error) => {
                give_back();
                Err(error)
            }
        }
    }
}

/// Also after a half of it was done, so the other half never stays behind.
fn take() -> std::io::Result<()> {
    let taken = enable_raw_mode().and_then(|()| execute!(std::io::stdout(), EnterAlternateScreen));
    if taken.is_err() {
        give_back();
    }
    taken
}

/// The modes alone, from another thread, for a view that is held inside a write and cannot end.
pub fn give_back_modes() {
    let _ = disable_raw_mode();
}

/// Nothing can be done about a terminal that does not take it.
fn give_back() {
    let _ = disable_raw_mode();
    leave();
}

/// The first screen, the mouse and the cursor, in the modes as they are.
fn leave() {
    let _ = execute!(
        std::io::stdout(),
        EndSynchronizedUpdate,
        LeaveAlternateScreen,
        DisableMouseCapture,
        Show
    );
}

impl Drop for Owned {
    fn drop(&mut self) {
        give_back();
    }
}

impl Owned {
    /// Takes the terminal as [`Owned::enter`] does, and also its mouse, for a screen whose rows
    /// take clicks. Every way out gives the mouse back with the rest.
    pub(crate) fn enter_with_mouse() -> std::io::Result<Self> {
        let mut owned = Self::enter()?;
        execute!(owned.terminal.backend_mut(), EnableMouseCapture)?;
        Ok(owned)
    }

    /// Draws one frame that `paint` fills, for a screen other than the live view's.
    pub(crate) fn draw_with(
        &mut self,
        paint: impl FnOnce(&mut ratatui::buffer::Buffer),
    ) -> std::io::Result<()> {
        queue!(self.terminal.backend_mut(), BeginSynchronizedUpdate)?;
        self.terminal.draw(|frame| paint(frame.buffer_mut()))?;
        execute!(self.terminal.backend_mut(), EndSynchronizedUpdate)
    }
}

impl Owned {
    /// Takes what it left or gave back. It draws everything next time.
    fn come_back(&mut self) -> std::io::Result<()> {
        take()?;
        execute!(self.terminal.backend_mut(), EnableMouseCapture)?;
        let (width, height) = size()?;
        self.terminal.resize(Rect::new(0, 0, width, height))
    }
}

impl Screen for Owned {
    fn draw(&mut self, app: &App) -> std::io::Result<()> {
        if GIVEN_BACK.load(Ordering::SeqCst) {
            return Err(std::io::Error::other("a part of the live view failed"));
        }
        queue!(self.terminal.backend_mut(), BeginSynchronizedUpdate)?;
        self.terminal
            .draw(|frame| shell::draw(app, frame.buffer_mut()))?;
        execute!(self.terminal.backend_mut(), EndSynchronizedUpdate)
    }

    fn stop(&mut self) -> std::io::Result<()> {
        give_back();
        fastgate_base::terminal::stop_here()?;
        take()?;
        let (width, height) = size()?;
        // This repaints everything and, unlike a clear, asks the terminal nothing. An answer
        // would be read by the thread that waits for keys.
        self.terminal.resize(Rect::new(0, 0, width, height))
    }

    fn send(&mut self, codes: &str) -> std::io::Result<()> {
        let out = self.terminal.backend_mut();
        out.write_all(codes.as_bytes())?;
        Write::flush(out)
    }

    fn hand_over<T>(&mut self, work: impl FnOnce() -> T) -> std::io::Result<T> {
        Write::flush(self.terminal.backend_mut())?;
        give_back();
        let done = work();
        self.come_back()?;
        Ok(done)
    }

    fn aside<T>(&mut self, work: impl FnOnce() -> T) -> std::io::Result<T> {
        Write::flush(self.terminal.backend_mut())?;
        leave();
        let done = work();
        self.come_back()?;
        Ok(done)
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;

//! A terminal inside this process's own, for a program that asks its person something. The modes
//! that the program sets, a Ctrl-C that is meant for it and a password that it hides all stay in
//! there, so this process's terminal is never in another mode than this process set. When this
//! process ends, however it does, the kernel closes the inner terminal: whoever has it is told so,
//! and a wait for its person ends. That holds for a program of root too, such as `sudo`, which no
//! signal from here reaches.

use std::io;
use std::process::{Command, ExitStatus};

/// How often the terminal's size and a request to stop are looked at.
#[cfg(target_os = "linux")]
const LOOK: std::time::Duration = std::time::Duration::from_millis(100);

/// Runs `command` in a terminal of its own, which shows in this process's one and gets what is
/// typed there, and gives how it ended. `None` when `stop` asked for its end, or when this
/// process's terminal is gone. That terminal has to be in raw mode, as a full-screen view has it.
#[cfg(target_os = "linux")]
pub fn run(command: Command, stop: &dyn Fn() -> bool) -> io::Result<Option<ExitStatus>> {
    linux::run(command, stop)
}

/// Makes this process the leader of the terminal on its stdin, as a login does, and starts
/// `command` in its place. It returns only when that could not be done, with why.
#[cfg(target_os = "linux")]
pub fn lead(command: &mut Command) -> io::Error {
    match linux::lead() {
        Ok(()) => crate::launch::replace(command),
        Err(why) => why,
    }
}

/// What is typed next at this process's terminal, in raw mode. `None` when `stop` asked for an
/// end, or when the terminal is gone.
#[cfg(target_os = "linux")]
pub fn typed(stop: &dyn Fn() -> bool) -> Option<Vec<u8>> {
    linux::typed(stop)
}

/// Drops what was typed and not read yet, so it answers no question that is asked only now.
#[cfg(target_os = "linux")]
pub fn forget_typed() {
    use rustix::termios::{QueueSelector, tcflush};
    let _ = tcflush(io::stdin(), QueueSelector::IFlush);
}

#[cfg(not(target_os = "linux"))]
mod elsewhere {
    use super::*;

    const NOT_HERE: &str = "on this system, run it in another terminal";

    pub fn run(_: Command, _: &dyn Fn() -> bool) -> io::Result<Option<ExitStatus>> {
        Err(io::Error::other(NOT_HERE))
    }

    pub fn lead(_: &mut Command) -> io::Error {
        io::Error::other(NOT_HERE)
    }

    pub fn typed(_: &dyn Fn() -> bool) -> Option<Vec<u8>> {
        None
    }

    pub fn forget_typed() {}
}
#[cfg(not(target_os = "linux"))]
pub use elsewhere::{forget_typed, lead, run, typed};

#[cfg(target_os = "linux")]
mod linux {
    use super::LOOK;
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::fd::{AsFd, OwnedFd};
    use rustix::fs::{Mode, OFlags};
    use rustix::io::Errno;
    use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
    use rustix::termios::{Winsize, tcgetwinsize, tcsetwinsize};
    use std::io::{self, Write};
    use std::process::{Command, ExitStatus};
    use std::time::{Duration, Instant};

    /// How long a program may take to end once its terminal is closed. After it, it is left alone.
    const ENDS: Duration = Duration::from_secs(1);
    /// More than a terminal holds, so the last words of a program that ended all show, and one
    /// that it left behind cannot go on for ever.
    const LAST_READS: usize = 64;

    /// The end that shows what the program says, and the end that the program gets. No program
    /// inherits the first one, because the terminal closes only once nobody has it.
    fn pair() -> io::Result<(OwnedFd, OwnedFd)> {
        let ours = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC)?;
        grantpt(&ours)?;
        unlockpt(&ours)?;
        // A program that reads nothing must not hold up this process.
        rustix::io::ioctl_fionbio(&ours, true)?;
        let name = ptsname(&ours, Vec::new())?;
        let flags = OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC;
        let its = rustix::fs::open(name.as_c_str(), flags, Mode::empty())?;
        Ok((ours, its))
    }

    pub(super) fn lead() -> io::Result<()> {
        rustix::process::setsid()?;
        rustix::process::ioctl_tiocsctty(io::stdin())?;
        Ok(())
    }

    pub(super) fn run(
        mut command: Command,
        stop: &dyn Fn() -> bool,
    ) -> io::Result<Option<ExitStatus>> {
        let (ours, its) = pair()?;
        let mut size = fit(&ours, None);
        command
            .stdin(its.try_clone()?)
            .stdout(its.try_clone()?)
            .stderr(its);
        super::forget_typed();
        let mut child = crate::launch::spawn(&mut command)?;
        // It still has the program's end, which would keep the terminal open after the program.
        drop(command);
        let mut open = true;
        loop {
            if let Some(status) = child.try_wait()? {
                for _ in 0..LAST_READS {
                    if pass(&ours, &mut show) != Passed::Some {
                        break;
                    }
                }
                return Ok(Some(status));
            }
            if stop() {
                break;
            }
            let (said, typed) = wait(&ours, open)?;
            if said {
                open = pass(&ours, &mut show) != Passed::Closed;
            }
            if typed && pass(io::stdin(), &mut |bytes| give(&ours, bytes)) == Passed::Closed {
                break;
            }
            size = fit(&ours, size);
        }
        drop(ours);
        let _ = crate::launch::wait_until(&mut child, Instant::now() + ENDS);
        Ok(None)
    }

    /// Waits for either side, and says which have something: what the program said, and what was
    /// typed. A program that closed its terminal ends a moment later, and is asked again soon.
    fn wait(ours: &OwnedFd, open: bool) -> io::Result<(bool, bool)> {
        let stdin = io::stdin();
        let mut both = [
            PollFd::new(&stdin, PollFlags::IN),
            PollFd::new(ours, PollFlags::IN),
        ];
        let (watched, most) = match open {
            true => (&mut both[..], LOOK),
            false => (&mut both[..1], LOOK / 10),
        };
        ready(watched, most)?;
        let [typed, said] = both.map(|side| !side.revents().is_empty());
        Ok((said, typed))
    }

    fn ready(watched: &mut [PollFd<'_>], most: Duration) -> io::Result<()> {
        let most = Timespec::try_from(most).map_err(io::Error::other)?;
        match poll(watched, Some(&most)) {
            Ok(_) | Err(Errno::INTR) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    pub(super) fn typed(stop: &dyn Fn() -> bool) -> Option<Vec<u8>> {
        let stdin = io::stdin();
        let mut typed = Vec::new();
        while !stop() {
            let mut side = [PollFd::new(&stdin, PollFlags::IN)];
            ready(&mut side, LOOK).ok()?;
            if side[0].revents().is_empty() {
                continue;
            }
            match pass(&stdin, &mut |bytes| typed.extend_from_slice(bytes)) {
                Passed::Some => return Some(typed),
                Passed::Nothing => {}
                Passed::Closed => return None,
            }
        }
        None
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Passed {
        Some,
        Nothing,
        /// Nobody has the other end any more.
        Closed,
    }

    /// Gives what can be read now to `to`.
    fn pass(from: impl AsFd, to: &mut dyn FnMut(&[u8])) -> Passed {
        let mut bytes = [0; 4096];
        match rustix::io::read(from, &mut bytes) {
            Ok(0) => Passed::Closed,
            Ok(read) => {
                to(&bytes[..read]);
                Passed::Some
            }
            Err(Errno::AGAIN | Errno::INTR) => Passed::Nothing,
            Err(_) => Passed::Closed,
        }
    }

    /// A terminal that is gone is found by the next read of what is typed.
    fn show(bytes: &[u8]) {
        let mut out = io::stdout().lock();
        let _ = out.write_all(bytes).and_then(|()| out.flush());
    }

    /// What a program that reads nothing has no more room for is lost, as at any terminal.
    fn give(ours: &OwnedFd, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            match rustix::io::write(ours, bytes) {
                Ok(written @ 1..) => bytes = &bytes[written..],
                Err(Errno::INTR) => {}
                Ok(_) | Err(_) => return,
            }
        }
    }

    /// Gives the inner terminal the size of this process's one, unless it has it already.
    fn fit(ours: &OwnedFd, has: Option<Winsize>) -> Option<Winsize> {
        let size = tcgetwinsize(io::stdin()).ok()?;
        let same = |has: Winsize| (has.ws_row, has.ws_col) == (size.ws_row, size.ws_col);
        if !has.is_some_and(same) {
            let _ = tcsetwinsize(ours, size);
        }
        Some(size)
    }
}

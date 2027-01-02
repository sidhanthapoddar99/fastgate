//! The compiler jobs of the running build beyond its first, as the tokens of a jobserver: one byte
//! each. The tool reads jobs from one pipe and returns them to another. The table gets first
//! refusal on returned jobs. Otherwise a busy tool could retake every byte before the run can
//! give back the thread it represents.
//!
//! Each build has a pipe of its own, which goes with it. So a compiler that was killed takes its
//! token along and no later build misses it, and a program that outlives its build holds a pipe that
//! nobody uses. Nothing here waits for the pipe: a token that a compiler has is not there.
//!
//! Only on Linux can a program open the pipe by its path for both reading and writing, which never
//! waits for another end. Elsewhere a build keeps the jobs it starts with.

use fastgate_queue::run_table::{Feed, Pipe, PipeOwner, Turns};
use std::fs::File;
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};

const PIPE: &str = "jobs";

/// Where the pipe of the run's build lies. Only the holder of the table's lock changes it.
pub(super) struct Tokens {
    path: PathBuf,
}

/// Feeds the build of a run through the pipe in the folder of the run's table.
#[derive(Debug)]
pub(super) struct Jobserver;

impl Feed for Jobserver {
    fn make(&self, folder: &Path, tokens: u32, turns: &Turns) -> io::Result<Pipe> {
        Tokens::of(folder).make(tokens, turns)
    }

    fn add(&self, folder: &Path, tokens: u32) -> io::Result<()> {
        Tokens::of(folder).add(tokens)
    }

    fn take(&self, folder: &Path, tokens: u32) -> io::Result<u32> {
        Tokens::of(folder).take(tokens)
    }

    fn remove(&self, folder: &Path) {
        Tokens::of(folder).remove();
    }
}

impl Tokens {
    pub(super) fn of(folder: &Path) -> Self {
        Self {
            path: folder.join(PIPE),
        }
    }

    /// A new pipe with `tokens`.
    pub(super) fn make(&self, tokens: u32, turns: &Turns) -> io::Result<Pipe> {
        self.remove();
        sys::make(&self.path)?;
        let open = sys::open(&self.path)?;
        put(&open, tokens)?;
        Ok(Pipe {
            path: self.path.clone(),
            owner: sys::relay(&self.path, open, turns.clone())?,
        })
    }

    /// Adds all of `tokens`, or none and an error.
    pub(super) fn add(&self, tokens: u32) -> io::Result<()> {
        put(&sys::open(&self.path)?, tokens)
    }

    /// Takes at most `tokens` that no compiler has, and says how many.
    pub(super) fn take(&self, tokens: u32) -> io::Result<u32> {
        let pipe = sys::open(&self.path)?;
        let mut read = Vec::new();
        match pipe.take(tokens.into()).read_to_end(&mut read) {
            Err(why) if why.kind() != io::ErrorKind::WouldBlock => Err(why),
            _ => Ok(u32::try_from(read.len()).unwrap_or(tokens)),
        }
    }

    /// Leaves no pipe behind that a program which reads the run's folder could wait for.
    pub(super) fn remove(&self) {
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_file(self.path.with_extension("back"));
    }
}

/// The kernel writes up to this many bytes to a pipe all at once, or none of them.
const AT_ONCE: usize = 4096;

fn put(mut pipe: &File, tokens: u32) -> io::Result<()> {
    if tokens as usize > AT_ONCE {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    pipe.write_all(&vec![b'+'; tokens as usize])
}

#[cfg(target_os = "linux")]
mod sys {
    use rustix::fs::{CWD, Mode, OFlags, mkfifoat, open as open_file};
    use std::fs::File;
    use std::io;
    use std::path::Path;

    use super::PipeOwner;
    use std::os::unix::net::UnixStream;

    #[derive(Debug)]
    struct Relay {
        stop: UnixStream,
        thread: Option<std::thread::JoinHandle<io::Result<()>>>,
    }

    impl PipeOwner for Relay {
        fn finish(&mut self) -> io::Result<()> {
            let Some(thread) = self.thread.take() else {
                return Ok(());
            };
            let _ = self.stop.shutdown(std::net::Shutdown::Both);
            thread
                .join()
                .map_err(|_| io::Error::other("jobserver reader panicked"))?
        }
    }

    impl Drop for Relay {
        fn drop(&mut self) {
            let _ = self.finish();
        }
    }

    pub(super) fn relay(
        path: &Path,
        supply: File,
        turns: super::Turns,
    ) -> io::Result<Box<dyn PipeOwner>> {
        let back = path.with_extension("back");
        make(&back)?;
        let returned = open(&back)?;
        let (stop, listen) = UnixStream::pair()?;
        let thread = std::thread::Builder::new()
            .name("fastgate jobs".into())
            .spawn(move || forward(listen, returned, supply, turns))?;
        Ok(Box::new(Relay {
            stop,
            thread: Some(thread),
        }))
    }

    fn forward(
        stop: UnixStream,
        mut returned: File,
        supply: File,
        turns: super::Turns,
    ) -> io::Result<()> {
        use rustix::event::{PollFd, PollFlags, poll};
        use std::io::Read;
        let mut buf = [0u8; super::AT_ONCE];
        loop {
            let mut fds = [
                PollFd::new(&stop, PollFlags::IN),
                PollFd::new(&returned, PollFlags::IN),
            ];
            match poll(&mut fds, None) {
                Err(rustix::io::Errno::INTR) => continue,
                Err(e) => return Err(e.into()),
                Ok(_) if !fds[0].revents().is_empty() => return Ok(()),
                _ => {}
            }
            let n = match returned.read(&mut buf) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            turns
                .recycle(n as u32, |free| super::put(&supply, free))
                .map_err(io::Error::other)?;
        }
    }

    pub(super) fn make(path: &Path) -> io::Result<()> {
        Ok(mkfifoat(CWD, path, Mode::RUSR | Mode::WUSR)?)
    }

    pub(super) fn open(path: &Path) -> io::Result<File> {
        let how = OFlags::RDWR | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOFOLLOW;
        Ok(open_file(path, how, Mode::empty())?.into())
    }
}

#[cfg(not(target_os = "linux"))]
mod sys {
    use std::fs::File;
    use std::io;
    use std::path::Path;

    pub(super) fn relay(
        _: &Path,
        _: File,
        _: super::Turns,
    ) -> io::Result<Box<dyn super::PipeOwner>> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub(super) fn make(_path: &Path) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub(super) fn open(_path: &Path) -> io::Result<File> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

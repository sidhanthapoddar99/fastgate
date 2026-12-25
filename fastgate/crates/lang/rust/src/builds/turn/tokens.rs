//! The compiler jobs of the running build beyond its first, as the tokens of a jobserver: one byte
//! each in a named pipe. A compiler that starts takes one and puts it back when it ends, so a build
//! gets wider while it runs when the run adds tokens, and narrower when the run takes some.
//!
//! Each build has a pipe of its own, which goes with it. So a compiler that was killed takes its
//! token along and no later build misses it, and a program that outlives its build holds a pipe that
//! nobody uses. Nothing here waits for the pipe: a token that a compiler has is not there.
//!
//! Only on Linux can a program open the pipe by its path for both reading and writing, which never
//! waits for another end. Elsewhere a build keeps the jobs it starts with.

use fastgate_queue::run_table::{Feed, Pipe};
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
    fn make(&self, folder: &Path, tokens: u32) -> io::Result<Pipe> {
        Tokens::of(folder).make(tokens)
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
    pub(super) fn make(&self, tokens: u32) -> io::Result<Pipe> {
        self.remove();
        sys::make(&self.path)?;
        let open = sys::open(&self.path)?;
        put(&open, tokens)?;
        Ok(Pipe {
            path: self.path.clone(),
            open,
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

    pub(super) fn make(_path: &Path) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub(super) fn open(_path: &Path) -> io::Result<File> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

//! How the running build hears of its jobs, which can change while it runs.

use super::Turns;
use std::fmt::Debug;
use std::io;
use std::panic::RefUnwindSafe;
use std::path::{Path, PathBuf};

/// Gives the running build its compiler jobs beyond the first, as one token each. A build tool reads
/// its job count only once, when it starts, so its language says how the tool gets more later.
///
/// Whoever changes the table calls it, in any process of the run and only under the table's lock.
/// `folder` is the table's own, the same for all of them.
pub trait Feed: Debug + RefUnwindSafe + Send + Sync {
    /// A new pipe with `tokens`. After an error the build keeps the jobs it starts with.
    fn make(&self, folder: &Path, tokens: u32, turns: &Turns) -> io::Result<Pipe>;

    /// Adds all of `tokens`, or none and an error.
    fn add(&self, folder: &Path, tokens: u32) -> io::Result<()>;

    /// Takes at most `tokens` that no compiler has, and says how many.
    fn take(&self, folder: &Path, tokens: u32) -> io::Result<u32>;

    /// Leaves no pipe behind that a program which reads the run's folder could wait for.
    fn remove(&self, folder: &Path);
}

/// The lifetime of a build's channels. Stop before relinquishing its turn,
/// so a late job cannot change the next owner's grant.
pub trait PipeOwner: Debug + Send + Sync {
    fn finish(&mut self) -> io::Result<()>;
}

/// The pipe of one build, open. It holds its tokens only while someone has it open.
#[derive(Debug)]
pub struct Pipe {
    pub path: PathBuf,
    pub owner: Box<dyn PipeOwner>,
}

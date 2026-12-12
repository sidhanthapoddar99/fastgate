//! A process started as its unit's group leader. Placement in the group is part of the spawn, so
//! nothing waits between the start and the work: a held process already runs. The unit keeps the
//! process itself, unreaped, so its group's number stays its own until the group is shown empty;
//! the caller gets its identity and its standard streams, and asks the unit for its exit.

use fastgate_base::process::Identity;
use std::io;
use std::process::{ChildStderr, ChildStdin, ChildStdout};

/// The standard streams of a started process that were piped.
#[derive(Debug, Default)]
pub struct Streams {
    pub stdin: Option<ChildStdin>,
    pub stdout: Option<ChildStdout>,
    pub stderr: Option<ChildStderr>,
}

/// Started in its unit's group.
#[derive(Debug)]
pub struct Held {
    identity: Identity,
    streams: Streams,
}

/// A process let run.
#[derive(Debug)]
pub struct Running {
    pub identity: Identity,
    pub streams: Streams,
}

impl Held {
    pub(crate) fn new(identity: Identity, streams: Streams) -> Self {
        Self { identity, streams }
    }

    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    /// Lets the process go on. It already runs, because its group holds it from its spawn.
    pub fn release(self) -> io::Result<Running> {
        Ok(Running {
            identity: self.identity,
            streams: self.streams,
        })
    }
}

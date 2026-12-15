//! A system without a recorder. Nothing starts through it, so no case is ever skipped there.

use crate::{Opened, Scope, available};
use std::io;
use std::process::{Child, Command};

/// Starts programs one after another and records what each opens.
pub struct Recorder(std::convert::Infallible);

impl Recorder {
    /// Always fails here, and says why.
    pub fn start() -> io::Result<Self> {
        Err(io::Error::other(
            available().err().unwrap_or("there is no recorder"),
        ))
    }

    /// Starts `command` and records it from its first call.
    pub fn spawn(&self, _: Command, _: Scope) -> io::Result<Child> {
        match self.0 {}
    }

    /// What the last program opened.
    pub fn take(&self) -> Opened {
        match self.0 {}
    }
}

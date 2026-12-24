//! A tool started in its Job and held suspended until the caller lets it run.

use super::start::JobChild;
use fastgate_base::process::Identity;
use std::io;

/// Started in its Job, before its first instruction.
#[derive(Debug)]
pub struct Held {
    child: JobChild,
}

/// A tool let run.
#[derive(Debug)]
pub struct Running {
    pub child: JobChild,
    pub identity: Identity,
}

impl Held {
    pub(crate) fn new(child: JobChild) -> Self {
        Self { child }
    }

    pub fn identity(&self) -> &Identity {
        self.child.identity()
    }

    /// Lets the tool run its first instruction.
    pub fn release(mut self) -> io::Result<Running> {
        fastgate_base::started::count();
        self.child.resume()?;
        let identity = self.child.identity().clone();
        Ok(Running {
            child: self.child,
            identity,
        })
    }
}

//! Compares the adapter's independent witness with the shape recorded by the walk.

use crate::live::{Ending, Live, Step};
use crate::{Present, Seen, Walked};
use fastgate_answer::{Kind, LastLink, Stamp};
use fastgate_diag::{Diagnostic, codes::run::RECORDER_WITNESS_MISSING};
use fastgate_tree::{Ask, forbidden};
use std::path::{Path, PathBuf};

impl Walked {
    /// Audits the tool's independent witness before publishing a shape or pass. Relative paths
    /// are from the checkout. A witness from another working directory must be rebased first.
    pub fn audit_witness(&self, witness: &[PathBuf]) -> fastgate_diag::Result<()> {
        let Some(first) = witness.first() else {
            return Ok(());
        };
        let mut live = Live::new().map_err(|why| fault(first, why.to_string()))?;
        for name in witness {
            if name.as_os_str().is_empty() {
                return Err(fault(self.checkout(), "the witness contains an empty path"));
            }
            let path = self.checkout().join(name);
            self.check_witness(&mut live, &path)?;
        }
        Ok(())
    }

    fn check_witness(&self, live: &mut Live, path: &Path) -> fastgate_diag::Result<()> {
        if forbidden(path) {
            return Err(fault(path, "its path includes a forbidden name"));
        }
        let trail = live
            .resolve(path, LastLink::Follow)
            .map_err(|why| fault(path, why.to_string()))?;
        for step in trail.steps {
            if let Step::Link {
                spot,
                stamp,
                target,
            } = step
                && !self
                    .witness_object(&spot.path, &stamp, Ask::LINK)
                    .is_some_and(|present| present.link() == Some(target.as_slice()))
            {
                let why = format!("link {} has no recorded answer", spot.path.display());
                return Err(fault(path, why));
            }
        }
        let Ending::Found { spot, stamp } = trail.end else {
            return Err(fault(path, "the witness path could not be resolved"));
        };
        if spot.path == path && self.generated(path, &stamp) {
            return Ok(());
        }
        let ask = if stamp.kind() == Kind::File {
            Ask::STAT | Ask::READ | Ask::EXEC
        } else {
            Ask::EXISTS | Ask::STAT | Ask::READ | Ask::ENTER | Ask::LIST
        };
        self.witness_object(&spot.path, &stamp, ask)
            .ok_or_else(|| fault(path, "the resolved input has no recorded answer"))
            .map(|_| ())
    }

    fn witness_object(&self, path: &Path, stamp: &Stamp, ask: Ask) -> Option<&Present> {
        let (label, seen) = self.observation(path)?;
        let id = self.shape().find(&label)?;
        if let Seen::Present(present) = seen
            && present.stamp() == stamp
            && self.shape().ask(id).intersects(ask)
        {
            return Some(present);
        }
        None
    }
}

fn fault(path: &Path, reason: impl Into<String>) -> Box<Diagnostic> {
    Box::new(
        Diagnostic::error(
            &RECORDER_WITNESS_MISSING,
            format!("the tool witness names {}", path.display()),
        )
        .note(reason),
    )
}

#[cfg(test)]
mod tests;

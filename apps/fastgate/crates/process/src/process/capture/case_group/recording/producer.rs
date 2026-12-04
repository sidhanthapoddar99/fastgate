//! The traced producer retires independently of the decoder that is reading its stream.

use super::{super::CaseGroup, RecorderGroup};
use crate::process::Retire;
use std::io;
use std::time::Duration;

pub(in crate::process::capture) struct RecorderCapture<'a> {
    recorder: &'a RecorderGroup,
    child: CaseGroup<'a>,
    retired: bool,
}

impl RecorderGroup {
    pub(in crate::process::capture) fn capture_producer(&self) -> io::Result<RecorderCapture<'_>> {
        self.check_pressure()?;
        Ok(RecorderCapture {
            recorder: self,
            // This leaf adds a retirement boundary inside the same hard memory cap.
            child: CaseGroup::create(&self.recorder, "cargo-producer".into())?,
            retired: false,
        })
    }
}

impl RecorderCapture<'_> {
    pub(in crate::process::capture) fn place(&self, pid: u32) -> io::Result<()> {
        self.recorder.check_pressure()?;
        self.child.place(pid)
    }

    pub(in crate::process::capture) fn kill(&self) {
        let _ = self.child.kill();
    }

    pub(in crate::process::capture) fn retire(mut self, grace: Duration) -> io::Result<Retire> {
        let survivors = self.child.retire(grace)?;
        self.retired = true;
        Ok(if survivors {
            Retire::Killed
        } else {
            Retire::Clean
        })
    }
}

impl Drop for RecorderCapture<'_> {
    fn drop(&mut self) {
        if !self.retired {
            // The enclosing target still owns the cap and any child not yet retired.
            self.kill();
            let _ = self.child.remove();
        }
    }
}

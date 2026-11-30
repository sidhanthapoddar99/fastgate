use crate::model::Registration;
use crate::scope::{Slice, SliceOwnership};
use rustix::io::Errno;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::PathBuf;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ScopePin {
    pub registration: Registration,
    pub path: PathBuf,
    pub ownership: SliceOwnership,
}

impl ScopePin {
    pub fn capture(
        registration: Registration,
        slice: &Slice,
        ownership: &SliceOwnership,
    ) -> io::Result<Self> {
        let path = slice.dir();
        ownership.pin(&path).map_err(io::Error::other)?;
        Ok(Self {
            registration,
            path,
            ownership: ownership.clone(),
        })
    }

    pub fn require_retired(&self) -> io::Result<()> {
        let Some(dir) = self.ownership.pin_if_present(&self.path)? else {
            return Ok(());
        };
        let Some(events) = fast_gate_process::cgroup::retirement_file(&dir, "cgroup.events")?
        else {
            return Ok(());
        };
        match events
            .lines()
            .find_map(|line| line.strip_prefix("populated "))
        {
            Some("0") => Ok(()),
            Some("1") => Err(Errno::BUSY.into()),
            _ => Err(Errno::STALE.into()),
        }
    }
}

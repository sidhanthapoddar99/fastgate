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
        match crate::store::owned_presence(&self.path, &self.ownership) {
            crate::store::Presence::Absent => Ok(()),
            crate::store::Presence::Present | crate::store::Presence::Retiring => {
                Err(Errno::BUSY.into())
            }
            crate::store::Presence::Unknown(reason) => Err(io::Error::other(reason)),
        }
    }
}

use super::{BackgroundSession, Mountpoint, helper};
use rustix::fd::OwnedFd;
use rustix::io::Errno;
use std::io;
use std::path::Path;

pub(super) enum Removal {
    Inspect(Option<u64>),
    Drain,
    RemoveBase,
    Gone,
}

impl Removal {
    pub fn progress(
        &mut self,
        location: &Mountpoint,
        connection: Option<&OwnedFd>,
        session: &mut Option<BackgroundSession>,
        mut observe: impl FnMut(&Mountpoint) -> io::Result<Option<u64>>,
        mut detach: impl FnMut(&Path) -> io::Result<()>,
    ) -> io::Result<()> {
        loop {
            *self = match *self {
                Self::Inspect(expected) => {
                    self.detach(location, expected, &mut observe, &mut detach)?;
                    Self::Drain
                }
                Self::Drain => {
                    close_connection(connection, session)?;
                    Self::RemoveBase
                }
                Self::RemoveBase => {
                    location.base.remove_empty()?;
                    Self::Gone
                }
                Self::Gone => {
                    rustix::fs::fsync(&location.base.parent)?;
                    return Ok(());
                }
            };
        }
    }

    fn detach(
        &mut self,
        location: &Mountpoint,
        expected: Option<u64>,
        observe: &mut impl FnMut(&Mountpoint) -> io::Result<Option<u64>>,
        detach: &mut impl FnMut(&Path) -> io::Result<()>,
    ) -> io::Result<()> {
        let Some(active) = observe(location)? else {
            return Ok(());
        };
        if expected.is_some_and(|mount| mount != active) {
            return Err(Errno::STALE.into());
        }
        *self = Self::Inspect(Some(active));
        let detached = detach(&location.path);
        match observe(location)? {
            None => Ok(()),
            Some(current) if current == active => {
                Err(detached.err().unwrap_or_else(|| Errno::BUSY.into()))
            }
            Some(_) => Err(Errno::STALE.into()),
        }
    }
}

fn close_connection(
    connection: Option<&OwnedFd>,
    session: &mut Option<BackgroundSession>,
) -> io::Result<()> {
    if let Some(fd) = connection
        && !helper::connection_ended(fd)?
    {
        return Err(Errno::BUSY.into());
    }
    if let Some(handle) = session.take() {
        handle.join()?;
    }
    Ok(())
}

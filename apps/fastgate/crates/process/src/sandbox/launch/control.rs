//! Every control socket operation spends the same absolute startup budget.

use crate::deadline::MonotonicDeadline;
use std::{
    io::{self, Read, Write},
    os::unix::net::UnixStream,
};

pub(super) struct Control<'a> {
    pub stream: &'a UnixStream,
    pub cutoff: MonotonicDeadline,
}

impl Control<'_> {
    pub(super) fn before_read(&self) -> io::Result<()> {
        self.stream.set_read_timeout(Some(self.cutoff.time_left()?))
    }

    pub(super) fn before_write(&self) -> io::Result<()> {
        self.stream
            .set_write_timeout(Some(self.cutoff.time_left()?))
    }

    pub(super) fn finish<T>(&self, result: io::Result<T>) -> io::Result<T> {
        self.cutoff.time_left()?;
        result
    }
}

impl Read for Control<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.before_read()?;
        let result = self.stream.read(bytes);
        self.finish(result)
    }
}

impl Write for Control<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.before_write()?;
        let result = self.stream.write(bytes);
        self.finish(result)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.before_write()?;
        let result = self.stream.flush();
        self.finish(result)
    }
}

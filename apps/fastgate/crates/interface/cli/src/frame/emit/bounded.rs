//! An output buffer that refuses a write before allocating past its cap, and the bounded read that
//! takes such output back.

use std::{fmt, io};

pub(crate) struct Bounded {
    bytes: Vec<u8>,
    capacity: usize,
}

impl Bounded {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            bytes: Vec::new(),
            capacity,
        }
    }

    pub(crate) fn finish(self) -> io::Result<String> {
        String::from_utf8(self.bytes).map_err(io::Error::other)
    }
}

impl io::Write for Bounded {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let needed = self.bytes.len().saturating_add(bytes.len());
        if needed >= self.capacity {
            return Err(io::Error::other("the rendered report exceeded its limit"));
        }
        if needed > self.bytes.capacity() {
            let grow = self
                .bytes
                .capacity()
                .saturating_mul(2)
                .max(needed)
                .min(self.capacity);
            self.bytes
                .try_reserve_exact(grow - self.bytes.len())
                .map_err(io::Error::other)?;
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl fmt::Write for Bounded {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        io::Write::write_all(self, text.as_bytes()).map_err(|_| fmt::Error)
    }
}

/// At most `max` bytes from `file`, or `None` when it holds more.
pub(crate) fn read_at_most(file: impl io::Read, max: usize) -> io::Result<Option<Vec<u8>>> {
    use fastgate_base::fs::regular::{self, Refused};
    match regular::read_from(file, max) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(Refused::TooLong) => Ok(None),
        Err(Refused::Failed(error)) => Err(error),
        Err(Refused::NotRegular(what)) => Err(io::Error::other(what)),
    }
}

#[cfg(test)]
mod tests {
    use super::read_at_most;

    #[test]
    fn a_read_at_the_limit_keeps_its_bytes_and_one_byte_more_is_none() {
        assert_eq!(
            read_at_most(&b"abcd"[..], 4).expect("read"),
            Some(b"abcd".to_vec())
        );
        assert_eq!(read_at_most(&b"abcd"[..], 3).expect("read"), None);
    }
}

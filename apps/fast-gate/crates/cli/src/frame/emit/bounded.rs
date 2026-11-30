//! An output buffer that refuses a write before allocating past its cap.

use std::{fmt, io};

pub struct Bounded {
    bytes: Vec<u8>,
    capacity: usize,
}

impl Bounded {
    pub fn new(capacity: usize) -> Self {
        Self {
            bytes: Vec::new(),
            capacity,
        }
    }

    pub fn finish(self) -> io::Result<String> {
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

//! Count the text of additions as it goes past. A second look uses the same hunk boundaries
//! to forward only selected files under plain names.

mod header;
#[cfg(test)]
mod tests;

use super::Names;
use crate::coverage::Sizes;
use header::Hunk;
use std::io::{self, ErrorKind::InvalidData, Write};

pub(super) struct Patch<'a, W> {
    out: W,
    only: Option<&'a Names>,
    sizes: Sizes,
    name: Option<String>,
    bytes: u64,
    hunk: Hunk,
    header: Vec<u8>,
    in_body_line: bool,
    added: bool,
}

impl<'a, W: Write> Patch<'a, W> {
    pub(super) fn new(out: W, only: Option<&'a Names>) -> Self {
        Self {
            out,
            only,
            sizes: Sizes::new(),
            name: None,
            bytes: 0,
            hunk: Hunk::default(),
            header: Vec::new(),
            in_body_line: false,
            added: false,
        }
    }

    pub(super) fn finish(mut self) -> io::Result<Sizes> {
        if self.hunk.active() || self.in_body_line || !self.header.is_empty() {
            return Err(InvalidData.into());
        }
        self.end_file()?;
        self.out.flush()?;
        Ok(self.sizes)
    }

    fn end_file(&mut self) -> io::Result<()> {
        if let Some(name) = self.name.take()
            && self.bytes > 0
        {
            let size = self.sizes.entry(name).or_default();
            *size = size.checked_add(self.bytes).ok_or(InvalidData)?;
        }
        self.bytes = 0;
        Ok(())
    }

    fn part(&mut self, part: &[u8]) -> io::Result<()> {
        let complete = part.ends_with(b"\n");
        if self.in_body_line || (self.header.is_empty() && (self.hunk.active() || part[0] == b'\\'))
        {
            self.body(part)?;
            self.in_body_line = !complete;
            return Ok(());
        }
        if self.header.is_empty() && complete {
            return self.metadata(part);
        }
        self.header.extend_from_slice(part);
        if complete {
            let mut line = std::mem::take(&mut self.header);
            self.metadata(&line)?;
            line.clear();
            self.header = line;
        }
        Ok(())
    }

    fn body(&mut self, part: &[u8]) -> io::Result<()> {
        let mut content = part.len();
        if !self.in_body_line {
            let op = part[0];
            if op == b'\\' {
                if self.added {
                    self.bytes = self.bytes.checked_sub(1).ok_or(InvalidData)?;
                }
            } else {
                self.hunk.take(op)?;
            }
            self.added = op == b'+';
            content -= 1;
        }
        if self.added {
            self.bytes = self.bytes.checked_add(content as u64).ok_or(InvalidData)?;
        }
        if self.only.is_some() && self.name.is_some() {
            self.out.write_all(part)?;
        }
        Ok(())
    }

    fn metadata(&mut self, bytes: &[u8]) -> io::Result<()> {
        let line = &bytes[..bytes.len() - 1];
        self.added = false;
        if line.starts_with(b"commit ") || line.starts_with(b"diff --git ") {
            self.end_file()?;
            if self.only.is_some() && line.starts_with(b"commit ") {
                self.out.write_all(bytes)?;
            }
        }
        if let Some(path) = line.strip_prefix(b"+++ ") {
            if path == b"/dev/null" {
                return Ok(());
            }
            let name = header::name(path)?;
            if let Some(only) = self.only {
                let Some(plain) = only.get(&name) else {
                    return Ok(());
                };
                writeln!(self.out, "diff --git a/{plain} b/{plain}")?;
                writeln!(self.out, "--- a/{plain}\n+++ b/{plain}")?;
            }
            self.name = Some(name);
        }
        if let Some(range) = line.strip_prefix(b"@@ ") {
            self.hunk = Hunk::read(range)?;
            if self.only.is_none() && self.name.is_none() && self.hunk.has_additions() {
                return Err(InvalidData.into());
            }
            if self.only.is_some() && self.name.is_some() {
                self.out.write_all(bytes)?;
            }
        }
        Ok(())
    }
}

impl<W: Write> Write for Patch<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.only.is_none() {
            self.out.write_all(bytes)?;
        }
        for part in bytes.split_inclusive(|&b| b == b'\n') {
            self.part(part)?;
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

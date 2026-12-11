//! Read the kernel mountinfo record for an exact mount ID.

use std::io::{self, BufRead};

pub(crate) fn entry(mount: u64, mut table: impl BufRead) -> io::Result<Option<Vec<u8>>> {
    let id = format!("{mount} ");
    let mut line = Vec::new();
    loop {
        line.clear();
        if table.read_until(b'\n', &mut line)? == 0 {
            return Ok(None);
        }
        if line.starts_with(id.as_bytes()) {
            return Ok(Some(line));
        }
    }
}

pub(crate) fn filesystem_fields(entry: &[u8]) -> Option<impl Iterator<Item = &[u8]>> {
    let separator = entry.windows(3).position(|field| field == b" - ")?;
    let tail = &entry[separator + 3..];
    Some(
        tail.strip_suffix(b"\n")
            .unwrap_or(tail)
            .split(|&byte| byte == b' '),
    )
}

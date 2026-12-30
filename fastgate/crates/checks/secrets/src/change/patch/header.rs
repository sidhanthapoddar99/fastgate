//! Git's quoted names contain escaped bytes, including the separate bytes of a UTF-8 letter.

use std::io::{self, ErrorKind::InvalidData};

pub(super) fn name(bytes: &[u8]) -> io::Result<String> {
    let bytes = bytes.strip_suffix(b"\t").unwrap_or(bytes);
    let unquoted;
    let name = match bytes.strip_prefix(b"\"") {
        Some(rest) => {
            let mut text = Vec::with_capacity(rest.len());
            let mut bytes = rest.strip_suffix(b"\"").ok_or(InvalidData)?.iter().copied();
            while let Some(byte) = bytes.next() {
                text.push(match byte {
                    b'\\' => escape(&mut bytes)?,
                    _ => byte,
                });
            }
            unquoted = text;
            &unquoted[..]
        }
        None => bytes,
    };
    let path = name.strip_prefix(b"b/").ok_or(InvalidData)?;
    let path = std::str::from_utf8(path).map_err(|_| InvalidData)?;
    Ok(path.to_owned())
}

fn escape(bytes: &mut impl Iterator<Item = u8>) -> io::Result<u8> {
    Ok(match bytes.next().ok_or(InvalidData)? {
        b'a' => 7,
        b'b' => 8,
        b't' => b'\t',
        b'n' => b'\n',
        b'v' => 11,
        b'f' => 12,
        b'r' => b'\r',
        byte @ (b'\\' | b'"') => byte,
        first @ b'0'..=b'3' => {
            let mut next = || bytes.next().filter(|b| (b'0'..=b'7').contains(b));
            let high = next().ok_or(InvalidData)? - b'0';
            let low = next().ok_or(InvalidData)? - b'0';
            (first - b'0') * 64 + high * 8 + low
        }
        _ => return Err(InvalidData.into()),
    })
}

#[derive(Default)]
pub(super) struct Hunk {
    old: u64,
    new: u64,
}

impl Hunk {
    pub(super) fn read(line: &[u8]) -> io::Result<Self> {
        let mut parts = line.split(|&b| b == b' ');
        let old = count(parts.next(), b'-')?;
        let new = count(parts.next(), b'+')?;
        if parts.next() != Some(b"@@".as_slice()) {
            return Err(InvalidData.into());
        }
        Ok(Self { old, new })
    }

    pub(super) fn active(&self) -> bool {
        self.old > 0 || self.new > 0
    }

    pub(super) fn has_additions(&self) -> bool {
        self.new > 0
    }

    pub(super) fn take(&mut self, op: u8) -> io::Result<()> {
        if !matches!(op, b'+' | b'-' | b' ') {
            return Err(InvalidData.into());
        }
        if op != b'+' {
            self.old = self.old.checked_sub(1).ok_or(InvalidData)?;
        }
        if op != b'-' {
            self.new = self.new.checked_sub(1).ok_or(InvalidData)?;
        }
        Ok(())
    }
}

fn count(part: Option<&[u8]>, sign: u8) -> io::Result<u64> {
    let range = part
        .and_then(|part| part.strip_prefix(&[sign]))
        .ok_or(InvalidData)?;
    let text = std::str::from_utf8(range).map_err(|_| InvalidData)?;
    match text.split_once(',') {
        Some((_, length)) => length.parse().map_err(|_| InvalidData.into()),
        None => Ok(1),
    }
}

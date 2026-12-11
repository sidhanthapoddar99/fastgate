//! The protocol's framing: a tag byte, a length that counts itself, and a body.

use super::PgError;
use std::io::Read;

/// The longest message the broker accepts. Its statements and rows are small; a longer length means
/// the stream is out of step, so it is refused rather than allocated.
const MAX_MESSAGE: usize = 16 << 20;

pub(super) fn message(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 5);
    out.push(tag);
    out.extend_from_slice(&((body.len() + 4) as i32).to_be_bytes());
    out.extend_from_slice(body);
    out
}

pub(super) fn read(stream: &mut impl Read) -> Result<(u8, Vec<u8>), PgError> {
    let mut head = [0u8; 5];
    stream.read_exact(&mut head)?;
    let len = i32::from_be_bytes([head[1], head[2], head[3], head[4]]);
    let len = usize::try_from(len)
        .ok()
        .filter(|l| (4..=MAX_MESSAGE).contains(l))
        .ok_or_else(|| PgError::Protocol(format!("a message length of {len}")))?;
    let mut body = vec![0u8; len - 4];
    stream.read_exact(&mut body)?;
    Ok((head[0], body))
}

/// Reads fields from one message body, failing on a short body.
pub(super) struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    pub(super) fn new(body: &'a [u8]) -> Self {
        Self { rest: body }
    }

    pub(super) fn bytes(&mut self, n: usize) -> Result<&'a [u8], PgError> {
        if self.rest.len() < n {
            return Err(PgError::Protocol("a message ends early".into()));
        }
        let (head, tail) = self.rest.split_at(n);
        self.rest = tail;
        Ok(head)
    }

    pub(super) fn u8(&mut self) -> Result<u8, PgError> {
        Ok(self.bytes(1)?[0])
    }

    pub(super) fn i16(&mut self) -> Result<i16, PgError> {
        let b = self.bytes(2)?;
        Ok(i16::from_be_bytes([b[0], b[1]]))
    }

    pub(super) fn i32(&mut self) -> Result<i32, PgError> {
        let b = self.bytes(4)?;
        Ok(i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// The next NUL-ended string, or `None` at the list's ending NUL or the body's end.
    pub(super) fn cstr_or_end(&mut self) -> Result<Option<String>, PgError> {
        let Some(nul) = self.rest.iter().position(|&b| b == 0) else {
            return Ok(None);
        };
        if nul == 0 {
            self.rest = &self.rest[1..];
            return Ok(None);
        }
        let text = String::from_utf8(self.rest[..nul].to_vec())
            .map_err(|_| PgError::Protocol("a string is not UTF-8".into()))?;
        self.rest = &self.rest[nul + 1..];
        Ok(Some(text))
    }

    /// The rest of the body as text.
    pub(super) fn rest_text(&mut self) -> Result<String, PgError> {
        let text = String::from_utf8(self.rest.to_vec())
            .map_err(|_| PgError::Protocol("a message is not UTF-8".into()))?;
        self.rest = &[];
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_round_trips() {
        let m = message(b'Q', b"select 1\0");
        let (tag, body) = read(&mut &m[..]).expect("a message");
        assert_eq!((tag, body.as_slice()), (b'Q', &b"select 1\0"[..]));
    }

    #[test]
    fn a_length_out_of_step_is_refused() {
        let mut m = vec![b'D'];
        m.extend_from_slice(&3i32.to_be_bytes());
        assert!(matches!(read(&mut &m[..]), Err(PgError::Protocol(_))));
        let mut m = vec![b'D'];
        m.extend_from_slice(&i32::MAX.to_be_bytes());
        assert!(matches!(read(&mut &m[..]), Err(PgError::Protocol(_))));
    }
}

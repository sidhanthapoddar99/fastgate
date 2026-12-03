//! The framing every digest and every stored value uses: an 8-byte little-endian length before every
//! field, the first field being the value's tag. Two different field lists never give the same
//! bytes, so a digest names one value. The reader is strict: a short field, a wrong fixed width or a
//! byte left over is an error, never a shorter value.

use crate::{Error, Result};
use sha2::{Digest as _, Sha256};
use std::cmp::Ordering;
use std::fmt;

/// A SHA-256 digest.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Digest(pub [u8; 32]);

impl Digest {
    /// The SHA-256 of `bytes`, which names a stored node or record.
    pub fn of(bytes: &[u8]) -> Self {
        Self(Sha256::digest(bytes).into())
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }
}

impl fmt::Display for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.hex())
    }
}

impl fmt::Debug for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Digest({})", self.hex())
    }
}

/// Where framed bytes go: a buffer that is stored, or a hash that only names.
pub(crate) trait Sink {
    fn put(&mut self, bytes: &[u8]);
}

impl Sink for Vec<u8> {
    fn put(&mut self, bytes: &[u8]) {
        self.extend_from_slice(bytes);
    }
}

impl Sink for Sha256 {
    fn put(&mut self, bytes: &[u8]) {
        self.update(bytes);
    }
}

pub(crate) struct Frame<S>(S);

/// Frames into a buffer, for a value that is stored and decoded.
pub(crate) fn writer(tag: &[u8]) -> Frame<Vec<u8>> {
    Frame::start(Vec::new(), tag)
}

/// Frames into SHA-256, for a value that is only named.
pub(crate) fn hasher(tag: &[u8]) -> Frame<Sha256> {
    Frame::start(Sha256::new(), tag)
}

impl<S: Sink> Frame<S> {
    fn start(sink: S, tag: &[u8]) -> Self {
        let mut frame = Self(sink);
        frame.field(tag);
        frame
    }

    pub fn field(&mut self, bytes: &[u8]) -> &mut Self {
        self.0.put(&(bytes.len() as u64).to_le_bytes());
        self.0.put(bytes);
        self
    }

    pub fn u8(&mut self, value: u8) -> &mut Self {
        self.field(&[value])
    }

    pub fn u32(&mut self, value: u32) -> &mut Self {
        self.field(&value.to_le_bytes())
    }

    pub fn u64(&mut self, value: u64) -> &mut Self {
        self.field(&value.to_le_bytes())
    }

    /// A count of items. Every count the format holds is bounded far below `u32::MAX`.
    pub fn count(&mut self, value: usize) -> &mut Self {
        self.u32(u32::try_from(value).expect("counts are bounded by the format's limits"))
    }

    pub fn digest(&mut self, value: &Digest) -> &mut Self {
        self.field(&value.0)
    }

    /// A digest, or an empty field for none.
    pub fn maybe(&mut self, value: Option<&Digest>) -> &mut Self {
        self.field(value.map_or(&[][..], |d| &d.0[..]))
    }
}

impl Frame<Vec<u8>> {
    pub fn bytes(self) -> Vec<u8> {
        self.0
    }
}

impl Frame<Sha256> {
    pub fn finish(self) -> Digest {
        Digest(self.0.finalize().into())
    }
}

/// Reads framed fields, strictly.
pub(crate) struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { rest: bytes }
    }

    pub fn field(&mut self) -> Result<&'a [u8]> {
        let (len, rest) = self.rest.split_first_chunk::<8>().ok_or(Error::Truncated)?;
        let len = usize::try_from(u64::from_le_bytes(*len)).map_err(|_| Error::Truncated)?;
        if len > rest.len() {
            return Err(Error::Truncated);
        }
        let (field, rest) = rest.split_at(len);
        self.rest = rest;
        Ok(field)
    }

    /// Requires the next field to be `expected`.
    pub fn tag(&mut self, expected: &[u8]) -> Result<()> {
        if self.field()? == expected {
            Ok(())
        } else {
            Err(Error::UnknownTag)
        }
    }

    pub fn fixed<const N: usize>(&mut self, what: &'static str) -> Result<[u8; N]> {
        self.field()?.try_into().map_err(|_| Error::BadField(what))
    }

    pub fn u8(&mut self, what: &'static str) -> Result<u8> {
        Ok(self.fixed::<1>(what)?[0])
    }

    pub fn u32(&mut self, what: &'static str) -> Result<u32> {
        Ok(u32::from_le_bytes(self.fixed(what)?))
    }

    pub fn u64(&mut self, what: &'static str) -> Result<u64> {
        Ok(u64::from_le_bytes(self.fixed(what)?))
    }

    pub fn digest(&mut self, what: &'static str) -> Result<Digest> {
        Ok(Digest(self.fixed(what)?))
    }

    pub fn maybe(&mut self, what: &'static str) -> Result<Option<Digest>> {
        match self.field()? {
            [] => Ok(None),
            bytes => Ok(Some(Digest(
                bytes.try_into().map_err(|_| Error::BadField(what))?,
            ))),
        }
    }

    /// A count of items, each at least `least` bytes. A count the remaining bytes cannot hold is
    /// refused before anything is built from it.
    pub fn count(&mut self, least: usize) -> Result<usize> {
        let count = self.u32("count")? as usize;
        match count.checked_mul(least) {
            Some(need) if need <= self.rest.len() => Ok(count),
            _ => Err(Error::Truncated),
        }
    }

    pub fn text(&mut self, max: usize, what: &'static str) -> Result<String> {
        let bytes = self.field()?;
        let text = std::str::from_utf8(bytes).map_err(|_| Error::BadText(what))?;
        check_text(text, max, what)?;
        Ok(text.to_owned())
    }

    pub fn finish(self) -> Result<()> {
        if self.rest.is_empty() {
            Ok(())
        } else {
            Err(Error::TrailingBytes)
        }
    }
}

/// Text the format stores: non-empty, at most `max` bytes, with no NUL.
pub(crate) fn check_text(text: &str, max: usize, what: &'static str) -> Result<()> {
    if text.is_empty() || text.len() > max || text.contains('\0') {
        Err(Error::BadText(what))
    } else {
        Ok(())
    }
}

/// Requires `next` to come strictly after `last`.
pub(crate) fn in_order<T: Ord>(last: &T, next: &T, what: &'static str) -> Result<()> {
    match last.cmp(next) {
        Ordering::Less => Ok(()),
        Ordering::Equal => Err(Error::Duplicate(what)),
        Ordering::Greater => Err(Error::Unsorted(what)),
    }
}

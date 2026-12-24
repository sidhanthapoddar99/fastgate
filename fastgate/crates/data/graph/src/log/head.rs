//! The first bytes of a log.

use crate::format::table::Counts;

const MAGIC: &[u8; 8] = b"fg-graph";

/// What a log stands on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Head {
    /// Drawn when the graph is made. Numbers of another life mean nothing in this one.
    pub(crate) life: u64,
    pub(crate) number: u32,
    /// The packed files below, 0 for none. A large one can stand on others, which its own head says.
    pub(crate) base: u32,
    pub(crate) middle: u32,
    /// What was given out before the first frame.
    pub(crate) next: Counts,
    pub(crate) seq: u64,
}

pub(super) const HEAD: usize = 8 + 8 + 4 * 7 + 8 + 4;

impl Head {
    pub(super) fn to_bytes(self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        out.extend(self.life.to_le_bytes());
        for n in [self.number, self.base, self.middle]
            .iter()
            .chain(&self.next)
        {
            out.extend(n.to_le_bytes());
        }
        out.extend(self.seq.to_le_bytes());
        out.extend(crc32fast::hash(&out).to_le_bytes());
        out
    }

    pub(super) fn read(bytes: &[u8]) -> Option<Self> {
        let (bytes, sum) = bytes.get(..HEAD)?.split_at(HEAD - 4);
        if crc32fast::hash(bytes).to_le_bytes() != sum || &bytes[..8] != MAGIC {
            return None;
        }
        let small = |at: usize| Some(u32::from_le_bytes(bytes[at..at + 4].try_into().ok()?));
        let large = |at: usize| Some(u64::from_le_bytes(bytes[at..at + 8].try_into().ok()?));
        Some(Self {
            life: large(8)?,
            number: small(16)?,
            base: small(20)?,
            middle: small(24)?,
            next: [small(28)?, small(32)?, small(36)?, small(40)?],
            seq: large(44)?,
        })
    }

    /// The check sum before the first frame, so that a frame of another log never fits.
    pub(super) fn chain(&self) -> u32 {
        crc32fast::hash(&self.to_bytes())
    }
}

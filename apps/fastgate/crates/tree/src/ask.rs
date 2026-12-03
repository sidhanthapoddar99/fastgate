//! Ask bits: what a run did with one name. The answer a name gets depends on them, and every
//! answer digest hashes them, so a changed question can never reuse an old answer.

use crate::{Error, Result};
use std::fmt;
use std::ops::{BitOr, BitOrAssign};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Ask(u8);

impl Ask {
    /// Looked the name up. Answered by absent, denied with the error, or the object's kind.
    pub const EXISTS: Self = Self(1);
    /// Read metadata. Answered by kind, mode and owner, and a regular file's content digest.
    pub const STAT: Self = Self(1 << 1);
    /// Opened for reading. Answered by content digest, mode and owner.
    pub const READ: Self = Self(1 << 2);
    /// Executed. The read answer and the exec bits, with no set-id bits.
    pub const EXEC: Self = Self(1 << 3);
    /// Crossed or read a symbolic link. Answered by the link's raw target.
    pub const LINK: Self = Self(1 << 4);
    /// Walked through a directory. Answered by the child node's answer.
    pub const ENTER: Self = Self(1 << 5);
    /// Enumerated a directory. Answered by the digest of every name and type, sorted.
    pub const LIST: Self = Self(1 << 6);

    const KNOWN: u8 = 0x7f;

    /// Bits read from a store: at least one, and only known ones.
    pub fn from_bits(bits: u8) -> Result<Self> {
        if bits != 0 && bits & !Self::KNOWN == 0 {
            Ok(Self(bits))
        } else {
            Err(Error::BadAsk(bits))
        }
    }

    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Whether every bit of `other` is set.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether any bit of `other` is set.
    pub const fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    /// Whether the name has a child node: it was walked through or listed.
    pub const fn has_child(self) -> bool {
        self.intersects(Self(Self::ENTER.0 | Self::LIST.0))
    }

    /// Whether the answer holds the object's mode, owner and, for a regular file, its content.
    pub(crate) const fn wants_meta(self) -> bool {
        self.intersects(Self(Self::STAT.0 | Self::READ.0 | Self::EXEC.0))
    }
}

impl BitOr for Ask {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl BitOrAssign for Ask {
    fn bitor_assign(&mut self, other: Self) {
        self.0 |= other.0;
    }
}

impl fmt::Debug for Ask {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const NAMES: [&str; 7] = ["EXISTS", "STAT", "READ", "EXEC", "LINK", "ENTER", "LIST"];
        let set: Vec<_> = (0..7)
            .filter(|bit| self.0 & (1 << bit) != 0)
            .map(|bit| NAMES[bit])
            .collect();
        write!(f, "Ask({})", set.join("|"))
    }
}

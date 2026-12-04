//! Ask bits: what a run did with one name. The answer a name gets depends on them, and every
//! answer digest hashes them, so a changed question can never reuse an old answer.

use crate::frame::{Frame, Sink};
use crate::{Error, Result};
use std::fmt;
use std::ops::{BitOr, BitOrAssign};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Ask(u32);

/// The exact nonempty union of permissions checked by one access call.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct AccessMode(u8);

impl AccessMode {
    pub const READ: Self = Self(4);
    pub const WRITE: Self = Self(2);
    pub const EXECUTE: Self = Self(1);

    pub const fn from_bits(bits: u8) -> Option<Self> {
        if bits > 0 && bits < 8 {
            Some(Self(bits))
        } else {
            None
        }
    }

    pub const fn bits(self) -> u8 {
        self.0
    }
}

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
    /// Read the filesystem type and mount flags of a named object.
    pub const FILESYSTEM_KIND: Self = Self(1 << 7);
    /// Opened a controlling-terminal selector from a session without a terminal.
    pub const CONTROLLING_TERMINAL_DEVICE: Self = Self(1 << 17);
    /// Opened or inspected a directory whose own entries may change during the run.
    pub const STABLE_DIRECTORY: Self = Self(1 << 18);
    /// Traversed a kernel directory on the direct route to a recorded host setting.
    pub const HOST_PSEUDO_PARENT: Self = Self(1 << 19);

    /// Opened a directory handle used only as a path anchor.
    pub const DIRECTORY_ANCHOR: Self = Self(1 << 15);
    /// Observed the stable identity and permissions of an authenticated lease TMPDIR ancestor.
    pub const LEASE_ANCESTOR_STAT: Self = Self(1 << 16);

    const KNOWN: u32 = 0x000f_ffff;

    pub const fn is_lease_ancestor_stat(self) -> bool {
        self.contains(Self::LEASE_ANCESTOR_STAT)
            && (Self::LEASE_ANCESTOR_STAT.0 | Self::ENTER.0 | Self::DIRECTORY_ANCHOR.0) & self.0
                == self.0
    }

    /// This question needs no directory details besides the opened handle.
    pub const fn is_directory_anchor(self) -> bool {
        self.0 == Self::DIRECTORY_ANCHOR.0 || self.0 == (Self::DIRECTORY_ANCHOR.0 | Self::ENTER.0)
    }

    /// A permission probe does not open or execute the checked object. Each mask has its own
    /// bit so a conjunction cannot be confused with separately observed permissions.
    pub const fn access(mode: AccessMode) -> Self {
        Self(1 << (7 + mode.bits()))
    }

    pub fn accesses(self) -> impl Iterator<Item = AccessMode> {
        (1..8)
            .map(AccessMode)
            .filter(move |&mode| self.contains(Self::access(mode)))
    }

    /// Bits read from a store: a nonempty combination of compatible, known questions.
    pub fn from_bits(bits: u32) -> Result<Self> {
        let ask = Self(bits);
        if bits != 0
            && bits & !Self::KNOWN == 0
            && (!ask.contains(Self::LEASE_ANCESTOR_STAT) || ask.is_lease_ancestor_stat())
        {
            Ok(ask)
        } else {
            Err(Error::BadAsk(bits))
        }
    }

    pub const fn bits(self) -> u32 {
        self.0
    }

    /// The shortest little-endian encoding keeps older one- and two-byte questions intact.
    pub(crate) fn encode<S: Sink>(self, frame: &mut Frame<S>) {
        let bytes = self.0.to_le_bytes();
        let width = if bytes[2] != 0 {
            3
        } else if bytes[1] != 0 {
            2
        } else {
            1
        };
        frame.field(&bytes[..width]);
    }

    pub(crate) fn decode(bytes: &[u8]) -> Result<Self> {
        match *bytes {
            [low] => Self::from_bits(u32::from(low)),
            [low, high] if high != 0 => Self::from_bits(u32::from_le_bytes([low, high, 0, 0])),
            [low, middle, high] if high != 0 => {
                Self::from_bits(u32::from_le_bytes([low, middle, high, 0]))
            }
            _ => Err(Error::BadField("ask")),
        }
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

    /// Exists and traversal can use the proved directory identity. Other asks need the full stamp.
    pub const fn stable_directory_only(self) -> bool {
        self.contains(Self::STABLE_DIRECTORY)
            && self.0 & !(Self::STABLE_DIRECTORY.0 | Self::EXISTS.0 | Self::ENTER.0) == 0
    }

    /// A pure host-parent traversal has no direct observation of the directory itself.
    pub const fn is_host_pseudo_parent(self) -> bool {
        self.0 == Self::HOST_PSEUDO_PARENT.0 | Self::ENTER.0
    }

    /// Whether a permitted character device has a numbered, content-free answer.
    pub const fn wants_character_device(self) -> bool {
        self.intersects(Self(Self::READ.0 | Self::CONTROLLING_TERMINAL_DEVICE.0))
    }

    /// Whether the answer holds the object's mode, owner and, for a regular file, its content.
    pub const fn wants_meta(self) -> bool {
        self.intersects(Self(
            Self::STAT.0 | Self::READ.0 | Self::EXEC.0 | Self::CONTROLLING_TERMINAL_DEVICE.0,
        ))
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
        const NAMES: [&str; 8] = [
            "EXISTS",
            "STAT",
            "READ",
            "EXEC",
            "LINK",
            "ENTER",
            "LIST",
            "FILESYSTEM_KIND",
        ];
        let mut set: Vec<_> = (0..NAMES.len())
            .filter(|bit| self.0 & (1 << bit) != 0)
            .map(|bit| NAMES[bit].to_owned())
            .collect();
        set.extend(
            self.accesses()
                .map(|mode| format!("ACCESS({})", mode.bits())),
        );
        if self.contains(Self::DIRECTORY_ANCHOR) {
            set.push("DIRECTORY_ANCHOR".into());
        }
        if self.contains(Self::LEASE_ANCESTOR_STAT) {
            set.push("LEASE_ANCESTOR_STAT".into());
        }
        if self.contains(Self::CONTROLLING_TERMINAL_DEVICE) {
            set.push("CONTROLLING_TERMINAL_DEVICE".to_owned());
        }
        if self.contains(Self::STABLE_DIRECTORY) {
            set.push("STABLE_DIRECTORY".to_owned());
        }
        if self.contains(Self::HOST_PSEUDO_PARENT) {
            set.push("HOST_PSEUDO_PARENT".to_owned());
        }
        write!(f, "Ask({})", set.join("|"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lease_ancestor_stat_can_only_be_combined_with_directory_traversal() {
        let bit = Ask::LEASE_ANCESTOR_STAT.bits();
        assert!(Ask::from_bits(bit).is_ok());
        assert!(Ask::from_bits(bit | Ask::ENTER.bits()).is_ok());
        assert!(Ask::from_bits(bit | Ask::DIRECTORY_ANCHOR.bits()).is_ok());
        for extra in [
            Ask::EXISTS,
            Ask::STAT,
            Ask::READ,
            Ask::EXEC,
            Ask::LINK,
            Ask::LIST,
            Ask::FILESYSTEM_KIND,
            Ask::access(AccessMode::EXECUTE),
        ] {
            assert!(Ask::from_bits(bit | extra.bits()).is_err(), "{extra:?}");
        }
    }
}

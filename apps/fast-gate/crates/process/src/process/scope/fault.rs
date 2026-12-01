//! Why a recorded slice or process group was kept, in the kinds a scratch sweep must tell apart:
//! one that may still hold processes needs a person, a leftover that holds none does not.

use std::fmt;
use std::io;

/// What a kept record means for the person who reads the sweep's warning.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum Kind {
    /// Its processes may still run: a stop failed, or the slice or group has not gone.
    Running,
    /// systemd reports another owner for the slice, or it changed identity since it was recorded.
    OtherOwner,
    /// The record, systemd or the cgroup tree could not be read, so fast-gate cannot tell.
    Unchecked,
    /// The slice was never confirmed and is absent; a lost reply could still create it this boot.
    Unconfirmed,
    /// An older fast-gate named the slice in a shape this one cannot address and never confirmed
    /// its creation, so it is never looked up.
    OldShape,
}

/// A kept record's kind and its reason, carried inside an `io::Error` to the sweep.
#[derive(Debug)]
pub(crate) struct Fault {
    pub(crate) kind: Kind,
    pub(crate) why: String,
}

impl Fault {
    pub(crate) fn new(kind: Kind, why: impl Into<String>) -> Self {
        Self {
            kind,
            why: why.into(),
        }
    }

    /// The kind `error` carries, or `Unchecked` for an error that names none, because a failure
    /// fast-gate cannot place must not be counted among the harmless.
    pub(crate) fn kind_of(error: &io::Error) -> Kind {
        error
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<Self>())
            .map_or(Kind::Unchecked, |fault| fault.kind)
    }
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.why)
    }
}

impl std::error::Error for Fault {}

impl From<Fault> for io::Error {
    fn from(fault: Fault) -> Self {
        io::Error::other(fault)
    }
}

#[cfg(test)]
#[test]
fn an_error_keeps_its_kind_through_io_and_one_without_a_kind_is_unchecked() {
    let error = io::Error::from(Fault::new(Kind::Running, "runner slice x has not retired"));
    assert_eq!(Fault::kind_of(&error), Kind::Running);
    assert_eq!(error.to_string(), "runner slice x has not retired");
    assert_eq!(Fault::kind_of(&io::Error::other("busy")), Kind::Unchecked);
}

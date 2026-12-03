//! Why the live tree gave no answer.

use crate::Kind;
use rustix::io::Errno;
use std::fmt;

/// Why a question about the live tree got no answer. Every refusal leaves the caller without an
/// answer, so a unit that needs one misses and runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The path is not a label. A label is empty for the root itself, or plain names joined by
    /// single `/`: no `.`, `..`, empty component, leading or trailing `/`, or NUL. A root's path
    /// is `/` followed by a label.
    NotALabel,
    /// The path names a file fastgate never opens, because it holds credentials.
    Forbidden,
    /// The object lies on another mount than its root.
    Crossed,
    /// The kernel failed the call with this error: the object is absent or denied, or a label
    /// passes through a link (`ELOOP`), which a label never does.
    Errno(Errno),
    /// `statx` did not give every field a stamp holds, or gave a time a stamp cannot hold.
    Incomplete,
    /// The object is of a kind this question does not read, such as a FIFO for a content read.
    Kind(Kind),
    /// The object changed while it was read: its two stamps differ, or the bytes read differ
    /// from its size.
    Changed,
    /// The clock had not yet passed the object's ctime, so a change within the same clock tick
    /// could leave its stamp as it is.
    Unsettled,
    /// A read lease was taken and lost before the read ended.
    LeaseBroken,
    /// An executable with a set-user-ID or set-group-ID bit.
    SetId,
    /// An executable that carries file capabilities.
    Capabilities,
    /// This boot's ID could not be read, so no moment can be dated.
    BootUnknown,
    /// A host pseudo-file's provider is not the kernel mount or the question is unsupported.
    PseudoFilesystem,
    /// A pseudo-file has more content than the host answer bound permits.
    PseudoTooLarge,
    /// The real and effective credential checks disagree.
    AccessContext,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotALabel => f.write_str("the path is not a plain relative label"),
            Self::Forbidden => f.write_str("the path names a file fastgate never opens"),
            Self::Crossed => f.write_str("the path crosses into another mount"),
            Self::Errno(errno) => write!(f, "the kernel refused the call: {errno}"),
            Self::Incomplete => f.write_str("statx did not give every field of a stamp"),
            Self::Kind(kind) => write!(
                f,
                "the object is a {kind:?}, which this question does not read"
            ),
            Self::Changed => f.write_str("the object changed while it was read"),
            Self::Unsettled => f.write_str("the clock had not passed the object's ctime"),
            Self::LeaseBroken => f.write_str("the read lease was lost during the read"),
            Self::SetId => f.write_str("the executable has a set-user-ID or set-group-ID bit"),
            Self::Capabilities => f.write_str("the executable carries file capabilities"),
            Self::BootUnknown => f.write_str("this boot's ID could not be read"),
            Self::PseudoFilesystem => {
                f.write_str("the host pseudo-filesystem question could not be proved")
            }
            Self::PseudoTooLarge => f.write_str("host pseudo-file content exceeds 64 KiB"),
            Self::AccessContext => f.write_str("real and effective access disagree"),
        }
    }
}

impl std::error::Error for Refused {}

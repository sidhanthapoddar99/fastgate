//! The question tree's values and their bytes, with no I/O.
//!
//! A unit that passed asked the kernel questions about paths. This crate holds what those questions
//! and their answers are as values, and the keys built from them:
//!
//! - [`Label`]: a [`Root`] (the checkout, a directory above it, a tool, the home, the host or a
//!   lane's artifacts) and a relative path, so no label names a worktree;
//! - [`Ask`]: what the run did with a name;
//! - [`Shape`], built with [`ShapeBuilder`]: the question tree Q, one node per directory, split 16
//!   ways by a hash of the name above 64 asked names, with its strict decoder;
//! - [`Answer`]: what each asked name is now, and the [`Fold`] that hashes the answers into the
//!   answer root X, under the portable or the raw [`Projection`], rehashing only the path from a
//!   changed label to the root;
//! - [`Recipe`], whose digest is the weak key W, [`Facts`], [`pass_digest`], which the caller
//!   turns into the strong key K with the home's HMAC, and the gate root [`Gate`];
//! - [`Coverage`], the relation C, and [`PassRecord`] with its [`Lane`].
//!
//! Every digest is SHA-256 over framed fields: an 8-byte little-endian length before every field,
//! the first field a tag that names the kind of value. Past a limit, or on any malformation, the
//! result is an [`Error`], never a truncated value.
//!
//! It also holds the rule for names fastgate never opens, which every reader and recorder shares.

mod answer;
mod ask;
mod error;
mod forbidden;
mod frame;
mod keys;
mod label;
mod pass;
mod pseudo;
mod shape;

pub use answer::{
    AccessAnswers, Answer, DirectoryIdentity, Errno, FileSystemKind, Fold, HostFilesystem, Kind,
    LeaseAncestor, Listing, Meta, Object, Projection, RawEntry, RawMeta, StableDirectory, Time,
};
pub use ask::{AccessMode, Ask};
pub use error::{Error, Result};
pub use forbidden::forbidden;
pub use frame::Digest;
pub use keys::{Facts, Gate, Recipe, Value, pass_digest};
pub use label::{Ident, Label, MAX_NAME, Name, Root, Steps};
pub use pass::{Check, Counts, Coverage, Lane, PassRecord, Reasons};
pub use pseudo::{host_pseudo_ancestor, host_pseudo_path};
pub use shape::{LabelId, NodeId, Shape, ShapeBuilder};

/// The tree's format. It is folded into every shape, W, X and pass digest, so a change to how
/// values are framed makes every stored key unreachable instead of misread.
pub const FORMAT: u32 = 1;

/// The meaning of a stored pass. Raise it when key, recording or verdict rules change.
pub const PROOF_VERSION: u32 = 11;
/// The deepest path, in directories below its root.
pub const MAX_DEPTH: usize = 64;
/// The largest encoded node.
pub const MAX_NODE_BYTES: usize = 1 << 20;
/// The most labels one plan holds.
pub const MAX_LABELS: usize = 100_000;
/// A directory with more asked names than this is split.
pub const SPLIT_ABOVE: usize = 64;
/// The number of parts a split directory has.
pub const PARTS: usize = 16;

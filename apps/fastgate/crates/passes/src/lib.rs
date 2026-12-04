//! The shared pass store on disk, one per project at `cache/<project>/tree/` in fastgate's home.
//! Every worktree, branch and version of the project uses it at once.
//!
//! ```text
//! tree/
//!   generation               the live generation's number: replaced by rename, only ever raised
//!   reset.lock               taken by a reset and by a new store's first open, never by a look-up
//!                            or a publish
//!   gen-<n>/
//!     seg/<time>-<id>.seg    immutable segments, one per publishing writer      (CACHEDIR.TAG)
//!     seals/<checkout>.seal  one per checkout, replaced by rename                (CACHEDIR.TAG)
//!     refused/<K>            one file per refused strong key
//!     quarantine/<W>         one file per quarantined recipe
//!     pending/<W>/<id>.begin written before an attempt runs
//!     pending/<W>/<id>.end   written once the attempt's outcome is durable
//! ```
//!
//! The rules that keep lookups and ordinary publication lock-free:
//! - A write is a new file: written whole under a temporary name, flushed, renamed in and its folder
//!   flushed, so a reader sees all of a segment or none of it, and two writers never share a file.
//! - A segment is self-contained: every question tree and coverage relation its passes name is in
//!   it. A pass and a candidate carry the home key's code and name their own key.
//! - Every mark is made once by an exclusive create and kept for the life of its generation, so a
//!   refusal written before or after a pass always wins, and two cuts of the marks that agree prove
//!   that nothing changed between them.
//! - Mark creation takes an advisory lock on the generation's refused directory. A publication
//!   that imports crate proofs holds the same lock from its final mark cut through installation.
//!   File contents and folder flushes run outside the lock. A killed writer releases it.
//! - A reset makes a new generation and then raises the pointer. A writer paused across it
//!   publishes into the old generation, where no new reader looks.
//! - A hit only reads.

mod cap;
mod compact;
mod disk;
mod error;
mod key;
mod marks;
mod miss;
mod reset;
mod seal;
mod segments;
mod store;
mod sweep;

pub use cap::{MAX_SEGMENTS, PROJECT_CAP_BYTES, segment_maintenance_requested};
pub use compact::{Maintained, Maintenance};
pub use disk::file::Step;
pub use key::{Domain, Signer, strong_key};
pub use marks::{Attempt, Attempts, MarkCut};
pub use miss::Miss;
pub use reset::TargetReset;
pub use seal::{Checkout, SealRead};
pub use segments::{Batch, Found, Hit, MAX_CANDIDATES, Published, Segments, Skipped};
pub use store::{KEEP_PASSES, Store};

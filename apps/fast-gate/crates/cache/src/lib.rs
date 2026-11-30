//! Pass evidence for full test units. Stores only a keyed digest and the origin of a pass.

mod evidence;
mod inventory;
mod key;
mod store;

pub use evidence::{Input, InputKind, Observation, Presence, Recording, Unkeyable, VerifiedRun};
pub use inventory::declared_paths;
pub use key::{Context, Key, Snapshot};
pub use store::{Cache, Candidate, Lookup, Pass};

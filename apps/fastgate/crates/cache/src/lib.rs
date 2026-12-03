//! Pass evidence for full test units. Stores only a keyed digest and the origin of a pass.

pub mod declared;
#[cfg(target_os = "linux")]
mod engine;
mod evidence;
mod inventory;
mod key;
pub mod maintenance;
pub mod ordinary;
mod store;
mod view;

#[cfg(target_os = "linux")]
pub use engine::{engine_digest, engine_digest_read_only};
pub use evidence::{Input, InputKind, Observation, Presence, Unkeyable};
pub use inventory::declared_paths;
pub use key::{Context, KEY_VERSION, Key, Snapshot};
pub use store::{Cache, Candidate, Lookup, NativePolicy, Pass, VerifiedFailure};
pub use view::{
    CommandRecipe, CommandRecording, CommandResult, LaneSource, Prepared, PreparedCommand,
    ProtectedView, Provider, ViewBinding, ViewPin, ViewStamp,
};

#[cfg(test)]
mod tests {
    mod delta;
    mod results;
}

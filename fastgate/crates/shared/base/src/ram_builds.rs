//! Why a Rust build kept nothing in RAM, in the words that a run reports and the analysis of many
//! runs reads back.

/// Stands between why a build is where it is and why it is not in RAM.
pub const NO_RAM: &str = ". No RAM folder: ";
/// Stands between how many crates asked for RAM and why none got it.
pub const CRATES_ON_DISK: &str = " crate builds in RAM: ";

pub const NO_BUDGET: &str =
    "builds in memory need `ram.budget` in `~/.fastgate/fastgate.yaml`, above zero";
pub const ZERO_BUDGET: &str = "`ram.budget` in `~/.fastgate/fastgate.yaml` is zero";
/// Said of a check that is no Rust test of Cargo's.
pub const NOT_CARGO: &str = "this runner has no managed native Cargo entry";

pub const OWN_FOLDER: &str = "the target declares its own Cargo target directory";
pub const WRAPPED: &str = "the configured wrapper controls its own Cargo environment";
pub const CARGO_CHOSE: &str = "Cargo already has an explicit directory or compiler target override";
pub const WORKSPACE_ELSEWHERE: &str = "the Cargo workspace is outside its checkout";
pub const OWN_COMPILER: &str = "Cargo has a custom profile or compiler";
pub const FIRST_BUILD: &str = "the first build keeps its incremental files on disk for recovery";

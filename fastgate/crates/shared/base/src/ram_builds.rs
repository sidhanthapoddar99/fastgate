//! Why a Rust build kept nothing in RAM, in the words that a run reports and the analysis of many
//! runs reads back.

/// Stands between why a build is where it is and why it is not in RAM.
pub const NO_RAM: &str = ". RAM cache skipped: ";
/// Stands between how many crates asked for RAM and why none got it.
pub const CRATES_ON_DISK: &str = " crate builds in RAM: ";

pub const NO_BUDGET: &str =
    "the RAM cache needs `ram.budget` in `~/.fastgate/fastgate.yaml`, above zero";
pub const ZERO_BUDGET: &str = "`ram.budget` in `~/.fastgate/fastgate.yaml` is zero";
/// Said of a check that is no Rust test of Cargo's.
pub const NOT_CARGO: &str = "this runner has no managed native Cargo entry";

/// Said of a build lane alone. RAM serves such a folder when it lies in the checkout.
pub const NAMED_FOLDER: &str = "the project names its own build folder";

pub const FOLDER_OUTSIDE: &str = "the build folder is outside the checkout";
pub const FOLDER_LINK: &str = "a link leads the build folder out of the checkout";
pub const FOLDER_FROM_SHELL: &str = "a variable of the shell names the build folder";
pub const WRAPPED: &str = "the configured wrapper controls its own Cargo environment";
pub const CARGO_CHOSE: &str = "Cargo's settings have a `build-dir` or a platform to build for";
pub const WORKSPACE_ELSEWHERE: &str = "the Cargo workspace is outside its checkout";
pub const OWN_COMPILER: &str = "Cargo's settings name a compiler or a wrapper for it";
pub const FIRST_BUILD: &str = "the first build keeps its incremental files on disk for recovery";

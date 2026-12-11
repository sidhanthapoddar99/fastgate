//! How lint runs a tool: its command line in a mode, what its exit codes mean and how it prints
//! its version.

mod args;
mod exits;
mod version;

pub use args::Argv;
pub use exits::{Exit, meaning};
pub use version::version_in;

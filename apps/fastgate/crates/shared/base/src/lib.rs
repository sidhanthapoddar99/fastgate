//! Small helpers that two or more fastgate crates need: safe file access, process launch, the
//! credential-name rule, the secret-name rule, the executable lookup, the amount and duration
//! parsers, the path glob dialect, process facts from `/proc`, hex, the byte and duration
//! formatters, the clock, the environment names, and the run ID. Nothing here knows a config
//! section or a queue.

pub mod amount;
pub mod duration;
pub mod env;
pub mod executable;
mod forbidden;
pub use forbidden::forbidden;
pub mod format;
pub mod fs;
pub mod glob;
pub mod hex;
pub mod launch;
#[cfg(target_os = "linux")]
pub mod proc;
#[cfg(target_os = "linux")]
pub mod reaper;
mod run_id;
pub use run_id::RunId;
pub mod secret;
pub mod time;

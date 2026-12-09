//! Small helpers that two or more fastgate crates need: safe file access, process launch, the
//! credential-name rule, the executable lookup, and the amount and duration parsers. Nothing here
//! knows a config section, a queue or a run.

pub mod amount;
pub mod duration;
pub mod executable;
mod forbidden;
pub use forbidden::forbidden;
pub mod fs;
pub mod launch;
#[cfg(target_os = "linux")]
pub mod reaper;

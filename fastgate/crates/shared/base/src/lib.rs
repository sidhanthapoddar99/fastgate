//! Small helpers that two or more fastgate crates need: safe file access, bounded reads of small
//! local files, process launch and a count of it, a process named by its ID and birth, the request
//! to end this process as an event, the credential-name rule, the secret-name rule, the executable
//! lookup, the search path a tool gets, the amount and duration parsers, the path glob dialect, one
//! spelling for a resolved path, process facts from `/proc`, parsers for the kernel's text files
//! and for rustc's `.d` files, the names and places of the Rust toolchain files, hex, the byte and duration formatters, the threads a process may use, the clock and monotonic
//! deadlines, bounded waits for filesystem calls that can stall, the environment names, the bytes checks
//! wrote and saved, the words for what a run may use and does use, and the run ID. Nothing here
//! knows a config section or a queue.

pub mod allowance;
pub mod amount;
pub mod bounded_io;
pub mod config_files;
pub mod deadline;
pub mod dep_info;
pub mod duration;
pub mod env;
pub mod executable;
mod forbidden;
pub use forbidden::forbidden;
pub mod format;
pub mod fs;
pub mod glob;
pub mod hash;
pub mod hex;
pub mod ignored;
pub mod io_pool;
pub mod kernel_files;
pub mod launch;
pub mod no_pass;
pub mod os_str;
#[cfg(target_os = "linux")]
pub mod own_cpu;
pub mod own_program;
pub mod parallel;
pub mod path;
pub mod pipe;
pub mod plain;
#[cfg(target_os = "linux")]
pub mod proc;
pub mod process;
pub mod progress;
pub mod questions;
pub mod ram_builds;
pub mod random;
#[cfg(target_os = "linux")]
pub mod reaper;
pub mod rebuilt;
pub mod rerun_cause;
mod run_id;
pub use run_id::{MAX_ID_LEN, RunId, valid_id};
pub mod search_path;
pub mod secret;
pub mod shell;
pub mod started;
pub mod starter;
pub mod stop;
pub mod sync;
pub mod terminal;
#[cfg(any(test, feature = "test-git"))]
pub mod test_git;
#[cfg(any(test, feature = "test-wait"))]
pub mod test_wait;
pub mod threads;
pub mod time;
pub mod toolchain_files;
pub mod trace;
pub mod version;
pub mod wait_for;
pub mod widths;
pub mod written;

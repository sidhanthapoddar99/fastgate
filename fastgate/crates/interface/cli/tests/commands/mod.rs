pub(crate) mod analyze;
mod boundaries;
mod cache;
mod cargo_graph;
mod catalog;
mod cli;
mod config;
mod doctor;
mod export;
mod gate_rungs;
mod home;
mod init;
mod older_flags;
// Which folders are for temporary files is fixed on Unix alone, so the made-up ones are its own.
#[cfg(unix)]
mod projects;
mod report;
mod rust_native;
pub(crate) mod schemas;
mod scratch;
mod setup;
mod skill_names;
mod suggested;
mod templates;
mod unfollowed;
mod update;
mod vulnerabilities;
mod worked_examples;
mod worktree_history;

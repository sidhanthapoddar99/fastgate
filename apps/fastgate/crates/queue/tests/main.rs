//! Linux integration tests use real cgroups, process groups, and launcher receipts.

#![cfg(target_os = "linux")]

mod bounds;
mod budget;
mod liveness;
mod processes;

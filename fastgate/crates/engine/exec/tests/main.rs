#![cfg(target_os = "linux")]

//! Integration tests share a single linked harness.

mod capture_fallback;
mod reaper;
mod started;
mod waited_writes;

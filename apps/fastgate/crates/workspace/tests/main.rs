//! Integration tests share a single linked harness.

mod config;
mod git;
// Named apart from its own `select` module, which holds the selection tests.
#[path = "select/mod.rs"]
mod selection;

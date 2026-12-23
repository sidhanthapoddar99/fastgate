//! Everything fastgate knows about Rust and Cargo: the crate graph a change reaches, the one
//! `cargo metadata` reader, the libtest runner, where Cargo's outputs go, the compiler job limit,
//! Clippy and rustfmt as lint tools, and the pinned toolchain. The CLI registers
//! [`language::Rust`] with the run and with lint.

pub mod builds;
pub mod cargo;
pub mod clippy;
pub(crate) mod dep_info;
pub mod inputs;
pub mod jobs;
pub(crate) mod jobserver;
pub mod language;
pub mod lint;
pub mod metadata;
pub mod pass;
pub mod pinned;
pub mod runner;
pub mod rustfmt;
pub(crate) mod stale_guard;
pub mod toolchain;

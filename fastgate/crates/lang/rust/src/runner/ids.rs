//! The case IDs the Rust runner gives: a test program's from its package and Cargo target, and a doctest's under its own prefix.

use crate::cargo_files::library_kind;

/// Cargo package names cannot contain a slash, so the prefix identifies built-in Rustdoc IDs.
pub const RUSTDOC_PREFIX: &str = "rustdoc/";

/// The shared Rust test-program ID from the package name and Cargo target.
pub fn rust_binary_id(krate: &str, name: &str, kind: &str) -> String {
    match kind {
        _ if library_kind(kind) => krate.to_owned(),
        "test" => format!("{krate}::{name}"),
        "bin" | "example" | "bench" => format!("{krate}::{kind}/{name}"),
        _ => String::new(),
    }
}

//! The case IDs the Rust runner gives: a test program's from its package and Cargo target, and a doctest's under its own prefix.

/// Cargo package names cannot contain a slash, so the prefix identifies built-in Rustdoc IDs.
pub const RUSTDOC_PREFIX: &str = "rustdoc/";

/// The package of a case, by its ID in its own target.
pub fn package_of(case: &str) -> &str {
    let program = case.split(' ').next().unwrap_or(case);
    let program = program.strip_prefix(RUSTDOC_PREFIX).unwrap_or(program);
    program.split("::").next().unwrap_or(program)
}

/// The shared Rust test-program ID from the package name and Cargo target.
pub fn rust_binary_id(krate: &str, name: &str, kind: &str) -> String {
    match kind {
        "lib" | "proc-macro" | "rlib" | "dylib" | "cdylib" | "staticlib" => krate.to_owned(),
        "test" => format!("{krate}::{name}"),
        "bin" | "example" | "bench" => format!("{krate}::{kind}/{name}"),
        _ => String::new(),
    }
}

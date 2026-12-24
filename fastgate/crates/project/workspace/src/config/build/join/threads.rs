//! The wide `threads` keys of every runner in one table, so the resolver, `config explain` and the
//! reports never disagree about which keys a runner reads.

use crate::config::keys::project::{Rung, Runner};

type Path = &'static [&'static str];

/// The wide tables one runner reads `threads` from on one rung, narrowest first.
macro_rules! threads {
    ($runner:ident, $rung:ident, $language:literal, $category:literal) => {
        (
            Runner::$runner,
            Rung::$rung,
            &[
                &[$language, $category, "threads"],
                &[$language, "threads"],
                &[$category, "threads"],
            ],
        )
    };
}

/// What a runner reads whose language has no table of its own.
const TEST_ONLY: &[Path] = &[&["test", "threads"]];

/// A runner that is not here reads no wide `threads`: mypy has no thread setting, and a
/// command's own `threads` is an exact reservation.
const THREADS: &[(Runner, Rung, &[Path])] = &[
    threads!(Rust, Test, "rust", "test"),
    threads!(Go, Test, "go", "test"),
    threads!(Pytest, Test, "python", "test"),
    threads!(Vitest, Test, "typescript", "test"),
    threads!(Jest, Test, "typescript", "test"),
    threads!(Bun, Test, "typescript", "test"),
    (Runner::Cmake, Rung::Test, TEST_ONLY),
    (Runner::Dotnet, Rung::Test, TEST_ONLY),
    (Runner::Unity, Rung::Test, TEST_ONLY),
    threads!(Clippy, Lint, "rust", "lint"),
    threads!(Clippy, Typecheck, "rust", "typecheck"),
    // `[rust.format]` has no keys.
    (
        Runner::Rustfmt,
        Rung::Format,
        &[&["rust", "threads"], &["format", "threads"]],
    ),
    threads!(Ruff, Lint, "python", "lint"),
    threads!(Ty, Typecheck, "python", "typecheck"),
    threads!(Oxlint, Lint, "typescript", "lint"),
    threads!(Oxfmt, Format, "typescript", "format"),
    threads!(Tsc, Typecheck, "typescript", "typecheck"),
];

/// The wide `threads` keys `runner` reads on `rung`, narrowest first.
pub fn wide_threads_paths(runner: Runner, rung: Rung) -> &'static [Path] {
    let mut of_runner = THREADS.iter().filter(|(r, ..)| *r == runner);
    // Only Clippy runs on two rungs. Any other runner has one row, whatever rung its target names.
    of_runner
        .clone()
        .find(|(_, g, _)| *g == rung)
        .or_else(|| of_runner.next())
        .map_or(&[], |(.., paths)| paths)
}

/// Whether `key` is one of `paths`.
pub fn names(paths: &[Path], key: &str) -> bool {
    paths.iter().any(|path| path.join(".") == key)
}

/// Whether some runner reads `key` as a wide `threads` ceiling.
pub fn is_wide_threads_key(key: &str) -> bool {
    THREADS.iter().any(|(.., paths)| names(paths, key))
}

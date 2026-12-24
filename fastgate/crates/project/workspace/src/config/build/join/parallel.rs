//! The wide `parallel` keys of every runner in one table, so the resolver, `config explain` and the
//! reports never disagree about which keys a runner reads.

use crate::config::keys::project::{Rung, Runner};
use std::collections::BTreeSet;

type Path = &'static [&'static str];

/// The wide tables one runner reads `parallel` from on one rung, narrowest first.
macro_rules! parallel {
    ($runner:ident, $rung:ident, $language:literal, $category:literal) => {
        (
            Runner::$runner,
            Rung::$rung,
            &[
                &[$language, $category, "parallel"],
                &[$language, "parallel"],
                &[$category, "parallel"],
            ],
        )
    };
}

/// What a runner reads whose language has no table of its own.
const TEST_ONLY: &[Path] = &[&["test", "parallel"]];

/// A runner that is not here reads no wide `parallel`: mypy runs on one thread, and only a command's
/// own config can say that the command reads its number of threads.
const PARALLEL: &[(Runner, Rung, &[Path])] = &[
    parallel!(Rust, Test, "rust", "test"),
    parallel!(Go, Test, "go", "test"),
    parallel!(Pytest, Test, "python", "test"),
    parallel!(Vitest, Test, "typescript", "test"),
    parallel!(Jest, Test, "typescript", "test"),
    parallel!(Bun, Test, "typescript", "test"),
    (Runner::Cmake, Rung::Test, TEST_ONLY),
    (Runner::Dotnet, Rung::Test, TEST_ONLY),
    (Runner::Unity, Rung::Test, TEST_ONLY),
    parallel!(Clippy, Lint, "rust", "lint"),
    parallel!(Clippy, Typecheck, "rust", "typecheck"),
    // `[rust.format]` has no keys.
    (
        Runner::Rustfmt,
        Rung::Format,
        &[&["rust", "parallel"], &["format", "parallel"]],
    ),
    parallel!(Ruff, Lint, "python", "lint"),
    parallel!(Ty, Typecheck, "python", "typecheck"),
    parallel!(Oxlint, Lint, "typescript", "lint"),
    parallel!(Oxfmt, Format, "typescript", "format"),
    parallel!(Tsc, Typecheck, "typescript", "typecheck"),
];

/// The wide `parallel` keys `runner` reads on `rung`, narrowest first.
pub fn wide_parallel_paths(runner: Runner, rung: Rung) -> &'static [Path] {
    let mut of_runner = PARALLEL.iter().filter(|(r, ..)| *r == runner);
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

/// Whether some runner reads the wide key `key`.
pub fn is_wide_parallel_key(key: &str) -> bool {
    PARALLEL.iter().any(|(.., paths)| names(paths, key))
}

/// Every table that holds a wide `parallel`, each once.
pub fn wide_parallel_tables() -> impl Iterator<Item = &'static [&'static str]> {
    let paths = PARALLEL.iter().flat_map(|(.., paths)| *paths);
    let tables: BTreeSet<_> = paths.map(|path| &path[..path.len() - 1]).collect();
    tables.into_iter()
}

/// Whether the runner called `name` reads the word of the wide `table`.
pub fn reads_table(name: &str, table: &[String]) -> bool {
    let of_runner = PARALLEL.iter().filter(|(runner, ..)| runner.name() == name);
    of_runner.into_iter().any(|(.., paths)| holds(paths, table))
}

/// Whether the runner called `name` is a test tool.
pub fn runs_tests(name: &str) -> bool {
    let mut of_runner = PARALLEL.iter().filter(|(runner, ..)| runner.name() == name);
    of_runner.any(|(_, rung, _)| *rung == Rung::Test)
}

/// Whether some runner reads the words of both wide tables.
pub fn tables_meet(one: &[String], other: &[String]) -> bool {
    let both = |paths: &[Path]| holds(paths, one) && holds(paths, other);
    PARALLEL.iter().any(|(.., paths)| both(paths))
}

fn holds(paths: &[Path], table: &[String]) -> bool {
    paths.iter().any(|path| path[..path.len() - 1] == *table)
}

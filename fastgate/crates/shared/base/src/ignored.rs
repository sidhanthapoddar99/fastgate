//! Common bounds for reading inputs and placing watches on ignored trees.

use std::path::Path;

/// Folders that a tool or an editor keeps for itself. A test can be slower without one and never
/// wrong. The first ones hold reports and state that a test run writes.
#[rustfmt::skip]
pub const CACHES: &[&str] = &[
    "coverage", "htmlcov", ".nyc_output", "test-results", "playwright-report", ".hypothesis",
    ".benchmarks", ".pytest_cache", "__pycache__", ".mypy_cache", ".ruff_cache", ".tox", ".nox",
    ".eggs",
    ".cache", ".parcel-cache", ".turbo", ".vite", ".nx", ".angular", ".sass-cache", ".gradle",
    ".git", ".idea", ".vscode", ".vs", ".zed", ".fleet", ".history", ".direnv",
    ".claude", ".codex", ".cursor", ".gemini", ".grok", ".playwright-mcp",
];

/// The file Cargo writes at the top of its build folder: what it knows of the compiler.
pub const CARGO_MARKER: &str = ".rustc_info.json";

/// The files that Cargo locks in a profile's folder for a whole build. Versions differ in which.
pub const CARGO_LOCKS: [&str; 2] = [".cargo-build-lock", ".cargo-lock"];

/// Whether the file at the absolute `path` is one that Cargo or fastgate keeps for itself in a
/// folder that Cargo builds in. No test reads one for its answer. Only known names in their known
/// place are, because anything else there, such as a program, can decide a test.
pub fn build_state(path: &Path) -> bool {
    path.ancestors().skip(1).any(|folder| {
        let own = path.strip_prefix(folder).unwrap_or(path).components();
        // A name that is no text is none of the known ones.
        let own: Option<Vec<_>> = own.map(|name| name.as_os_str().to_str()).collect();
        let Some(own) = own else { return false };
        let holds = |name: &&str| folder.join(name).is_file();
        match own.as_slice() {
            [CARGO_MARKER] => true,
            [ours, _, ..] if ours.starts_with(".fastgate-") => holds(&CARGO_MARKER),
            [".cargo-lock" | ".cargo-build-lock" | ".cargo-artifact-lock"]
            | [".fingerprint" | "incremental", _, ..]
            | ["build", _, _, "fingerprint", _, ..] => CARGO_LOCKS.iter().any(holds),
            _ => false,
        }
    })
}

/// A folder counts by content up to these sizes, and by path, size and time above them.
pub const READ_FILES: usize = 5_000;
pub const READ_BYTES: u64 = 256 << 20;

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn only_known_names_in_their_known_place_are_a_builds_own_state() {
        let dir = tempfile::tempdir().unwrap();
        let build = dir.path().join("target");
        for profile in ["debug", "wasm32-wasip1/release"] {
            fs::create_dir_all(build.join(profile)).unwrap();
            fs::write(build.join(profile).join(CARGO_LOCKS[1]), "").unwrap();
        }
        fs::write(build.join(CARGO_MARKER), "{}").unwrap();
        for own in [
            ".rustc_info.json",
            ".fastgate-build-guard/u-1.rec",
            "debug/.cargo-artifact-lock",
            "debug/.fingerprint/app-1/lib-app.json",
            "debug/incremental/app-1/s-a/query-cache.bin",
            "debug/build/app/1/fingerprint/lib-app",
            "wasm32-wasip1/release/incremental/app-1/s-a/dep-graph.bin",
        ] {
            assert!(build_state(&build.join(own)), "{own}");
        }
        for other in [
            "debug/app",
            "debug/app.d",
            "debug/deps/libapp.rlib",
            "debug/build/app/1/out/bindings.rs",
            // The output of a crate with the name of one of Cargo's folders.
            "debug/build/incremental/1/out/table.rs",
            "debug/build/app/1/out/incremental/table.rs",
            "debug/unknown",
            "tmp/incremental/data.json",
        ] {
            assert!(!build_state(&build.join(other)), "{other}");
        }
        // The same names where Cargo does not build.
        for elsewhere in [
            ".fastgate-notes/a",
            "incremental/a",
            "build/a/b/fingerprint/c",
        ] {
            assert!(!build_state(&dir.path().join(elsewhere)), "{elsewhere}");
        }
    }
}

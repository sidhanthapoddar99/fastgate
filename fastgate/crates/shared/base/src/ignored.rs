//! Common bounds for reading inputs and placing watches on ignored trees.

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

/// A folder counts by content up to these sizes, and by path, size and time above them.
pub const READ_FILES: usize = 5_000;
pub const READ_BYTES: u64 = 256 << 20;

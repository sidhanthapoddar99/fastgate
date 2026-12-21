//! The lockfiles of Python, one reader per tool.

pub(super) mod poetry;
pub(super) mod requirements;
pub(super) mod uv;

/// Whether a group of packages is for development by its name. Any other group may be installed in
/// production, such as one for a worker, and nothing in a lockfile says so.
fn development(group: &str) -> bool {
    let known = [
        "dev",
        "develop",
        "development",
        "test",
        "tests",
        "testing",
        "lint",
        "typing",
        "types",
        "docs",
        "doc",
    ];
    known.iter().any(|name| group.eq_ignore_ascii_case(name))
}

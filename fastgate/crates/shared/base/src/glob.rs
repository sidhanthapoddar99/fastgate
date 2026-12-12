//! The one glob dialect for paths: `/` is a literal separator, so `*` and `?` stay in one folder,
//! and `\` is a path separator on Windows, where paths use it, and an escape everywhere else.

use globset::{Glob, GlobBuilder};

/// Compile a path glob. Each caller words its own error from the returned one.
pub fn path(pattern: &str) -> Result<Glob, globset::Error> {
    GlobBuilder::new(pattern)
        .literal_separator(true)
        .backslash_escape(!cfg!(windows))
        .build()
}

#[cfg(test)]
mod tests {
    use super::path;

    fn matches(pattern: &str, candidate: &str) -> bool {
        path(pattern)
            .expect("glob")
            .compile_matcher()
            .is_match(candidate)
    }

    #[test]
    fn a_star_stays_in_one_folder_and_a_double_star_crosses_them() {
        assert!(matches("src/*.rs", "src/lib.rs"));
        assert!(!matches("src/*.rs", "src/a/lib.rs"));
        assert!(matches("src/**/*.rs", "src/a/b/lib.rs"));
    }

    #[cfg(not(windows))]
    #[test]
    fn a_backslash_escapes_outside_windows() {
        assert!(matches(r"a\*b", "a*b"));
        assert!(!matches(r"a\*b", "axb"));
        assert!(!matches(r"src\lib.rs", "src/lib.rs"));
        assert!(path(r"dangling\").is_err());
    }

    #[cfg(windows)]
    #[test]
    fn a_backslash_separates_folders_on_windows() {
        assert!(matches(r"src\*.rs", "src/lib.rs"));
        assert!(matches(r"src\*.rs", r"src\lib.rs"));
        assert!(!matches(r"src\*.rs", r"src\a\lib.rs"));
        assert!(path(r"dangling\").is_ok());
    }
}

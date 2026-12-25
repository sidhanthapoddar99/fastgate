//! What a config names of the files that a program reads by itself: the globs of the files whose
//! content counts, and the paths where only what kind of thing is there counts.

use std::path::Path;

/// The files that globs name: each file a glob matches, and each file below a folder a glob names.
pub struct Globs {
    matchers: Vec<globset::GlobMatcher>,
    /// The part of each glob before its first sign, which every path it matches starts with.
    fixed: Vec<String>,
}

impl Globs {
    pub fn new(globs: &[impl AsRef<str>]) -> Result<Self, String> {
        let mut matchers = Vec::new();
        let mut fixed = Vec::new();
        for glob in globs {
            let glob = glob.as_ref();
            let end = glob.find(['*', '?', '[', '{', '\\']).unwrap_or(glob.len());
            fixed.push(glob[..end].to_owned());
            let below = format!("{}/**", glob.trim_end_matches('/'));
            for pattern in [glob, below.as_str()] {
                let compiled = fastgate_base::glob::path(pattern)
                    .map_err(|why| format!("`{glob}` is no glob: {why}"))?;
                matchers.push(compiled.compile_matcher());
            }
        }
        Ok(Self { matchers, fixed })
    }

    /// Whether a glob may match `path` or a path below it, relative as in [`Globs::matches`].
    /// It may answer yes for a path no glob matches, never no for one a glob does.
    pub fn reaches(&self, path: &str) -> bool {
        let folder = format!("{path}/");
        self.matches(path)
            || self
                .fixed
                .iter()
                .any(|fixed| fixed.starts_with(&folder) || folder.starts_with(fixed.as_str()))
    }

    /// Whether `path`, relative to the project's folder with `/` between its parts, is named.
    pub fn matches(&self, path: &str) -> bool {
        self.matchers.iter().any(|glob| glob.is_match(path))
    }
}

/// What is at each path that a program looks for, one line each. Only whether something is there
/// counts, and what kind of thing it is. `None` when a path, or a folder on the way to it, is a
/// link, or what is there cannot be read, because what a program finds there could then change
/// while the kind stays.
pub fn looked(root: &Path, looks: &[&str]) -> Option<String> {
    let top = std::fs::canonicalize(root).ok()?;
    let mut lines = String::new();
    for path in looks {
        let path = Path::new(path);
        if let Some(parent) = path.parent().filter(|it| !it.as_os_str().is_empty()) {
            match std::fs::canonicalize(root.join(parent)) {
                Ok(real) if real != top.join(parent) => return None,
                Err(why) if why.kind() != std::io::ErrorKind::NotFound => return None,
                _ => {}
            }
        }
        let kind = match std::fs::symlink_metadata(root.join(path)) {
            Ok(meta) if meta.file_type().is_symlink() => return None,
            Ok(meta) if meta.is_dir() => "folder",
            Ok(meta) if meta.is_file() => "file",
            Ok(_) => "other",
            Err(why) if why.kind() == std::io::ErrorKind::NotFound => "absent",
            Err(_) => return None,
        };
        lines.push_str(&format!("{}: {kind}\n", path.display()));
    }
    Some(lines)
}

#[cfg(test)]
mod tests {
    use super::{Globs, looked};

    #[test]
    fn a_glob_names_the_files_it_matches_and_those_below_a_folder_it_names() {
        let globs = Globs::new(&["scripts"]).expect("globs");
        assert!(globs.matches("scripts/gen.py") && globs.matches("scripts/a/b.txt"));
        assert!(!globs.matches("src/scripts.c"));
        assert!(Globs::new(&["docs/["]).is_err());
    }

    #[test]
    fn a_glob_reaches_the_folders_on_its_way_and_below_its_fixed_part() {
        let globs =
            Globs::new(&["scripts/**", "include/psa/crypto_*.h", "**/gen.py"]).expect("globs");
        for path in [
            "scripts",
            "scripts/lib",
            "include",
            "include/psa",
            "anything/at/all",
        ] {
            assert!(globs.reaches(path), "{path}");
        }
        let narrow = Globs::new(&["scripts/**", "include/psa/crypto_*.h"]).expect("globs");
        for path in ["library", "include/mbedtls", "scriptsx", "tests/scripts"] {
            assert!(!narrow.reaches(path), "{path}");
        }
    }

    #[test]
    fn what_is_looked_for_counts_by_its_kind() {
        let folder = tempfile::tempdir().expect("folder");
        std::fs::create_dir(folder.path().join("d")).expect("d");
        std::fs::write(folder.path().join("f"), "text").expect("f");
        let lines = looked(folder.path(), &["d", "f", "gone"]).expect("no links");
        assert_eq!(lines, "d: folder\nf: file\ngone: absent\n");
        std::fs::write(folder.path().join("f"), "other text").expect("f");
        assert_eq!(
            looked(folder.path(), &["d", "f", "gone"]),
            Some(lines),
            "content does not count"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_link_on_the_way_to_what_is_looked_for_gives_no_answer() {
        let folder = tempfile::tempdir().expect("folder");
        let root = folder.path();
        std::fs::create_dir(root.join("d")).expect("d");
        std::os::unix::fs::symlink("d", root.join("to-d")).expect("a link to a folder");
        std::os::unix::fs::symlink("nowhere", root.join("dangling")).expect("a dangling link");
        assert!(looked(root, &["dangling"]).is_none());
        assert!(looked(root, &["to-d"]).is_none());
        assert!(looked(root, &["to-d/x.yaml"]).is_none());
        assert!(looked(root, &["d/x.yaml", "absent/x.yaml"]).is_some());
    }
}

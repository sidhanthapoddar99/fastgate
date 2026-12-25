//! Which files a list of globs names, asked of the files that are there. In a project without its
//! files, such as a config on its own, the fixed first part of each glob decides.

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use std::cell::RefCell;
use std::collections::HashMap;

/// The globs of one list, in order. The last one that matches wins.
#[derive(Debug, Default)]
pub(in crate::config::migrate::form) struct Globs {
    set: GlobSet,
    /// Whether each glob of the set takes a file or leaves it out.
    takes: Vec<bool>,
    fixed: Vec<String>,
    /// What was answered already: each check of each boundary asks for the same files.
    known: RefCell<HashMap<String, bool>>,
}

impl Globs {
    pub(crate) fn new<'a>(globs: impl IntoIterator<Item = &'a str>) -> Self {
        let mut all = Self::default();
        let mut set = GlobSetBuilder::new();
        for glob in globs {
            let (takes, glob) = match glob.strip_prefix('!') {
                Some(glob) => (false, glob),
                None => (true, glob),
            };
            let glob = glob.trim_start_matches("./").trim_end_matches('/');
            for glob in [glob.to_owned(), format!("{glob}/**")] {
                if let Ok(glob) = GlobBuilder::new(&glob).literal_separator(true).build() {
                    set.add(glob);
                    all.takes.push(takes);
                }
            }
            if takes {
                all.fixed.push(fixed(glob));
            }
        }
        all.set = set.build().unwrap_or_default();
        all
    }

    pub(crate) fn holds(&self, path: &str) -> bool {
        if let Some(known) = self.known.borrow().get(path) {
            return *known;
        }
        let last = self.set.matches(path).into_iter().max();
        let holds = last.is_some_and(|last| self.takes[last]);
        self.known.borrow_mut().insert(path.to_owned(), holds);
        holds
    }

    /// Whether both lists can name the same file, judged by their fixed parts.
    pub(crate) fn may_meet(&self, other: &Self) -> bool {
        let one = |mine: &String| other.fixed.iter().any(|theirs| related(mine, theirs));
        self.fixed.iter().any(one)
    }

    /// Whether every glob of `other` lies below one of these, judged by the fixed parts.
    pub(crate) fn spans(&self, other: &Self) -> bool {
        let below = |theirs: &String| self.fixed.iter().any(|mine| inside(theirs, mine));
        !other.fixed.is_empty() && other.fixed.iter().all(below)
    }
}

/// The folders of a glob before its first wildcard.
fn fixed(glob: &str) -> String {
    let parts = glob.split('/');
    let parts = parts.take_while(|part| !part.contains(['*', '?', '[', '{']));
    parts.collect::<Vec<_>>().join("/")
}

/// Whether `path` is `folder` or lies in it.
pub(in crate::config::migrate::form) fn inside(path: &str, folder: &str) -> bool {
    folder.is_empty()
        || path
            .strip_prefix(folder)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn related(one: &str, other: &str) -> bool {
    inside(one, other) || inside(other, one)
}

/// `path` with its `.` and `..` resolved, `""` for the main folder.
pub(in crate::config::migrate::form) fn folder(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|last| *last != "..") => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    parts.join("/")
}

/// `path` below `root`, both from the main folder.
pub(in crate::config::migrate::form) fn joined(root: &str, path: &str) -> String {
    match path.strip_prefix('!') {
        Some(path) => format!("!{}", joined(root, path)),
        None => folder(&format!("{root}/{path}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_glob_that_matches_wins() {
        let globs = Globs::new(["web/**", "!web/gen/**", "web/gen/keep.ts"]);
        assert!(globs.holds("web/a.ts") && globs.holds("web/gen/keep.ts"));
        assert!(!globs.holds("web/gen/b.ts") && !globs.holds("api/a.ts"));
    }

    #[test]
    fn without_files_the_fixed_parts_decide() {
        let unit = Globs::new(["web/**/*.ts"]);
        assert!(unit.may_meet(&Globs::new(["web/app/**"])));
        assert!(!unit.may_meet(&Globs::new(["webby/**"])));
        assert!(Globs::new(["scripts/**"]).spans(&Globs::new(["scripts/ci/**"])));
        assert!(!Globs::new(["scripts/ci/**"]).spans(&Globs::new(["scripts/**"])));
    }

    #[test]
    fn a_path_starts_at_the_main_folder() {
        assert_eq!(
            joined("services/api", "../shared/./a.py"),
            "services/shared/a.py"
        );
        assert_eq!(joined("api", "!tests/**"), "!api/tests/**");
    }
}

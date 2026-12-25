//! Which files a list of globs names, asked of the files that are there. In a project without its
//! files, such as a config on its own, the fixed first part of each glob decides.

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use std::cell::OnceCell;

/// The globs of one list, in order. The last one that matches wins.
#[derive(Debug, Default)]
pub(in crate::config::migrate::form) struct Globs {
    set: GlobSet,
    /// Whether each glob of the set takes a file or leaves it out.
    takes: Vec<bool>,
    fixed: Vec<String>,
    /// The project's files that the list names, by their place there.
    mine: OnceCell<Vec<usize>>,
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
            for glob in std::iter::once(glob.to_owned()).chain(below(glob)) {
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
        let last = self.set.matches(path).into_iter().max();
        last.is_some_and(|last| self.takes[last])
    }

    /// The files of the project that the list names, by their place in `paths`. Each check of each
    /// boundary asks for the same files, so they are looked for once.
    pub(crate) fn among(&self, paths: &[String]) -> &[usize] {
        self.mine.get_or_init(|| {
            let places = paths
                .iter()
                .enumerate()
                .filter(|(_, path)| self.holds(path));
            places.map(|(at, _)| at).collect()
        })
    }

    /// Whether both lists name one file of the project.
    pub(crate) fn meets(&self, other: &Self, paths: &[String]) -> bool {
        let theirs = other.among(paths);
        self.among(paths)
            .iter()
            .any(|at| theirs.binary_search(at).is_ok())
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

/// What a glob names besides itself: all files of the folder that it may be. One that ends in a
/// wildcard names files of one folder and nothing deeper.
fn below(glob: &str) -> Option<String> {
    let last = glob.rsplit('/').next().unwrap_or_default();
    match last {
        "" => Some("**".to_owned()),
        last => (!last.contains('*')).then(|| format!("{glob}/**")),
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

/// The folder of the project that `copy` is a copy of: no file of the project lies in `copy`, and
/// the end of its name is a folder with files.
pub(in crate::config::migrate::form) fn original(paths: &[String], copy: &str) -> Option<String> {
    let there = |folder: &str| {
        paths
            .iter()
            .any(|path| path != folder && inside(path, folder))
    };
    if there(copy) {
        return None;
    }
    let ends = copy.match_indices('/').map(|(at, _)| &copy[at + 1..]);
    ends.into_iter().find(|end| there(end)).map(str::to_owned)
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
    fn a_folder_holds_all_below_it_and_a_wildcard_one_level() {
        let globs = Globs::new(["web", "docs/*"]);
        assert!(globs.holds("web/src/a.ts") && globs.holds("docs/a.md"));
        assert!(!globs.holds("docs/web/src/a.ts"));
        assert!(Globs::new([""]).holds("a/b.ts"));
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

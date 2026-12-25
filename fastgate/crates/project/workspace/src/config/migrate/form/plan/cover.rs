//! Which files a list of globs names, asked of the files that are there. In a project without its
//! files, such as a config on its own, the fixed first part of each glob decides.

use globset::{Glob, GlobMatcher};

/// The globs of one list, in order. The last one that matches wins.
#[derive(Debug, Default)]
pub(in crate::config::migrate::form) struct Globs {
    lines: Vec<(bool, Vec<GlobMatcher>)>,
    fixed: Vec<String>,
}

impl Globs {
    pub fn new<'a>(globs: impl IntoIterator<Item = &'a str>) -> Self {
        let mut all = Self::default();
        for glob in globs {
            let (takes, glob) = match glob.strip_prefix('!') {
                Some(glob) => (false, glob),
                None => (true, glob),
            };
            let glob = glob.trim_start_matches("./").trim_end_matches('/');
            let whole = [glob.to_owned(), format!("{glob}/**")];
            let matchers = whole.iter().filter_map(|glob| {
                let glob = globset::GlobBuilder::new(glob).literal_separator(true).build();
                glob.ok().as_ref().map(Glob::compile_matcher)
            });
            all.lines.push((takes, matchers.collect()));
            if takes {
                all.fixed.push(fixed(glob));
            }
        }
        all
    }

    pub fn holds(&self, path: &str) -> bool {
        let hit = |(_, globs): &&(bool, Vec<GlobMatcher>)| globs.iter().any(|g| g.is_match(path));
        let last = self.lines.iter().rev().find(hit);
        last.is_some_and(|(takes, _)| *takes)
    }

    /// Whether both lists can name the same file, judged by their fixed parts.
    pub fn may_meet(&self, other: &Self) -> bool {
        let one = |mine: &String| other.fixed.iter().any(|theirs| related(mine, theirs));
        self.fixed.iter().any(one)
    }

    /// Whether every glob of `other` lies below one of these, judged by the fixed parts.
    pub fn spans(&self, other: &Self) -> bool {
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
        assert_eq!(joined("services/api", "../shared/./a.py"), "services/shared/a.py");
        assert_eq!(joined("api", "!tests/**"), "!api/tests/**");
    }
}

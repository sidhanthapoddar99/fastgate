//! `paths` of a boundary as one question: the order counts, and the last glob that matches says
//! whether a file belongs to it, as in a `.gitignore`.

use super::Facts;
use super::suffix::can_match_ext;
use crate::init::tree::{join, within};
use crate::select::matcher::project_glob;
use globset::{Glob, GlobMatcher};
use std::cell::OnceCell;

/// The globs of one list, in order.
#[derive(Debug, Clone, Default)]
pub(crate) struct Globs {
    globs: Vec<(bool, One)>,
    /// The head of each glob that takes files in.
    pub(crate) bases: Vec<Base>,
}

/// One glob. Most name a folder or a file, and a comparison of texts answers those.
#[derive(Debug, Clone)]
struct One {
    /// The folders before the first wildcard, or the whole name.
    head: String,
    rest: Rest,
}

/// What follows the head.
#[derive(Debug, Clone)]
enum Rest {
    /// Nothing, so the glob names one file.
    Nothing,
    /// `**`, so everything below the head.
    All,
    /// Anything else. Few files have the head, so the matcher is made for the first of them.
    Pattern(Glob, OnceCell<GlobMatcher>),
}

impl One {
    fn plain(text: &str) -> Option<Self> {
        if text.is_empty()
            || text.starts_with(['/', '~'])
            || text.contains(['$', '\\', '?', '[', '{'])
            || text.contains("//")
        {
            return None;
        }
        if text == "**" {
            return Some(Self {
                head: String::new(),
                rest: Rest::All,
            });
        }
        if let Some(prefix) = text.strip_suffix("/**") {
            if !prefix.is_empty()
                && !prefix.ends_with('/')
                && !prefix.contains('*')
                && !prefix.split('/').any(|p| p == "." || p == "..")
            {
                return Some(Self {
                    head: prefix.to_owned(),
                    rest: Rest::All,
                });
            }
            return None;
        }
        if !text.ends_with('/')
            && !text.contains('*')
            && !text.split('/').any(|p| p == "." || p == "..")
        {
            return Some(Self {
                head: text.to_owned(),
                rest: Rest::Nothing,
            });
        }
        None
    }

    fn new(text: &str, glob: Glob) -> Self {
        let head = head(text).join("/");
        let rest = match text[head.len()..].trim_start_matches('/') {
            "" if !text.ends_with('/') => Rest::Nothing,
            "**" => Rest::All,
            _ => Rest::Pattern(glob, OnceCell::new()),
        };
        Self { head, rest }
    }

    fn holds(&self, path: &str) -> bool {
        match &self.rest {
            Rest::Nothing => path == self.head,
            Rest::All => path != self.head && within(path, &self.head),
            Rest::Pattern(glob, matcher) => {
                within(path, &self.head)
                    && matcher
                        .get_or_init(|| glob.compile_matcher())
                        .is_match(path)
            }
        }
    }
}

/// The literal folder or file at the head of a glob.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Base {
    pub(crate) path: String,
    /// How many folders below it a file of the glob can lie. No file deeper than that is looked at.
    pub(crate) depth: usize,
}

impl Globs {
    /// The globs that can be read. The model reports the others with their place.
    pub(crate) fn new<'a>(texts: impl Iterator<Item = &'a str>) -> Self {
        let mut made = Self::default();
        for text in texts {
            let (takes, glob) = match text.strip_prefix('!') {
                Some(glob) => (false, glob),
                None => (true, text),
            };
            let one = match One::plain(glob) {
                Some(one) => one,
                None => {
                    let Ok(matcher) = project_glob(glob) else {
                        continue;
                    };
                    One::new(glob, matcher)
                }
            };
            // Behind its `/**` the name of a folder leads to no other place.
            let whole = |base: &Base| base.path == glob && base.depth == usize::MAX;
            if takes && !made.bases.iter().any(whole) {
                made.add(base(glob));
            }
            made.globs.push((takes, one));
        }
        made
    }

    fn add(&mut self, new: Base) {
        match self.bases.iter_mut().find(|base| base.path == new.path) {
            Some(known) => known.depth = known.depth.max(new.depth),
            None => self.bases.push(new),
        }
    }

    /// Every file.
    pub(crate) fn all() -> Self {
        Self::new(std::iter::once("**"))
    }

    pub(crate) fn holds(&self, path: &str) -> bool {
        let last = self.globs.iter().rev();
        let mut last = last.filter(|(_, glob)| glob.holds(path));
        last.next().is_some_and(|(takes, _)| *takes)
    }

    /// The literal folders of positive globs that can match a `.rs` file.
    pub(crate) fn rust_bases(&self, facts: &Facts<'_>) -> Vec<String> {
        let mut folders = Vec::new();
        for (i, (takes, one)) in self.globs.iter().enumerate() {
            if !*takes {
                continue;
            }
            let folder = match &one.rest {
                Rest::Nothing if one.head.ends_with(".rs") && self.holds(&one.head) => {
                    Some(base(&one.head).path)
                }
                Rest::All
                    if !self.is_file_below(i, &one.head, facts)
                        && (self.holds(&join(&one.head, "__fg.rs"))
                            || self.holds(&join(&one.head, "__fg/__fg.rs"))) =>
                {
                    Some(one.head.clone())
                }
                Rest::Pattern(glob, _) if can_match_ext(glob.glob(), ".rs") => {
                    Some(base(glob.glob()).path)
                }
                _ => None,
            };
            if let Some(folder) = folder
                && !folders.contains(&folder)
            {
                folders.push(folder);
            }
        }
        folders
    }

    /// Whether `self.globs[i]` is the synthetic `<file>/**` pair added after a literal file path.
    fn is_file_below(&self, i: usize, head: &str, facts: &Facts<'_>) -> bool {
        if facts.is_file(head) {
            return true;
        }
        i > 0
            && matches!(
                &self.globs[i - 1],
                (true, One { head: prev, rest: Rest::Nothing }) if prev == head
            )
            && !facts.holds_any(head)
    }
}

/// The parts of a glob before its first wildcard.
fn head(glob: &str) -> Vec<&str> {
    let plain = |part: &&str| !part.contains(['*', '?', '[', '{', '\\']);
    glob.split('/').take_while(plain).collect()
}

/// The head of a glob. For one that names a file, it is the file's folder.
fn base(glob: &str) -> Base {
    let parts = head(glob);
    let count = glob.split('/').count();
    let whole = parts.len() == count;
    let is_file = whole && parts.last().is_some_and(|name| name.contains('.'));
    // A plain word can be a folder too, and then it stands for all that is in it.
    let deep = glob.contains("**") || (whole && !is_file);
    Base {
        path: parts[..parts.len() - usize::from(is_file)].join("/"),
        depth: match deep {
            true => usize::MAX,
            false => count.saturating_sub(parts.len() + 1),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_glob_that_matches_decides() {
        let globs = Globs::new(["a/**", "!a/gen/**", "a/gen/kept.rs", "one/x.toml"].into_iter());
        for (path, holds) in [
            ("a/lib.rs", true),
            ("a/gen/made.rs", false),
            ("a/gen/kept.rs", true),
            ("one/x.toml", true),
            ("b/lib.rs", false),
        ] {
            assert_eq!(globs.holds(path), holds, "{path}");
        }
        let bases = globs.bases.iter().map(|base| base.path.as_str());
        assert_eq!(bases.collect::<Vec<_>>(), ["a", "a/gen", "one"]);
    }

    /// The short ways say the same as the matcher that they stand for.
    #[test]
    fn a_glob_without_a_matcher_says_what_the_matcher_says() {
        let paths = [
            "a", "a/b", "a/b.rs", "a/b/c.rs", "ab", "ab/c", "b.rs", "a*", "x/a/b.rs",
        ];
        for glob in [
            "a",
            "a/",
            "a/**",
            "a/b",
            "a/b/**",
            "**",
            "**/*.rs",
            "a/*",
            "a/*.rs",
            "a/**/*.rs",
            "*",
            "a/b.rs",
            "a\\*",
            "a//b",
            "{a,x}/**",
            "a/**/b.rs",
            "**/a/**",
        ] {
            let matcher = project_glob(glob).expect(glob).compile_matcher();
            let globs = Globs::new(std::iter::once(glob));
            for path in paths {
                assert_eq!(
                    globs.holds(path),
                    matcher.is_match(path),
                    "{glob} on `{path}`"
                );
            }
        }
    }

    /// A file in the main folder must not make the loader look through the whole project.
    #[test]
    fn a_glob_says_how_deep_its_files_can_lie() {
        for (glob, path, depth) in [
            ("a/**", "a", usize::MAX),
            ("a", "a", usize::MAX),
            ("a/b.sh", "a", 0),
            ("install.sh", "", 0),
            ("Cargo*", "", 0),
            ("a/*/*/x.toml", "a", 2),
        ] {
            let path = path.to_owned();
            assert_eq!(base(glob), Base { path, depth }, "{glob}");
        }
    }
}

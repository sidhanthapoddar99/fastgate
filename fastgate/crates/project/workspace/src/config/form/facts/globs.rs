//! `paths` of a boundary as one question: the order counts, and the last glob that matches says
//! whether a file belongs to it, as in a `.gitignore`.

use crate::select::matcher::project_glob;
use globset::GlobMatcher;

/// The globs of one list, in order.
#[derive(Debug, Clone, Default)]
pub(crate) struct Globs {
    globs: Vec<(bool, GlobMatcher)>,
    /// The literal folder or file at the head of each glob that takes files in.
    pub(crate) bases: Vec<String>,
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
            let Ok(matcher) = project_glob(glob) else {
                continue;
            };
            let base = base(glob);
            if takes && !made.bases.contains(&base) {
                made.bases.push(base);
            }
            made.globs.push((takes, matcher.compile_matcher()));
        }
        made
    }

    /// Every file.
    pub(crate) fn all() -> Self {
        Self::new(std::iter::once("**"))
    }

    pub(crate) fn holds(&self, path: &str) -> bool {
        let last = self.globs.iter().rev();
        let mut last = last.filter(|(_, glob)| glob.is_match(path));
        last.next().is_some_and(|(takes, _)| *takes)
    }
}

/// The parts of a glob before its first wildcard. A glob that names one file has the file's folder.
fn base(glob: &str) -> String {
    let wild = |part: &&str| !part.contains(['*', '?', '[', '{']);
    let parts: Vec<&str> = glob.split('/').take_while(wild).collect();
    let whole = parts.len() == glob.split('/').count();
    let is_file = whole && parts.last().is_some_and(|name| name.contains('.'));
    parts[..parts.len() - usize::from(is_file)].join("/")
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
        assert_eq!(globs.bases, ["a", "a/gen", "one"]);
    }
}

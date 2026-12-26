//! A list of globs in which a line with `!` leaves files out again. The order counts: the last line
//! that matches says whether a file belongs to it, as in a `.gitignore`.
//!
//! It answers two questions: whether the list holds a path, and whether it can hold something below
//! a folder. The second one lets a walk leave a folder out without a look into it.

use super::Pattern;
use super::matcher::{PatternSet, project_glob};
use fastgate_diag::Diagnostic;
use std::path::Path;

/// The characters that make a name in a glob more than a name.
pub const WILD: [char; 5] = ['*', '?', '[', '{', '\\'];

#[derive(Debug, Clone)]
pub struct Chosen {
    /// The globs without their `!`.
    set: PatternSet,
    /// Whether each line of `set` takes files in.
    takes: Vec<bool>,
    ways: Ways,
}

impl Chosen {
    /// `what` names the list in a diagnostic. A list with a bad glob is `None`.
    pub fn new(lines: &[Pattern], what: &str, faults: &mut Vec<Diagnostic>) -> Option<Self> {
        let plain: Vec<_> = lines.iter().map(plain).collect();
        Some(Self {
            set: PatternSet::new(&plain, what, faults)?,
            takes: lines.iter().map(|line| left_out(line).is_none()).collect(),
            ways: Ways::new(taken(lines), what, faults)?,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.set.is_empty()
    }

    /// Whether the list holds the file at `path`. A line that matches a folder above it counts.
    pub fn holds(&self, path: &str) -> bool {
        let above = path.match_indices('/').map(|(at, _)| &path[..at]);
        let above = above.filter(|folder| !folder.is_empty());
        self.last_takes(std::iter::once(path).chain(above))
    }

    /// As [`Self::holds`], but a line has to match `path` itself. So `a` names no file in a folder
    /// `a`, and `a/**` does.
    pub fn names(&self, path: &str) -> bool {
        self.last_takes(std::iter::once(path))
    }

    /// Whether the last line that matches one of `places` takes files in.
    fn last_takes<'p>(&self, mut places: impl Iterator<Item = &'p str>) -> bool {
        if self.takes.iter().all(|takes| *takes) {
            return places.any(|at| self.set.is_match(at));
        }
        let last = places.flat_map(|at| self.set.matching(at)).max();
        last.is_some_and(|at| self.takes[at])
    }

    /// Whether the list can hold something below `folder`.
    pub fn can_hold_below(&self, folder: &str) -> bool {
        self.leads_below(folder, |_| true)
    }

    /// The same, asked only of the lines that begin with a name. One such as `**/x` could match
    /// below every folder, so it says nothing about this one.
    pub fn names_below(&self, folder: &str) -> bool {
        self.leads_below(folder, |way| !way.is_empty() && !way.starts_with(WILD))
    }

    fn leads_below(&self, folder: &str, asked: impl Fn(&str) -> bool) -> bool {
        !self.leaves_all_out(folder) && self.ways.lead_to(folder, asked)
    }

    /// Whether a line after every one that takes files in leaves out all that `folder` can hold.
    /// Only a `/**` at its end covers every depth: `gen/*` leaves `gen/deep/x`.
    fn leaves_all_out(&self, folder: &str) -> bool {
        let last = self.takes.iter().rposition(|takes| *takes);
        if last.is_none_or(|last| last + 1 == self.takes.len()) {
            return false;
        }
        let whole = |at: usize| Some(at) > last && self.set.patterns()[at].glob.ends_with("/**");
        let below = format!("{folder}/");
        self.set.matching(&below).into_iter().any(whole)
    }
}

/// The folders on the way to what the lines of a list take in.
#[derive(Debug, Clone)]
struct Ways {
    /// Each beginning of a line that ends before a `/`, and the whole of one that ends in `**`.
    set: PatternSet,
    /// Where each line starts that can't be cut at every `/`, because one stands in a brace or in
    /// a class. Such a line can match anywhere below its start.
    uncut: Vec<String>,
}

impl Ways {
    fn new<'a>(
        lines: impl Iterator<Item = &'a Pattern>,
        what: &str,
        faults: &mut Vec<Diagnostic>,
    ) -> Option<Self> {
        let (mut ways, mut uncut) = (Vec::new(), Vec::new());
        for line in lines {
            if line.glob.rsplit('/').next() == Some("**") {
                ways.push(line.clone());
            }
            let ends = line.glob.match_indices('/').map(|(end, _)| end);
            let beginnings: Vec<&str> = ends.map(|end| &line.glob[..end]).collect();
            let cut = beginnings
                .iter()
                .take_while(|glob| project_glob(glob).is_ok());
            let cut = cut.map(|glob| Pattern {
                glob: (*glob).to_owned(),
                source: line.source.clone(),
            });
            let known = ways.len();
            ways.extend(cut);
            if ways.len() - known < beginnings.len() {
                uncut.push(start(&line.glob).to_owned());
            }
        }
        let set = PatternSet::new(&ways, what, faults)?;
        Some(Self { set, uncut })
    }

    fn lead_to(&self, folder: &str, asked: impl Fn(&str) -> bool) -> bool {
        let at = Path::new(folder);
        let near = |start: &String| at.starts_with(start) || Path::new(start).starts_with(at);
        let ways = self.set.patterns();
        let mut found = self.set.matching(folder).into_iter();
        found.any(|way| asked(&ways[way].glob))
            || self.uncut.iter().any(|start| asked(start) && near(start))
    }
}

/// The folder that a glob spells out before its first wildcard.
pub fn start(glob: &str) -> &str {
    let end = glob.find(WILD).unwrap_or(glob.len());
    glob[..end]
        .rsplit_once('/')
        .map_or("", |(folder, _)| folder)
}

/// The glob to compile, with the sign kept separately.
pub(super) fn plain(line: &Pattern) -> Pattern {
    Pattern {
        glob: left_out(line).unwrap_or(&line.glob).to_owned(),
        source: line.source.clone(),
    }
}

/// The glob of a line that leaves files out.
pub(super) fn left_out(line: &Pattern) -> Option<&str> {
    line.glob.strip_prefix('!')
}

/// The lines that take files in.
pub fn taken(lines: &[Pattern]) -> impl Iterator<Item = &Pattern> {
    lines.iter().filter(|line| left_out(line).is_none())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(lines: &[&str]) -> Chosen {
        let lines = lines.iter().map(|glob| (*glob).to_owned());
        let lines: Vec<_> = lines
            .map(|glob| Pattern::in_file(glob, Path::new("x")))
            .collect();
        Chosen::new(&lines, "it", &mut Vec::new()).expect("good globs")
    }

    #[test]
    fn the_last_line_that_matches_the_file_or_a_folder_above_it_decides() {
        let chosen = list(&["out", "!out/engines/**", "out/engines/kept", "one.txt"]);
        for (path, held) in [
            ("out/a", true),
            ("out/engines/a", false),
            ("out/engines/kept", true),
            ("out/engines/kept/a", true),
            ("one.txt", true),
            ("other", false),
        ] {
            assert_eq!(chosen.holds(path), held, "{path}");
        }
    }

    #[test]
    fn a_name_is_matched_whole_and_the_last_line_decides_there_too() {
        let chosen = list(&["src/**", "!src/gen/**", "src/gen/kept.rs", "out"]);
        for (path, named) in [
            ("src/a.rs", true),
            ("src/gen/a.rs", false),
            ("src/gen/kept.rs", true),
            ("out", true),
            ("out/a", false),
        ] {
            assert_eq!(chosen.names(path), named, "{path}");
        }
    }

    /// A folder that no line leads to needs no look, and one that can't be ruled out gets it.
    #[test]
    fn a_list_says_below_which_folders_it_can_hold_something() {
        let chosen = list(&[
            "data/f.json",
            "*.c",
            "a/*/b/**",
            "deep/**/vendor/*",
            "kits/{x/y,z}/**",
            "tags/[a/b]/x/*",
        ]);
        for folder in [
            "data",
            "a",
            "a/any",
            "a/any/b",
            "a/any/b/c",
            "deep",
            "deep/x/y",
            "kits",
            "kits/x",
            "tags/a",
        ] {
            assert!(chosen.can_hold_below(folder), "{folder}");
        }
        for folder in ["src", "data/f.json", "a/any/c", "database", "kit"] {
            assert!(!chosen.can_hold_below(folder), "{folder}");
        }
    }

    #[test]
    fn a_line_that_begins_with_a_wildcard_names_no_folder() {
        let chosen = list(&["**/gen/*.rs", "{a/b,c}/*", "made/**"]);
        assert!(chosen.can_hold_below("src") && !chosen.names_below("src"));
        assert!(!chosen.names_below("a"));
        assert!(chosen.names_below("made") && chosen.names_below("made/deep"));
    }

    #[test]
    fn a_folder_left_out_whole_is_open_again_for_a_later_line() {
        let below = |lines: &[&str]| list(lines).can_hold_below("src/gen");
        for whole in ["!src/gen/**", "!src/**", "!**/g?n/**"] {
            assert!(!below(&["src/**", whole]), "{whole}");
            assert!(below(&["src/**", whole, "src/gen/keep.rs"]), "{whole}");
        }
        for part in [
            "!src/gen",
            "!src/gen/*",
            "!src/gen/*/**",
            "!src/*",
            "!src/gen/**/x.rs",
        ] {
            assert!(below(&["src/**", part]), "{part}");
        }
    }
}

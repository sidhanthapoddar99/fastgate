//! A list of globs in which a line with `!` leaves files out again. The order counts: the last line
//! that matches says whether a file belongs to it, as in a `.gitignore`.

use super::Pattern;
use super::matcher::PatternSet;
use fastgate_diag::Diagnostic;

#[derive(Debug, Clone)]
pub struct Chosen {
    /// The globs without their `!`.
    set: PatternSet,
    /// Whether each line of `set` takes files in.
    takes: Vec<bool>,
}

impl Chosen {
    /// `what` names the list in a diagnostic. A list with a bad glob is `None`.
    pub fn new(lines: &[Pattern], what: &str, faults: &mut Vec<Diagnostic>) -> Option<Self> {
        let plain = |line: &Pattern| Pattern {
            glob: left_out(line).unwrap_or(&line.glob).to_owned(),
            source: line.source.clone(),
        };
        let plain: Vec<_> = lines.iter().map(plain).collect();
        Some(Self {
            set: PatternSet::new(&plain, what, faults)?,
            takes: lines.iter().map(|line| left_out(line).is_none()).collect(),
        })
    }

    /// Whether the list holds the file at `path`. A line that matches a folder above it counts.
    pub fn holds(&self, path: &str) -> bool {
        let above = path.match_indices('/').map(|(at, _)| &path[..at]);
        let above = above.filter(|folder| !folder.is_empty());
        let last = std::iter::once(path)
            .chain(above)
            .flat_map(|at| self.set.matching(at))
            .max();
        last.is_some_and(|at| self.takes[at])
    }
}

/// The glob of a line that leaves files out.
fn left_out(line: &Pattern) -> Option<&str> {
    line.glob.strip_prefix('!')
}

/// The lines that take files in.
pub fn taken(lines: &[Pattern]) -> impl Iterator<Item = &Pattern> {
    lines.iter().filter(|line| left_out(line).is_none())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn the_last_line_that_matches_the_file_or_a_folder_above_it_decides() {
        let lines = ["out", "!out/engines/**", "out/engines/kept", "one.txt"];
        let lines = lines.map(|glob| Pattern::in_file(glob.into(), Path::new("x")));
        let chosen = Chosen::new(&lines, "it", &mut Vec::new()).expect("good globs");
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
}

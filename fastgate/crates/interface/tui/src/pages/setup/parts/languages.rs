//! The Languages box: the settings of each language under its heading, those of its own file's top
//! before those of the tables inside it.

use crate::catalogue::Entry;

/// What the group of each language's settings starts with.
pub(super) const GROUP: &str = "language";

/// Each language's file, and its name, in the order of the headings.
const LANGUAGES: [(&str, &str); 7] = [
    ("rust", "Rust"),
    ("python", "Python"),
    ("typescript", "TypeScript"),
    ("javascript", "JavaScript"),
    ("go", "Go"),
    ("c", "C and C++"),
    ("csharp", "C#"),
];

fn place(group: &str) -> Option<usize> {
    let (first, name) = group.split_once(' ')?;
    let mut all = LANGUAGES.iter();
    all.position(|(file, _)| first == GROUP && *file == name)
}

/// The heading of the settings of a group, and none for a group that is no language.
pub(in crate::pages::setup) fn heading(group: &str) -> Option<&'static str> {
    place(group).map(|at| LANGUAGES[at].1)
}

/// Where a setting stands in the box: by its language, then by how deep its table is.
pub(super) fn rank(entry: &Entry) -> (usize, usize) {
    let last = LANGUAGES.len();
    let depth = entry.name.matches('.').count();
    (place(&entry.group).unwrap_or(last), depth)
}

#[cfg(test)]
mod tests {
    use super::heading;

    #[test]
    fn only_the_group_of_a_language_has_a_heading() {
        assert_eq!(heading("language rust"), Some("Rust"));
        assert_eq!(heading("boundary rust"), None);
        assert_eq!(heading("checks"), None);
    }
}

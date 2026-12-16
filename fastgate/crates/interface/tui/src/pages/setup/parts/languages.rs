//! The Languages box: the settings of each language under its heading, those of its own table
//! before those of the tables inside it.

/// Each language's table, and its name, in the order of the headings.
const LANGUAGES: [(&str, &str); 4] = [
    ("rust", "Rust"),
    ("python", "Python"),
    ("typescript", "TypeScript"),
    ("go", "Go"),
];

fn place(key: &str) -> Option<usize> {
    let top = key.split('.').next()?;
    LANGUAGES.iter().position(|(table, _)| *table == top)
}

/// The heading of a language's setting, and none for any other.
pub(in crate::pages::setup) fn heading(key: &str) -> Option<&'static str> {
    place(key).map(|at| LANGUAGES[at].1)
}

/// Where a setting stands in the box: by its language, then by how deep its table is.
pub(super) fn rank(key: &str) -> (usize, usize) {
    let last = LANGUAGES.len();
    (place(key).unwrap_or(last), key.matches('.').count())
}

/// The setting without the language its heading names: `test.doctests` for `rust.test.doctests`.
pub(super) fn name(key: &str) -> &str {
    key.split_once('.').map_or(key, |(_, rest)| rest)
}

#[cfg(test)]
mod tests {
    use super::super::{Part, TABLES};
    use super::{heading, name};

    #[test]
    fn every_table_of_the_section_has_a_heading_and_no_other_table_has_one() {
        for (table, part) in TABLES {
            let language = *part == Part::Languages;
            assert_eq!(
                heading(&format!("{table}.key")).is_some(),
                language,
                "{table}"
            );
        }
        assert_eq!(heading("rust.test.doctests"), Some("Rust"));
        assert_eq!(name("rust.test.doctests"), "test.doctests");
    }
}

//! A whole test target keyed by what its programs read. While the table speaks for the target's
//! language, an edit counts by content only when a program is built from the file or reads it: the
//! files of the target's packages, the files its build named, and those the table names. Any other
//! file counts by its name, so adding or removing one still runs the target.

use crate::table::{FILE, Language, Section, Table};
use fastgate_diag::Location;
use std::path::Path;

/// What the table says the programs of one target read and look for.
pub struct Reads<'t> {
    /// Each glob, with where the table writes it. The table itself is one of them, so an edit to
    /// it is an edit to the key.
    pub globs: Vec<(String, Option<&'t Location>)>,
    pub looks: Vec<&'t str>,
}

/// What the programs of a target of `language` read, `None` when the table says nothing about the
/// language or one of its programs may read any file, so the whole checkout counts.
pub fn reads(table: &Table, language: Language) -> Option<Reads<'_>> {
    let section: &Section = table.section(language)?;
    if section.reads_everything() {
        return None;
    }
    let mut globs = vec![(FILE.to_owned(), None)];
    for entry in section.entries() {
        globs.extend(
            entry
                .reads
                .iter()
                .map(|glob| (glob.clone(), Some(&entry.source))),
        );
    }
    let mut looks: Vec<&str> = section.looks().collect();
    looks.sort_unstable();
    looks.dedup();
    Some(Reads { globs, looks })
}

/// What is at each path that a program looks for, one line each, for the key. Only whether
/// something is there counts, and what kind of thing it is.
pub fn looked(root: &Path, looks: &[&str]) -> String {
    let mut lines = String::new();
    for path in looks {
        let kind = match std::fs::symlink_metadata(root.join(path)) {
            Ok(meta) if meta.file_type().is_symlink() => "link",
            Ok(meta) if meta.is_dir() => "folder",
            Ok(meta) if meta.is_file() => "file",
            Ok(_) => "other",
            Err(why) if why.kind() == std::io::ErrorKind::NotFound => "absent",
            Err(_) => "unreadable",
        };
        lines.push_str(&format!("{path}: {kind}\n"));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::{looked, reads};
    use crate::table::{FILE, Language, Table};
    use std::path::Path;

    fn table(text: &str) -> Table {
        Table::parse(text, Path::new("reads.toml")).expect("a table")
    }

    #[test]
    fn a_target_reads_every_glob_of_its_language_and_the_table_itself() {
        let table = table(
            "[rust]\n\"a\" = [\"x/**\"]\n\"b\" = { reads = [\"y\"], looks = [\".git\", \".git\"] }\n",
        );
        let found = reads(&table, Language::Rust).expect("narrowed");
        let globs: Vec<_> = found.globs.iter().map(|(glob, _)| glob.as_str()).collect();
        assert_eq!(globs, [FILE, "x/**", "y"]);
        assert_eq!(found.looks, [".git"]);
        assert!(
            reads(&table, Language::Go).is_none(),
            "no section, no narrowing"
        );
    }

    #[test]
    fn a_program_that_reads_anything_keeps_the_whole_checkout() {
        let table = table("[rust]\n\"a\" = [\"x/**\"]\n\"tool\" = [\"**\"]\n");
        assert!(reads(&table, Language::Rust).is_none());
    }

    #[test]
    fn what_is_looked_for_counts_by_its_kind() {
        let folder = tempfile::tempdir().expect("folder");
        std::fs::create_dir(folder.path().join("d")).expect("d");
        std::fs::write(folder.path().join("f"), "text").expect("f");
        let lines = looked(folder.path(), &["d", "f", "gone"]);
        assert_eq!(lines, "d: folder\nf: file\ngone: absent\n");
        std::fs::write(folder.path().join("f"), "other text").expect("f");
        assert_eq!(
            looked(folder.path(), &["d", "f", "gone"]),
            lines,
            "content does not count"
        );
    }
}

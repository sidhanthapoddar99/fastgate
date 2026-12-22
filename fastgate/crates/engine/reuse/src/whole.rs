//! What the reads table adds to the key of a whole test target: the files its programs read and the
//! paths they look for. It takes no input away, so a file that the table misses counts as it would
//! with no table.

use crate::table::{EVERYTHING, Entry, FILE, Language, Section, Selector, Table};
use fastgate_diag::Location;
use std::path::Path;

/// What the table says the programs of one target read and look for. An ignored file that the
/// table names counts only through it.
pub struct Reads<'t> {
    /// Each glob, with where the table writes it. The table itself is one of them, so an edit to
    /// it is an edit to the key. `**` is left out: it would make every ignored file count, a build
    /// folder among them, so no pass would ever be kept.
    pub globs: Vec<(String, Option<&'t Location>)>,
    pub looks: Vec<&'t str>,
}

/// What the programs of a target of `language` read and look for, `None` when the table says
/// nothing about the language.
pub fn reads(table: &Table, language: Language) -> Option<Reads<'_>> {
    Some(collect(table.section(language)?.entries().iter()))
}

/// For an interpreted suite only an explicit promise for this target or every target counts.
/// Both entries apply together, including when either says it reads everything.
pub fn suite<'t>(table: &'t Table, language: Language, target: &str) -> Option<Reads<'t>> {
    let entries = table.section(language)?.entries().iter();
    let mut selected = entries
        .filter(|entry| entry.program.selects(target, ""))
        .peekable();
    selected.peek()?;
    Some(collect(selected))
}

fn collect<'t>(entries: impl Iterator<Item = &'t Entry>) -> Reads<'t> {
    let mut globs = vec![(FILE.to_owned(), None)];
    let mut looks = Vec::new();
    for entry in entries {
        let named = entry.reads.iter().filter(|glob| *glob != EVERYTHING);
        globs.extend(named.map(|glob| (glob.clone(), Some(&entry.source))));
        looks.extend(entry.looks.iter().map(String::as_str));
    }
    looks.sort_unstable();
    looks.dedup();
    Reads { globs, looks }
}

/// The packages in `promised` that `section` holds no entry of their own for. The build of each may
/// read files that no tool names, so only the project can say which, even none.
pub fn missing<'p>(section: &Section, promised: &'p [String]) -> Vec<&'p str> {
    let own = |name: &&String| {
        let mut entries = section.entries().iter();
        entries.any(|entry| entry.program == Selector::Package((*name).clone()))
    };
    promised
        .iter()
        .filter(|name| !own(name))
        .map(String::as_str)
        .collect()
}

/// What is at each path that a program looks for, one line each, for the key. Only whether
/// something is there counts, and what kind of thing it is. `None` when a path, or a folder on
/// the way to it, is a link, or what is there cannot be read, because what a program finds there
/// could then change while the kind stays.
pub fn looked(root: &Path, looks: &[&str]) -> Option<String> {
    let top = std::fs::canonicalize(root).ok()?;
    let mut lines = String::new();
    for path in looks {
        let path = Path::new(path);
        if let Some(parent) = path.parent().filter(|it| !it.as_os_str().is_empty()) {
            match std::fs::canonicalize(root.join(parent)) {
                Ok(real) if real != top.join(parent) => return None,
                Err(why) if why.kind() != std::io::ErrorKind::NotFound => return None,
                _ => {}
            }
        }
        let kind = match std::fs::symlink_metadata(root.join(path)) {
            Ok(meta) if meta.file_type().is_symlink() => return None,
            Ok(meta) if meta.is_dir() => "folder",
            Ok(meta) if meta.is_file() => "file",
            Ok(_) => "other",
            Err(why) if why.kind() == std::io::ErrorKind::NotFound => "absent",
            Err(_) => return None,
        };
        lines.push_str(&format!("{}: {kind}\n", path.display()));
    }
    Some(lines)
}

#[cfg(test)]
mod tests {
    use super::{looked, missing, reads, suite};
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
        let found = reads(&table, Language::Rust).expect("a section");
        let globs: Vec<_> = found.globs.iter().map(|(glob, _)| glob.as_str()).collect();
        assert_eq!(globs, [FILE, "x/**", "y"]);
        assert_eq!(found.looks, [".git"]);
        assert!(reads(&table, Language::Go).is_none(), "no section");
    }

    #[test]
    fn a_program_that_reads_anything_adds_no_glob_and_the_other_reads_still_count() {
        let table = table("[rust]\n\"a\" = [\"x/**\"]\n\"tool\" = [\"**\"]\n");
        let found = reads(&table, Language::Rust).expect("a section");
        let globs: Vec<_> = found.globs.iter().map(|(glob, _)| glob.as_str()).collect();
        assert_eq!(globs, [FILE, "x/**"]);
    }

    #[test]
    fn a_package_whose_build_reads_alone_is_missing_until_it_has_an_entry_of_its_own() {
        let promised = ["gen".to_owned()];
        for (entry, still) in [
            ("\"gen --lib\" = [\"y\"]", &["gen"][..]),
            ("\"*\" = [\"y\"]", &["gen"]),
            ("\"gen\" = []", &[]),
        ] {
            let table = table(&format!("[rust]\n\"a\" = [\"x/**\"]\n{entry}\n"));
            let section = table.section(Language::Rust).expect("a section");
            assert_eq!(missing(section, &promised), still, "{entry}");
        }
    }

    #[test]
    fn what_is_looked_for_counts_by_its_kind() {
        let folder = tempfile::tempdir().expect("folder");
        std::fs::create_dir(folder.path().join("d")).expect("d");
        std::fs::write(folder.path().join("f"), "text").expect("f");
        let lines = looked(folder.path(), &["d", "f", "gone"]).expect("no links");
        assert_eq!(lines, "d: folder\nf: file\ngone: absent\n");
        std::fs::write(folder.path().join("f"), "other text").expect("f");
        assert_eq!(
            looked(folder.path(), &["d", "f", "gone"]),
            Some(lines),
            "content does not count"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_link_on_the_way_to_what_is_looked_for_gives_no_answer() {
        let folder = tempfile::tempdir().expect("folder");
        let root = folder.path();
        std::fs::create_dir(root.join("d")).expect("d");
        std::os::unix::fs::symlink("d", root.join("to-d")).expect("a link to a folder");
        std::os::unix::fs::symlink("nowhere", root.join("dangling")).expect("a dangling link");
        assert!(looked(root, &["dangling"]).is_none());
        assert!(looked(root, &["to-d"]).is_none());
        assert!(looked(root, &["to-d/x.yaml"]).is_none());
        assert!(looked(root, &["d/x.yaml", "absent/x.yaml"]).is_some());
    }

    #[test]
    fn suite_entries_require_a_matching_promise_and_combine_it_with_the_wildcard() {
        let text = "[web]\nother=['**']\napp=['data/**']\n'*'={looks=['mark']}\n[python]\npy=[]";
        let table = table(text);
        let read = suite(&table, Language::Web, "app").unwrap();
        assert_eq!(read.looks, ["mark"]);
        assert_eq!(read.globs[1].0, "data/**");
        assert_eq!(
            suite(&table, Language::Web, "other").unwrap().globs.len(),
            1
        );
        assert!(suite(&table, Language::Python, "app").is_none());
        assert!(suite(&table, Language::Python, "py").is_some());
    }
}

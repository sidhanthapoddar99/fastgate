//! Who reads non-built data files of a Rust or C test group, as the project promises it.
//!
//! Each entry promises only for the files its glob matches: in Rust they are read by the package
//! holding the file (and packages built from it) plus the named readers; in C they are read only by
//! the named tests (`[]` means no test reads them while running). A file matching two lines gets
//! the readers of both. A file matching no line counts for all tests.

use crate::config::de::Sourced;
use crate::config::tree::join_key;
use crate::select::Pattern;
use crate::select::matcher::PatternSet;
use fastgate_diag::{Diagnostic, Location, codes};
use std::collections::BTreeMap;

/// The entries of `data-readers` on a test group, in the order of their globs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataReaders<R = Reader> {
    files: Vec<Pattern>,
    readers: Vec<Vec<R>>,
}

/// One Rust reader: a package, or one integration test of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reader {
    pub package: String,
    /// The test that reads the files. No package is built from a test, so it stands for its own
    /// package alone. Without it, the packages built from the reader can see the files too.
    pub test: Option<String>,
    pub source: Location,
}

/// The entries of `data-readers` on a C test group.
pub type CDataReaders = DataReaders<CReader>;

/// One C reader: the name of a CTest test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CReader {
    pub test: String,
    pub source: Location,
}

impl<R> DataReaders<R> {
    pub(super) fn new(
        entries: &BTreeMap<String, Sourced<Vec<Sourced<String>>>>,
        target: &str,
        faults: &mut Vec<Diagnostic>,
        parse: impl Fn(&Sourced<String>, &mut Vec<Diagnostic>) -> Option<R>,
    ) -> Option<Self> {
        if entries.is_empty() {
            return None;
        }
        let table = join_key(target, "data-readers");
        let files: Vec<_> = entries
            .iter()
            .map(|(glob, names)| Pattern {
                glob: glob.clone(),
                source: super::location(names, faults),
            })
            .collect();
        PatternSet::new(&files, &format!("`{table}`"), faults);
        let readers = entries
            .values()
            .map(|names| {
                names
                    .value
                    .iter()
                    .filter_map(|name| parse(name, faults))
                    .collect()
            })
            .collect();
        Some(Self { files, readers })
    }

    /// Every entry: its glob and the named readers of the files it matches.
    pub fn entries(&self) -> impl Iterator<Item = (&Pattern, &[R])> {
        let readers = self.readers.iter().map(Vec::as_slice);
        self.files.iter().zip(readers)
    }

    /// The globs compiled, with the index of each entry as [`Self::entries`] gives it. `None` when
    /// they do not compile, which loading the config refuses.
    pub fn globs(&self) -> Option<PatternSet> {
        PatternSet::new(&self.files, "`data-readers`", &mut Vec::new())
    }

    /// An error (`FG4015`) for each glob that matches none of `paths`.
    pub fn unmatched<'p>(&self, paths: impl IntoIterator<Item = &'p str>) -> Vec<Diagnostic> {
        let Some(globs) = self.globs() else {
            return Vec::new();
        };
        let mut seen = vec![false; self.files.len()];
        for path in paths {
            for index in globs.matching(path) {
                seen[index] = true;
            }
        }
        self.files
            .iter()
            .zip(seen)
            .filter(|(_, seen)| !seen)
            .map(|(files, _)| {
                Diagnostic::error(
                    &codes::select::DATA_READER_MISSING,
                    format!("the `data-readers` glob `{}` matches no file", files.glob),
                )
                .at(files.source.clone())
            })
            .collect()
    }
}

impl DataReaders<Reader> {
    pub(super) fn rust(
        entries: &BTreeMap<String, Sourced<Vec<Sourced<String>>>>,
        target: &str,
        faults: &mut Vec<Diagnostic>,
    ) -> Option<Self> {
        Self::new(entries, target, faults, rust_reader)
    }
}

impl DataReaders<CReader> {
    pub(super) fn c(
        entries: &BTreeMap<String, Sourced<Vec<Sourced<String>>>>,
        target: &str,
        faults: &mut Vec<Diagnostic>,
    ) -> Option<Self> {
        Self::new(entries, target, faults, c_reader)
    }
}

fn rust_reader(name: &Sourced<String>, faults: &mut Vec<Diagnostic>) -> Option<Reader> {
    let words: Vec<_> = name.value.split_whitespace().collect();
    let (package, test) = match words[..] {
        [package] if plain(package) => (package, None),
        [package, "--test", test] if plain(package) && plain(test) => (package, Some(test)),
        _ => {
            faults.push(name.diagnostic(
                &codes::config::BAD_VALUE,
                format!(
                    "`{}` is no reader; write a package's name, as \"api\", or one of its \
                     integration tests, as \"api --test fixtures\"",
                    name.value
                ),
            ));
            return None;
        }
    };
    Some(Reader {
        package: package.to_owned(),
        test: test.map(str::to_owned),
        source: super::location(name, faults),
    })
}

fn c_reader(name: &Sourced<String>, faults: &mut Vec<Diagnostic>) -> Option<CReader> {
    if name.value.trim().is_empty() {
        faults.push(name.diagnostic(
            &codes::config::BAD_VALUE,
            "a reader in `data-readers` must name a CTest test",
        ));
        return None;
    }
    Some(CReader {
        test: name.value.clone(),
        source: super::location(name, faults),
    })
}

/// A name as Cargo takes one, so neither a flag nor a package spec.
fn plain(name: &str) -> bool {
    let allowed = |c: char| c.is_alphanumeric() || c == '-' || c == '_';
    !name.starts_with('-') && name.chars().all(allowed)
}

#[cfg(test)]
mod tests {
    use crate::config::{Find, LoadOptions, RunKind, SuiteTool, load, test_project};

    #[test]
    fn rust_and_c_data_readers_load_and_other_languages_refuse_it() {
        let dir = tempfile::tempdir().unwrap();
        let rust = "language: rust\nroot: .\npaths: ['**']\n\
                    lint: false\nformat: false\ntypecheck: false\n\
                    test:\n  unit:\n    packages: [api]\n    data-readers:\n      \
                    'api/data/**': []\n      'api/fx/**': ['cli', 'cli --test smoke']\n";
        let c = "language: c\nroot: .\npaths: ['**']\n\
                 lint: false\nformat: false\ntypecheck: false\n\
                 test:\n  unit:\n    data-readers:\n      'data/**': []\n      'fx/**': ['test_a']\n";
        test_project::write(
            dir.path(),
            &[("boundaries/r.yaml", rust), ("boundaries/c.yaml", c)],
        );
        let loaded = load(&LoadOptions::files_only(Find::Upward(dir.path().into())))
            .unwrap_or_else(|faults| panic!("{faults:#?}"));
        let RunKind::Rust(rust_test) = &loaded.config.runs["r.unit"].kind else {
            panic!("expected rust");
        };
        let readers: Vec<_> = rust_test
            .data_readers
            .as_ref()
            .expect("rust data-readers")
            .entries()
            .map(|(p, r)| (p.glob.as_str(), r.len()))
            .collect();
        assert_eq!(readers, [("api/data/**", 0), ("api/fx/**", 2)]);
        let RunKind::Suite(suite) = &loaded.config.runs["c.unit"].kind else {
            panic!("expected cmake");
        };
        let SuiteTool::Cmake { data_readers, .. } = &suite.tool else {
            panic!("expected cmake");
        };
        let c_readers: Vec<_> = data_readers
            .as_ref()
            .expect("c data-readers")
            .entries()
            .map(|(p, r)| (p.glob.as_str(), r.len()))
            .collect();
        assert_eq!(c_readers, [("data/**", 0), ("fx/**", 1)]);

        // Unsupported language refuses data-readers with one line.
        let bad = tempfile::tempdir().unwrap();
        let py = "language: python\nroot: .\npaths: ['**']\n\
                  lint: false\nformat: false\ntypecheck: false\n\
                  test:\n  unit:\n    data-readers: {}\n";
        test_project::write(bad.path(), &[("boundaries/py.yaml", py)]);
        let faults = load(&LoadOptions::files_only(Find::Upward(bad.path().into()))).unwrap_err();
        assert!(
            faults.iter().any(|d| d
                .cause
                .contains("`data-readers` is for rust, c, not for python")),
            "{faults:#?}"
        );
    }

    #[test]
    fn bad_rust_data_reader_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let rust = "language: rust\nroot: .\npaths: ['**']\n\
                    lint: false\nformat: false\ntypecheck: false\n\
                    test:\n  unit:\n    packages: [api]\n    data-readers:\n      \
                    'api/data/**': ['api --bin tool']\n";
        test_project::write(dir.path(), &[("boundaries/r.yaml", rust)]);
        let faults = load(&LoadOptions::files_only(Find::Upward(dir.path().into()))).unwrap_err();
        assert!(
            faults.iter().any(|d| d.cause.contains("is no reader")),
            "{faults:#?}"
        );
    }
}

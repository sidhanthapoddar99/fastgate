//! Who reads the data files of a Rust target's packages, as the project says it.

use crate::config::de::Sourced;
use crate::config::tree::join_key;
use crate::select::Pattern;
use crate::select::matcher::PatternSet;
use fastgate_diag::{Diagnostic, Location, codes};
use std::collections::BTreeMap;

/// The entries of `data-readers`, in the order of their globs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataReaders {
    files: Vec<Pattern>,
    readers: Vec<Vec<Reader>>,
}

/// One reader: a package, or one integration test of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reader {
    pub package: String,
    /// The test that reads the files. No package is built from a test, so it stands for its own
    /// package alone. Without it, the packages built from the reader can see the files too.
    pub test: Option<String>,
    pub source: Location,
}

impl DataReaders {
    pub(super) fn new(
        entries: &BTreeMap<String, Sourced<Vec<Sourced<String>>>>,
        target: &str,
        faults: &mut Vec<Diagnostic>,
    ) -> Self {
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
                if names.value.is_empty() {
                    faults.push(names.diagnostic(
                        &codes::config::BAD_VALUE,
                        "an entry names at least one reader; without an entry, the files belong to \
                         their own package",
                    ));
                }
                let readers = names.value.iter();
                readers.filter_map(|name| reader(name, faults)).collect()
            })
            .collect();
        Self { files, readers }
    }

    /// Every entry: its glob and who reads the files it matches.
    pub fn entries(&self) -> impl Iterator<Item = (&Pattern, &[Reader])> {
        let readers = self.readers.iter().map(Vec::as_slice);
        self.files.iter().zip(readers)
    }

    /// The globs compiled, with the index of each entry as [`Self::entries`] gives it. `None` when
    /// they do not compile, which loading the config refuses.
    pub fn globs(&self) -> Option<PatternSet> {
        PatternSet::new(&self.files, "`data-readers`", &mut Vec::new())
    }
}

fn reader(name: &Sourced<String>, faults: &mut Vec<Diagnostic>) -> Option<Reader> {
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

/// A name as Cargo takes one, so neither a flag nor a package spec.
fn plain(name: &str) -> bool {
    let allowed = |c: char| c.is_alphanumeric() || c == '-' || c == '_';
    !name.starts_with('-') && name.chars().all(allowed)
}

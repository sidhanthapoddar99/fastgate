//! Each test database's paths, compiled once however many targets name it. The inputs are matched
//! as the broker matches them when it hashes the template's files, so selection and the pass key
//! agree on which files a glob holds. A command word is a whole path, never a glob.

use crate::select::model::{Model, Pattern};
use globset::{GlobSet, GlobSetBuilder};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug)]
pub(super) struct Matcher {
    globs: Vec<Pattern>,
    set: GlobSet,
    /// A glob that the broker's dialect cannot compile. The broker then cannot hash the template
    /// either, so every path selects the database's targets, and their run says why.
    unreadable: Option<Pattern>,
    files: BTreeMap<String, Pattern>,
}

impl Matcher {
    fn new(globs: &[Pattern], files: &[Pattern]) -> Self {
        let mut builder = GlobSetBuilder::new();
        let mut unreadable = None;
        for pattern in globs {
            match fastgate_base::glob::path(&pattern.glob) {
                Ok(glob) => {
                    builder.add(glob);
                }
                Err(_) => unreadable = unreadable.or_else(|| Some(pattern.clone())),
            }
        }
        let set = builder.build().unwrap_or_else(|_| {
            unreadable = unreadable.clone().or_else(|| globs.first().cloned());
            GlobSet::empty()
        });
        let files = files.iter().map(|p| (p.glob.clone(), p.clone()));
        Self {
            globs: globs.to_vec(),
            set,
            unreadable,
            files: files.collect(),
        }
    }

    /// The command word that names the path, else the first input that matches it.
    pub(super) fn first_match(&self, path: &str) -> Option<&Pattern> {
        #[cfg(test)]
        tests::PROBES.with(|probes| probes.set(probes.get() + 1));
        if let Some(file) = self.files.get(path) {
            return Some(file);
        }
        if let Some(every) = &self.unreadable {
            return Some(every);
        }
        let first = self.set.matches(path).into_iter().next();
        first.map(|index| &self.globs[index])
    }
}

/// A matcher for each database that a target or a part of it names, with those targets in name
/// order.
pub(super) fn matchers(model: &Model) -> BTreeMap<String, (Matcher, Vec<String>)> {
    let mut named: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for (target, def) in &model.targets {
        if let Some(database) = &def.database {
            let named = named.entry(database).or_default();
            named.extend(model.run_as(target).map(str::to_owned));
        }
    }
    named
        .into_iter()
        .filter_map(|(name, targets)| {
            let paths = model.databases.get(name)?;
            let matcher = Matcher::new(&paths.globs, &paths.files);
            let targets: BTreeSet<_> = targets.into_iter().collect();
            let targets = targets.into_iter().collect();
            Some((name.to_owned(), (matcher, targets)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use crate::select::Compiled;
    use crate::select::model::{DatabasePaths, Model, Pattern, Target};
    use fastgate_diag::Location;
    use std::cell::Cell;

    thread_local! {
        /// How often this thread asked a database's matcher about a path.
        pub(super) static PROBES: Cell<usize> = const { Cell::new(0) };
    }

    fn pattern(glob: &str) -> Pattern {
        let source = Location::file("fastgate.toml");
        Pattern {
            glob: glob.to_owned(),
            source,
        }
    }

    fn target(database: Option<&str>) -> Target {
        Target {
            rung: Default::default(),
            selection: Default::default(),
            tier: Default::default(),
            reaches: Vec::new(),
            reads: Vec::new(),
            rewrites: Vec::new(),
            database: database.map(str::to_owned),
            covered_by: Vec::new(),
            made_from: Vec::new(),
            follows: Vec::new(),
            description: None,
            source: Location::file("fastgate.toml"),
        }
    }

    /// Each changed path asks each named database once, however many targets name it, and a
    /// project whose targets name none asks nothing.
    #[test]
    fn a_path_asks_each_database_once_whatever_its_number_of_targets() {
        let mut model = Model::default();
        for (name, database) in [("one", Some("d")), ("two", Some("d")), ("plain", None)] {
            model.targets.insert(name.to_owned(), target(database));
        }
        let paths = DatabasePaths {
            globs: vec![pattern("db/*.sql")],
            files: vec![pattern("scripts/build.sh")],
        };
        model.databases.insert("d".to_owned(), paths.clone());
        model.databases.insert("unused".to_owned(), paths);
        let compiled = Compiled::new(model.clone()).expect("compiles");
        let changed = ["db/1.sql", "scripts/build.sh", "src/lib.rs", "README"];
        let probes = |compiled: &Compiled| {
            PROBES.with(|probes| probes.set(0));
            let readers: Vec<_> = changed
                .iter()
                .flat_map(|path| compiled.database_readers(path).map(|(t, ..)| t.to_owned()))
                .collect();
            (PROBES.with(Cell::get), readers)
        };
        let (asked, readers) = probes(&compiled);
        assert_eq!(asked, changed.len());
        assert_eq!(readers, ["one", "two", "one", "two"]);
        for target in model.targets.values_mut() {
            target.database = None;
        }
        let plain = Compiled::new(model).expect("compiles");
        assert_eq!(probes(&plain), (0, Vec::new()));
    }
}

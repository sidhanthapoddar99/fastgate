//! Each test database's paths, compiled once however many targets name it. The inputs are matched
//! as the broker matches them when it hashes the template's files, so selection and the pass key
//! agree on which files a glob holds. A command word is a whole path, never a glob.

use crate::select::model::{Model, Pattern};
use globset::{GlobSet, GlobSetBuilder};
use std::collections::BTreeMap;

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

/// A matcher for each database that a target names, with those targets in name order.
pub(super) fn matchers(model: &Model) -> BTreeMap<String, (Matcher, Vec<String>)> {
    let mut named: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for (target, def) in &model.targets {
        if let Some(database) = &def.database {
            named.entry(database).or_default().push(target.clone());
        }
    }
    named
        .into_iter()
        .filter_map(|(name, targets)| {
            let paths = model.databases.get(name)?;
            let matcher = Matcher::new(&paths.globs, &paths.files);
            Some((name.to_owned(), (matcher, targets)))
        })
        .collect()
}

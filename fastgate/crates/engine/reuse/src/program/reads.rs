//! Non-built group files that a test program counts, filtered by `data-readers`.
//!
//! One rule holds for every test in the group:
//! - A file the build read counts through what is built from it, unless a `data-readers` glob
//!   names tests that read it while running.
//! - Every other file the group counts, counts for all tests, unless one or more `data-readers`
//!   globs match it, in which case it counts only for the union of tests named by those globs.

use super::{Files, Hash};
use globset::{GlobSet, GlobSetBuilder};
use std::collections::{BTreeMap, BTreeSet};

/// Pre-partitioned non-built files of one test group, ready to hash for any test in the group.
#[derive(Debug, Clone)]
pub struct DataReads {
    /// Non-built checkout files matching no `data-readers` glob: counted by every test.
    common: Vec<(String, Hash)>,
    /// Extra common files outside checkout `counted` (such as uncompiled build-folder outputs of
    /// source-generating build commands): counted by every test, not compared against checkout
    /// snapshots in [`Self::first_change`].
    extra: Vec<(String, Hash)>,
    common_digest: Hash,
    /// Checkout files matched by `data-readers` globs, grouped by the named reader test.
    by_test: BTreeMap<String, Vec<(String, Hash)>>,
    /// Checkout files explicitly claimed by at least one `data-readers` glob (including `[]`).
    claimed: BTreeSet<String>,
}

impl DataReads {
    /// Partitions `counted` (all files counted by the group, project-relative slash paths) against
    /// `built` (project-relative slash paths read by the build) and `readers` (`(glob, tests)`
    /// entries from `data-readers`).
    pub fn build(
        counted: &BTreeMap<String, Hash>,
        built: &BTreeSet<String>,
        readers: &[(String, Vec<String>)],
    ) -> Result<Self, String> {
        let globs = compile(readers)?;
        let mut common = Vec::new();
        let mut by_test: BTreeMap<String, Vec<(String, Hash)>> = BTreeMap::new();
        let mut claimed = BTreeSet::new();
        let mut matches = Vec::new();
        for (path, digest) in counted {
            matches.clear();
            if let Some(set) = &globs {
                set.matches_into(path, &mut matches);
            }
            if matches.is_empty() {
                if !built.contains(path) {
                    common.push((path.clone(), *digest));
                }
                continue;
            }
            claimed.insert(path.clone());
            let owners: BTreeSet<&str> = matches
                .iter()
                .flat_map(|&idx| readers[idx].1.iter().map(String::as_str))
                .collect();
            for owner in owners {
                by_test
                    .entry(owner.to_owned())
                    .or_default()
                    .push((path.clone(), *digest));
            }
        }
        let common_digest = Files::from_sorted(common.clone()).digest();
        Ok(Self {
            common,
            extra: Vec::new(),
            common_digest,
            by_test,
            claimed,
        })
    }

    /// Whether `path` was explicitly matched by a `data-readers` glob (including `[]`).
    pub fn is_claimed(&self, path: &str) -> bool {
        self.claimed.contains(path)
    }

    /// Adds a checkout file to `test`'s per-test data reads (e.g. a generator input named in the
    /// program's bytes), so it enters `test`'s digest and [`Self::first_change`].
    pub fn add_test_file(&mut self, test: &str, path: String, digest: Hash) {
        let list = self.by_test.entry(test.to_owned()).or_default();
        if !list.iter().any(|(existing, _)| existing == &path) {
            list.push((path, digest));
        }
    }

    /// Adds extra common `(name, digest)` entries (such as uncompiled build-folder outputs of
    /// source-generating commands) to every test's digest without adding them to checkout
    /// [`Self::first_change`] checks.
    pub fn with_extra(mut self, extra: Vec<(String, Hash)>) -> Self {
        if extra.is_empty() {
            return self;
        }
        self.extra = extra;
        let mut all = Vec::with_capacity(self.common.len() + self.extra.len());
        all.extend(self.common.iter().cloned());
        all.extend(self.extra.iter().cloned());
        self.common_digest = Files::from_sorted(all).digest();
        self
    }

    /// Digest of the data files counted by `test`. O(1) when `test` has no `data-readers` entries.
    pub fn digest_for(&self, test: &str) -> Hash {
        match self.by_test.get(test) {
            None => self.common_digest,
            Some(_) => self.files_for(test).digest(),
        }
    }

    /// The exact sorted `(path, digest)` list counted by `test`, for `fastgate why` diffing.
    pub fn files_for(&self, test: &str) -> Files {
        let extra_test = self.by_test.get(test).map_or(&[][..], Vec::as_slice);
        if self.extra.is_empty() && extra_test.is_empty() {
            return Files::from_sorted(self.common.clone());
        }
        let mut all = Vec::with_capacity(self.common.len() + self.extra.len() + extra_test.len());
        all.extend(self.common.iter().cloned());
        all.extend(self.extra.iter().cloned());
        all.extend(extra_test.iter().cloned());
        Files::from_sorted(all)
    }

    /// Returns the first project-relative path that invalidates per-program passes between `before`
    /// and `after`: any counted file that is new or gone, or any file held by this [`DataReads`]
    /// whose digest changed or whose observation moved (even if restored to the same bytes).
    /// Edits to files that only the build read (present in both `before` and `after`, not in
    /// `common` or `by_test`) are ignored.
    pub fn first_change(
        &self,
        before: &BTreeMap<String, Hash>,
        after: &BTreeMap<String, Hash>,
        moved: &BTreeSet<String>,
    ) -> Option<String> {
        if let Some(path) = after.keys().find(|path| !before.contains_key(*path)) {
            return Some(path.clone());
        }
        if let Some(path) = before.keys().find(|path| !after.contains_key(*path)) {
            return Some(path.clone());
        }
        let counted = self
            .common
            .iter()
            .map(|(path, _)| path)
            .chain(self.by_test.values().flatten().map(|(path, _)| path));
        for path in counted {
            if before.get(path) != after.get(path) || moved.contains(path) {
                return Some(path.clone());
            }
        }
        None
    }
}

fn compile(readers: &[(String, Vec<String>)]) -> Result<Option<GlobSet>, String> {
    if readers.is_empty() {
        return Ok(None);
    }
    let mut builder = GlobSetBuilder::new();
    for (glob, _) in readers {
        let compiled = fastgate_base::glob::path(glob)
            .map_err(|why| format!("bad `data-readers` glob `{glob}`: {why}"))?;
        builder.add(compiled);
    }
    builder
        .build()
        .map(Some)
        .map_err(|why| format!("cannot compile `data-readers` globs: {why}"))
}

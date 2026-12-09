//! Repeat a config include search under the cache credit deadline.

use super::{Resolved, resolve_until, walk::Walk};
use crate::config::de::Sourced;
use fastgate_diag::{Diagnostic, Severity};
use std::path::{Path, PathBuf};
use std::time::Instant;

/// A successful include search, with the listing of every directory each glob walked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncludeGlobs {
    root: PathBuf,
    project_file: PathBuf,
    home: Option<PathBuf>,
    patterns: Vec<Sourced<String>>,
    walks: Vec<Walk>,
    files: Vec<PathBuf>,
}

impl IncludeGlobs {
    /// Repeat the same search. Each glob must see the same listings and matches.
    pub fn recheck(&self, deadline: Instant) -> bool {
        if !self.walks.iter().all(Walk::verified) {
            return false;
        }
        let fresh = resolve_until(
            &self.root,
            &self.project_file,
            &self.patterns,
            self.home.as_deref(),
            Some(deadline),
        );
        fresh.diags.iter().all(|d| d.severity == Severity::Warning)
            && fresh.files == self.files
            && fresh.walks == self.walks
    }
}

/// The included files that can be read, sorted by absolute path, and the search that found them.
/// An error fails the load, but the parts that can be read are still checked.
pub(in crate::config::load) fn resolve(
    root: &Path,
    project_file: &Path,
    globs: &[Sourced<String>],
    home: Option<&Path>,
) -> (Vec<PathBuf>, Vec<Diagnostic>, Option<IncludeGlobs>) {
    let Resolved {
        files,
        diags,
        walks,
    } = resolve_until(root, project_file, globs, home, None);
    let include_globs = (!walks.is_empty()).then(|| IncludeGlobs {
        root: root.to_owned(),
        project_file: project_file.to_owned(),
        home: home.map(Path::to_owned),
        patterns: globs.to_vec(),
        walks,
        files: files.clone(),
    });
    (files, diags, include_globs)
}
